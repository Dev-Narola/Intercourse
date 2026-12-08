//! Intercourse's video helper. Each job runs as a process of its own, so the
//! decoder's or encoder's memory goes away with it and the core stays small.
//!
//! ```text
//! intercourse-viewer <device> [--front] [--480|--720|--1080] [--no-mic]
//!     shows a paired phone's camera (PRD F6.3); the core plays its mic
//! intercourse-viewer --screen <device> [--monitor <n>] [--720|--1080]
//!     shows a paired device's screen (PRD F7)
//! intercourse-viewer --share <device> [--monitor <n>] [--height <lines>] [--fps <n>]
//!     shares this PC's screen; started by Intercourse once the user allowed it
//! ```
//!
//! All take `--ipc <name>` to reach a core other than the default one.
//! Closing a viewer stops the camera or screen on the other device. Keys: see
//! [`view`].

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod share;
mod view;

use std::sync::mpsc as std_mpsc;

use anyhow::{bail, Context, Result};
use ic_app::ipc::{default_name, Client};
use ic_proto::ipc::{IpcReply, IpcRequest};
use ic_proto::{CameraOpts, Facing, ScreenOpts};
use tokio::sync::mpsc;
use view::{Ui, Watching};

enum Job {
    Watch(Watching),
    Share(ScreenOpts),
}

struct Args {
    device: String,
    job: Job,
    ipc: String,
}

const USE: &str = "use: intercourse-viewer <device> [--front] [--480|--720|--1080] [--no-mic]\n\
    \x20    intercourse-viewer --screen <device> [--monitor <n>] [--720|--1080]\n\
    \x20    intercourse-viewer --share <device> [--monitor <n>] [--height <lines>] [--fps <n>]\n\
    \x20    (all: [--ipc <name>])";

fn main() {
    let Args { device, job, ipc } = match parse_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e:#}\n{USE}");
            std::process::exit(2);
        }
    };
    let result = match job {
        Job::Watch(what) => watch(ipc, device, what),
        #[cfg(windows)]
        Job::Share(opts) => share::run(&ipc, &device, opts),
        #[cfg(not(windows))]
        Job::Share(_) => Err(anyhow::anyhow!("screen sharing from this system isn't supported yet")),
    };
    if let Err(e) = result {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Args> {
    let mut camera = CameraOpts::default();
    let mut screen = ScreenOpts::default();
    let (mut watch_screen, mut share) = (false, false);
    let mut device = None;
    let mut ipc = default_name();
    let mut it = args;
    let number = |it: &mut dyn Iterator<Item = String>, what: &str| -> Result<u16> {
        it.next().and_then(|v| v.parse().ok()).with_context(|| format!("{what} needs a number"))
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "--ipc" => ipc = it.next().context("--ipc needs a name")?,
            "--screen" => watch_screen = true,
            "--share" => share = true,
            "--front" => camera.facing = Facing::Front,
            "--back" => camera.facing = Facing::Back,
            "--480" => camera.height = 480,
            "--720" => (camera.height, screen.max_height) = (720, 720),
            "--1080" => (camera.height, screen.max_height) = (1080, 1080),
            "--no-mic" => camera.mic = false,
            "--monitor" => screen.monitor = number(&mut it, "--monitor")?.min(9) as u8,
            "--height" => screen.max_height = number(&mut it, "--height")?.clamp(144, 2160),
            "--fps" => screen.fps = number(&mut it, "--fps")?.clamp(5, 60) as u8,
            s if s.starts_with('-') => bail!("unknown option {s}"),
            _ => device = Some(a),
        }
    }
    let job = match (watch_screen, share) {
        (true, true) => bail!("--screen or --share, not both"),
        (_, true) => Job::Share(screen),
        (true, _) => Job::Watch(Watching::Screen(screen)),
        _ => Job::Watch(Watching::Camera(camera)),
    };
    Ok(Args { device: device.context("which device?")?, job, ipc })
}

/// A viewer window, with the network on a thread of its own.
fn watch(ipc: String, device: String, what: Watching) -> Result<()> {
    #[cfg(windows)]
    ic_platform_windows::capture::dpi_aware();
    let (ui_tx, ui_rx) = std_mpsc::channel::<Ui>();
    let (want_tx, want_rx) = mpsc::unbounded_channel::<Watching>();
    let (name_tx, name_rx) = std_mpsc::channel::<String>();
    {
        let device = device.clone();
        std::thread::Builder::new()
            .name("ic-viewer-net".into())
            .spawn(move || network(&ipc, device, what, ui_tx, want_rx, name_tx))
            .context("no thread")?;
    }
    view::show(&device, what, ui_rx, want_tx, name_rx)
}

/// Talks to the core: opens the camera or screen, passes frames to the
/// window and option changes to the core.
fn network(
    ipc: &str,
    device: String,
    what: Watching,
    ui: std_mpsc::Sender<Ui>,
    mut want_rx: mpsc::UnboundedReceiver<Watching>,
    name_tx: std_mpsc::Sender<String>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return drop(ui.send(Ui::Failed(e.to_string()))),
    };
    let result: Result<()> = rt.block_on(async {
        // The device's display name, for the title.
        let mut c = Client::connect(ipc).await?;
        if let IpcReply::Devices(list) = c.call(&IpcRequest::Devices).await? {
            let q = device.to_lowercase();
            if let Some(d) =
                list.iter().find(|d| d.info.id.starts_with(&q) || d.info.name.to_lowercase() == q)
            {
                let _ = name_tx.send(d.info.name.clone());
            }
        }
        let (mut feed, mut control) = match what {
            Watching::Camera(opts) => c.watch_camera(&device, opts).await?,
            Watching::Screen(opts) => c.watch_screen(&device, opts).await?,
        };
        loop {
            tokio::select! {
                f = feed.next() => {
                    if ui.send(Ui::Feed(f?)).is_err() {
                        return Ok(()); // window closed
                    }
                }
                w = want_rx.recv() => match w {
                    Some(Watching::Camera(o)) => control.set_opts(o).await?,
                    Some(Watching::Screen(o)) => control.set_screen_opts(o).await?,
                    None => return Ok(()),
                },
            }
        }
    });
    if let Err(e) = result {
        let _ = ui.send(Ui::Failed(format!("{e:#}")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Args {
        parse_args(s.split_whitespace().map(String::from)).unwrap()
    }

    #[test]
    fn jobs_from_arguments() {
        let a = parse("Pixel --front --480");
        assert_eq!(a.device, "Pixel");
        assert!(
            matches!(a.job, Job::Watch(Watching::Camera(o)) if o.facing == Facing::Front && o.height == 480)
        );
        let a = parse("--screen Laptop --monitor 2 --720");
        let want = ScreenOpts { monitor: 2, max_height: 720, fps: 30 };
        assert!(matches!(a.job, Job::Watch(Watching::Screen(o)) if o == want));
        let a = parse("--share ab12 --height 1080 --fps 15 --ipc test");
        assert!(matches!(a.job, Job::Share(o) if o.max_height == 1080 && o.fps == 15 && o.monitor == 0));
        assert_eq!(a.ipc, "test");
        assert!(parse_args(["--screen", "--share", "x"].map(String::from).into_iter()).is_err());
        assert!(parse_args(["--fps"].map(String::from).into_iter()).is_err());
    }
}
