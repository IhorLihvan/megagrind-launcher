//! Завантаження власного Java runtime (Mojang; запасний варіант — Adoptium).

use crate::ctx::Ctx;
use crate::download::{self, Job};
use crate::hashing::{hash_bytes, Algo};
use crate::paths::validate_manifest_path;
use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const ALL_JSON: &str =
    "https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";

#[derive(Debug, Deserialize)]
struct RuntimeEntry {
    manifest: Remote,
}

#[derive(Debug, Deserialize, Clone)]
struct Remote {
    sha1: String,
    size: u64,
    url: String,
}

#[derive(Debug, Deserialize)]
struct RuntimeManifest {
    files: HashMap<String, RuntimeFile>,
}

#[derive(Debug, Deserialize)]
struct RuntimeFile {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    executable: bool,
    #[serde(default)]
    downloads: Option<RuntimeDownloads>,
    #[serde(default)]
    target: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RuntimeDownloads {
    raw: Remote,
}

pub fn platform_key() -> &'static str {
    if cfg!(windows) {
        "windows-x64"
    } else {
        "linux"
    }
}

/// Шлях до виконуваного файлу: `javaw.exe` (без консолі) або `java`.
pub fn java_exe(root: &Path, windowed: bool) -> PathBuf {
    if cfg!(windows) {
        root.join("bin").join(if windowed { "javaw.exe" } else { "java.exe" })
    } else {
        root.join("bin").join("java")
    }
}

pub fn runtime_root(ctx: &Ctx, component: &str) -> PathBuf {
    ctx.dirs.runtime().join(component)
}

/// Гарантує наявність Java. Повертає кореневу папку runtime.
pub async fn ensure(ctx: &Ctx, component: &str, major: u32) -> Result<PathBuf> {
    let root = runtime_root(ctx, component);
    let local_manifest = ctx.dirs.runtime().join(format!("{component}.manifest.json"));

    let manifest_bytes: Option<Vec<u8>> = match std::fs::read(&local_manifest) {
        Ok(b) if java_exe(&root, false).exists() => Some(b),
        _ => None,
    };

    let manifest_bytes = match manifest_bytes {
        Some(b) => b,
        None => match fetch_mojang_manifest(ctx, component).await {
            Ok(b) => {
                std::fs::create_dir_all(ctx.dirs.runtime())?;
                std::fs::write(&local_manifest, &b)?;
                b
            }
            Err(e) if crate::ctx::is_cancelled(&e) => return Err(e),
            Err(e) => {
                ctx.rep.warn(format!("runtime Mojang недоступний ({e:#}), пробую Adoptium"));
                ensure_adoptium(ctx, &root, major).await?;
                return Ok(root);
            }
        },
    };

    let m: RuntimeManifest = serde_json::from_slice(&manifest_bytes)?;
    let mut jobs = Vec::new();
    let mut exec = Vec::new();
    let mut links = Vec::new();
    for (name, f) in &m.files {
        let rel = validate_manifest_path(name)?;
        let dest = root.join(&rel);
        match f.kind.as_str() {
            "directory" => {
                std::fs::create_dir_all(&dest)?;
            }
            "file" => {
                let d = f.downloads.as_ref().ok_or_else(|| anyhow!("{name}: немає downloads"))?;
                jobs.push(Job {
                    urls: vec![d.raw.url.clone()],
                    dest: dest.clone(),
                    algo: Algo::Sha1,
                    hash: Some(d.raw.sha1.clone()),
                    size: d.raw.size,
                });
                if f.executable {
                    exec.push(dest);
                }
            }
            "link" => {
                if let Some(t) = &f.target {
                    links.push((dest, t.clone()));
                }
            }
            _ => {}
        }
    }
    download::ensure_all(ctx, "Java", jobs, ctx.settings.parallel_downloads).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in exec {
            if let Ok(meta) = std::fs::metadata(&p) {
                let mut perm = meta.permissions();
                perm.set_mode(perm.mode() | 0o755);
                let _ = std::fs::set_permissions(&p, perm);
            }
        }
        for (link, target) in links {
            if !link.exists() {
                if let Some(p) = link.parent() {
                    std::fs::create_dir_all(p)?;
                }
                let _ = std::os::unix::fs::symlink(target, link);
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (exec, links);
    }
    if !java_exe(&root, false).exists() {
        bail!("після встановлення немає {}", java_exe(&root, false).display());
    }
    Ok(root)
}

async fn fetch_mojang_manifest(ctx: &Ctx, component: &str) -> Result<Vec<u8>> {
    ctx.rep.stage("Java");
    let all: HashMap<String, HashMap<String, Vec<RuntimeEntry>>> =
        serde_json::from_slice(&download::get_bytes(ctx, ALL_JSON).await?)?;
    let entry = all
        .get(platform_key())
        .and_then(|p| p.get(component))
        .and_then(|v| v.first())
        .ok_or_else(|| anyhow!("Mojang не має runtime {component} для {}", platform_key()))?;
    let data = download::get_bytes(ctx, &entry.manifest.url).await?;
    if !hash_bytes(&data, Algo::Sha1).eq_ignore_ascii_case(&entry.manifest.sha1) {
        bail!("sha1 runtime-манифесту не збігся");
    }
    let _ = entry.manifest.size;
    Ok(data)
}

// ---------------------------------------------------------------- Adoptium

async fn ensure_adoptium(ctx: &Ctx, root: &Path, major: u32) -> Result<()> {
    if java_exe(root, false).exists() {
        return Ok(());
    }
    let (os, ext) = if cfg!(windows) { ("windows", "zip") } else { ("linux", "tar.gz") };
    let url = format!(
        "https://api.adoptium.net/v3/binary/latest/{major}/ga/{os}/x64/jre/hotspot/normal/eclipse"
    );
    let archive = ctx.dirs.runtime().join(format!("adoptium-{major}.{ext}"));
    download::download_all(
        ctx,
        "Java (Adoptium)",
        vec![Job { urls: vec![url], dest: archive.clone(), algo: Algo::Sha1, hash: None, size: 0 }],
        1,
    )
    .await?;
    let root2 = root.to_path_buf();
    let a2 = archive.clone();
    tokio::task::spawn_blocking(move || extract_archive(&a2, &root2)).await??;
    let _ = std::fs::remove_file(&archive);
    if !java_exe(root, false).exists() {
        bail!("Adoptium: у архіві немає bin/java");
    }
    Ok(())
}

/// Розпаковує, відкидаючи перший компонент шляху (jdk-21.x+y-jre/…).
fn extract_archive(archive: &Path, dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    let name = archive.to_string_lossy();
    if name.ends_with(".zip") {
        let mut z = zip::ZipArchive::new(std::fs::File::open(archive)?)?;
        for i in 0..z.len() {
            let mut e = z.by_index(i)?;
            let ename = match e.name() { Ok(n) => n.to_string(), Err(_) => continue };
            let Some(rel) = strip_first(&ename) else { continue };
            let out = dest.join(validate_manifest_path(&rel)?);
            if e.is_dir() {
                std::fs::create_dir_all(&out)?;
            } else {
                if let Some(p) = out.parent() {
                    std::fs::create_dir_all(p)?;
                }
                std::io::copy(&mut e, &mut std::fs::File::create(&out)?)?;
            }
        }
    } else {
        let gz = flate2::read::GzDecoder::new(std::fs::File::open(archive)?);
        let mut tar = tar::Archive::new(gz);
        for entry in tar.entries()? {
            let mut entry = entry?;
            let p = entry.path()?.to_string_lossy().to_string();
            let Some(rel) = strip_first(&p) else { continue };
            let out = dest.join(validate_manifest_path(&rel)?);
            if let Some(par) = out.parent() {
                std::fs::create_dir_all(par)?;
            }
            entry.unpack(&out).with_context(|| out.display().to_string())?;
        }
    }
    Ok(())
}

fn strip_first(p: &str) -> Option<String> {
    let p = p.replace('\\', "/");
    let rest = p.trim_start_matches("./").split_once('/')?.1.to_string();
    if rest.is_empty() { None } else { Some(rest) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip() {
        assert_eq!(strip_first("jdk-21/bin/java").as_deref(), Some("bin/java"));
        assert_eq!(strip_first("jdk-21/"), None);
        assert_eq!(strip_first("jdk-21"), None);
    }

    #[test]
    fn exe_names() {
        let r = Path::new("r");
        if cfg!(windows) {
            assert!(java_exe(r, true).ends_with("javaw.exe"));
            assert!(java_exe(r, false).ends_with("java.exe"));
        }
    }
}
