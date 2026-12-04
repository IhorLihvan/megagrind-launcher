use crate::config::{user_agent, Dirs};
use crate::events::Reporter;
use crate::hashing::HashCache;
use crate::settings::Settings;
use anyhow::Result;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Користувач скасував операцію.
#[derive(Debug, thiserror::Error)]
#[error("скасовано")]
pub struct Cancelled;

pub fn is_cancelled(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Cancelled>().is_some()
}

#[derive(Clone)]
pub struct Ctx {
    pub dirs: Dirs,
    pub http: reqwest::Client,
    pub rep: Reporter,
    pub cancel: CancellationToken,
    pub cache: Arc<HashCache>,
    pub settings: Settings,
}

pub fn build_http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(user_agent())
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .build()?)
}

impl Ctx {
    pub fn new(dirs: Dirs, rep: Reporter, cancel: CancellationToken) -> Result<Self> {
        std::fs::create_dir_all(&dirs.root)?;
        let settings = Settings::load(&dirs);
        let cache = HashCache::load(dirs.cache_json());
        Ok(Self { http: build_http()?, dirs, rep, cancel, cache, settings })
    }

    pub fn check_cancel(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            Err(Cancelled.into())
        } else {
            Ok(())
        }
    }
}
