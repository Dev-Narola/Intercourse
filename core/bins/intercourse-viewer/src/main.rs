//! Shows a paired phone's camera on this PC (PRD F6.3); the core plays its
//! mic. Started from the tray ("Phone Camera"), or by hand:
//!
//! ```text
//! intercourse-viewer <device> [--front] [--480|--720|--1080] [--no-mic]
//! ```
//!
//! Keys: C switches front/back, 1/2/3 pick 480p/720p/1080p, M turns the mic
//! on/off, Esc closes. Closing the window stops the camera on the phone.
//!
//! Decoding happens here, not in the core, so its memory goes away with the window.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use ic_app::ipc::{default_name, Client};
use ic_proto::ipc::{CameraFeed, IpcReply, IpcRequest};
use ic_proto::{CameraOpts, Facing};
use minifb::{Key, KeyRepeat, ScaleMode, Window, WindowOptions};
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use tokio::sync::mpsc;

/// What the network thread tells the window.
enum Ui {
    Feed(CameraFeed),
    Failed(String),
}

struct Args {
    device: String,
    opts: CameraOpts,
    ipc: String,
}

fn main() {
    let Args { device, opts, ipc } = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e:#}\nuse: intercourse-viewer <device> [--front] [--480|--720|--1080] [--no-mic] [--ipc <name>]");
            std::process::exit(2);
        }
    };
    let (ui_tx, ui_rx) = std_mpsc::channel::<Ui>();
    let (opts_tx, opts_rx) = mpsc::unbounded_channel::<CameraOpts>();
    let (name_tx, name_rx) = std_mpsc::channel::<String>();
    {
        let device = device.clone();
        std::thread::Builder::new()
            .name("ic-viewer-net".into())
            .spawn(move || network(&ipc, device, opts, ui_tx, opts_rx, name_tx))
            .expect("thread");
    }
    if let Err(e) = show(&device, opts, ui_rx, opts_tx, name_rx) {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
}

fn parse_args() -> Result<Args> {
    let mut opts = CameraOpts::default();
    let mut device = None;
    let mut ipc = default_name();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--ipc" => ipc = it.next().context("--ipc needs a name")?,
            "--front" => opts.facing = Facing::Front,
            "--back" => opts.facing = Facing::Back,
            "--480" => opts.height = 480,
            "--720" => opts.height = 720,
            "--1080" => opts.height = 1080,
            "--no-mic" => opts.mic = false,
            s if s.starts_with('-') => bail!("unknown option {s}"),
            _ => device = Some(a),
        }
    }
    Ok(Args { device: device.context("which device?")?, opts, ipc })
}

/// Talks to the core: opens the camera, passes frames to the window and
/// option changes to the core.
fn network(
    ipc: &str,
    device: String,
    opts: CameraOpts,
    ui: std_mpsc::Sender<Ui>,
    mut opts_rx: mpsc::UnboundedReceiver<CameraOpts>,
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
        let (mut feed, mut control) = c.watch_camera(&device, opts).await?;
        loop {
            tokio::select! {
                f = feed.next() => {
                    if ui.send(Ui::Feed(f?)).is_err() {
                        return Ok(()); // window closed
                    }
                }
                o = opts_rx.recv() => match o {
                    Some(o) => control.set_opts(o).await?,
                    None => return Ok(()),
                },
            }
        }
    });
    if let Err(e) = result {
        let _ = ui.send(Ui::Failed(format!("{e:#}")));
    }
}

#[derive(Clone)]
enum Status {
    Waiting,
    Live,
    Stopped(String),
}

fn show(
    device: &str,
    mut opts: CameraOpts,
    ui: std_mpsc::Receiver<Ui>,
    opts_tx: mpsc::UnboundedSender<CameraOpts>,
    name_rx: std_mpsc::Receiver<String>,
) -> Result<()> {
    let mut window = Window::new(
        "Intercourse Camera",
        960,
        540,
        WindowOptions { resize: true, scale_mode: ScaleMode::AspectRatioStretch, ..WindowOptions::default() },
    )
    .context("can't open a window")?;
    window.set_target_fps(60);
    window.set_background_color(0, 0, 0);

    let mut name = device.to_string();
    let mut status = Status::Waiting;
    let mut decoder = Decoder::new().context("no H.264 decoder")?;
    // Shown until the first picture: a dark frame.
    let (mut width, mut height) = (16usize, 9usize);
    let mut picture = vec![0x1c1c1e_u32; width * height];
    // Decoded but not yet turned upright (phone held sideways).
    let mut sideways = Vec::new();
    let mut title = String::new();
    let mut frames = 0u32;
    let mut fps_since = Instant::now();
    let mut fps = 0u32;

    while window.is_open() && !window.is_key_down(Key::Escape) {
        if let Ok(n) = name_rx.try_recv() {
            name = n;
        }
        // Everything that arrived: decode all (later frames depend on earlier
        // ones), show the newest.
        let mut fresh = false;
        loop {
            match ui.try_recv() {
                Ok(Ui::Feed(CameraFeed::Waiting)) => status = Status::Waiting,
                Ok(Ui::Feed(CameraFeed::Started { .. })) => {
                    status = Status::Live;
                    decoder = Decoder::new().context("no H.264 decoder")?;
                }
                Ok(Ui::Feed(CameraFeed::Frame { data, rotation, .. })) => match decoder.decode(&data) {
                    Ok(Some(yuv)) => {
                        let (w, h) = yuv.dimensions();
                        picture.resize(w * h, 0);
                        if rotation % 360 == 0 {
                            yuv_to_rgb(&yuv, &mut picture);
                            (width, height) = (w, h);
                        } else {
                            sideways.resize(w * h, 0);
                            yuv_to_rgb(&yuv, &mut sideways);
                            (width, height) = rotate(&sideways, w, h, rotation, &mut picture);
                        }
                        fresh = true;
                        frames += 1;
                    }
                    Ok(None) => {}
                    Err(_) => {} // a damaged frame: the next keyframe fixes it
                },
                Ok(Ui::Feed(CameraFeed::Stopped { message })) => status = Status::Stopped(message),
                Ok(Ui::Failed(message)) => status = Status::Stopped(message),
                Err(std_mpsc::TryRecvError::Empty) => break,
                Err(std_mpsc::TryRecvError::Disconnected) => break,
            }
        }
        if fps_since.elapsed() >= Duration::from_secs(1) {
            fps = frames;
            frames = 0;
            fps_since = Instant::now();
        }

        // Controls.
        let mut changed = false;
        if window.is_key_pressed(Key::C, KeyRepeat::No) {
            opts.facing = if opts.facing == Facing::Back { Facing::Front } else { Facing::Back };
            changed = true;
        }
        for (key, h) in [(Key::Key1, 480), (Key::Key2, 720), (Key::Key3, 1080)] {
            if window.is_key_pressed(key, KeyRepeat::No) && opts.height != h {
                opts.height = h;
                changed = true;
            }
        }
        if window.is_key_pressed(Key::M, KeyRepeat::No) {
            opts.mic = !opts.mic;
            changed = true;
        }
        if changed {
            let _ = opts_tx.send(opts);
        }

        let t = make_title(&name, &status, opts, fps);
        if t != title {
            window.set_title(&t);
            title = t;
        }
        if fresh || !matches!(status, Status::Live) {
            window.update_with_buffer(&picture, width, height).context("can't draw")?;
        } else {
            window.update();
        }
    }
    Ok(())
}

fn make_title(name: &str, status: &Status, opts: CameraOpts, fps: u32) -> String {
    match status {
        Status::Waiting => format!("{name} Camera — waiting… (allow it on {name})"),
        Status::Stopped(m) => format!("{name} Camera — {m}"),
        Status::Live => {
            let side = if opts.facing == Facing::Back { "Back" } else { "Front" };
            let mic = if opts.mic { "Mic on" } else { "Mic off" };
            format!(
                "{name} Camera — {side} · {}p · {fps} fps · {mic}    (C camera · 1/2/3 quality · M mic)",
                opts.height
            )
        }
    }
}

/// BT.601 limited range, integer math, straight into the window's 0RGB pixels.
fn yuv_to_rgb(yuv: &impl YUVSource, out: &mut [u32]) {
    let (w, h) = yuv.dimensions();
    let (sy, su, sv) = yuv.strides();
    let (y, u, v) = (yuv.y(), yuv.u(), yuv.v());
    for row in 0..h {
        let yr = &y[row * sy..row * sy + w];
        let ur = &u[(row / 2) * su..];
        let vr = &v[(row / 2) * sv..];
        let o = &mut out[row * w..row * w + w];
        for col in 0..w {
            let c = (yr[col] as i32 - 16).max(0) * 298;
            let d = ur[col / 2] as i32 - 128;
            let e = vr[col / 2] as i32 - 128;
            let r = ((c + 409 * e + 128) >> 8).clamp(0, 255) as u32;
            let g = ((c - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u32;
            let b = ((c + 516 * d + 128) >> 8).clamp(0, 255) as u32;
            o[col] = (r << 16) | (g << 8) | b;
        }
    }
}

/// Turns a `w`×`h` picture `rotation` degrees clockwise into `out` (same
/// number of pixels) and returns its new size.
fn rotate(src: &[u32], w: usize, h: usize, rotation: u16, out: &mut [u32]) -> (usize, usize) {
    match rotation % 360 {
        90 => {
            for (y, row) in src.chunks_exact(w).enumerate() {
                for (x, &p) in row.iter().enumerate() {
                    out[x * h + (h - 1 - y)] = p;
                }
            }
            (h, w)
        }
        180 => {
            for (i, &p) in src.iter().enumerate() {
                out[w * h - 1 - i] = p;
            }
            (w, h)
        }
        270 => {
            for (y, row) in src.chunks_exact(w).enumerate() {
                for (x, &p) in row.iter().enumerate() {
                    out[(w - 1 - x) * h + y] = p;
                }
            }
            (h, w)
        }
        _ => {
            out.copy_from_slice(src);
            (w, h)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_turn_upright() {
        // 3×2:  a b c
        //       d e f
        let src = [1, 2, 3, 4, 5, 6];
        let mut out = [0; 6];
        assert_eq!(rotate(&src, 3, 2, 90, &mut out), (2, 3));
        assert_eq!(out, [4, 1, 5, 2, 6, 3], "d a / e b / f c");
        assert_eq!(rotate(&src, 3, 2, 180, &mut out), (3, 2));
        assert_eq!(out, [6, 5, 4, 3, 2, 1]);
        assert_eq!(rotate(&src, 3, 2, 270, &mut out), (2, 3));
        assert_eq!(out, [3, 6, 2, 5, 1, 4], "c f / b e / a d");
        assert_eq!(rotate(&src, 3, 2, 0, &mut out), (3, 2));
        assert_eq!(out, src);
    }

    struct Flat {
        y: Vec<u8>,
        u: Vec<u8>,
        v: Vec<u8>,
    }

    impl YUVSource for Flat {
        fn dimensions(&self) -> (usize, usize) {
            (4, 2)
        }
        fn strides(&self) -> (usize, usize, usize) {
            (4, 2, 2)
        }
        fn y(&self) -> &[u8] {
            &self.y
        }
        fn u(&self) -> &[u8] {
            &self.u
        }
        fn v(&self) -> &[u8] {
            &self.v
        }
    }

    /// The real path: an encoded H.264 stream (as a phone sends it) decodes
    /// to the right size and colors.
    #[test]
    fn decodes_an_h264_stream() {
        use openh264::encoder::Encoder;
        use openh264::formats::{RgbSliceU8, YUVBuffer};
        let (w, h) = (64usize, 48usize);
        let rgb: Vec<u8> = [200u8, 40, 40].repeat(w * h);
        let frame = YUVBuffer::from_rgb8_source(RgbSliceU8::new(&rgb, (w, h)));
        let mut enc = Encoder::new().unwrap();
        let mut dec = Decoder::new().unwrap();
        let mut out = vec![0u32; w * h];
        let mut decoded = 0;
        for _ in 0..5 {
            let access_unit = enc.encode(&frame).unwrap().to_vec();
            assert_eq!(access_unit[..4], [0, 0, 0, 1], "Annex-B");
            if let Ok(Some(pic)) = dec.decode(&access_unit) {
                assert_eq!(pic.dimensions(), (w, h));
                yuv_to_rgb(&pic, &mut out);
                decoded += 1;
            }
        }
        assert!(decoded >= 4, "decoded {decoded} of 5");
        let p = out[w * h / 2 + w / 2];
        let (r, g, b) = ((p >> 16) as i32, ((p >> 8) & 0xff) as i32, (p & 0xff) as i32);
        assert!((r - 200).abs() < 16 && (g - 40).abs() < 16 && (b - 40).abs() < 16, "{p:06x}");
    }

    #[test]
    fn colors_convert() {
        let px = |y: u8, u: u8, v: u8| {
            let f = Flat { y: vec![y; 8], u: vec![u; 2], v: vec![v; 2] };
            let mut out = vec![0u32; 8];
            yuv_to_rgb(&f, &mut out);
            out[5]
        };
        assert_eq!(px(16, 128, 128), 0x000000, "black");
        assert_eq!(px(235, 128, 128), 0xffffff, "white");
        let red = px(81, 90, 240);
        assert!(red >> 16 > 0xf0 && (red >> 8) & 0xff < 0x10 && red & 0xff < 0x10, "red: {red:06x}");
    }
}
