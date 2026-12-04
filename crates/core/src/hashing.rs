use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha512};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algo {
    Sha1,
    Sha512,
}

pub fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

pub enum Hasher {
    S1(Sha1),
    S512(Sha512),
}

impl Hasher {
    pub fn new(a: Algo) -> Self {
        match a {
            Algo::Sha1 => Hasher::S1(Sha1::new()),
            Algo::Sha512 => Hasher::S512(Sha512::new()),
        }
    }
    pub fn update(&mut self, d: &[u8]) {
        match self {
            Hasher::S1(h) => h.update(d),
            Hasher::S512(h) => h.update(d),
        }
    }
    pub fn finish(self) -> String {
        match self {
            Hasher::S1(h) => hex(&h.finalize()),
            Hasher::S512(h) => hex(&h.finalize()),
        }
    }
}

pub fn hash_bytes(data: &[u8], a: Algo) -> String {
    let mut h = Hasher::new(a);
    h.update(data);
    h.finish()
}

pub fn hash_file(path: &Path, a: Algo) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Hasher::new(a);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finish())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    size: u64,
    mtime_ms: u128,
    hash: String,
}

/// Кеш хешів (ідея з KortelisyMine): шлях → (size, mtime, hash).
/// Хеш береться з кешу, якщо size і mtime збіглися.
pub struct HashCache {
    map: Mutex<HashMap<String, Entry>>,
    path: Option<PathBuf>,
    force: AtomicBool,
}

fn key(p: &Path, a: Algo) -> String {
    format!("{}|{:?}", p.display(), a)
}

fn stamp(p: &Path) -> Option<(u64, u128)> {
    let m = std::fs::metadata(p).ok()?;
    let t = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis();
    Some((m.len(), t))
}

impl HashCache {
    pub fn load(path: PathBuf) -> Arc<Self> {
        let map = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Arc::new(Self { map: Mutex::new(map), path: Some(path), force: AtomicBool::new(false) })
    }
    pub fn in_memory() -> Arc<Self> {
        Arc::new(Self { map: Mutex::new(HashMap::new()), path: None, force: AtomicBool::new(false) })
    }
    /// Ігнорувати кеш (повна перевірка).
    pub fn set_force(&self, v: bool) {
        self.force.store(v, Ordering::SeqCst);
    }
    pub fn save(&self) -> Result<()> {
        if let Some(p) = &self.path {
            let data = serde_json::to_vec(&*self.map.lock().unwrap())?;
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d)?;
            }
            let tmp = p.with_extension("json.tmp");
            std::fs::write(&tmp, data)?;
            std::fs::rename(&tmp, p)?;
        }
        Ok(())
    }

    fn hash_sync(&self, p: &Path, a: Algo) -> std::io::Result<String> {
        let Some((size, mtime)) = stamp(p) else {
            return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        };
        let k = key(p, a);
        if !self.force.load(Ordering::SeqCst) {
            if let Some(e) = self.map.lock().unwrap().get(&k) {
                if e.size == size && e.mtime_ms == mtime {
                    return Ok(e.hash.clone());
                }
            }
        }
        let h = hash_file(p, a)?;
        self.map.lock().unwrap().insert(k, Entry { size, mtime_ms: mtime, hash: h.clone() });
        Ok(h)
    }

    pub async fn hash(self: &Arc<Self>, p: &Path, a: Algo) -> std::io::Result<String> {
        let me = self.clone();
        let p = p.to_path_buf();
        tokio::task::spawn_blocking(move || me.hash_sync(&p, a))
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))?
    }

    /// Файл існує, має очікуваний розмір (якщо заданий і ненульовий) і хеш.
    pub async fn matches(self: &Arc<Self>, p: &Path, a: Algo, expected: &str, size: Option<u64>) -> bool {
        if let Some(sz) = size {
            if sz > 0 {
                match tokio::fs::metadata(p).await {
                    Ok(m) if m.len() == sz => {}
                    _ => return false,
                }
            }
        }
        match self.hash(p, a).await {
            Ok(h) => h.eq_ignore_ascii_case(expected),
            Err(_) => false,
        }
    }

    /// Запам'ятати хеш щойно записаного файлу.
    pub fn record(&self, p: &Path, a: Algo, hash: &str) {
        if let Some((size, mtime)) = stamp(p) {
            self.map.lock().unwrap().insert(key(p, a), Entry { size, mtime_ms: mtime, hash: hash.to_string() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_hashes() {
        assert_eq!(hash_bytes(b"abc", Algo::Sha1), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert!(hash_bytes(b"abc", Algo::Sha512).starts_with("ddaf35a193617aba"));
    }

    #[tokio::test]
    async fn cache_matches() {
        let d = std::env::temp_dir().join(format!("mg-hash-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("a.bin");
        std::fs::write(&f, b"abc").unwrap();
        let c = HashCache::in_memory();
        assert!(c.matches(&f, Algo::Sha1, "A9993E364706816ABA3E25717850C26C9CD0D89D", Some(3)).await);
        assert!(!c.matches(&f, Algo::Sha1, "00", Some(3)).await);
        assert!(!c.matches(&f, Algo::Sha1, "a9993e364706816aba3e25717850c26c9cd0d89d", Some(4)).await);
        assert!(!c.matches(&d.join("none"), Algo::Sha1, "x", None).await);
        std::fs::remove_dir_all(&d).ok();
    }
}
