//! Встановлення NeoForge через офіційний інсталер (headless) і мердж version JSON.

use crate::ctx::Ctx;
use crate::download::{self, Job};
use crate::events::LogSource;
use crate::events::Event;
use crate::hashing::Algo;
use crate::mojang::{self, Env, VersionJson};
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

pub fn version_id(loader_version: &str) -> String {
    format!("neoforge-{loader_version}")
}

fn installer_url(ver: &str) -> String {
    format!("https://maven.neoforged.net/releases/net/neoforged/neoforge/{ver}/neoforge-{ver}-installer.jar")
}

/// Усе вже встановлено: JSON є і всі його бібліотеки на місці з правильними хешами.
async fn is_installed(ctx: &Ctx, id: &str) -> bool {
    let Ok(v) = mojang::load_local(ctx, id) else { return false };
    let libs = mojang::resolve_libs(&v, &Env::current([]));
    for l in libs {
        let p = ctx.dirs.libraries().join(&l.path);
        let ok = match (&l.sha1, l.url.is_empty()) {
            (Some(h), false) => ctx.cache.matches(&p, Algo::Sha1, h, Some(l.size)).await,
            _ => p.exists(),
        };
        if !ok {
            return false;
        }
    }
    true
}

/// Повертає змерджену версію (ваніль + NeoForge).
pub async fn ensure(ctx: &Ctx, java_root: &Path, vanilla: &VersionJson, loader_version: &str) -> Result<VersionJson> {
    let id = version_id(loader_version);
    if !is_installed(ctx, &id).await {
        install(ctx, java_root, loader_version).await?;
    }
    let child = mojang::load_local(ctx, &id).context("інсталер не створив version JSON NeoForge")?;
    let merged = mojang::merge_versions(vanilla, &child);
    // Бібліотеки NeoForge, яких інсталер не поклав (або які пошкоджені).
    mojang::ensure_libraries(ctx, &merged, &vanilla.id).await?;
    Ok(merged)
}

async fn install(ctx: &Ctx, java_root: &Path, ver: &str) -> Result<()> {
    ctx.rep.stage("NeoForge");
    let jar = ctx.dirs.installers().join(format!("neoforge-{ver}-installer.jar"));
    let url = installer_url(ver);
    // sha1 з Maven
    let sha1 = String::from_utf8(download::get_bytes(ctx, &format!("{url}.sha1")).await?)?
        .trim()
        .to_string();
    download::ensure_all(
        ctx,
        "NeoForge (інсталер)",
        vec![Job { urls: vec![url], dest: jar.clone(), algo: Algo::Sha1, hash: Some(sha1), size: 0 }],
        1,
    )
    .await?;
    ctx.check_cancel()?;

    let profiles = ctx.dirs.root.join("launcher_profiles.json");
    if !profiles.exists() {
        std::fs::write(&profiles, br#"{"profiles":{}}"#)?;
    }

    ctx.rep.stage("NeoForge (встановлення)");
    for (i, flag) in ["--install-client", "--installClient"].iter().enumerate() {
        let (code, out) = run_installer(ctx, java_root, &jar, flag).await?;
        if code == Some(0) {
            return Ok(());
        }
        let low = out.to_lowercase();
        let flag_problem = low.contains("not a recognized option") || low.contains("unrecognized") || low.contains("unknown option");
        if i == 0 && flag_problem {
            ctx.rep.warn(format!("інсталер не прийняв {flag}, пробую інший прапорець"));
            continue;
        }
        bail!("інсталер NeoForge завершився з кодом {code:?}; деталі в логу");
    }
    bail!("інсталер NeoForge не вдався")
}

async fn run_installer(ctx: &Ctx, java_root: &Path, jar: &Path, flag: &str) -> Result<(Option<i32>, String)> {
    let mut cmd = Command::new(crate::java::java_exe(java_root, false));
    cmd.arg("-Djava.awt.headless=true")
        .arg("-jar")
        .arg(jar)
        .arg(flag)
        .arg(&ctx.dirs.root)
        .current_dir(&ctx.dirs.root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd.spawn().context("не вдалося запустити інсталер NeoForge")?;
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    for s in [Box::pin(lines(out, tx.clone())) as std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>, Box::pin(lines(err, tx.clone()))] {
        tokio::spawn(s);
    }
    drop(tx);
    let mut all = String::new();
    let cancel = ctx.cancel.clone();
    loop {
        tokio::select! {
            l = rx.recv() => match l {
                Some(l) => {
                    ctx.rep.send(Event::Log(LogSource::Launcher, format!("[installer] {l}")));
                    tracing::info!("[installer] {l}");
                    if all.len() < 200_000 { all.push_str(&l); all.push('\n'); }
                }
                None => break,
            },
            _ = cancel.cancelled() => {
                let _ = child.kill().await;
                return Err(crate::ctx::Cancelled.into());
            }
        }
    }
    let status = child.wait().await?;
    Ok((status.code(), all))
}

async fn lines<R: tokio::io::AsyncRead + Unpin>(r: R, tx: tokio::sync::mpsc::UnboundedSender<String>) {
    let mut l = BufReader::new(r).lines();
    while let Ok(Some(s)) = l.next_line().await {
        let _ = tx.send(s);
    }
}
