//! Синхронізація файлів збірки. Ідеї з KortelisyMine (кеш хешів, optional не
//! перезаписується) + паралельне завантаження і видалення лише власних файлів.

use crate::config::Dirs;
use crate::ctx::Ctx;
use crate::download::{self, Job};
use crate::hashing::Algo;
use crate::manifest::{FileEntry, Manifest};
use crate::manual::{self, Pending};
use crate::pack::{self, Pack};
use crate::paths::validate_manifest_path;
use anyhow::{bail, Result};
use futures::{stream, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Installed {
    pub optional: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    pub manifest_sha512: Option<String>,
    pub pack_version: Option<String>,
    /// Незавершена синхронізація: наступний запуск перевіряє все наново.
    pub dirty: bool,
    /// Принаймні одна синхронізація завершилась успішно.
    pub complete: bool,
    /// Файли, які поставив сам лаунчер (ключ — відносний шлях з `/`).
    pub installed: BTreeMap<String, Installed>,
}

impl State {
    pub fn load(dirs: &Dirs) -> Self {
        std::fs::read(dirs.state_json()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save(&self, dirs: &Dirs) -> Result<()> {
        std::fs::create_dir_all(&dirs.root)?;
        let tmp = dirs.root.join("state.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, dirs.state_json())?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalState {
    Missing,
    Match,
    Differs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Download,
    Skip,
}

/// Таблиця рішень із ТЗ.
pub fn decide(local: LocalState, optional: bool, always_overwrite: bool) -> Action {
    match local {
        LocalState::Missing => Action::Download,
        LocalState::Match => Action::Skip,
        LocalState::Differs => {
            if optional && !always_overwrite {
                Action::Skip
            } else {
                Action::Download
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SyncOpts {
    pub profile: Option<String>,
    /// Повний перерахунок хешів без кешу.
    pub force_rehash: bool,
    /// Перезаписати optional-файли (скинути конфіги збірки).
    pub reset_optional: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SyncReport {
    pub downloaded: usize,
    pub deleted: usize,
}

pub struct Wanted {
    pub entry: FileEntry,
    pub key: String,
    pub rel: PathBuf,
}

pub fn norm_key(rel: &std::path::Path) -> String {
    rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect::<Vec<_>>().join("/")
}

/// Файли вибраного профілю з валідованими шляхами. Один некоректний шлях — помилка всієї синхронізації.
pub fn wanted(m: &Manifest, profile: Option<&str>) -> Result<Vec<Wanted>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for f in &m.files {
        let in_profile = match (&f.profiles, profile) {
            (None, _) => true,
            (Some(_), Some(p)) => f.in_profile(p),
            (Some(_), None) => false,
        };
        if !in_profile {
            continue;
        }
        let rel = validate_manifest_path(&f.path)?;
        let key = norm_key(&rel);
        if !seen.insert(key.clone()) {
            bail!("шлях повторюється в маніфесті: {}", f.path);
        }
        out.push(Wanted { entry: f.clone(), key, rel });
    }
    Ok(out)
}

pub async fn run(ctx: &Ctx, pack: &Pack, opts: &SyncOpts) -> Result<SyncReport> {
    let mut state = State::load(&ctx.dirs);
    let instance = ctx.dirs.instance();
    std::fs::create_dir_all(&instance)?;
    ctx.rep.stage("Моди");

    let want = wanted(&pack.manifest, opts.profile.as_deref())?;
    let overwrite: HashSet<String> = pack
        .manifest
        .always_overwrite
        .iter()
        .filter_map(|p| validate_manifest_path(p).ok())
        .map(|p| norm_key(&p))
        .collect();

    state.dirty = true;
    state.save(&ctx.dirs)?;
    ctx.cache.set_force(opts.force_rehash);

    // 1. Локальний стан кожного файлу (хеш із кешу, якщо збіглися size+mtime).
    let locals: Vec<(usize, LocalState)> = stream::iter(want.iter().enumerate())
        .map(|(i, w)| {
            let path = instance.join(&w.rel);
            async move {
                let st = if tokio::fs::metadata(&path).await.is_err() {
                    LocalState::Missing
                } else if ctx.cache.matches(&path, Algo::Sha512, &w.entry.sha512, Some(w.entry.size)).await {
                    LocalState::Match
                } else {
                    LocalState::Differs
                };
                (i, st)
            }
        })
        .buffer_unordered(32)
        .collect()
        .await;
    ctx.check_cancel()?;
    ctx.cache.set_force(false);

    // 2. Рішення.
    let mut jobs = Vec::new();
    let mut manual_list = Vec::new();
    let mut report = SyncReport::default();
    for (i, local) in locals {
        let w = &want[i];
        let ow = overwrite.contains(&w.key) || (opts.reset_optional && w.entry.optional);
        if decide(local, w.entry.optional, ow) == Action::Skip {
            continue;
        }
        let dest = instance.join(&w.rel);
        let _ = std::fs::remove_file(format!("{}.part", dest.display()));
        let urls = pack::file_urls(&w.entry, &pack.base_url);
        if urls.is_empty() {
            manual_list.push(Pending { entry: w.entry.clone(), dest });
        } else {
            jobs.push(Job { urls, dest, algo: Algo::Sha512, hash: Some(w.entry.sha512.clone()), size: w.entry.size });
        }
    }
    report.downloaded = jobs.len() + manual_list.len();

    // 3. Завантаження.
    download::download_all(ctx, "Моди", jobs, ctx.settings.parallel_downloads).await?;
    manual::resolve(ctx, manual_list).await?;

    // 4. Видалення лише того, що поставив сам лаунчер.
    let keep: HashSet<&str> = want.iter().map(|w| w.key.as_str()).collect();
    let stale: Vec<(String, Installed)> = state
        .installed
        .iter()
        .filter(|(k, v)| !keep.contains(k.as_str()) && !v.optional)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (k, _) in &stale {
        if let Ok(rel) = validate_manifest_path(k) {
            match std::fs::remove_file(instance.join(rel)) {
                Ok(()) => {
                    report.deleted += 1;
                    ctx.rep.log(format!("видалено {k}"));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => ctx.rep.warn(format!("не вдалося видалити {k}: {e}")),
            }
        }
    }

    // 5. Фіксація стану лише після успіху.
    state.installed = want
        .iter()
        .map(|w| (w.key.clone(), Installed { optional: w.entry.optional }))
        .collect();
    state.manifest_sha512 = Some(pack.version.manifest_sha512.clone());
    state.pack_version = Some(pack.version.pack_version.clone());
    state.dirty = false;
    state.complete = true;
    pack::commit_manifest(ctx)?;
    state.save(&ctx.dirs)?;
    let _ = ctx.cache.save();
    Ok(report)
}

// ---------------------------------------------------------------- власні моди

/// Файли в `mods/`, яких немає в маніфесті і яких не ставив лаунчер.
pub fn custom_mods(dirs: &Dirs) -> Vec<String> {
    let state = State::load(dirs);
    let known: HashSet<String> = std::fs::read(dirs.manifest_json())
        .ok()
        .and_then(|b| serde_json::from_slice::<Manifest>(&b).ok())
        .map(|m| {
            m.files
                .iter()
                .filter_map(|f| validate_manifest_path(&f.path).ok())
                .map(|p| norm_key(&p))
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dirs.instance().join("mods")) {
        for e in rd.flatten() {
            if !e.path().is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let key = format!("mods/{name}");
            if !known.contains(&key) && !state.installed.contains_key(&key) && !name.ends_with(".part") {
                out.push(name);
            }
        }
    }
    out.sort();
    out
}

/// Переносить власний мод у `mods/.disabled/`.
pub fn disable_mod(dirs: &Dirs, name: &str) -> Result<()> {
    if name.contains(['/', '\\']) || name.starts_with('.') || name.is_empty() {
        bail!("некоректне ім'я файлу");
    }
    let mods = dirs.instance().join("mods");
    let dis = mods.join(".disabled");
    std::fs::create_dir_all(&dis)?;
    std::fs::rename(mods.join(name), dis.join(name))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use LocalState::*;

    #[test]
    fn decision_table() {
        // (local, optional, always_overwrite) → дія
        assert_eq!(decide(Missing, false, false), Action::Download);
        assert_eq!(decide(Missing, true, false), Action::Download);
        assert_eq!(decide(Missing, false, true), Action::Download);
        assert_eq!(decide(Match, false, false), Action::Skip);
        assert_eq!(decide(Match, true, true), Action::Skip);
        assert_eq!(decide(Differs, false, false), Action::Download);
        assert_eq!(decide(Differs, true, false), Action::Skip);
        assert_eq!(decide(Differs, true, true), Action::Download);
        assert_eq!(decide(Differs, false, true), Action::Download);
    }

    fn manifest(files: &str) -> Manifest {
        serde_json::from_str(&format!(
            r#"{{"pack_version":"1","game":{{"minecraft":"1.21.1","loader":"neoforge","loader_version":"1","java_major":21}},"files":{files}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn wanted_filters_profiles() {
        let m = manifest(
            r#"[{"path":"mods/a.jar","sha512":"a"},{"path":"mods/v.jar","sha512":"b","profiles":["full"]}]"#,
        );
        assert_eq!(wanted(&m, Some("lite")).unwrap().len(), 1);
        assert_eq!(wanted(&m, Some("full")).unwrap().len(), 2);
        assert_eq!(wanted(&m, None).unwrap().len(), 1);
    }

    #[test]
    fn wanted_rejects_bad_paths_and_dups() {
        assert!(wanted(&manifest(r#"[{"path":"../evil.jar","sha512":"a"}]"#), None).is_err());
        assert!(wanted(&manifest(r#"[{"path":"C:/evil.jar","sha512":"a"}]"#), None).is_err());
        assert!(wanted(&manifest(r#"[{"path":"a","sha512":"a"},{"path":"./a","sha512":"b"}]"#), None).is_err());
    }
}
