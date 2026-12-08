//! `intercourse-core`: the always-on background process (`run`) plus a small
//! command line that talks to it over local IPC.

mod cli;
mod ipc;

use std::net::Ipv4Addr;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use ic_core::config::{default_data_dir, Config};
use ic_core::identity::KeyProtector;
use ic_core::{Node, NodeOptions};

const USAGE: &str = "\
Intercourse - connect your own devices.

Usage: intercourse-core [options] [command]

Commands:
  run                  Start Intercourse (default)
  status               Show this device and its connections
  devices              List paired and nearby devices
  discover             Look for devices on this network
  pair <name|IP>       Pair with a nearby device (compare the 6-digit code)
  accept [number]      Accept a pairing started on another device
  reject [number]      Decline a pairing
  unpair <device>      Remove a paired device
  rename <name>        Change this device's name
  clipboard on|off     Share copied text with paired devices
  send <device> <path>...  Send files or folders
  accept-files [number]    Accept files another device is offering
  reject-files [number]    Decline them
  watch                Print what happens, live

Options (for `run`):
  --data <dir>         Data folder (default: %APPDATA%\\Intercourse)
  --port <n>           QUIC port (default 47801)
  --beacon-port <n>    Discovery port (default 47800)
  --name <name>        Device name
  --no-discovery       Don't announce or look for devices
  --bind <ip>          Listen on one IPv4 address only (e.g. 127.0.0.1 for tests)
  -v, --verbose        More logging
Options (all):
  --ipc <name>         Local endpoint name (to run two cores for testing)
";

#[derive(Default)]
struct Opts {
    data: Option<PathBuf>,
    port: Option<u16>,
    beacon_port: Option<u16>,
    name: Option<String>,
    ipc: Option<String>,
    bind: Option<Ipv4Addr>,
    no_discovery: bool,
    verbose: bool,
}

enum Command {
    Run,
    Status,
    Devices,
    Discover,
    Pair(String),
    Decide(Option<u64>, bool),
    Unpair(String),
    Rename(String),
    Clipboard(bool),
    Send(String, Vec<String>),
    FileDecide(Option<u64>, bool),
    Watch,
    Help,
    Version,
}

fn parse(args: Vec<String>) -> Result<(Opts, Command)> {
    let mut opts = Opts::default();
    let mut words = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| it.next().with_context(|| format!("{flag} needs a value"));
        match a.as_str() {
            "--data" => opts.data = Some(PathBuf::from(value("--data")?)),
            "--port" => opts.port = Some(value("--port")?.parse().context("bad --port")?),
            "--beacon-port" => {
                opts.beacon_port = Some(value("--beacon-port")?.parse().context("bad --beacon-port")?)
            }
            "--name" => opts.name = Some(value("--name")?),
            "--ipc" => opts.ipc = Some(value("--ipc")?),
            "--bind" => opts.bind = Some(value("--bind")?.parse().context("bad --bind address")?),
            "--no-discovery" => opts.no_discovery = true,
            "-v" | "--verbose" => opts.verbose = true,
            "-h" | "--help" => return Ok((opts, Command::Help)),
            "-V" | "--version" => return Ok((opts, Command::Version)),
            s if s.starts_with('-') => bail!("unknown option {s}"),
            _ => words.push(a),
        }
    }
    let arg = |i: usize, what: &str| words.get(i).cloned().with_context(|| format!("missing {what}"));
    let number = |i: usize| -> Result<Option<u64>> {
        words.get(i).map(|s| s.parse::<u64>().context("the pairing number must be digits")).transpose()
    };
    let cmd = match words.first().map(String::as_str) {
        None | Some("run") => Command::Run,
        Some("status") => Command::Status,
        Some("devices") | Some("ls") => Command::Devices,
        Some("discover") | Some("scan") => Command::Discover,
        Some("pair") => Command::Pair(arg(1, "device name or IP")?),
        Some("accept") => Command::Decide(number(1)?, true),
        Some("reject") | Some("decline") => Command::Decide(number(1)?, false),
        Some("unpair") | Some("remove") => Command::Unpair(arg(1, "device")?),
        Some("rename") => Command::Rename(words[1..].join(" ")),
        Some("clipboard") => match words.get(1).map(String::as_str) {
            Some("on") => Command::Clipboard(true),
            Some("off") => Command::Clipboard(false),
            _ => bail!("use: clipboard on | clipboard off"),
        },
        Some("send") => {
            let device = arg(1, "device")?;
            let paths = words[2..].to_vec();
            if paths.is_empty() {
                bail!("missing files to send");
            }
            Command::Send(device, paths)
        }
        Some("accept-files") | Some("receive") => Command::FileDecide(number(1)?, true),
        Some("reject-files") => Command::FileDecide(number(1)?, false),
        Some("watch") => Command::Watch,
        Some("help") => Command::Help,
        Some(other) => bail!("unknown command \"{other}\""),
    };
    Ok((opts, cmd))
}

fn main() {
    let (opts, cmd) = match parse(std::env::args().skip(1).collect()) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e:#}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("could not start the async runtime");
    let ipc = opts.ipc.clone().unwrap_or_else(ipc::default_name);
    let result = rt.block_on(async move {
        match cmd {
            Command::Run => run(opts, &ipc).await,
            Command::Status => cli::status(&ipc).await,
            Command::Devices => cli::devices(&ipc).await,
            Command::Discover => cli::discover(&ipc).await,
            Command::Pair(target) => cli::pair(&ipc, &target).await,
            Command::Decide(id, accept) => cli::decide(&ipc, id, accept).await,
            Command::Unpair(device) => cli::unpair(&ipc, &device).await,
            Command::Rename(name) => cli::rename(&ipc, &name).await,
            Command::Clipboard(on) => cli::clipboard(&ipc, on).await,
            Command::Send(device, paths) => cli::send(&ipc, &device, &paths).await,
            Command::FileDecide(id, accept) => cli::file_decide(&ipc, id, accept).await,
            Command::Watch => cli::watch(&ipc).await,
            Command::Help => {
                print!("{USAGE}");
                Ok(())
            }
            Command::Version => {
                println!("intercourse-core {}", env!("CARGO_PKG_VERSION"));
                Ok(())
            }
        }
    });
    if let Err(e) = result {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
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

async fn run(opts: Opts, ipc_name: &str) -> Result<()> {
    tracing_subscriber::fmt()
        .with_max_level(if opts.verbose { tracing::Level::DEBUG } else { tracing::Level::INFO })
        .with_target(false)
        .with_ansi(!cfg!(windows))
        .init();

    let data_dir = opts
        .data
        .or_else(|| std::env::var_os("IC_DATA_DIR").map(PathBuf::from))
        .unwrap_or_else(default_data_dir);
    std::fs::create_dir_all(&data_dir)?;
    let mut config = Config::load_or_create(&data_dir)?;
    if let Some(p) = opts.port {
        config.port = p;
    }
    if let Some(p) = opts.beacon_port {
        config.beacon_port = p;
    }
    if opts.no_discovery {
        config.discovery = false;
    }
    if let Some(name) = opts.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        config.name = name.to_string();
        let mut saved = Config::load_or_create(&data_dir)?;
        saved.name = config.name.clone();
        saved.save(&data_dir)?;
    }

    // Claim the IPC endpoint first: it doubles as the "already running" check.
    let listener = ipc::Listener::bind(ipc_name)?;
    let mut node_opts = NodeOptions::new(data_dir, config, keys());
    if let Some(ip) = opts.bind {
        node_opts.bind_ip = ip;
    }
    let node = Node::start(node_opts).await?;
    #[cfg(windows)]
    start_clipboard(&node);
    tokio::spawn(listener.serve(node.clone()));

    let s = node.status();
    let addrs = if s.addrs.is_empty() { "no network yet".into() } else { s.addrs.join(", ") };
    println!("Intercourse is running as \"{}\" ({addrs}, UDP {}).", s.device.name, s.port);
    println!("Press Ctrl+C to stop. In another terminal: intercourse-core help");

    tokio::signal::ctrl_c().await?;
    println!("Stopping...");
    node.shutdown().await;
    Ok(())
}
