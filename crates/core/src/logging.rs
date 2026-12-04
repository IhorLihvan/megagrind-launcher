use crate::config::Dirs;
use tracing_appender::non_blocking::WorkerGuard;

/// Лог лаунчера в `logs/launcher.log`. Тримайте guard до кінця програми.
pub fn init(dirs: &Dirs) -> Option<WorkerGuard> {
    let logs = dirs.logs();
    std::fs::create_dir_all(&logs).ok()?;
    let path = logs.join("launcher.log");
    if std::fs::metadata(&path).map(|m| m.len() > 5_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&path, logs.join("launcher.old.log"));
    }
    let file = tracing_appender::rolling::never(&logs, "launcher.log");
    let (nb, guard) = tracing_appender::non_blocking(file);
    tracing_subscriber::fmt().with_writer(nb).with_ansi(false).try_init().ok()?;
    Some(guard)
}
