use anyhow::{Context, Result};
use std::path::PathBuf;

pub const LAUNCHER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// URL `version.json` збірки. Розкладка гілки `data` успадкована з KortelisyMine:
/// `data/files/version.json`, поруч `manifest.json`, відносні файли — від цієї ж папки.
/// Перевизначається змінною `MEGAGRID_VERSION_URL` або полем `version_url` у launcher.json.
pub const DEFAULT_VERSION_URL: &str =
    "https://raw.githubusercontent.com/IhorLihvan/KortelisyMine/data/data/files/version.json";

/// Репозиторій з релізами лаунчера (теги `launcher-vX.Y.Z`).
pub const LAUNCHER_REPO: &str = "IhorLihvan/megagrid-launcher";

pub fn user_agent() -> String {
    format!("megagrid-launcher/{LAUNCHER_VERSION}")
}

#[derive(Debug, Clone)]
pub struct Dirs {
    pub root: PathBuf,
}

impl Dirs {
    pub fn discover() -> Result<Self> {
        if let Ok(p) = std::env::var("MEGAGRID_DATA") {
            return Ok(Self { root: p.into() });
        }
        let base = directories::BaseDirs::new().context("не вдалося визначити домашню папку")?;
        let root = if cfg!(windows) {
            base.config_dir().join("MegaGridLauncher") // %APPDATA%
        } else {
            base.data_dir().join("megagrid-launcher") // ~/.local/share
        };
        Ok(Self { root })
    }
    pub fn launcher_json(&self) -> PathBuf { self.root.join("launcher.json") }
    pub fn state_json(&self) -> PathBuf { self.root.join("state.json") }
    pub fn cache_json(&self) -> PathBuf { self.root.join("hashcache.json") }
    pub fn manifest_json(&self) -> PathBuf { self.root.join("manifest.json") }
    pub fn runtime(&self) -> PathBuf { self.root.join("runtime") }
    pub fn libraries(&self) -> PathBuf { self.root.join("libraries") }
    pub fn assets(&self) -> PathBuf { self.root.join("assets") }
    pub fn versions(&self) -> PathBuf { self.root.join("versions") }
    pub fn instance(&self) -> PathBuf { self.root.join("instance") }
    pub fn logs(&self) -> PathBuf { self.root.join("logs") }
    pub fn installers(&self) -> PathBuf { self.root.join("installers") }
}
