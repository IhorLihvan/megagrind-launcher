use crate::config::Dirs;
use crate::manifest::{Jvm, Profile};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AfterLaunch {
    #[default]
    Minimize,
    Close,
    Keep,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub nick: String,
    pub memory_mb: Option<u32>,
    pub extra_jvm_args: String,
    pub resolution: Option<(u32, u32)>,
    pub after_launch: AfterLaunch,
    pub parallel_downloads: usize,
    pub profile: Option<String>,
    pub version_url: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            nick: String::new(),
            memory_mb: None,
            extra_jvm_args: String::new(),
            resolution: None,
            after_launch: AfterLaunch::Minimize,
            parallel_downloads: 16,
            profile: None,
            version_url: None,
        }
    }
}

impl Settings {
    pub fn load(dirs: &Dirs) -> Self {
        std::fs::read(dirs.launcher_json())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dirs: &Dirs) -> anyhow::Result<()> {
        std::fs::create_dir_all(&dirs.root)?;
        std::fs::write(dirs.launcher_json(), serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    pub fn version_url(&self) -> String {
        std::env::var("MEGAGRID_VERSION_URL")
            .ok()
            .or_else(|| self.version_url.clone())
            .unwrap_or_else(|| crate::config::DEFAULT_VERSION_URL.to_string())
    }

    /// Користувацькі JVM-аргументи, розбиті за пробілами.
    pub fn user_jvm_args(&self) -> Vec<String> {
        self.extra_jvm_args.split_whitespace().map(str::to_string).collect()
    }
}

/// Загальна кількість RAM у МБ.
pub fn total_ram_mb() -> u32 {
    match sysinfo::System::new() {
        Ok(mut s) => {
            s.refresh_memory();
            (s.total_memory() / 1024 / 1024) as u32
        }
        Err(_) => 8192,
    }
}

/// Межі повзунка пам'яті: від min_memory_mb до 75 % RAM.
pub fn memory_bounds(ram_mb: u32, jvm: &Jvm) -> (u32, u32) {
    let max = (ram_mb as f64 * 0.75) as u32;
    let min = jvm.min_memory_mb.unwrap_or(2048).min(max.max(1024));
    (min, max.max(min))
}

/// Пам'ять за замовчуванням: рекомендована, але не більше половини RAM.
pub fn default_memory(ram_mb: u32, jvm: &Jvm, profile: Option<&Profile>) -> u32 {
    let (min, max) = memory_bounds(ram_mb, jvm);
    let rec = profile
        .and_then(|p| p.recommended_memory_mb)
        .or(jvm.recommended_memory_mb)
        .unwrap_or(min);
    rec.min(ram_mb / 2).clamp(min, max)
}

pub fn effective_memory(s: &Settings, ram_mb: u32, jvm: &Jvm, profile: Option<&Profile>) -> u32 {
    let (min, max) = memory_bounds(ram_mb, jvm);
    s.memory_mb.map(|m| m.clamp(min, max)).unwrap_or_else(|| default_memory(ram_mb, jvm, profile))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jvm() -> Jvm {
        Jvm { args: vec![], min_memory_mb: Some(4096), recommended_memory_mb: Some(8192) }
    }

    #[test]
    fn bounds_and_default() {
        assert_eq!(memory_bounds(16384, &jvm()), (4096, 12288));
        // половина RAM: 8192 при 16 ГБ
        assert_eq!(default_memory(16384, &jvm(), None), 8192);
        // 12 ГБ RAM → половина = 6144
        assert_eq!(default_memory(12288, &jvm(), None), 6144);
        // мало RAM: не нижче min
        assert_eq!(default_memory(6144, &jvm(), None), 4096.min(4608));
    }

    #[test]
    fn user_choice_is_clamped() {
        let mut s = Settings::default();
        s.memory_mb = Some(64000);
        assert_eq!(effective_memory(&s, 16384, &jvm(), None), 12288);
        s.memory_mb = Some(512);
        assert_eq!(effective_memory(&s, 16384, &jvm(), None), 4096);
    }
}
