use serde::{Deserialize, Serialize};

/// Вказівник на збірку (`version.json`), завжди качається першим.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionInfo {
    pub format: u32,
    pub pack_version: String,
    pub manifest_url: String,
    pub manifest_sha512: String,
    pub min_launcher_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub pack_version: String,
    pub game: Game,
    #[serde(default)]
    pub jvm: Jvm,
    #[serde(default)]
    pub profiles: Vec<Profile>,
    #[serde(default)]
    pub always_overwrite: Vec<String>,
    #[serde(default)]
    pub changelog: Option<String>,
    pub files: Vec<FileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Game {
    pub minecraft: String,
    pub loader: String,
    pub loader_version: String,
    pub java_major: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Jvm {
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub min_memory_mb: Option<u32>,
    #[serde(default)]
    pub recommended_memory_mb: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub recommended_memory_mb: Option<u32>,
    #[serde(default)]
    pub jvm_args: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileType {
    Mod,
    Config,
    Resourcepack,
    Shaderpack,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub sha512: String,
    #[serde(default)]
    pub urls: Vec<String>,
    #[serde(rename = "type")]
    pub kind: FileType,
    #[serde(default)]
    pub optional: bool,
    /// Файл з `"profiles"` потрапляє лише в ці профілі; без поля — у всі.
    #[serde(default)]
    pub profiles: Option<Vec<String>>,
    /// CurseForge-файл із забороненим сторонім завантаженням.
    #[serde(default)]
    pub manual: bool,
    #[serde(default)]
    pub source: Option<Source>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Modrinth { project_id: String, version_id: String },
    Curseforge { project_id: u64, file_id: u64, page_url: String },
    Github {},
}

impl FileEntry {
    pub fn in_profile(&self, profile: &str) -> bool {
        self.profiles.as_ref().map_or(true, |p| p.iter().any(|x| x == profile))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_spec_example() {
        let json = r#"{
          "format": 2, "pack_version": "2026.12.04-1",
          "game": {"minecraft":"1.21.1","loader":"neoforge","loader_version":"21.1.267","java_major":21},
          "jvm": {"args":["-XX:+UseZGC"],"min_memory_mb":4096,"recommended_memory_mb":8192},
          "always_overwrite": ["config/x.toml"],
          "files": [
            {"path":"mods/a.jar","size":1,"sha512":"ab","urls":[],"type":"mod","optional":false,
             "source":{"modrinth":{"project_id":"p","version_id":"v"}}},
            {"path":"mods/voxy.jar","size":2,"sha512":"cd","type":"mod","profiles":["full"],
             "manual":true,
             "source":{"curseforge":{"project_id":1,"file_id":2,"page_url":"https://x"}}}
          ]}"#;
        let m: Manifest = serde_json::from_str(json).unwrap();
        assert_eq!(m.files.len(), 2);
        assert!(m.files[0].in_profile("lite"));
        assert!(!m.files[1].in_profile("lite"));
        assert!(m.files[1].in_profile("full"));
        assert!(m.files[1].manual);
        assert!(matches!(m.files[0].source, Some(Source::Modrinth { .. })));
    }
}
