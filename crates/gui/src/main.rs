#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod strings;

use megagrid_core::auth::validate_nick;
use megagrid_core::config::Dirs;
use megagrid_core::ctx::{is_cancelled, Ctx};
use megagrid_core::events::{Event, LogSource, ManualFile, ProfileRequest, ProgressInfo, Reporter};
use megagrid_core::manifest::Manifest;
use megagrid_core::play::{self, PlayOpts};
use megagrid_core::selfupdate::{self, UpdateInfo};
use megagrid_core::settings::{memory_bounds, total_ram_mb, AfterLaunch, Settings};
use megagrid_core::sync::{self, State};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use strings as t;
use tokio_util::sync::CancellationToken;

enum Msg {
    Core(Event),
    Update(Option<UpdateInfo>),
    UpdateFailed(String),
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Play,
    Settings,
    Log,
}

struct App {
    dirs: Dirs,
    rt: Arc<tokio::runtime::Runtime>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    tab: Tab,
    settings: Settings,
    manifest: Option<Manifest>,
    ram_mb: u32,

    busy: bool,
    game_running: bool,
    cancel: Option<CancellationToken>,
    stage: String,
    progress: Option<ProgressInfo>,
    error: Option<String>,
    can_play_offline: bool,

    pack_local: Option<String>,
    pack_remote: Option<String>,
    profile_name: Option<String>,
    changelog: Option<String>,

    profile_req: Option<ProfileRequest>,
    manual: Vec<ManualFile>,
    crash: Option<(Option<i32>, Option<PathBuf>)>,
    update: Option<UpdateInfo>,
    updating: bool,
    launcher_too_old: bool,
    custom_mods: Vec<String>,
    confirm_reset: bool,

    log: VecDeque<(LogSource, String)>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, rt: Arc<tokio::runtime::Runtime>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let dirs = Dirs::discover().expect("не вдалося визначити папку даних");
        let (tx, rx) = channel();
        let settings = Settings::load(&dirs);
        let state = State::load(&dirs);
        let app = Self {
            manifest: megagrid_core::pack::load_cached_from(&dirs),
            custom_mods: sync::custom_mods(&dirs),
            can_play_offline: state.complete,
            pack_local: state.pack_version,
            dirs,
            rt,
            tx,
            rx,
            tab: Tab::Play,
            settings,
            ram_mb: total_ram_mb(),
            busy: false,
            game_running: false,
            cancel: None,
            stage: t::stage_idle().into(),
            progress: None,
            error: None,
            pack_remote: None,
            profile_name: None,
            changelog: None,
            profile_req: None,
            manual: vec![],
            crash: None,
            update: None,
            updating: false,
            launcher_too_old: false,
            confirm_reset: false,
            log: VecDeque::new(),
        };
        app.check_self_update(&cc.egui_ctx);
        app
    }

    fn check_self_update(&self, ctx: &egui::Context) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        self.rt.spawn(async move {
            let msg = match megagrid_core::ctx::build_http() {
                Ok(http) => match selfupdate::check(&http).await {
                    Ok(u) => Msg::Update(u),
                    Err(e) => Msg::UpdateFailed(format!("{e:#}")),
                },
                Err(e) => Msg::UpdateFailed(format!("{e:#}")),
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
    }

    fn apply_self_update(&mut self, ctx: &egui::Context) {
        let Some(info) = self.update.clone() else { return };
        self.updating = true;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        self.rt.spawn(async move {
            let r = async {
                let http = megagrid_core::ctx::build_http()?;
                selfupdate::apply(&http, &info).await?;
                selfupdate::restart()
            }
            .await;
            match r {
                Ok(()) => std::process::exit(0),
                Err(e) => {
                    let _ = tx.send(Msg::UpdateFailed(format!("{e:#}")));
                    ctx.request_repaint();
                }
            }
        });
    }

    fn nick_ok(&self) -> bool {
        validate_nick(&self.settings.nick)
    }

    fn can_start(&self) -> bool {
        !self.busy && !self.game_running && !self.launcher_too_old
    }

    fn start(&mut self, ctx: &egui::Context, opts: PlayOpts) {
        if !self.can_start() {
            return;
        }
        let _ = self.settings.save(&self.dirs);
        self.busy = true;
        self.error = None;
        self.crash = None;
        self.progress = None;
        self.stage = "…".into();
        let (rep, mut rx) = Reporter::new();
        let cancel = CancellationToken::new();
        self.cancel = Some(cancel.clone());
        let core_ctx = match Ctx::new(self.dirs.clone(), rep, cancel) {
            Ok(c) => c,
            Err(e) => {
                self.busy = false;
                self.error = Some(format!("{e:#}"));
                return;
            }
        };
        let tx = self.tx.clone();
        let egui_ctx = ctx.clone();
        let handle = self.rt.handle().clone();
        // block_on у власному потоці: future синхронізації не вимагає Send.
        std::thread::spawn(move || {
            let (tx2, egui2) = (tx.clone(), egui_ctx.clone());
            handle.spawn(async move {
                while let Some(e) = rx.recv().await {
                    let _ = tx2.send(Msg::Core(e));
                    egui2.request_repaint();
                }
            });
            let r = handle.block_on(play::run(&core_ctx, opts));
            let res = match r {
                Ok(()) => Ok(()),
                Err(e) if is_cancelled(&e) => Err("Скасовано".to_string()),
                Err(e) => Err(format!("{e:#}")),
            };
            core_ctx.rep.send(Event::Done(res));
        });
    }

    fn pump(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Update(u) => self.update = u,
                Msg::UpdateFailed(e) => {
                    self.updating = false;
                    self.push_log(LogSource::Launcher, format!("самооновлення: {e}"));
                }
                Msg::Core(e) => self.on_event(ctx, e),
            }
        }
    }

    fn push_log(&mut self, s: LogSource, l: String) {
        self.log.push_back((s, l));
        while self.log.len() > 5000 {
            self.log.pop_front();
        }
    }

    fn on_event(&mut self, ctx: &egui::Context, e: Event) {
        match e {
            Event::Stage(s) => {
                self.stage = s;
                self.progress = None;
            }
            Event::Progress(p) => self.progress = Some(p),
            Event::Log(src, l) => self.push_log(src, l),
            Event::PackInfo { local, remote, profile, changelog } => {
                self.pack_local = local;
                self.pack_remote = Some(remote);
                self.profile_name = profile;
                self.changelog = changelog;
            }
            Event::NeedProfile(r) => self.profile_req = Some(r),
            Event::ManualNeeded(f) => self.manual = f,
            Event::ManualDone => self.manual.clear(),
            Event::LauncherTooOld { required } => {
                self.launcher_too_old = true;
                self.error = Some(format!("{} ({required})", t::UPDATE_REQUIRED));
            }
            Event::GameStarted => {
                self.game_running = true;
                match self.settings.after_launch {
                    AfterLaunch::Minimize => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                    AfterLaunch::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    AfterLaunch::Keep => {}
                }
            }
            Event::GameExited { code, crash_report } => {
                self.game_running = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                if code != Some(0) {
                    self.crash = Some((code, crash_report));
                }
            }
            Event::Done(r) => {
                self.busy = false;
                self.cancel = None;
                self.progress = None;
                self.profile_req = None;
                self.manual.clear();
                self.stage = t::stage_idle().into();
                self.manifest = megagrid_core::pack::load_cached_from(&self.dirs);
                self.custom_mods = sync::custom_mods(&self.dirs);
                let st = State::load(&self.dirs);
                self.can_play_offline = st.complete;
                self.pack_local = st.pack_version;
                self.settings = Settings::load(&self.dirs);
                if let Err(e) = r {
                    if self.crash.is_none() {
                        self.error = Some(e);
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ вкладки

    fn ui_play(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if let Some(u) = self.update.clone() {
            ui.horizontal(|ui| {
                ui.colored_label(egui::Color32::LIGHT_YELLOW, format!("{} {}", t::UPDATE_AVAILABLE, u.version));
                if ui.add_enabled(!self.updating, egui::Button::new(t::UPDATE_NOW)).clicked() {
                    self.apply_self_update(ctx);
                }
            });
            ui.add_space(6.0);
        }
        ui.heading(t::TITLE);
        ui.add_space(8.0);

        ui.horizontal(|ui| {
            ui.label(t::NICK);
            let r = ui.add_enabled(
                !self.busy && !self.game_running,
                egui::TextEdit::singleline(&mut self.settings.nick).desired_width(220.0),
            );
            if r.lost_focus() {
                let _ = self.settings.save(&self.dirs);
            }
        });
        if !self.nick_ok() {
            ui.colored_label(egui::Color32::LIGHT_RED, t::NICK_HINT);
        }
        ui.add_space(8.0);

        // Версія збірки і профіль
        ui.horizontal_wrapped(|ui| {
            let local = self.pack_local.as_deref().unwrap_or("—");
            match &self.pack_remote {
                Some(r) if Some(r.as_str()) != self.pack_local.as_deref() => {
                    ui.label(format!("{}: {local} → {r}", t::PACK_VERSION));
                }
                _ => {
                    ui.label(format!("{}: {local}", t::PACK_VERSION));
                }
            }
            if let Some(p) = &self.profile_name {
                ui.label(format!("· {}: {p}", t::PROFILE));
            } else if let Some(id) = &self.settings.profile {
                ui.label(format!("· {}: {id}", t::PROFILE));
            }
        });
        if let Some(c) = self.changelog.clone().or_else(|| self.manifest.as_ref().and_then(|m| m.changelog.clone())) {
            egui::CollapsingHeader::new(t::CHANGELOG).show(ui, |ui| {
                ui.label(c);
            });
        }
        ui.add_space(10.0);

        // Кнопка «Грати» / прогрес
        let enabled = self.can_start() && self.nick_ok();
        ui.horizontal(|ui| {
            let label = if self.game_running { t::GAME_RUNNING } else { t::PLAY };
            let btn = egui::Button::new(egui::RichText::new(label).size(22.0)).min_size(egui::vec2(220.0, 52.0));
            if ui.add_enabled(enabled, btn).clicked() {
                self.start(ctx, PlayOpts::default());
            }
            if self.error.is_some() && self.can_play_offline && self.can_start() && self.nick_ok() {
                if ui.button(t::PLAY_OFFLINE).clicked() {
                    self.start(ctx, PlayOpts { skip_update: true, ..Default::default() });
                }
            }
        });
        ui.add_space(8.0);
        if self.busy {
            ui.label(&self.stage);
            if let Some(p) = &self.progress {
                if p.total > 0 {
                    let frac = (p.done as f32 / p.total as f32).clamp(0.0, 1.0);
                    let mut txt = format!("{} / {}", t::fmt_bytes(p.done), t::fmt_bytes(p.total));
                    if p.speed_bps > 0 {
                        txt.push_str(&format!(" · {}/с", t::fmt_bytes(p.speed_bps)));
                    }
                    if let Some(eta) = p.eta_secs {
                        txt.push_str(&format!(" · {}", t::fmt_eta(eta)));
                    }
                    ui.add(egui::ProgressBar::new(frac).text(txt));
                }
            } else {
                ui.add(egui::ProgressBar::new(0.0).animate(true));
            }
            if !self.game_running && ui.button(t::CANCEL).clicked() {
                if let Some(c) = &self.cancel {
                    c.cancel();
                }
            }
        }
        if let Some(e) = &self.error {
            ui.add_space(6.0);
            ui.colored_label(egui::Color32::LIGHT_RED, e);
        }

        // Власні моди
        if !self.custom_mods.is_empty() {
            ui.add_space(14.0);
            ui.separator();
            ui.strong(t::CUSTOM_MODS);
            ui.weak(t::CUSTOM_MODS_HINT);
            let mut disable: Option<String> = None;
            egui::ScrollArea::vertical().max_height(160.0).id_salt("custom").show(ui, |ui| {
                for m in &self.custom_mods {
                    ui.horizontal(|ui| {
                        ui.label(m);
                        if ui.add_enabled(!self.game_running && !self.busy, egui::Button::new(t::DISABLE)).clicked() {
                            disable = Some(m.clone());
                        }
                    });
                }
            });
            if let Some(m) = disable {
                match sync::disable_mod(&self.dirs, &m) {
                    Ok(()) => self.custom_mods = sync::custom_mods(&self.dirs),
                    Err(e) => self.error = Some(format!("{e:#}")),
                }
            }
        }
    }

    fn ui_settings(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let jvm = self.manifest.as_ref().map(|m| m.jvm.clone()).unwrap_or_default();
        let (min, max) = memory_bounds(self.ram_mb, &jvm);
        let locked = self.busy || self.game_running;
        let mut changed = false;
        let mut pick: Option<String> = None;

        egui::Grid::new("settings").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
            ui.label(t::MEMORY);
            let mut mem = self
                .settings
                .memory_mb
                .unwrap_or_else(|| megagrid_core::settings::effective_memory(&self.settings, self.ram_mb, &jvm, None));
            if ui.add(egui::Slider::new(&mut mem, min..=max).step_by(256.0)).changed() {
                self.settings.memory_mb = Some(mem);
                changed = true;
            }
            ui.end_row();

            ui.label(t::EXTRA_JVM);
            changed |= ui.add(egui::TextEdit::singleline(&mut self.settings.extra_jvm_args).desired_width(360.0)).changed();
            ui.end_row();

            ui.label(t::RESOLUTION);
            ui.horizontal(|ui| {
                let mut on = self.settings.resolution.is_some();
                if ui.checkbox(&mut on, "").changed() {
                    self.settings.resolution = on.then_some((1280, 720));
                    changed = true;
                }
                if let Some((w, h)) = &mut self.settings.resolution {
                    changed |= ui.add(egui::DragValue::new(w).range(640..=7680)).changed();
                    ui.label("×");
                    changed |= ui.add(egui::DragValue::new(h).range(480..=4320)).changed();
                }
            });
            ui.end_row();

            ui.label(t::AFTER_LAUNCH);
            egui::ComboBox::from_id_salt("after")
                .selected_text(match self.settings.after_launch {
                    AfterLaunch::Minimize => t::AFTER_MIN,
                    AfterLaunch::Close => t::AFTER_CLOSE,
                    AfterLaunch::Keep => t::AFTER_KEEP,
                })
                .show_ui(ui, |ui| {
                    changed |= ui.selectable_value(&mut self.settings.after_launch, AfterLaunch::Minimize, t::AFTER_MIN).changed();
                    changed |= ui.selectable_value(&mut self.settings.after_launch, AfterLaunch::Close, t::AFTER_CLOSE).changed();
                    changed |= ui.selectable_value(&mut self.settings.after_launch, AfterLaunch::Keep, t::AFTER_KEEP).changed();
                });
            ui.end_row();

            ui.label(t::PARALLEL);
            changed |= ui.add(egui::DragValue::new(&mut self.settings.parallel_downloads).range(1..=64)).changed();
            ui.end_row();

            if let Some(m) = &self.manifest {
                if !m.profiles.is_empty() {
                    ui.label(t::PROFILE);
                    let cur = self.settings.profile.clone();
                    let cur_name = m
                        .profiles
                        .iter()
                        .find(|p| Some(&p.id) == cur.as_ref())
                        .map(|p| p.name.clone())
                        .unwrap_or_default();
                    ui.add_enabled_ui(!locked, |ui| {
                        egui::ComboBox::from_id_salt("profile").selected_text(cur_name).show_ui(ui, |ui| {
                            for p in &m.profiles {
                                if ui.selectable_label(Some(&p.id) == cur.as_ref(), &p.name).clicked()
                                    && Some(&p.id) != cur.as_ref()
                                {
                                    pick = Some(p.id.clone());
                                }
                            }
                        });
                    });
                    ui.end_row();
                }
            }
        });
        if changed {
            let _ = self.settings.save(&self.dirs);
        }
        if let Some(id) = pick {
            // Зміна профілю запускає синхронізацію.
            self.settings.profile = Some(id);
            let _ = self.settings.save(&self.dirs);
            self.start(ctx, PlayOpts { sync_only: true, ..Default::default() });
        }

        ui.add_space(16.0);
        ui.horizontal(|ui| {
            if ui.button(t::OPEN_FOLDER).clicked() {
                let p = self.dirs.instance();
                let _ = std::fs::create_dir_all(&p);
                let _ = open::that(p);
            }
            if ui.add_enabled(!locked, egui::Button::new(t::VERIFY_ALL)).clicked() {
                self.start(ctx, PlayOpts { sync_only: true, force_rehash: true, ..Default::default() });
            }
            if ui.add_enabled(!locked, egui::Button::new(t::RESET_CONFIGS)).clicked() {
                self.confirm_reset = true;
            }
        });
    }

    fn ui_log(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            if ui.button(t::COPY_ALL).clicked() {
                ctx.copy_text(self.log_text());
            }
            if ui.button(t::CLEAR).clicked() {
                self.log.clear();
            }
        });
        egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
            for (src, l) in &self.log {
                let color = match src {
                    LogSource::Launcher => egui::Color32::LIGHT_BLUE,
                    LogSource::Game => egui::Color32::GRAY,
                };
                ui.label(egui::RichText::new(l).monospace().size(12.0).color(color));
            }
        });
    }

    fn log_text(&self) -> String {
        self.log
            .iter()
            .map(|(s, l)| match s {
                LogSource::Launcher => format!("[launcher] {l}"),
                LogSource::Game => format!("[game] {l}"),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        // Вибір профілю
        if let Some(req) = self.profile_req.clone() {
            let mut chosen: Option<Option<String>> = None;
            egui::Window::new(t::CHOOSE_PROFILE)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    for c in &req.choices {
                        ui.group(|ui| {
                            ui.set_width(380.0);
                            ui.strong(&c.name);
                            if !c.description.is_empty() {
                                ui.label(&c.description);
                            }
                            ui.weak(format!("Завантаження: {}", t::fmt_bytes(c.size_bytes)));
                            if c.may_lag {
                                ui.colored_label(egui::Color32::LIGHT_YELLOW, t::MAY_LAG);
                            }
                            let label = if c.default { format!("{} ★", t::CHOOSE) } else { t::CHOOSE.to_string() };
                            if ui.button(label).clicked() {
                                chosen = Some(Some(c.id.clone()));
                            }
                        });
                    }
                    if ui.button(t::CANCEL).clicked() {
                        chosen = Some(None);
                    }
                });
            if let Some(c) = chosen {
                req.reply.reply(c);
                self.profile_req = None;
            }
        }

        // Ручне завантаження
        if !self.manual.is_empty() {
            let mut cancel = false;
            egui::Window::new(t::MANUAL_TITLE)
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_max_width(480.0);
                    ui.label(t::MANUAL_HINT);
                    ui.add_space(6.0);
                    for f in &self.manual {
                        ui.horizontal(|ui| {
                            ui.label(format!("{} ({})", f.name, t::fmt_bytes(f.size)));
                            if let Some(u) = &f.page_url {
                                if ui.button(t::OPEN_PAGE).clicked() {
                                    let _ = open::that(u);
                                }
                            }
                        });
                    }
                    ui.add_space(6.0);
                    cancel = ui.button(t::CANCEL).clicked();
                });
            if cancel {
                if let Some(c) = &self.cancel {
                    c.cancel();
                }
            }
        }

        // Гра вилетіла
        if let Some((code, report)) = self.crash.clone() {
            let mut close = false;
            egui::Window::new(t::CRASH_TITLE)
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!("Код виходу: {}", code.map(|c| c.to_string()).unwrap_or_else(|| "?".into())));
                    ui.horizontal(|ui| {
                        if let Some(r) = &report {
                            if ui.button(t::OPEN_CRASH).clicked() {
                                let _ = open::that(r);
                            }
                        }
                        if ui.button(t::COPY_LOG).clicked() {
                            ctx.copy_text(self.log_text());
                        }
                        close = ui.button(t::CLOSE).clicked();
                    });
                });
            if close {
                self.crash = None;
            }
        }

        // Підтвердження скидання конфігів
        if self.confirm_reset {
            let mut answer: Option<bool> = None;
            egui::Window::new(t::RESET_CONFIGS)
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(t::RESET_CONFIRM);
                    ui.horizontal(|ui| {
                        if ui.button(t::YES).clicked() {
                            answer = Some(true);
                        }
                        if ui.button(t::NO).clicked() {
                            answer = Some(false);
                        }
                    });
                });
            if let Some(yes) = answer {
                self.confirm_reset = false;
                if yes {
                    self.start(ctx, PlayOpts { sync_only: true, reset_configs: true, ..Default::default() });
                }
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.pump(&ctx);
        egui::Panel::top("tabs").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Play, t::TAB_PLAY);
                ui.selectable_value(&mut self.tab, Tab::Settings, t::TAB_SETTINGS);
                ui.selectable_value(&mut self.tab, Tab::Log, t::TAB_LOG);
            });
        });
        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            Tab::Play => self.ui_play(ui, &ctx),
            Tab::Settings => self.ui_settings(ui, &ctx),
            Tab::Log => self.ui_log(ui, &ctx),
        });
        self.dialogs(&ctx);
    }
}

fn main() -> eframe::Result<()> {
    let dirs = Dirs::discover().expect("папка даних");
    let _guard = megagrid_core::logging::init(&dirs);
    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread().enable_all().thread_name("megagrid-core").build().expect("tokio"),
    );
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([720.0, 520.0])
            .with_min_inner_size([560.0, 420.0])
            .with_title("MEGA GRID Launcher"),
        ..Default::default()
    };
    eframe::run_native("MEGA GRID Launcher", opts, Box::new(move |cc| Ok(Box::new(App::new(cc, rt.clone())))))
}
