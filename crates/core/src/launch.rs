//! Збірка командного рядка з version JSON і запуск гри.

use crate::auth::Session;
use crate::ctx::Ctx;
use crate::events::{Event, LogSource};
use crate::mojang::{self, expand_args, resolve_libs, Env, VersionJson};
use anyhow::{anyhow, Context, Result};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::SystemTime;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::process::Command;

pub struct LaunchParams<'a> {
    pub merged: &'a VersionJson,
    /// Ванільна версія (звідси client.jar і natives).
    pub vanilla_id: &'a str,
    pub session: &'a Session,
    pub memory_mb: u32,
    pub xms_mb: u32,
    /// jvm.args збірки + профілю.
    pub pack_jvm: Vec<String>,
    pub user_jvm: Vec<String>,
    pub resolution: Option<(u32, u32)>,
}

/// Підставляє `${name}`; невідомі повертає окремо (для попередження в лог).
pub fn substitute(s: &str, vars: &HashMap<&str, String>, unknown: &mut Vec<String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        match after.find('}') {
            Some(j) => {
                let name = &after[..j];
                match vars.get(name) {
                    Some(v) => out.push_str(v),
                    None => unknown.push(name.to_string()),
                }
                rest = &after[j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Аргумент у форматі @argfile Java: лапки й екранування `\` та `"`.
pub fn quote_argfile(a: &str) -> String {
    if !a.is_empty() && !a.contains(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '#')) {
        return a.to_string();
    }
    let mut s = String::from("\"");
    for c in a.chars() {
        match c {
            '\\' => s.push_str("\\\\"),
            '"' => s.push_str("\\\""),
            '\n' => s.push_str("\\n"),
            '\r' => s.push_str("\\r"),
            c => s.push(c),
        }
    }
    s.push('"');
    s
}

/// Аргументи Java (без самого `java`): JVM з JSON, пам'ять, збірка, користувач, mainClass, game.
pub fn build_args(ctx: &Ctx, p: &LaunchParams) -> Result<(Vec<String>, Vec<String>)> {
    let mut features = Vec::new();
    if p.resolution.is_some() {
        features.push("has_custom_resolution");
    }
    let env = Env::current(features);
    let sep = if cfg!(windows) { ";" } else { ":" };
    let libs = resolve_libs(p.merged, &env);
    let lib_dir = ctx.dirs.libraries();

    let mut cp: Vec<String> = Vec::new();
    for l in libs.iter().filter(|l| l.on_classpath) {
        let s = lib_dir.join(&l.path).to_string_lossy().to_string();
        if !cp.contains(&s) {
            cp.push(s);
        }
    }
    // Для лоадерів (inheritsFrom) jar називається за id змердженої версії: саме це ім'я
    // відсікає `-DignoreList=…${version_name}.jar`; ванільний jar на classpath ламає модулі NeoForge.
    let jar_id = if p.merged.inherits_from.is_some() { p.merged.id.as_str() } else { p.vanilla_id };
    cp.push(mojang::client_jar_path(ctx, jar_id).to_string_lossy().to_string());

    let assets_index = p.merged.asset_index.as_ref().map(|a| a.id.clone()).or_else(|| p.merged.assets.clone()).unwrap_or_default();
    let s = |p: &Path| p.to_string_lossy().to_string();
    let mut vars: HashMap<&str, String> = HashMap::new();
    vars.insert("auth_player_name", p.session.name.clone());
    vars.insert("auth_uuid", p.session.uuid.clone());
    vars.insert("auth_access_token", p.session.access_token.clone());
    vars.insert("auth_xuid", "0".into());
    vars.insert("clientid", "0".into());
    vars.insert("user_type", p.session.user_type.clone());
    vars.insert("version_name", p.merged.id.clone());
    vars.insert("version_type", p.merged.kind.clone().unwrap_or_else(|| "release".into()));
    vars.insert("game_directory", s(&ctx.dirs.instance()));
    vars.insert("assets_root", s(&ctx.dirs.assets()));
    vars.insert("assets_index_name", assets_index);
    vars.insert("natives_directory", s(&mojang::natives_dir(ctx, p.vanilla_id)));
    vars.insert("library_directory", s(&lib_dir));
    vars.insert("classpath", cp.join(sep));
    vars.insert("classpath_separator", sep.into());
    vars.insert("launcher_name", "MegaGridLauncher".into());
    vars.insert("launcher_version", crate::config::LAUNCHER_VERSION.into());
    if let Some((w, h)) = p.resolution {
        vars.insert("resolution_width", w.to_string());
        vars.insert("resolution_height", h.to_string());
    }

    let mut unknown = Vec::new();
    let mut sub = |v: Vec<String>| -> Vec<String> { v.iter().map(|a| substitute(a, &vars, &mut unknown)).collect() };

    let mut args: Vec<String> = Vec::new();
    let mut jvm = expand_args(&p.merged.arguments.jvm, &env);
    if jvm.is_empty() {
        // дуже старі версії без arguments.jvm
        jvm = vec!["-Djava.library.path=${natives_directory}".into(), "-cp".into(), "${classpath}".into()];
    }
    args.extend(sub(jvm));
    // log4j-конфіг з version JSON
    if let Some(lc) = p.merged.logging.as_ref().and_then(|l| l.client.as_ref()) {
        let path = ctx.dirs.assets().join("log_configs").join(&lc.file.id);
        args.push(lc.argument.replace("${path}", &path.to_string_lossy()));
    }
    args.push(format!("-Xms{}M", p.xms_mb));
    args.push(format!("-Xmx{}M", p.memory_mb));
    args.extend(p.pack_jvm.iter().cloned());
    args.extend(p.user_jvm.iter().cloned());
    args.push(p.merged.main_class.clone().ok_or_else(|| anyhow!("у version JSON немає mainClass"))?);
    let game = if p.merged.arguments.game.is_empty() {
        p.merged
            .minecraft_arguments
            .as_deref()
            .map(|m| m.split_whitespace().map(String::from).collect())
            .unwrap_or_default()
    } else {
        expand_args(&p.merged.arguments.game, &env)
    };
    args.extend(sub(game));
    // Додатковий лог про невідомі плейсхолдери.
    let u = unknown.clone();
    Ok((args, u))
}

/// Запускає гру й чекає завершення. Повертає код виходу.
pub async fn run_game(ctx: &Ctx, java_root: &Path, args: Vec<String>) -> Result<Option<i32>> {
    let logs = ctx.dirs.logs();
    std::fs::create_dir_all(&logs)?;
    let argfile = logs.join("launch-args.txt");
    {
        let mut f = std::fs::File::create(&argfile)?;
        for a in &args {
            writeln!(f, "{}", quote_argfile(a))?;
        }
    }
    let java = crate::java::java_exe(java_root, true);
    ctx.rep.log(format!("запуск: {} {}", java.display(), args.join(" ")));

    let log_path = logs.join(format!("game-{}.log", chrono::Local::now().format("%Y-%m-%d_%H-%M-%S")));
    let log_file = std::sync::Arc::new(tokio::sync::Mutex::new(tokio::fs::File::create(&log_path).await?));
    let started = SystemTime::now();

    let mut cmd = Command::new(&java);
    cmd.arg(format!("@{}", argfile.display()))
        .current_dir(ctx.dirs.instance())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    std::fs::create_dir_all(ctx.dirs.instance())?;
    let mut child = cmd.spawn().with_context(|| format!("не вдалося запустити {}", java.display()))?;
    ctx.rep.send(Event::GameStarted);

    let mut tasks = Vec::new();
    for stream in [
        child.stdout.take().map(|s| Box::pin(pipe(s, ctx.rep.clone(), log_file.clone())) as std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>),
        child.stderr.take().map(|s| Box::pin(pipe(s, ctx.rep.clone(), log_file.clone())) as std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>),
    ]
    .into_iter()
    .flatten()
    {
        tasks.push(tokio::spawn(stream));
    }
    let status = child.wait().await?;
    for t in tasks {
        let _ = t.await;
    }
    let code = status.code();
    let crash = if code != Some(0) { newest_crash_report(&ctx.dirs.instance(), started) } else { None };
    ctx.rep.send(Event::GameExited { code, crash_report: crash });
    Ok(code)
}

async fn pipe<R: AsyncRead + Unpin>(r: R, rep: crate::events::Reporter, log: std::sync::Arc<tokio::sync::Mutex<tokio::fs::File>>) {
    let mut lines = BufReader::new(r).lines();
    while let Ok(Some(l)) = lines.next_line().await {
        {
            let mut f = log.lock().await;
            let _ = f.write_all(l.as_bytes()).await;
            let _ = f.write_all(b"\n").await;
        }
        rep.send(Event::Log(LogSource::Game, l));
    }
}

fn newest_crash_report(instance: &Path, since: SystemTime) -> Option<PathBuf> {
    std::fs::read_dir(instance.join("crash-reports"))
        .ok()?
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?.modified().ok()?;
            (m >= since).then(|| (m, e.path()))
        })
        .max_by_key(|(m, _)| *m)
        .map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mojang::{Arg, Arguments};

    #[test]
    fn substitution() {
        let mut v = HashMap::new();
        v.insert("a", "X".to_string());
        let mut unk = vec![];
        assert_eq!(substitute("-D=${a}/${b}${a}", &v, &mut unk), "-D=X/X");
        assert_eq!(unk, vec!["b"]);
        assert_eq!(substitute("no ${ close", &v, &mut vec![]), "no ${ close");
    }

    #[test]
    fn argfile_quoting() {
        assert_eq!(quote_argfile("-Xmx4G"), "-Xmx4G");
        assert_eq!(quote_argfile(r"C:\Users\a b\x.jar"), r#""C:\\Users\\a b\\x.jar""#);
        assert_eq!(quote_argfile(r"C:\a\b"), r#""C:\\a\\b""#);
        assert_eq!(quote_argfile(""), "\"\"");
        assert_eq!(quote_argfile("say \"hi\""), r#""say \"hi\"""#);
    }

    #[test]
    fn command_order() {
        let dir = std::env::temp_dir().join("mg-launch-test");
        let ctx = Ctx::new(
            crate::config::Dirs { root: dir },
            crate::events::Reporter::new().0,
            tokio_util::sync::CancellationToken::new(),
        )
        .unwrap();
        let merged = VersionJson {
            id: "neoforge-1".into(),
            main_class: Some("Main".into()),
            arguments: Arguments {
                jvm: vec![Arg::Plain("-Dv=${version_name}".into()), Arg::Plain("-cp".into()), Arg::Plain("${classpath}".into())],
                game: vec![Arg::Plain("--username".into()), Arg::Plain("${auth_player_name}".into())],
            },
            ..Default::default()
        };
        let session = crate::auth::OfflineAuth::new("Test").unwrap();
        let session = crate::auth::AuthProvider::session(&session).unwrap();
        let p = LaunchParams {
            merged: &merged,
            vanilla_id: "1.21.1",
            session: &session,
            memory_mb: 6144,
            xms_mb: 1024,
            pack_jvm: vec!["-XX:+UseZGC".into()],
            user_jvm: vec!["-Dmine=1".into()],
            resolution: None,
        };
        let (a, unk) = build_args(&ctx, &p).unwrap();
        assert!(unk.is_empty());
        let pos = |x: &str| a.iter().position(|s| s == x).unwrap();
        assert!(pos("-Dv=neoforge-1") < pos("-Xmx6144M"));
        assert!(pos("-Xmx6144M") < pos("-XX:+UseZGC"));
        assert!(pos("-XX:+UseZGC") < pos("-Dmine=1"));
        assert!(pos("-Dmine=1") < pos("Main"));
        assert!(pos("Main") < pos("--username"));
        assert_eq!(a.last().unwrap(), "Test");
    }
}
