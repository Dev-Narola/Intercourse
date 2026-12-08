//! Starting the core: settings, the "already running" check, the node, the
//! clipboard and the local IPC endpoint.

use std::net::Ipv4Addr;
use std::path::PathBuf;

use anyhow::Result;
use ic_core::config::{default_data_dir, Config};
use ic_core::identity::KeyProtector;
use ic_core::{Node, NodeOptions};

use crate::ipc;

/// Overrides for one run (from the command line).
#[derive(Default, Clone, Debug)]
pub struct Settings {
    pub data: Option<PathBuf>,
    pub port: Option<u16>,
    pub beacon_port: Option<u16>,
    pub name: Option<String>,
    pub bind: Option<Ipv4Addr>,
    pub no_discovery: bool,
}

/// Another core already serves this user.
#[derive(Debug)]
pub struct AlreadyRunning;

impl std::fmt::Display for AlreadyRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Intercourse is already running for this user")
    }
}

impl std::error::Error for AlreadyRunning {}

/// `--data`, else `IC_DATA_DIR`, else the per-user default.
pub fn data_dir(opt: Option<PathBuf>) -> PathBuf {
    opt.or_else(|| std::env::var_os("IC_DATA_DIR").map(PathBuf::from)).unwrap_or_else(default_data_dir)
}

fn keys() -> Box<dyn KeyProtector> {
    #[cfg(windows)]
    {
        Box::new(ic_platform_windows::Dpapi)
    }
    #[cfg(not(windows))]
    {
        Box::new(ic_core::identity::PlainKeys)
    }
}

/// Copies on this PC go to paired devices; their copies land here.
#[cfg(windows)]
fn start_clipboard(node: &Node) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    match ic_platform_windows::WindowsClipboard::start(tx) {
        Ok(cb) => {
            node.set_clipboard_backend(std::sync::Arc::new(cb));
            let node = node.clone();
            tokio::spawn(async move {
                while let Some(text) = rx.recv().await {
                    node.local_clipboard_changed(text).await;
                }
            });
        }
        Err(e) => tracing::warn!("clipboard sync is unavailable: {e:#}"),
    }
}

/// Sound in and out, and this PC's state (headphones, battery, locked) for
/// the paired devices, checked every few seconds.
#[cfg(windows)]
fn start_audio_and_state(node: &Node) {
    use std::sync::Arc;
    use std::time::Duration;

    let mute = Arc::new(ic_platform_windows::sound::SpeakerMute::default());
    let audio = ic_audio::CpalAudio::new().with_mute(move |on| mute.set(on));
    node.set_audio_backend(Arc::new(audio));
    let node = node.clone();
    tokio::spawn(async move {
        loop {
            if let Ok(state) = tokio::task::spawn_blocking(ic_platform_windows::state::local_state).await {
                node.set_local_state(state);
            }
            // Monitors come and go.
            node.set_local_screen(ic_platform_windows::input::screen_info());
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
}

/// One mouse and keyboard: this PC's own go to the device next to it, and
/// other PCs' can control this one.
#[cfg(windows)]
fn start_input(node: &Node) {
    use ic_platform_windows::input;
    use std::sync::Arc;

    node.set_local_screen(input::screen_info());
    node.set_input_injector(Arc::new(input::SendInputInjector::default()));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    match input::start_capture(tx) {
        Ok(capture) => {
            node.set_input_capture(Arc::new(capture));
            let node = node.clone();
            tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    node.local_input(ev);
                }
            });
        }
        Err(e) => tracing::warn!("mouse sharing is unavailable: {e:#}"),
    }
}

/// Starts everything and serves local clients in the background. Fails with
/// [`AlreadyRunning`] if another core owns `ipc_name`.
pub async fn start(settings: Settings, ipc_name: &str) -> Result<Node> {
    let data_dir = data_dir(settings.data);
    std::fs::create_dir_all(&data_dir)?;

    // Claim the IPC endpoint first: it doubles as the "already running" check.
    let listener = match ipc::Listener::bind(ipc_name) {
        Ok(l) => l,
        Err(e) => {
            tracing::debug!("ipc endpoint taken: {e:#}");
            return Err(AlreadyRunning.into());
        }
    };

    let mut config = Config::load_or_create(&data_dir)?;
    if let Some(p) = settings.port {
        config.port = p;
    }
    if let Some(p) = settings.beacon_port {
        config.beacon_port = p;
    }
    if settings.no_discovery {
        config.discovery = false;
    }
    if let Some(name) = settings.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        config.name = name.to_string();
        let mut saved = Config::load_or_create(&data_dir)?;
        saved.name = config.name.clone();
        saved.save(&data_dir)?;
    }

    let mut node_opts = NodeOptions::new(data_dir, config, keys());
    if let Some(ip) = settings.bind {
        node_opts.bind_ip = ip;
    }
    let node = Node::start(node_opts).await?;
    #[cfg(windows)]
    start_clipboard(&node);
    #[cfg(windows)]
    start_audio_and_state(&node);
    #[cfg(windows)]
    start_input(&node);
    tokio::spawn(listener.serve(node.clone()));
    Ok(node)
}
