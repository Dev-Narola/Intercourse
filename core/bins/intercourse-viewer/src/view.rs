//! The viewer window: a phone's camera, or another device's screen.
//!
//! Both: F switches between fit-to-window and actual size, F11 goes full
//! screen (Esc comes back), Esc closes. Camera: C front/back, 1/2/3 quality,
//! M mic. Screen: 1-9 pick a monitor (0 the main one), Q 720p/1080p.

use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use ic_proto::ipc::CameraFeed;
use ic_proto::{CameraOpts, Facing, ScreenOpts};
use minifb::{Key, KeyRepeat, ScaleMode, Window, WindowOptions};
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use tokio::sync::mpsc;

/// What the network thread tells the window.
pub enum Ui {
    Feed(CameraFeed),
    Failed(String),
}

/// What the window shows, with the options the user can change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Watching {
    Camera(CameraOpts),
    Screen(ScreenOpts),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fit {
    /// The picture fills the window, same shape.
    Window,
    /// One picture pixel per screen pixel.
    Actual,
    /// The whole monitor, no frame.
    Full,
}

#[derive(Clone)]
enum Status {
    Waiting,
    Live,
    Stopped(String),
}

/// A monitor's rectangle, in physical pixels.
#[derive(Clone, Copy)]
struct Area {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
}

/// The monitor the window is on (the main one if unsure).
fn monitor_at(x: isize, y: isize) -> Area {
    #[cfg(windows)]
    {
        use ic_platform_windows::capture;
        let list = capture::monitors();
        let (x, y) = (x as i32, y as i32);
        let hit =
            list.iter().find(|m| x >= m.left && x < m.left + m.width && y >= m.top && y < m.top + m.height);
        if let Some(m) = hit.copied().or_else(|| capture::pick(&list, 0)) {
            return Area { left: m.left, top: m.top, width: m.width, height: m.height };
        }
    }
    let _ = (x, y);
    Area { left: 0, top: 0, width: 1920, height: 1080 }
}

fn open(fit: Fit, picture: (usize, usize), at: (isize, isize)) -> Result<Window> {
    let screen = monitor_at(at.0 + 40, at.1 + 40);
    let (w, h, opts) = match fit {
        Fit::Window => (
            960,
            540,
            WindowOptions {
                resize: true,
                scale_mode: ScaleMode::AspectRatioStretch,
                ..WindowOptions::default()
            },
        ),
        Fit::Actual => (
            picture.0.clamp(320, (screen.width - 40).max(320) as usize),
            picture.1.clamp(180, (screen.height - 100).max(180) as usize),
            WindowOptions { resize: true, scale_mode: ScaleMode::Center, ..WindowOptions::default() },
        ),
        Fit::Full => (
            screen.width.max(320) as usize,
            screen.height.max(180) as usize,
            WindowOptions {
                borderless: true,
                title: false,
                topmost: true,
                scale_mode: ScaleMode::AspectRatioStretch,
                ..WindowOptions::default()
            },
        ),
    };
    let mut window = Window::new("Intercourse", w, h, opts).context("can't open a window")?;
    match fit {
        Fit::Full => window.set_position(screen.left as isize, screen.top as isize),
        _ if at != (0, 0) => window.set_position(at.0, at.1),
        _ => {}
    }
    window.set_target_fps(60);
    window.set_background_color(0, 0, 0);
    Ok(window)
}

pub fn show(
    device: &str,
    mut what: Watching,
    ui: std_mpsc::Receiver<Ui>,
    want_tx: mpsc::UnboundedSender<Watching>,
    name_rx: std_mpsc::Receiver<String>,
) -> Result<()> {
    let mut fit = Fit::Window;
    // Where the framed window was, to go back there after full screen.
    let mut framed_at = (0isize, 0isize);
    let mut window = open(fit, (960, 540), framed_at)?;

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
    let mut redraw = true;

    while window.is_open() {
        if window.is_key_pressed(Key::Escape, KeyRepeat::No) {
            if fit != Fit::Full {
                break;
            }
            fit = Fit::Window;
            window = open(fit, (width, height), framed_at)?;
            redraw = true;
        }
        if let Ok(n) = name_rx.try_recv() {
            name = n;
        }
        // Everything that arrived: decode all (later frames depend on earlier
        // ones), show the newest.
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
                        redraw = true;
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

        // How it's shown.
        let next_fit = if window.is_key_pressed(Key::F11, KeyRepeat::No) {
            Some(if fit == Fit::Full { Fit::Window } else { Fit::Full })
        } else if window.is_key_pressed(Key::F, KeyRepeat::No) {
            Some(if fit == Fit::Actual { Fit::Window } else { Fit::Actual })
        } else {
            None
        };
        if let Some(next) = next_fit {
            if fit != Fit::Full {
                framed_at = window.get_position();
            }
            fit = next;
            window = open(fit, (width, height), framed_at)?;
            title.clear();
            redraw = true;
        }

        // What is shown.
        if let Some(changed) = controls(&window, what) {
            what = changed;
            let _ = want_tx.send(what);
        }

        let t = make_title(&name, &status, what, (width, height), fps);
        if t != title {
            window.set_title(&t);
            title = t;
        }
        if redraw || !matches!(status, Status::Live) {
            window.update_with_buffer(&picture, width, height).context("can't draw")?;
            redraw = false;
        } else {
            window.update();
        }
    }
    Ok(())
}

/// Keys that change what the device sends.
fn controls(window: &Window, what: Watching) -> Option<Watching> {
    let pressed = |k| window.is_key_pressed(k, KeyRepeat::No);
    match what {
        Watching::Camera(mut opts) => {
            let before = opts;
            if pressed(Key::C) {
                opts.facing = if opts.facing == Facing::Back { Facing::Front } else { Facing::Back };
            }
            for (key, h) in [(Key::Key1, 480), (Key::Key2, 720), (Key::Key3, 1080)] {
                if pressed(key) {
                    opts.height = h;
                }
            }
            if pressed(Key::M) {
                opts.mic = !opts.mic;
            }
            (opts != before).then_some(Watching::Camera(opts))
        }
        Watching::Screen(mut opts) => {
            let before = opts;
            let digits = [
                Key::Key0,
                Key::Key1,
                Key::Key2,
                Key::Key3,
                Key::Key4,
                Key::Key5,
                Key::Key6,
                Key::Key7,
                Key::Key8,
                Key::Key9,
            ];
            for (n, key) in digits.into_iter().enumerate() {
                if pressed(key) {
                    opts.monitor = n as u8;
                }
            }
            if pressed(Key::Q) {
                opts.max_height = if opts.max_height > 720 { 720 } else { 1080 };
            }
            (opts != before).then_some(Watching::Screen(opts))
        }
    }
}

fn make_title(name: &str, status: &Status, what: Watching, size: (usize, usize), fps: u32) -> String {
    let thing = match what {
        Watching::Camera(_) => "Camera",
        Watching::Screen(_) => "Screen",
    };
    match status {
        Status::Waiting => format!("{name} {thing} — waiting… (allow it on {name})"),
        Status::Stopped(m) => format!("{name} {thing} — {m}"),
        Status::Live => match what {
            Watching::Camera(opts) => {
                let side = if opts.facing == Facing::Back { "Back" } else { "Front" };
                let mic = if opts.mic { "Mic on" } else { "Mic off" };
                format!(
                    "{name} Camera — {side} · {}p · {fps} fps · {mic}    (C camera · 1/2/3 quality · M mic · F size · F11 full screen)",
                    opts.height
                )
            }
            Watching::Screen(opts) => {
                let monitor = match opts.monitor {
                    0 => "Main monitor".to_string(),
                    n => format!("Monitor {n}"),
                };
                format!(
                    "{name} Screen — {monitor} · {}×{} · {fps} fps    (1–9 monitor · Q quality · F size · F11 full screen)",
                    size.0, size.1
                )
            }
        },
    }
}

/// BT.601 limited range, integer math, straight into the window's 0RGB pixels.
pub fn yuv_to_rgb(yuv: &impl YUVSource, out: &mut [u32]) {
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
pub fn rotate(src: &[u32], w: usize, h: usize, rotation: u16, out: &mut [u32]) -> (usize, usize) {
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

    #[test]
    fn screen_titles_say_what_is_shown() {
        let opts = ScreenOpts { monitor: 2, ..Default::default() };
        let t = make_title("Laptop", &Status::Live, Watching::Screen(opts), (1920, 1080), 30);
        assert!(t.starts_with("Laptop Screen — Monitor 2 · 1920×1080 · 30 fps"), "{t}");
        let t = make_title("Laptop", &Status::Waiting, Watching::Screen(opts), (16, 9), 0);
        assert_eq!(t, "Laptop Screen — waiting… (allow it on Laptop)");
    }
}
