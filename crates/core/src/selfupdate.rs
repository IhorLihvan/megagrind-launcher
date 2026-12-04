//! Самооновлення лаунчера через GitHub Releases (теги `launcher-vX.Y.Z`).

use crate::config::{user_agent, LAUNCHER_REPO, LAUNCHER_VERSION};
use crate::hashing::{hash_bytes, Algo};
use anyhow::{anyhow, bail, Context, Result};
use semver::Version;

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub version: Version,
    pub asset_url: String,
    pub sha512_url: String,
}

pub fn asset_name() -> &'static str {
    if cfg!(windows) {
        "megagrid-launcher-windows-x64.exe"
    } else {
        "megagrid-launcher-linux-x64"
    }
}

/// Перший токен файлу `.sha512` (`<hash>  <name>`).
pub fn parse_sha512_file(text: &str) -> Option<String> {
    let t = text.split_whitespace().next()?.to_lowercase();
    (t.len() == 128 && t.chars().all(|c| c.is_ascii_hexdigit())).then_some(t)
}

/// Обирає найновіший реліз лаунчера з відповіді `/releases` (релізи `pack-*` ігноруються).
pub fn pick_release(releases: &serde_json::Value, current: &Version, asset: &str) -> Option<UpdateInfo> {
    let mut best: Option<(Version, &serde_json::Value)> = None;
    for r in releases.as_array()? {
        if r["draft"].as_bool() == Some(true) || r["prerelease"].as_bool() == Some(true) {
            continue;
        }
        let Some(tag) = r["tag_name"].as_str().and_then(|t| t.strip_prefix("launcher-v")) else { continue };
        let Ok(v) = Version::parse(tag) else { continue };
        if best.as_ref().map_or(true, |(b, _)| v > *b) {
            best = Some((v, r));
        }
    }
    let (v, r) = best?;
    if v <= *current {
        return None;
    }
    let find = |name: &str| {
        r["assets"]
            .as_array()?
            .iter()
            .find(|a| a["name"].as_str() == Some(name))
            .and_then(|a| a["browser_download_url"].as_str())
            .map(String::from)
    };
    Some(UpdateInfo { version: v, asset_url: find(asset)?, sha512_url: find(&format!("{asset}.sha512"))? })
}

pub async fn check(http: &reqwest::Client) -> Result<Option<UpdateInfo>> {
    let url = format!("https://api.github.com/repos/{LAUNCHER_REPO}/releases?per_page=30");
    let resp = http
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", user_agent())
        .send()
        .await?;
    if !resp.status().is_success() {
        bail!("GitHub API: HTTP {}", resp.status());
    }
    let json: serde_json::Value = resp.json().await?;
    Ok(pick_release(&json, &Version::parse(LAUNCHER_VERSION)?, asset_name()))
}

/// Завантажує, перевіряє sha512 і підміняє поточний exe. Помилка не чіпає стару версію.
pub async fn apply(http: &reqwest::Client, info: &UpdateInfo) -> Result<()> {
    let sha_text = http.get(&info.sha512_url).send().await?.error_for_status()?.text().await?;
    let expected = parse_sha512_file(&sha_text).ok_or_else(|| anyhow!("некоректний .sha512"))?;
    let bytes = http.get(&info.asset_url).send().await?.error_for_status()?.bytes().await?;
    let got = hash_bytes(&bytes, Algo::Sha512);
    if got != expected {
        bail!("sha512 оновлення не збігся");
    }
    let tmp = std::env::temp_dir().join(format!("megagrid-launcher-update-{}{}", info.version, if cfg!(windows) { ".exe" } else { "" }));
    std::fs::write(&tmp, &bytes).context("запис оновлення")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    let r = self_replace::self_replace(&tmp);
    let _ = std::fs::remove_file(&tmp);
    r.context("не вдалося замінити exe")?;
    Ok(())
}

pub fn restart() -> Result<()> {
    std::process::Command::new(std::env::current_exe()?).spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rel(tag: &str, with_assets: bool) -> serde_json::Value {
        let a = |n: &str| json!({"name": n, "browser_download_url": format!("https://x/{tag}/{n}")});
        json!({"tag_name": tag, "draft": false, "prerelease": false,
               "assets": if with_assets { vec![a(asset_name()), a(&format!("{}.sha512", asset_name()))] } else { vec![] }})
    }

    #[test]
    fn picks_newest_launcher_release_ignoring_packs() {
        let rs = json!([rel("pack-2026.12.04-1", true), rel("launcher-v0.2.0", true), rel("launcher-v0.10.0", true), rel("launcher-v0.3.0", true)]);
        let u = pick_release(&rs, &Version::new(0, 1, 0), asset_name()).unwrap();
        assert_eq!(u.version, Version::new(0, 10, 0));
        assert!(u.asset_url.contains("launcher-v0.10.0"));
        assert!(pick_release(&rs, &Version::new(0, 10, 0), asset_name()).is_none());
    }

    #[test]
    fn needs_assets() {
        assert!(pick_release(&json!([rel("launcher-v9.0.0", false)]), &Version::new(0, 1, 0), asset_name()).is_none());
    }

    #[test]
    fn sha_file() {
        let h = "a".repeat(128);
        assert_eq!(parse_sha512_file(&format!("{h}  file.exe\n")).unwrap(), h);
        assert!(parse_sha512_file("zzz").is_none());
    }
}
