//! The tray app: connects the core's events to the tray icon, notifications
//! and dialogs, and the menu's choices back to the core.

use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use ic_app::{daemon, ipc};
use ic_core::{human_bytes, Node};
use ic_platform_windows::dialogs::{self, ProgressView};
use ic_platform_windows::{Tray, TrayAction, TrayDevice, TrayState};
use ic_proto::ipc::{DeviceView, FileOfferInfo, NodeEvent, PairPrompt};
use ic_proto::ScreenOpts;
use tokio::sync::broadcast::error::RecvError;
use tracing::{debug, error, info};

/// How long a file offer waits for an answer (the core gives up at 300 s).
const FILE_PROMPT_FOR: Duration = Duration::from_secs(290);

pub fn main() {
    let (settings, ipc_name) = match parse(std::env::args().skip(1).collect()) {
        Ok(v) => v,
        Err(e) => {
            dialogs::notice("Intercourse", "Unknown option", &format!("{e:#}"));
            std::process::exit(2);
        }
    };
    let data_dir = daemon::data_dir(settings.data.clone());
    let _ = std::fs::create_dir_all(&data_dir);
    init_logging(&data_dir);

    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            dialogs::notice("Intercourse", "Intercourse couldn't start", &e.to_string());
            std::process::exit(1);
        }
    };
    if let Err(e) = rt.block_on(run(settings, ipc_name)) {
        error!("stopped: {e:#}");
        dialogs::notice("Intercourse", "Intercourse couldn't start", &format!("{e:#}"));
        std::process::exit(1);
    }
}

/// The same options as `intercourse-core run`, for testing two copies side by side.
fn parse(args: Vec<String>) -> Result<(daemon::Settings, String)> {
    let mut s = daemon::Settings::default();
    let mut ipc_name = None;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| it.next().with_context(|| format!("{flag} needs a value"));
        match a.as_str() {
            "--data" => s.data = Some(PathBuf::from(value("--data")?)),
            "--port" => s.port = Some(value("--port")?.parse().context("bad --port")?),
            "--beacon-port" => {
                s.beacon_port = Some(value("--beacon-port")?.parse().context("bad --beacon-port")?)
            }
            "--name" => s.name = Some(value("--name")?),
            "--bind" => s.bind = Some(value("--bind")?.parse().context("bad --bind address")?),
            "--ipc" => ipc_name = Some(value("--ipc")?),
            "--no-discovery" => s.no_discovery = true,
            other => bail!("intercourse doesn't understand \"{other}\""),
        }
    }
    Ok((s, ipc_name.unwrap_or_else(ipc::default_name)))
}

/// No console here, so the log goes to `intercourse.log` in the data folder
/// (kept under ~1 MB: the previous one is moved aside at start).
fn init_logging(dir: &Path) {
    let path = dir.join("intercourse.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::rename(&path, dir.join("intercourse.old.log"));
    }
    let open = |p: &Path| std::fs::OpenOptions::new().create(true).append(true).open(p);
    // Right after sign-in the file can be briefly unavailable: retry, then
    // use a second file rather than run without a log.
    let file = (0..10)
        .find_map(|i| {
            if i > 0 {
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            open(&path).ok()
        })
        .or_else(|| open(&dir.join("intercourse.2.log")).ok());
    let Some(file) = file else { return };
    tracing_subscriber::fmt()
        .with_writer(Mutex::new(file))
        .with_ansi(false)
        .with_target(false)
        .with_max_level(tracing::Level::INFO)
        .init();
    std::panic::set_hook(Box::new(|p| error!("crashed: {p}")));
}

async fn run(settings: daemon::Settings, ipc_name: String) -> Result<()> {
    let node = match daemon::start(settings, &ipc_name).await {
        Ok(n) => n,
        Err(e) if e.downcast_ref::<daemon::AlreadyRunning>().is_some() => {
            on_thread(|| {
                dialogs::notice(
                    "Intercourse",
                    "Intercourse is already running",
                    "Find it in the notification area at the right of the taskbar \
                     (it may be under the \u{2303} arrow).",
                )
            })
            .await;
            return Ok(());
        }
        Err(e) => return Err(e),
    };

    let (tx, mut actions) = tokio::sync::mpsc::unbounded_channel();
    let app = App(Arc::new(Inner {
        tray: Tray::start(TrayState::default(), tx)?,
        node: node.clone(),
        transfers: Mutex::default(),
        prompts: Mutex::default(),
        declined: Mutex::default(),
        sound_to: Mutex::default(),
        cameras: Mutex::default(),
        ipc_name,
        sharers: Mutex::default(),
        screen_prompts: Mutex::default(),
    }));
    // This PC can share its screen when the helper is installed.
    node.set_screen_source(helper_exe().is_ok());
    app.refresh();
    let s = node.status();
    info!("tray started as \"{}\" ({} paired)", s.device.name, s.paired);
    if s.paired == 0 {
        app.tray.notify("Intercourse is running", "Click its icon to add your phone or another PC.", None);
    }

    let mut events = node.subscribe();
    loop {
        tokio::select! {
            action = actions.recv() => match action {
                Some(TrayAction::Quit) | None => break,
                Some(a) => app.on_action(a),
            },
            ev = events.recv() => match ev {
                Ok(ev) => app.on_event(ev),
                Err(RecvError::Lagged(_)) => app.refresh(),
                Err(RecvError::Closed) => break,
            },
        }
    }
    info!("quitting");
    node.shutdown().await;
    let sharing: Vec<String> = app.sharers.lock().unwrap().keys().cloned().collect();
    for id in sharing {
        app.stop_sharer(&id);
    }
    app.tray.close();
    Ok(())
}

/// Runs a blocking dialog on its own thread.
async fn on_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.await.ok()
}

/// "Pixel" in curly quotes.
fn quoted(name: &str) -> String {
    format!("\u{201C}{name}\u{201D}")
}

fn files_word(n: u32) -> String {
    if n == 1 {
        "a file".into()
    } else {
        format!("{n} files")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Prompt {
    Pair(u64),
    Files(u64),
}

struct Progress {
    device: String,
    incoming: bool,
    done: u64,
    total: u64,
    /// When the first progress came, and how much was done then (for the speed).
    since: (Instant, u64),
    /// The progress window, once the transfer has run long enough to need one.
    window: Option<Arc<Mutex<ProgressView>>>,
}

/// A transfer still going this long after its first progress gets a window
/// (quick ones only get the notification at the end).
const WINDOW_AFTER: Duration = Duration::from_millis(1200);

impl Progress {
    fn heading(&self) -> String {
        if self.incoming {
            format!("Receiving from {}", self.device)
        } else {
            format!("Sending to {}", self.device)
        }
    }

    fn view(&self) -> ProgressView {
        let percent = (self.done.saturating_mul(100) / self.total.max(1)).min(100) as u32;
        let line = if !self.incoming && self.done >= self.total {
            format!("Waiting for {} to finish saving\u{2026}", self.device)
        } else {
            let secs = self.since.0.elapsed().as_secs_f64();
            let rate = (secs >= 1.0).then(|| self.done.saturating_sub(self.since.1) as f64 / secs);
            progress_line(self.done, self.total, rate)
        };
        ProgressView { percent, line, finished: false }
    }
}

/// "12.0 MB of 450.0 MB · 8.2 MB/s · about 40 seconds left" (`rate` in bytes
/// per second, when known).
fn progress_line(done: u64, total: u64, rate: Option<f64>) -> String {
    let mut line = format!("{} of {}", human_bytes(done), human_bytes(total));
    if let Some(rate) = rate.filter(|r| *r >= 1.0) {
        let left = total.saturating_sub(done) as f64 / rate;
        line.push_str(&format!(" \u{b7} {}/s \u{b7} {}", human_bytes(rate as u64), time_left(left)));
    }
    line
}

fn time_left(secs: f64) -> String {
    match secs.round() as u64 {
        0..=4 => "a few seconds left".into(),
        s @ 5..=59 => format!("about {s} seconds left"),
        60..=89 => "about a minute left".into(),
        s @ 90..=3599 => format!("about {} minutes left", (s + 30) / 60),
        s => format!("about {} h {} min left", s / 3600, (s % 3600) / 60),
    }
}

struct Inner {
    node: Node,
    tray: Tray,
    transfers: Mutex<HashMap<u64, Progress>>,
    /// Open question dialogs, by window title, so they can close themselves
    /// when the question no longer stands.
    prompts: Mutex<HashMap<Prompt, String>>,
    /// Pairings the user turned down here (no "didn't finish" notice for those).
    declined: Mutex<HashSet<u64>>,
    /// Where this PC's sound went last, to announce changes.
    sound_to: Mutex<Option<String>>,
    /// Devices whose camera is open here.
    cameras: Mutex<HashSet<String>>,
    /// The core's IPC name, for the camera viewer.
    ipc_name: String,
    /// Screen sharers running (one process per device), by device id.
    sharers: Mutex<HashMap<String, std::process::Child>>,
    /// Open "Share this PC's screen?" questions: device id → window title.
    screen_prompts: Mutex<HashMap<String, String>>,
}

/// The video helper next to this program: viewers and the screen sharer.
fn helper_exe() -> Result<PathBuf> {
    let exe = std::env::current_exe()?.with_file_name("intercourse-viewer.exe");
    if !exe.exists() {
        bail!("{} is missing; reinstall Intercourse", exe.display());
    }
    Ok(exe)
}

#[derive(Clone)]
struct App(Arc<Inner>);

impl Deref for App {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl App {
    fn refresh(&self) {
        let devices = self.node.devices();
        let tray_device = |d: &DeviceView| TrayDevice {
            id: d.info.id.clone(),
            name: d.info.name.clone(),
            kind: d.info.platform.display().into(),
            online: d.online,
            cable: d.cable,
        };
        let sound = self.node.sound_info();
        let name_of = |id: &String| {
            devices
                .iter()
                .find(|d| &d.info.id == id)
                .map(|d| d.info.name.clone())
                .unwrap_or_else(|| id.clone())
        };
        let me = self.node.me();
        let control = self.node.control_info();
        self.tray.set_state(TrayState {
            this_device: me.name,
            this_id: me.id,
            row: control.row,
            controlling: control.controlling.as_ref().map(name_of),
            controlled_by: control.controlled_by.as_ref().map(name_of),
            typing_to: control.typing_to.as_ref().map(name_of),
            sharing_with: self.node.screen_shared_with(),
            paired: devices.iter().filter(|d| d.paired).map(tray_device).collect(),
            nearby: devices.iter().filter(|d| !d.paired).map(tray_device).collect(),
            clipboard: self.node.clipboard_sync_enabled(),
            activity: self.activity(),
            can_send_sound: sound.can_send,
            sound_to: sound.sending_to.clone(),
            sound_follow: sound.follow,
            sound_from: sound.playing_from.iter().map(name_of).collect(),
            camera_from: self.cameras.lock().unwrap().iter().map(name_of).collect(),
        });
    }

    fn activity(&self) -> Option<String> {
        let t = self.transfers.lock().unwrap();
        let mut all = t.values();
        match (all.next(), all.next()) {
            (None, _) => None,
            (Some(p), None) => {
                let pct = p.done.saturating_mul(100) / p.total.max(1);
                let verb = if p.incoming { "Receiving from" } else { "Sending to" };
                Some(format!("{verb} {}: {pct}%", p.device))
            }
            _ => Some(format!("{} transfers in progress", t.len())),
        }
    }

    fn device_name(&self, id: &str) -> String {
        self.node
            .devices()
            .into_iter()
            .find(|d| d.info.id == id)
            .map(|d| d.info.name)
            .unwrap_or_else(|| id.into())
    }

    /// Closes the dialog for `key` if it is still open.
    fn close_prompt(&self, key: Prompt) {
        let title = self.prompts.lock().unwrap().remove(&key);
        if let Some(title) = title {
            std::thread::spawn(move || dialogs::dismiss(&title));
        }
    }

    fn on_event(&self, ev: NodeEvent) {
        match ev {
            NodeEvent::PairPrompt(p) => self.ask_pair(p),
            NodeEvent::PairFinished { pair_id, ok, device, message } => {
                self.close_prompt(Prompt::Pair(pair_id));
                let declined_here = self.declined.lock().unwrap().remove(&pair_id);
                if ok {
                    let name = device.map(|d| d.name).unwrap_or_default();
                    self.tray.notify(
                        &format!("Paired with {name}"),
                        "Copied text and files can now move between your devices.",
                        None,
                    );
                } else if !declined_here {
                    self.tray.notify("Pairing didn't finish", &message, None);
                }
            }
            NodeEvent::FileOffer(offer) => self.ask_files(offer),
            NodeEvent::TransferProgress { transfer_id, device, incoming, done_bytes, total_bytes } => {
                let mut all = self.transfers.lock().unwrap();
                let p = all.entry(transfer_id).or_insert_with(|| Progress {
                    device,
                    incoming,
                    done: done_bytes,
                    total: total_bytes,
                    since: (Instant::now(), done_bytes),
                    window: None,
                });
                p.done = done_bytes;
                p.total = total_bytes;
                if p.window.is_none() && p.done < p.total && p.since.0.elapsed() >= WINDOW_AFTER {
                    let view = Arc::new(Mutex::new(p.view()));
                    p.window = Some(view.clone());
                    let heading = p.heading();
                    std::thread::spawn(move || dialogs::progress(&heading, &heading, view));
                }
                if let Some(window) = &p.window {
                    *window.lock().unwrap() = p.view();
                }
            }
            NodeEvent::TransferFinished { transfer_id, device, incoming, ok, message, saved_to } => {
                let ended = self.transfers.lock().unwrap().remove(&transfer_id);
                if let Some(window) = ended.and_then(|p| p.window) {
                    window.lock().unwrap().finished = true;
                }
                self.close_prompt(Prompt::Files(transfer_id));
                let (title, open) = match (incoming, ok) {
                    (true, true) => (format!("Received from {device}"), saved_to.map(PathBuf::from)),
                    (false, true) => (format!("Sent to {device}"), None),
                    (true, false) => (format!("Receiving from {device} stopped"), None),
                    (false, false) => (format!("Couldn't send to {device}"), None),
                };
                self.tray.notify(&title, &message, open);
            }
            NodeEvent::Sound(info) => {
                let before = std::mem::replace(&mut *self.sound_to.lock().unwrap(), info.sending_to.clone());
                if before != info.sending_to {
                    match &info.sending_to {
                        Some(id) => self.tray.notify(
                            &format!("Sound now plays on {}", self.device_name(id)),
                            "This PC's speakers are muted meanwhile.",
                            None,
                        ),
                        None => self.tray.notify("Sound is back on this PC", "", None),
                    }
                }
            }
            NodeEvent::Camera { device, live, sending: false } => {
                let mut cams = self.cameras.lock().unwrap();
                if live {
                    cams.insert(device);
                } else {
                    cams.remove(&device);
                }
            }
            NodeEvent::DeviceOffline { id, .. } | NodeEvent::Unpaired { id, .. } => {
                self.cameras.lock().unwrap().remove(&id);
            }
            NodeEvent::ControlNotice { message, .. } => {
                self.tray.notify("Mouse and keyboard", &message, None)
            }
            NodeEvent::ScreenWanted { device, name, opts: Some(opts), ask } => {
                self.screen_wanted(device, name, opts, ask)
            }
            NodeEvent::ScreenWanted { device, opts: None, .. } => {
                self.close_screen_prompt(&device);
                self.stop_sharer(&device);
            }
            NodeEvent::Screen { device, live, sending: true } => {
                let name = self.device_name(&device);
                if live {
                    self.tray.notify(
                        &format!("Sharing this PC's screen with {name}"),
                        "Stop it any time from the Intercourse menu.",
                        None,
                    );
                } else {
                    self.stop_sharer(&device);
                    self.tray.notify(&format!("Stopped sharing with {name}"), "", None);
                }
            }
            _ => {}
        }
        self.refresh();
    }

    fn ask_pair(&self, p: PairPrompt) {
        let name = p.device.name.clone();
        let title = format!("Pair with {name}");
        let body = if p.incoming {
            format!("{} wants to pair with this PC. Pair only if it shows this same code.", quoted(&name))
        } else {
            format!("Check that {} shows this same code, then choose Pair on both devices.", quoted(&name))
        };
        let key = Prompt::Pair(p.pair_id);
        self.prompts.lock().unwrap().insert(key, title.clone());
        let app = self.clone();
        std::thread::spawn(move || {
            let yes = dialogs::ask(&title, &p.code, &body, "Pair", "Cancel");
            if app.prompts.lock().unwrap().remove(&key).is_none() {
                return; // closed because the pairing already ended
            }
            if !yes {
                app.declined.lock().unwrap().insert(p.pair_id);
            }
            if let Err(e) = app.node.pair_decision(p.pair_id, yes) {
                debug!("pair answer not used: {e:#}");
            }
        });
    }

    fn ask_files(&self, offer: FileOfferInfo) {
        let from = offer.from_name.clone();
        let title = format!("Files from {from}");
        let heading = format!("{from} wants to send you {}", files_word(offer.file_count));
        let mut names = offer.names.join(", ");
        let shown = offer.names.len() as u32;
        if offer.file_count > shown {
            names.push_str(&format!(" and {} more", offer.file_count - shown));
        }
        let body = format!("{names}\n{}", human_bytes(offer.total_bytes));
        let key = Prompt::Files(offer.transfer_id);
        self.prompts.lock().unwrap().insert(key, title.clone());

        let app = self.clone();
        let id = offer.transfer_id;
        std::thread::spawn(move || {
            let yes = dialogs::ask(&title, &heading, &body, "Accept", "Decline");
            if app.prompts.lock().unwrap().remove(&key).is_none() {
                return;
            }
            if let Err(e) = app.node.file_decision(id, yes) {
                debug!("file answer not used: {e:#}");
            }
        });
        // The core stops waiting after a while; don't leave the question up.
        let app = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(FILE_PROMPT_FOR).await;
            app.close_prompt(key);
        });
    }

    fn on_action(&self, action: TrayAction) {
        let app = self.clone();
        match action {
            TrayAction::MenuOpened => self.node.discover(),
            TrayAction::Pair(id) => {
                tokio::spawn(async move {
                    if let Err(e) = app.node.pair(&id).await {
                        app.tray.notify("Couldn't pair", &format!("{e:#}"), None);
                    }
                });
            }
            TrayAction::SendFiles(id) => {
                tokio::spawn(async move {
                    let name = app.device_name(&id);
                    let picked = on_thread(move || dialogs::pick_files(&format!("Send to {name}"))).await;
                    let paths = picked.unwrap_or_default();
                    if paths.is_empty() {
                        return;
                    }
                    if let Err(e) = app.node.send_files(&id, paths).await {
                        app.tray.notify("Couldn't send files", &format!("{e:#}"), None);
                    }
                });
            }
            TrayAction::Unpair(id) => {
                tokio::spawn(async move {
                    let name = app.device_name(&id);
                    let title = format!("Remove {name}");
                    let heading = format!("Remove {}?", quoted(&name));
                    let body = "It won't connect to this PC again until you pair it again.";
                    let yes =
                        on_thread(move || dialogs::ask(&title, &heading, body, "Remove", "Cancel")).await;
                    if yes == Some(true) {
                        if let Err(e) = app.node.unpair(&id).await {
                            app.tray.notify("Couldn't remove the device", &format!("{e:#}"), None);
                        }
                        app.refresh();
                    }
                });
            }
            TrayAction::SetClipboard(on) => {
                if let Err(e) = self.node.set_clipboard_sync(on) {
                    self.tray.notify("Couldn't change clipboard sharing", &format!("{e:#}"), None);
                }
                self.refresh();
            }
            TrayAction::OpenDownloads => {
                let dir = self.node.downloads_dir();
                std::thread::spawn(move || {
                    let _ = std::fs::create_dir_all(&dir);
                    dialogs::open_path(&dir);
                });
            }
            TrayAction::SoundTo(target) => {
                tokio::spawn(async move {
                    if let Err(e) = app.node.set_sound_route(target.as_deref()).await {
                        let name = target.map(|id| app.device_name(&id)).unwrap_or_else(|| "this PC".into());
                        app.tray.notify(&format!("Couldn't play sound on {name}"), &format!("{e:#}"), None);
                    }
                    app.refresh();
                });
            }
            TrayAction::SetSoundFollow(on) => {
                if let Err(e) = self.node.set_sound_follow(on) {
                    self.tray.notify("Couldn't change the sound setting", &format!("{e:#}"), None);
                }
                self.refresh();
            }
            TrayAction::OpenCamera(id) => {
                if let Err(e) = self.open_camera(&id) {
                    self.tray.notify("Couldn't open the camera", &format!("{e:#}"), None);
                }
            }
            TrayAction::SetRow(row) => {
                if let Err(e) = self.node.set_layout(&row) {
                    self.tray.notify("Couldn't place the device", &format!("{e:#}"), None);
                }
                self.refresh();
            }
            TrayAction::ViewScreen(id) => {
                if let Err(e) = self.open_viewer(&["--screen", &id]) {
                    self.tray.notify("Couldn't show the screen", &format!("{e:#}"), None);
                }
            }
            TrayAction::StopSharing(id) => {
                self.stop_sharer(&id);
                let me = self.node.me().name;
                tokio::spawn(async move {
                    app.node.screen_stopped(&id, Some(format!("{me} stopped sharing."))).await;
                    app.refresh();
                });
            }
            TrayAction::Quit => {}
        }
    }

    /// The camera viewer is a program of its own: its decoder's memory goes
    /// away with its window.
    fn open_camera(&self, id: &str) -> Result<()> {
        self.open_viewer(&[id])
    }

    fn open_viewer(&self, args: &[&str]) -> Result<()> {
        let exe = helper_exe()?;
        std::process::Command::new(&exe)
            .args(["--ipc", &self.ipc_name])
            .args(args)
            .spawn()
            .with_context(|| format!("can't start {}", exe.display()))?;
        Ok(())
    }

    // ----- sharing this PC's screen (PRD F7) -----------------------------------

    /// A device wants to see this screen (or new options for one that does).
    fn screen_wanted(&self, id: String, name: String, opts: ScreenOpts, ask: bool) {
        if !ask {
            return self.start_sharer(&id, opts);
        }
        if self.screen_prompts.lock().unwrap().contains_key(&id) {
            return; // already asking
        }
        let title = format!("Share Screen with {name}");
        self.screen_prompts.lock().unwrap().insert(id.clone(), title.clone());
        let app = self.clone();
        let rt = tokio::runtime::Handle::current();
        std::thread::spawn(move || {
            let yes = dialogs::ask(
                &title,
                &format!("Share this PC's screen with {name}?"),
                &format!("{name} will see everything on this screen until you stop sharing."),
                "Share",
                "Don't Share",
            );
            if app.screen_prompts.lock().unwrap().remove(&id).is_none() {
                return; // closed because the request ended
            }
            if yes {
                app.start_sharer(&id, opts);
            } else {
                let me = app.node.me().name;
                rt.spawn(
                    async move { app.node.screen_stopped(&id, Some(format!("Declined on {me}."))).await },
                );
            }
        });
    }

    fn close_screen_prompt(&self, id: &str) {
        if let Some(title) = self.screen_prompts.lock().unwrap().remove(id) {
            std::thread::spawn(move || dialogs::dismiss(&title));
        }
    }

    /// Starts the sharer for `id` (again, with new options if it runs).
    fn start_sharer(&self, id: &str, opts: ScreenOpts) {
        self.stop_sharer(id);
        let started = helper_exe().and_then(|exe| {
            std::process::Command::new(&exe)
                .args(["--ipc", &self.ipc_name, "--share", id])
                .args(["--monitor", &opts.monitor.to_string()])
                .args(["--height", &opts.max_height.to_string()])
                .args(["--fps", &opts.fps.to_string()])
                .spawn()
                .with_context(|| format!("can't start {}", exe.display()))
        });
        match started {
            Ok(child) => {
                info!("sharing the screen with {}", self.device_name(id));
                self.sharers.lock().unwrap().insert(id.to_string(), child);
            }
            Err(e) => {
                let (app, id) = (self.clone(), id.to_string());
                tokio::spawn(async move {
                    app.node.screen_stopped(&id, Some(format!("Sharing couldn't start: {e:#}"))).await
                });
            }
        }
    }

    fn stop_sharer(&self, id: &str) {
        let child = self.sharers.lock().unwrap().remove(id);
        if let Some(mut child) = child {
            let _ = child.kill();
            std::thread::spawn(move || child.wait());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_reads_well() {
        const MB: u64 = 1024 * 1024;
        assert_eq!(progress_line(12 * MB, 450 * MB, None), "12.0 MB of 450.0 MB");
        assert_eq!(
            progress_line(50 * MB, 450 * MB, Some(10.0 * MB as f64)),
            "50.0 MB of 450.0 MB \u{b7} 10.0 MB/s \u{b7} about 40 seconds left"
        );
        assert_eq!(time_left(2.0), "a few seconds left");
        assert_eq!(time_left(75.0), "about a minute left");
        assert_eq!(time_left(600.0), "about 10 minutes left");
        assert_eq!(time_left(4000.0), "about 1 h 6 min left");
    }

    #[test]
    fn a_sender_waits_for_the_receiver_at_the_end() {
        let p = Progress {
            device: "Pixel".into(),
            incoming: false,
            done: 10,
            total: 10,
            since: (Instant::now(), 0),
            window: None,
        };
        assert_eq!(p.heading(), "Sending to Pixel");
        let v = p.view();
        assert_eq!((v.percent, v.line.as_str()), (100, "Waiting for Pixel to finish saving\u{2026}"));
    }
}
