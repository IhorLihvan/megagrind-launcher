//! Тимчасовий CLI для перевірки core без UI:
//!   megagrid-cli play --nick Test [--skip-update] [--sync-only] [--profile id] [--force]
//!   megagrid-cli custom-mods

use anyhow::{bail, Result};
use megagrid_core::config::Dirs;
use megagrid_core::ctx::{is_cancelled, Ctx};
use megagrid_core::events::{Event, LogSource, Reporter};
use megagrid_core::play::{self, PlayOpts};
use megagrid_core::settings::Settings;
use tokio_util::sync::CancellationToken;

fn arg_val(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dirs = Dirs::discover()?;
    let _guard = megagrid_core::logging::init(&dirs);
    match args.first().map(String::as_str) {
        Some("play") => {
            let mut s = Settings::load(&dirs);
            if let Some(n) = arg_val(&args, "--nick") {
                s.nick = n;
            }
            if let Some(p) = arg_val(&args, "--profile") {
                s.profile = Some(p);
            }
            if let Some(m) = arg_val(&args, "--memory") {
                s.memory_mb = m.parse().ok();
            }
            s.save(&dirs)?;
            let (rep, mut rx) = Reporter::new();
            let cancel = CancellationToken::new();
            let ctx = Ctx::new(dirs, rep, cancel.clone())?;
            let c2 = cancel.clone();
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                c2.cancel();
            });
            let opts = PlayOpts {
                skip_update: args.iter().any(|a| a == "--skip-update"),
                sync_only: args.iter().any(|a| a == "--sync-only"),
                force_rehash: args.iter().any(|a| a == "--force"),
                reset_configs: args.iter().any(|a| a == "--reset-configs"),
            };
            let printer = tokio::spawn(async move {
                let mut last_pct = u64::MAX;
                while let Some(e) = rx.recv().await {
                    match e {
                        Event::Stage(s) => println!("== {s}"),
                        Event::Progress(p) if p.total > 0 => {
                            let pct = p.done * 100 / p.total;
                            if pct != last_pct && pct % 10 == 0 {
                                println!("   {}: {pct}% ({} MB/s)", p.stage, p.speed_bps / 1_000_000);
                            }
                            last_pct = pct;
                        }
                        Event::Log(LogSource::Launcher, l) => println!("{l}"),
                        Event::Log(LogSource::Game, l) => println!("[game] {l}"),
                        Event::NeedProfile(r) => {
                            let d = r.choices.iter().find(|c| c.default).or(r.choices.first()).map(|c| c.id.clone());
                            println!("профіль за замовчуванням: {d:?}");
                            r.reply.reply(d);
                        }
                        Event::ManualNeeded(f) => {
                            for m in f {
                                println!("ВРУЧНУ: {} {:?}", m.name, m.page_url);
                            }
                        }
                        Event::GameExited { code, crash_report } => println!("гра завершилась: {code:?} {crash_report:?}"),
                        _ => {}
                    }
                }
            });
            let r = play::run(&ctx, opts).await;
            drop(ctx);
            let _ = printer.await;
            match r {
                Ok(()) => Ok(()),
                Err(e) if is_cancelled(&e) => bail!("скасовано"),
                Err(e) => Err(e),
            }
        }
        Some("custom-mods") => {
            for m in megagrid_core::sync::custom_mods(&dirs) {
                println!("{m}");
            }
            Ok(())
        }
        _ => {
            println!("використання: megagrid-cli play --nick Test [--skip-update] [--sync-only] [--profile id] [--force]");
            Ok(())
        }
    }
}
