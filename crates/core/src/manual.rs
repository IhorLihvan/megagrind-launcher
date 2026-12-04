//! Ручне завантаження файлів CurseForge, для яких автор заборонив стороннє завантаження:
//! стежимо за папкою «Завантаження», знаходимо файл за sha512 і копіюємо в instance.

use crate::ctx::{Cancelled, Ctx};
use crate::events::{Event, ManualFile};
use crate::hashing::Algo;
use crate::manifest::{FileEntry, Source};
use anyhow::Result;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

pub struct Pending {
    pub entry: FileEntry,
    pub dest: PathBuf,
}

fn describe(p: &Pending) -> ManualFile {
    let page_url = match &p.entry.source {
        Some(Source::Curseforge { page_url, .. }) => Some(page_url.clone()),
        _ => None,
    };
    ManualFile {
        name: p.entry.name.clone().unwrap_or_else(|| {
            p.dest.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
        }),
        page_url,
        size: p.entry.size,
    }
}

pub fn downloads_dir() -> Option<PathBuf> {
    directories::UserDirs::new().and_then(|u| u.download_dir().map(|p| p.to_path_buf()))
}

/// Чекає, поки всі файли з'являться в папці завантажень (або поки користувача не скасує).
pub async fn resolve(ctx: &Ctx, mut remaining: Vec<Pending>) -> Result<()> {
    if remaining.is_empty() {
        return Ok(());
    }
    let dl = downloads_dir();
    let mut checked: HashSet<(PathBuf, SystemTime)> = HashSet::new();
    ctx.rep.stage("Ручне завантаження");
    ctx.rep.send(Event::ManualNeeded(remaining.iter().map(describe).collect()));
    loop {
        if let Some(dir) = &dl {
            if let Ok(rd) = std::fs::read_dir(dir) {
                for e in rd.flatten() {
                    let path = e.path();
                    let Ok(meta) = e.metadata() else { continue };
                    if !meta.is_file() {
                        continue;
                    }
                    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    if !checked.insert((path.clone(), mtime)) {
                        continue;
                    }
                    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                    if name.ends_with(".part") || name.ends_with(".crdownload") || name.ends_with(".tmp") {
                        checked.remove(&(path.clone(), mtime));
                        continue;
                    }
                    let cands: Vec<usize> = remaining
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| p.entry.size == 0 || p.entry.size == meta.len())
                        .map(|(i, _)| i)
                        .collect();
                    if cands.is_empty() {
                        continue;
                    }
                    let Ok(h) = ctx.cache.hash(&path, Algo::Sha512).await else {
                        // файл ще пишеться — перевіримо наступного разу
                        checked.remove(&(path.clone(), mtime));
                        continue;
                    };
                    if let Some(i) = cands.into_iter().find(|&i| remaining[i].entry.sha512.eq_ignore_ascii_case(&h)) {
                        let p = remaining.remove(i);
                        if let Some(par) = p.dest.parent() {
                            std::fs::create_dir_all(par)?;
                        }
                        let mut tmp = p.dest.clone().into_os_string();
                        tmp.push(".part");
                        std::fs::copy(&path, &tmp)?;
                        std::fs::rename(&tmp, &p.dest)?;
                        ctx.cache.record(&p.dest, Algo::Sha512, &h);
                        ctx.rep.log(format!("знайдено вручну завантажений файл: {}", p.dest.display()));
                        ctx.rep.send(Event::ManualNeeded(remaining.iter().map(describe).collect()));
                    }
                }
            }
        }
        if remaining.is_empty() {
            ctx.rep.send(Event::ManualDone);
            return Ok(());
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            _ = ctx.cancel.cancelled() => return Err(Cancelled.into()),
        }
    }
}
