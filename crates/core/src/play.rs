//! Кнопка «Грати»: оновлення → Java → ваніль → NeoForge → моди → запуск.

use crate::auth::{AuthProvider, OfflineAuth};
use crate::ctx::{Cancelled, Ctx};
use crate::events::{Event, ProfileRequest, ReplySlot};
use crate::manifest::{Manifest, Profile};
use crate::settings::{effective_memory, total_ram_mb, Settings};
use crate::sync::{self, State, SyncOpts};
use crate::{java, launch, mojang, neoforge, pack};
use anyhow::{anyhow, bail, Result};

#[derive(Debug, Clone, Default)]
pub struct PlayOpts {
    /// Без інтернету: лише локальні файли.
    pub skip_update: bool,
    /// Усе, крім запуску гри (зміна профілю, перевірка файлів).
    pub sync_only: bool,
    /// Повний перерахунок хешів без кешу.
    pub force_rehash: bool,
    /// Перезаписати optional-файли збірки.
    pub reset_configs: bool,
}

async fn resolve_profile(ctx: &Ctx, m: &Manifest, skip_update: bool) -> Result<Option<String>> {
    if m.profiles.is_empty() {
        return Ok(None);
    }
    if let Some(id) = ctx.settings.profile.as_ref().filter(|id| m.profiles.iter().any(|p| &p.id == *id)) {
        return Ok(Some(id.clone()));
    }
    let default = m.profiles.iter().find(|p| p.default).or(m.profiles.first()).unwrap();
    let id = if skip_update {
        default.id.clone()
    } else {
        let (reply, rx) = ReplySlot::new();
        ctx.rep.send(Event::NeedProfile(ProfileRequest {
            choices: pack::profile_choices(m, total_ram_mb()),
            reply,
        }));
        tokio::select! {
            r = rx => r.ok().flatten().ok_or(Cancelled)?,
            _ = ctx.cancel.cancelled() => return Err(Cancelled.into()),
        }
    };
    let mut s = Settings::load(&ctx.dirs);
    s.profile = Some(id.clone());
    s.save(&ctx.dirs)?;
    Ok(Some(id))
}

pub async fn run(base: &Ctx, opts: PlayOpts) -> Result<()> {
    let mut ctx = base.clone();
    ctx.settings = Settings::load(&ctx.dirs);
    std::fs::create_dir_all(&ctx.dirs.root)?;
    let state = State::load(&ctx.dirs);

    // 1. Збірка
    ctx.rep.stage("Перевірка оновлень");
    let (manifest, pack_opt) = if opts.skip_update {
        if !state.complete {
            bail!("збірка ще не встановлена, потрібен інтернет");
        }
        (pack::load_cached(&ctx)?, None)
    } else {
        let p = pack::fetch(&ctx, &state).await?;
        (p.manifest.clone(), Some(p))
    };
    ctx.check_cancel()?;

    let profile_id = resolve_profile(&ctx, &manifest, opts.skip_update).await?;
    ctx.settings = Settings::load(&ctx.dirs);
    let profile: Option<&Profile> = profile_id.as_ref().and_then(|id| manifest.profiles.iter().find(|p| &p.id == id));
    ctx.rep.send(Event::PackInfo {
        local: state.pack_version.clone(),
        remote: manifest.pack_version.clone(),
        profile: profile.map(|p| p.name.clone()),
        changelog: manifest.changelog.clone(),
    });

    if manifest.game.loader != "neoforge" {
        bail!("підтримується лише neoforge, а в збірці {}", manifest.game.loader);
    }

    // 2. Ваніль (JSON) → Java → ваніль (файли)
    let vanilla = mojang::ensure_version_json(&ctx, &manifest.game.minecraft).await?;
    ctx.check_cancel()?;
    let (component, major) = vanilla
        .java_version
        .as_ref()
        .map(|j| (j.component.clone(), j.major_version))
        .unwrap_or_else(|| ("java-runtime-delta".to_string(), manifest.game.java_major));
    let java_root = java::ensure(&ctx, &component, major).await?;
    ctx.check_cancel()?;
    mojang::ensure_libraries(&ctx, &vanilla, &vanilla.id).await?;
    mojang::ensure_game_files(&ctx, &vanilla).await?;
    ctx.check_cancel()?;

    // 3. NeoForge
    let merged = neoforge::ensure(&ctx, &java_root, &vanilla, &manifest.game.loader_version).await?;
    ctx.check_cancel()?;

    // 4. Моди
    if let Some(p) = &pack_opt {
        let r = sync::run(
            &ctx,
            p,
            &SyncOpts { profile: profile_id.clone(), force_rehash: opts.force_rehash, reset_optional: opts.reset_configs },
        )
        .await?;
        ctx.rep.log(format!("синхронізація: завантажено {}, видалено {}", r.downloaded, r.deleted));
    }
    let _ = ctx.cache.save();
    if opts.sync_only {
        return Ok(());
    }

    // 5. Запуск
    ctx.rep.stage("Запуск гри");
    let auth = OfflineAuth::new(ctx.settings.nick.clone())?;
    let session = auth.session()?;
    let ram = total_ram_mb();
    let memory = effective_memory(&ctx.settings, ram, &manifest.jvm, profile);
    let xms = memory.min(manifest.jvm.min_memory_mb.unwrap_or(1024));
    let mut pack_jvm = manifest.jvm.args.clone();
    if let Some(p) = profile {
        pack_jvm.extend(p.jvm_args.iter().cloned());
    }
    let params = launch::LaunchParams {
        merged: &merged,
        vanilla_id: &vanilla.id,
        session: &session,
        memory_mb: memory,
        xms_mb: xms,
        pack_jvm,
        user_jvm: ctx.settings.user_jvm_args(),
        resolution: ctx.settings.resolution,
    };
    let (args, unknown) = launch::build_args(&ctx, &params)?;
    for u in unknown {
        ctx.rep.warn(format!("невідомий плейсхолдер ${{{u}}}"));
    }
    std::fs::create_dir_all(ctx.dirs.instance())?;
    let code = launch::run_game(&ctx, &java_root, args).await?;
    if code != Some(0) {
        return Err(anyhow!("гра завершилась із кодом {code:?}"));
    }
    Ok(())
}
