//! Отримання `version.json` і `manifest.json` збірки.

use crate::ctx::Ctx;
use crate::download;
use crate::events::{Event, ProfileChoice};
use crate::hashing::{hash_bytes, Algo};
use crate::manifest::{FileEntry, Manifest, VersionInfo};
use crate::sync::State;
use anyhow::{bail, Context, Result};

pub struct Pack {
    pub version: VersionInfo,
    pub manifest: Manifest,
    /// Папка `version.json`: звідси беруться файли без явного URL (гілка `data`).
    pub base_url: String,
}

pub fn base_of(url: &str) -> String {
    match url.rfind('/') {
        Some(i) => url[..=i].to_string(),
        None => String::new(),
    }
}

/// Кодує сегменти шляху для URL.
pub fn encode_path(p: &str) -> String {
    let mut out = String::new();
    for b in p.replace('\\', "/").bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Дзеркала файлу; якщо порожньо — raw-URL з гілки `data`.
pub fn file_urls(f: &FileEntry, base: &str) -> Vec<String> {
    let u = f.all_urls();
    if u.is_empty() && !f.manual {
        vec![format!("{base}{}", encode_path(&f.path))]
    } else {
        u
    }
}

fn check_launcher_version(v: &VersionInfo, ctx: &Ctx) -> Result<()> {
    if let Some(min) = &v.min_launcher_version {
        let need = semver::Version::parse(min).with_context(|| format!("min_launcher_version {min:?}"))?;
        let have = semver::Version::parse(crate::config::LAUNCHER_VERSION)?;
        if have < need {
            ctx.rep.send(Event::LauncherTooOld { required: min.clone() });
            bail!("потрібен лаунчер {min} або новіший (зараз {have})");
        }
    }
    Ok(())
}

/// Завантажує version.json і (за потреби) manifest.json.
pub async fn fetch(ctx: &Ctx, state: &State) -> Result<Pack> {
    let url = ctx.settings.version_url();
    let base_url = base_of(&url);
    let vbytes = download::get_bytes(ctx, &url).await?;
    let version: VersionInfo = serde_json::from_slice(&vbytes).context("version.json")?;
    check_launcher_version(&version, ctx)?;

    // Швидкий шлях: маніфест не змінився і попередня синхронізація завершилась.
    if !state.dirty && state.manifest_sha512.as_deref() == Some(version.manifest_sha512.as_str()) {
        if let Ok(local) = std::fs::read(ctx.dirs.manifest_json()) {
            if hash_bytes(&local, Algo::Sha512).eq_ignore_ascii_case(&version.manifest_sha512) {
                if let Ok(manifest) = serde_json::from_slice::<Manifest>(&local) {
                    return Ok(Pack { version, manifest, base_url });
                }
            }
        }
    }

    let murl = if version.manifest_url.is_empty() {
        format!("{base_url}manifest.json")
    } else {
        version.manifest_url.clone()
    };
    let mbytes = download::get_bytes(ctx, &murl).await?;
    let got = hash_bytes(&mbytes, Algo::Sha512);
    if !got.eq_ignore_ascii_case(&version.manifest_sha512) {
        bail!("sha512 manifest.json не збігся (очікувалось {}, отримано {got})", version.manifest_sha512);
    }
    let manifest: Manifest = serde_json::from_slice(&mbytes).context("manifest.json")?;
    std::fs::create_dir_all(&ctx.dirs.root)?;
    // Зберігаємо поруч під іншим ім'ям; основний manifest.json пишеться після успішної синхронізації.
    std::fs::write(ctx.dirs.root.join("manifest.pending.json"), &mbytes)?;
    Ok(Pack { version, manifest, base_url })
}

/// Збережений маніфест останньої успішної синхронізації (для режиму без інтернету).
pub fn load_cached(ctx: &Ctx) -> Result<Manifest> {
    let b = std::fs::read(ctx.dirs.manifest_json()).context("немає збереженого manifest.json")?;
    Ok(serde_json::from_slice(&b)?)
}

/// Те саме без Ctx (для UI).
pub fn load_cached_from(dirs: &crate::config::Dirs) -> Option<Manifest> {
    serde_json::from_slice(&std::fs::read(dirs.manifest_json()).ok()?).ok()
}

pub fn commit_manifest(ctx: &Ctx) -> Result<()> {
    let pending = ctx.dirs.root.join("manifest.pending.json");
    if pending.exists() {
        std::fs::rename(pending, ctx.dirs.manifest_json())?;
    }
    Ok(())
}

/// Картки профілів для вікна вибору.
pub fn profile_choices(m: &Manifest, ram_mb: u32) -> Vec<ProfileChoice> {
    m.profiles
        .iter()
        .map(|p| {
            let size: u64 = m.files.iter().filter(|f| f.in_profile(&p.id)).map(|f| f.size).sum();
            let rec = p.recommended_memory_mb.or(m.jvm.recommended_memory_mb);
            ProfileChoice {
                id: p.id.clone(),
                name: p.name.clone(),
                description: p.description.clone(),
                size_bytes: size,
                default: p.default,
                recommended_memory_mb: rec,
                may_lag: rec.is_some_and(|r| ram_mb < r.saturating_mul(2)),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_and_encode() {
        assert_eq!(base_of("https://h/x/data/files/version.json"), "https://h/x/data/files/");
        assert_eq!(encode_path("mods/a b+c.jar"), "mods/a%20b%2Bc.jar");
        assert_eq!(encode_path("config\\x.toml"), "config/x.toml");
    }

    #[test]
    fn profile_sizes() {
        let m: Manifest = serde_json::from_str(
            r#"{"pack_version":"1","game":{"minecraft":"1.21.1","loader":"neoforge","loader_version":"1","java_major":21},
              "profiles":[{"id":"lite","name":"L","default":true},{"id":"full","name":"F","recommended_memory_mb":8192}],
              "files":[{"path":"mods/a.jar","size":10,"sha512":"a"},
                       {"path":"mods/v.jar","size":100,"sha512":"b","profiles":["full"]}]}"#,
        )
        .unwrap();
        let c = profile_choices(&m, 8000);
        assert_eq!(c[0].size_bytes, 10);
        assert_eq!(c[1].size_bytes, 110);
        assert!(c[1].may_lag);
        assert!(!profile_choices(&m, 16384)[1].may_lag);
    }
}
