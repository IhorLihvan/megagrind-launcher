use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogSource {
    Launcher,
    Game,
}

#[derive(Debug, Clone)]
pub struct ProgressInfo {
    pub stage: String,
    pub done: u64,
    pub total: u64,
    pub speed_bps: u64,
    pub eta_secs: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct ProfileChoice {
    pub id: String,
    pub name: String,
    pub description: String,
    pub size_bytes: u64,
    pub default: bool,
    pub recommended_memory_mb: Option<u32>,
    /// RAM системи менша за двічі recommended_memory_mb.
    pub may_lag: bool,
}

/// Одноразова відповідь на запит до UI.
#[derive(Debug, Clone)]
pub struct ReplySlot(Arc<Mutex<Option<oneshot::Sender<Option<String>>>>>);

impl ReplySlot {
    pub fn new() -> (Self, oneshot::Receiver<Option<String>>) {
        let (tx, rx) = oneshot::channel();
        (Self(Arc::new(Mutex::new(Some(tx)))), rx)
    }
    pub fn reply(&self, v: Option<String>) {
        if let Some(tx) = self.0.lock().unwrap().take() {
            let _ = tx.send(v);
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProfileRequest {
    pub choices: Vec<ProfileChoice>,
    pub reply: ReplySlot,
}

#[derive(Debug, Clone)]
pub struct ManualFile {
    pub name: String,
    pub page_url: Option<String>,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub enum Event {
    Stage(String),
    Progress(ProgressInfo),
    Log(LogSource, String),
    PackInfo {
        local: Option<String>,
        remote: String,
        profile: Option<String>,
        changelog: Option<String>,
    },
    NeedProfile(ProfileRequest),
    /// Файли, які треба завантажити вручну (залишок).
    ManualNeeded(Vec<ManualFile>),
    ManualDone,
    LauncherTooOld { required: String },
    GameStarted,
    GameExited { code: Option<i32>, crash_report: Option<PathBuf> },
    Done(Result<(), String>),
}

#[derive(Clone)]
pub struct Reporter {
    tx: mpsc::UnboundedSender<Event>,
}

impl Reporter {
    pub fn new() -> (Self, mpsc::UnboundedReceiver<Event>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self { tx }, rx)
    }
    pub fn send(&self, e: Event) {
        let _ = self.tx.send(e);
    }
    pub fn stage(&self, s: &str) {
        tracing::info!("етап: {s}");
        self.send(Event::Stage(s.to_string()));
    }
    pub fn log(&self, s: impl Into<String>) {
        let s = s.into();
        tracing::info!("{s}");
        self.send(Event::Log(LogSource::Launcher, s));
    }
    pub fn warn(&self, s: impl Into<String>) {
        let s = s.into();
        tracing::warn!("{s}");
        self.send(Event::Log(LogSource::Launcher, format!("УВАГА: {s}")));
    }
}
