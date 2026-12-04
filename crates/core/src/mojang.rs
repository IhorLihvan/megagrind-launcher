//! Моделі version JSON, правила (`rules`), мердж NeoForge з ванільною версією,
//! завантаження клієнта, бібліотек, natives і assets.

use crate::ctx::Ctx;
use crate::download::{self, Job};
use crate::hashing::Algo;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const VERSION_MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
pub const RESOURCES_URL: &str = "https://resources.download.minecraft.net";

// ---------------------------------------------------------------- моделі

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VersionJson {
    pub id: String,
    #[serde(rename = "inheritsFrom", default, skip_serializing_if = "Option::is_none")]
    pub inherits_from: Option<String>,
    #[serde(rename = "mainClass", default)]
    pub main_class: Option<String>,
    #[serde(default)]
    pub arguments: Arguments,
    #[serde(rename = "minecraftArguments", default)]
    pub minecraft_arguments: Option<String>,
    #[serde(default)]
    pub libraries: Vec<Library>,
    #[serde(rename = "assetIndex", default)]
    pub asset_index: Option<AssetIndexRef>,
    #[serde(default)]
    pub assets: Option<String>,
    #[serde(default)]
    pub downloads: Option<VersionDownloads>,
    #[serde(rename = "javaVersion", default)]
    pub java_version: Option<JavaVersion>,
    #[serde(default)]
    pub logging: Option<Logging>,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Arguments {
    #[serde(default)]
    pub game: Vec<Arg>,
    #[serde(default)]
    pub jvm: Vec<Arg>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Arg {
    Plain(String),
    Ruled { rules: Vec<Rule>, value: StrOrVec },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StrOrVec {
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    pub action: String,
    #[serde(default)]
    pub os: Option<OsRule>,
    #[serde(default)]
    pub features: Option<HashMap<String, bool>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsRule {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arch: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Library {
    pub name: String,
    #[serde(default)]
    pub downloads: Option<LibDownloads>,
    #[serde(default)]
    pub rules: Option<Vec<Rule>>,
    #[serde(default)]
    pub natives: Option<HashMap<String, String>>,
    /// Старий maven-стиль без `downloads`.
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibDownloads {
    #[serde(default)]
    pub artifact: Option<Artifact>,
    #[serde(default)]
    pub classifiers: Option<HashMap<String, Artifact>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artifact {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha1: Option<String>,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetIndexRef {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionDownloads {
    pub client: Option<Artifact>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JavaVersion {
    pub component: String,
    #[serde(rename = "majorVersion")]
    pub major_version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Logging {
    pub client: Option<LoggingClient>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoggingClient {
    pub argument: String,
    pub file: LoggingFile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoggingFile {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

#[derive(Debug, Deserialize)]
struct AssetIndex {
    objects: HashMap<String, AssetObject>,
}

#[derive(Debug, Deserialize)]
struct AssetObject {
    hash: String,
    size: u64,
}

// ---------------------------------------------------------------- rules

#[derive(Debug, Clone)]
pub struct Env {
    pub os: &'static str,
    pub arch: &'static str,
    pub features: HashSet<String>,
}

impl Env {
    pub fn current(features: impl IntoIterator<Item = &'static str>) -> Self {
        Self {
            os: if cfg!(windows) { "windows" } else if cfg!(target_os = "macos") { "osx" } else { "linux" },
            arch: if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" },
            features: features.into_iter().map(String::from).collect(),
        }
    }
}

fn rule_matches(r: &Rule, env: &Env) -> bool {
    if let Some(os) = &r.os {
        if let Some(n) = &os.name {
            if n != env.os {
                return false;
            }
        }
        if let Some(a) = &os.arch {
            // "x86" — це 32-бітна архітектура, на x64 не збігається.
            if a != env.arch {
                return false;
            }
        }
    }
    if let Some(f) = &r.features {
        for (k, v) in f {
            if env.features.contains(k) != *v {
                return false;
            }
        }
    }
    true
}

/// Без правил — дозволено. Інакше за замовчуванням заборонено; останнє правило, що підійшло, вирішує.
pub fn rules_allow(rules: &[Rule], env: &Env) -> bool {
    if rules.is_empty() {
        return true;
    }
    let mut allowed = false;
    for r in rules {
        if rule_matches(r, env) {
            allowed = r.action == "allow";
        }
    }
    allowed
}

/// Розгортає аргументи з урахуванням правил.
pub fn expand_args(args: &[Arg], env: &Env) -> Vec<String> {
    let mut out = Vec::new();
    for a in args {
        match a {
            Arg::Plain(s) => out.push(s.clone()),
            Arg::Ruled { rules, value } => {
                if rules_allow(rules, env) {
                    match value {
                        StrOrVec::One(s) => out.push(s.clone()),
                        StrOrVec::Many(v) => out.extend(v.iter().cloned()),
                    }
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------- бібліотеки

#[derive(Debug, Clone)]
pub struct LibFile {
    pub url: String,
    /// Відносно `libraries/`.
    pub path: String,
    pub sha1: Option<String>,
    pub size: u64,
    pub on_classpath: bool,
    pub extract_natives: bool,
}

/// `group:artifact:version[:classifier][@ext]` → шлях у maven-репозиторії.
pub fn maven_path(name: &str) -> Option<String> {
    let (coords, ext) = match name.split_once('@') {
        Some((c, e)) => (c, e),
        None => (name, "jar"),
    };
    let p: Vec<&str> = coords.split(':').collect();
    if p.len() < 3 {
        return None;
    }
    let (g, a, v) = (p[0].replace('.', "/"), p[1], p[2]);
    let file = match p.get(3) {
        Some(c) => format!("{a}-{v}-{c}.{ext}"),
        None => format!("{a}-{v}.{ext}"),
    };
    Some(format!("{g}/{a}/{v}/{file}"))
}

/// Ключ для дедуплікації: group:artifact[:classifier].
fn lib_key(name: &str) -> String {
    let base = name.split('@').next().unwrap_or(name);
    let p: Vec<&str> = base.split(':').collect();
    match p.len() {
        0..=2 => base.to_string(),
        3 => format!("{}:{}", p[0], p[1]),
        _ => format!("{}:{}:{}", p[0], p[1], p[3]),
    }
}

pub fn resolve_libs(v: &VersionJson, env: &Env) -> Vec<LibFile> {
    let mut out = Vec::new();
    for lib in &v.libraries {
        if let Some(r) = &lib.rules {
            if !rules_allow(r, env) {
                continue;
            }
        }
        let classifier_natives = lib.name.split(':').nth(3).is_some_and(|c| c.starts_with("natives-"));
        let mut had_artifact = false;
        if let Some(art) = lib.downloads.as_ref().and_then(|d| d.artifact.as_ref()) {
            if let Some(path) = art.path.clone().or_else(|| maven_path(&lib.name)) {
                out.push(LibFile {
                    url: art.url.clone(),
                    path,
                    sha1: art.sha1.clone(),
                    size: art.size,
                    on_classpath: true,
                    extract_natives: classifier_natives,
                });
                had_artifact = true;
            }
        } else if let (None, Some(base)) = (&lib.downloads, &lib.url) {
            if let Some(path) = maven_path(&lib.name) {
                out.push(LibFile {
                    url: format!("{}/{}", base.trim_end_matches('/'), path),
                    path,
                    sha1: None,
                    size: 0,
                    on_classpath: true,
                    extract_natives: false,
                });
                had_artifact = true;
            }
        }
        let _ = had_artifact;
        // Старий стиль: natives-класифікатор.
        if let (Some(nat), Some(cls)) = (
            &lib.natives,
            lib.downloads.as_ref().and_then(|d| d.classifiers.as_ref()),
        ) {
            if let Some(key) = nat.get(env.os) {
                let key = key.replace("${arch}", "64");
                if let Some(a) = cls.get(&key) {
                    if let Some(path) = a.path.clone().or_else(|| maven_path(&format!("{}:{}", lib.name, key))) {
                        out.push(LibFile {
                            url: a.url.clone(),
                            path,
                            sha1: a.sha1.clone(),
                            size: a.size,
                            on_classpath: false,
                            extract_natives: true,
                        });
                    }
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------- мердж

/// Зливає дочірню версію (NeoForge) з батьківською (ваніль).
/// Бібліотеки дитини йдуть першими, дублікати (group:artifact[:classifier]) прибираються,
/// mainClass береться з дитини, аргументи конкатенуються (батько, потім дитина).
pub fn merge_versions(parent: &VersionJson, child: &VersionJson) -> VersionJson {
    let mut libs: Vec<Library> = Vec::new();
    let mut seen = HashSet::new();
    for l in child.libraries.iter().chain(parent.libraries.iter()) {
        if seen.insert(lib_key(&l.name)) {
            libs.push(l.clone());
        }
    }
    let mut jvm = parent.arguments.jvm.clone();
    jvm.extend(child.arguments.jvm.iter().cloned());
    let mut game = parent.arguments.game.clone();
    game.extend(child.arguments.game.iter().cloned());
    VersionJson {
        id: child.id.clone(),
        inherits_from: child.inherits_from.clone(),
        main_class: child.main_class.clone().or_else(|| parent.main_class.clone()),
        arguments: Arguments { game, jvm },
        minecraft_arguments: child.minecraft_arguments.clone().or_else(|| parent.minecraft_arguments.clone()),
        libraries: libs,
        asset_index: child.asset_index.clone().or_else(|| parent.asset_index.clone()),
        assets: child.assets.clone().or_else(|| parent.assets.clone()),
        downloads: child.downloads.clone().or_else(|| parent.downloads.clone()),
        java_version: child.java_version.clone().or_else(|| parent.java_version.clone()),
        logging: child.logging.clone().or_else(|| parent.logging.clone()),
        kind: child.kind.clone().or_else(|| parent.kind.clone()),
    }
}

// ---------------------------------------------------------------- встановлення

pub fn version_json_path(ctx: &Ctx, id: &str) -> PathBuf {
    ctx.dirs.versions().join(id).join(format!("{id}.json"))
}

pub fn client_jar_path(ctx: &Ctx, id: &str) -> PathBuf {
    ctx.dirs.versions().join(id).join(format!("{id}.jar"))
}

pub fn natives_dir(ctx: &Ctx, vanilla_id: &str) -> PathBuf {
    ctx.dirs.versions().join(vanilla_id).join("natives")
}

pub fn load_local(ctx: &Ctx, id: &str) -> Result<VersionJson> {
    let p = version_json_path(ctx, id);
    let b = std::fs::read(&p).with_context(|| format!("немає {}", p.display()))?;
    Ok(serde_json::from_slice(&b).with_context(|| format!("пошкоджений {}", p.display()))?)
}

/// Version JSON ванільної версії: локальний, якщо є (JSON версії незмінний), інакше з Mojang.
pub async fn ensure_version_json(ctx: &Ctx, id: &str) -> Result<VersionJson> {
    if let Ok(v) = load_local(ctx, id) {
        return Ok(v);
    }
    ctx.rep.stage("Версія Minecraft");
    let manifest: serde_json::Value = serde_json::from_slice(&download::get_bytes(ctx, VERSION_MANIFEST_URL).await?)?;
    let entry = manifest["versions"]
        .as_array()
        .and_then(|a| a.iter().find(|v| v["id"] == id))
        .ok_or_else(|| anyhow!("версії {id} немає в version_manifest"))?;
    let url = entry["url"].as_str().ok_or_else(|| anyhow!("немає url"))?;
    let sha1 = entry["sha1"].as_str().unwrap_or_default();
    let data = download::get_bytes(ctx, url).await?;
    if !sha1.is_empty() && !crate::hashing::hash_bytes(&data, Algo::Sha1).eq_ignore_ascii_case(sha1) {
        bail!("sha1 version JSON {id} не збігся");
    }
    let p = version_json_path(ctx, id);
    std::fs::create_dir_all(p.parent().unwrap())?;
    std::fs::write(&p, &data)?;
    Ok(serde_json::from_slice(&data)?)
}

fn lib_jobs(ctx: &Ctx, libs: &[LibFile]) -> Result<Vec<Job>> {
    let mut seen = HashSet::new();
    let mut jobs = Vec::new();
    for l in libs {
        if !seen.insert(l.path.clone()) {
            continue;
        }
        let dest = ctx.dirs.libraries().join(&l.path);
        if l.url.is_empty() {
            // Файл генерує інсталер лоадера.
            if !dest.exists() {
                bail!("бібліотеки {} немає і її нема де взяти", l.path);
            }
            continue;
        }
        jobs.push(Job {
            urls: vec![l.url.clone()],
            dest,
            algo: Algo::Sha1,
            hash: l.sha1.clone(),
            size: l.size,
        });
    }
    Ok(jobs)
}

/// Бібліотеки версії (з перевіркою sha1) + розпакування natives.
pub async fn ensure_libraries(ctx: &Ctx, v: &VersionJson, vanilla_id: &str) -> Result<Vec<LibFile>> {
    let env = Env::current([]);
    let libs = resolve_libs(v, &env);
    let jobs = lib_jobs(ctx, &libs)?;
    download::ensure_all(ctx, "Бібліотеки", jobs, ctx.settings.parallel_downloads).await?;
    let natives: Vec<PathBuf> = libs
        .iter()
        .filter(|l| l.extract_natives)
        .map(|l| ctx.dirs.libraries().join(&l.path))
        .collect();
    let dir = natives_dir(ctx, vanilla_id);
    tokio::task::spawn_blocking(move || extract_natives(&natives, &dir)).await??;
    Ok(libs)
}

fn extract_natives(jars: &[PathBuf], dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    for jar in jars {
        let mut z = zip::ZipArchive::new(std::fs::File::open(jar)?)?;
        for i in 0..z.len() {
            let mut e = z.by_index(i)?;
            let ename = match e.name() { Ok(n) => n.to_string(), Err(_) => continue };
            if e.is_dir() || ename.starts_with("META-INF") {
                continue;
            }
            let Some(name) = Path::new(&ename).file_name().map(|n| n.to_owned()) else { continue };
            let out = dir.join(name);
            if out.metadata().map(|m| m.len() == e.size()).unwrap_or(false) {
                continue;
            }
            let mut f = std::fs::File::create(&out)?;
            std::io::copy(&mut e, &mut f)?;
        }
    }
    Ok(())
}

/// client.jar, asset index та всі assets, конфіг логування.
pub async fn ensure_game_files(ctx: &Ctx, v: &VersionJson) -> Result<()> {
    let par = ctx.settings.parallel_downloads;
    // client.jar
    let client = v
        .downloads
        .as_ref()
        .and_then(|d| d.client.clone())
        .ok_or_else(|| anyhow!("у version JSON немає downloads.client"))?;
    download::ensure_all(
        ctx,
        "Minecraft",
        vec![Job {
            urls: vec![client.url],
            dest: client_jar_path(ctx, &v.id),
            algo: Algo::Sha1,
            hash: client.sha1,
            size: client.size,
        }],
        par,
    )
    .await?;

    // логування
    if let Some(lc) = v.logging.as_ref().and_then(|l| l.client.as_ref()) {
        download::ensure_all(
            ctx,
            "Логування",
            vec![Job {
                urls: vec![lc.file.url.clone()],
                dest: ctx.dirs.assets().join("log_configs").join(&lc.file.id),
                algo: Algo::Sha1,
                hash: Some(lc.file.sha1.clone()),
                size: lc.file.size,
            }],
            par,
        )
        .await?;
    }

    // assets
    let ai = v.asset_index.clone().ok_or_else(|| anyhow!("немає assetIndex"))?;
    let index_path = ctx.dirs.assets().join("indexes").join(format!("{}.json", ai.id));
    download::ensure_all(
        ctx,
        "Індекс assets",
        vec![Job {
            urls: vec![ai.url.clone()],
            dest: index_path.clone(),
            algo: Algo::Sha1,
            hash: Some(ai.sha1.clone()),
            size: ai.size,
        }],
        par,
    )
    .await?;
    let idx: AssetIndex = serde_json::from_slice(&std::fs::read(&index_path)?)?;
    let mut seen = HashSet::new();
    let mut jobs = Vec::new();
    for o in idx.objects.values() {
        if !seen.insert(o.hash.clone()) {
            continue;
        }
        let pre = &o.hash[..2];
        jobs.push(Job {
            urls: vec![format!("{RESOURCES_URL}/{pre}/{}", o.hash)],
            dest: ctx.dirs.assets().join("objects").join(pre).join(&o.hash),
            algo: Algo::Sha1,
            hash: Some(o.hash.clone()),
            size: o.size,
        });
    }
    download::ensure_all(ctx, "Assets", jobs, par.max(64)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Env {
        Env { os: "windows", arch: "x86_64", features: HashSet::new() }
    }

    fn rules(j: &str) -> Vec<Rule> {
        serde_json::from_str(j).unwrap()
    }

    #[test]
    fn rules_semantics() {
        let e = env();
        assert!(rules_allow(&[], &e));
        assert!(rules_allow(&rules(r#"[{"action":"allow"}]"#), &e));
        assert!(!rules_allow(&rules(r#"[{"action":"allow","os":{"name":"linux"}}]"#), &e));
        assert!(rules_allow(&rules(r#"[{"action":"allow"},{"action":"disallow","os":{"name":"linux"}}]"#), &e));
        assert!(!rules_allow(&rules(r#"[{"action":"allow"},{"action":"disallow","os":{"name":"windows"}}]"#), &e));
        // 32-бітна архітектура не збігається з x64
        assert!(!rules_allow(&rules(r#"[{"action":"allow","os":{"name":"windows","arch":"x86"}}]"#), &e));
        // features: не ввімкнено → правило не застосовується
        assert!(!rules_allow(&rules(r#"[{"action":"allow","features":{"is_demo_user":true}}]"#), &e));
        let mut e2 = env();
        e2.features.insert("has_custom_resolution".into());
        assert!(rules_allow(&rules(r#"[{"action":"allow","features":{"has_custom_resolution":true}}]"#), &e2));
    }

    #[test]
    fn args_expand() {
        let a: Vec<Arg> = serde_json::from_str(
            r#"["--a",{"rules":[{"action":"allow","os":{"name":"linux"}}],"value":"--lin"},
                {"rules":[{"action":"allow","os":{"name":"windows"}}],"value":["--w1","--w2"]}]"#,
        )
        .unwrap();
        assert_eq!(expand_args(&a, &env()), vec!["--a", "--w1", "--w2"]);
    }

    #[test]
    fn maven_paths() {
        assert_eq!(maven_path("net.neoforged:neoforge:21.1.1").unwrap(), "net/neoforged/neoforge/21.1.1/neoforge-21.1.1.jar");
        assert_eq!(
            maven_path("org.lwjgl:lwjgl:3.3.3:natives-windows").unwrap(),
            "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-windows.jar"
        );
        assert_eq!(maven_path("a.b:c:1@zip").unwrap(), "a/b/c/1/c-1.zip");
    }

    fn lib(name: &str) -> Library {
        Library { name: name.into(), downloads: None, rules: None, natives: None, url: None }
    }

    #[test]
    fn merge_rules() {
        let parent = VersionJson {
            id: "1.21.1".into(),
            main_class: Some("net.minecraft.client.main.Main".into()),
            libraries: vec![lib("a:b:1"), lib("c:d:1"), lib("o:l:1:natives-windows"), lib("o:l:1:natives-linux")],
            arguments: Arguments { game: vec![Arg::Plain("--p".into())], jvm: vec![Arg::Plain("-Pj".into())] },
            ..Default::default()
        };
        let child = VersionJson {
            id: "neoforge-21.1.1".into(),
            inherits_from: Some("1.21.1".into()),
            main_class: Some("cpw.mods.bootstraplauncher.BootstrapLauncher".into()),
            libraries: vec![lib("a:b:2"), lib("n:f:9")],
            arguments: Arguments { game: vec![Arg::Plain("--c".into())], jvm: vec![Arg::Plain("-Cj".into())] },
            ..Default::default()
        };
        let m = merge_versions(&parent, &child);
        let names: Vec<_> = m.libraries.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, vec!["a:b:2", "n:f:9", "c:d:1", "o:l:1:natives-windows", "o:l:1:natives-linux"]);
        assert_eq!(m.main_class.as_deref(), Some("cpw.mods.bootstraplauncher.BootstrapLauncher"));
        assert_eq!(m.id, "neoforge-21.1.1");
        let g = expand_args(&m.arguments.game, &env());
        assert_eq!(g, vec!["--p", "--c"]);
        let j = expand_args(&m.arguments.jvm, &env());
        assert_eq!(j, vec!["-Pj", "-Cj"]);
    }
}
