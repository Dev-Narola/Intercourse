//! A pretend phone, for trying the camera viewer without one. It pairs with
//! whatever asks (no questions) and, when its camera is wanted, streams an
//! H.264 test picture: moving bars, blue-ish for the back camera and
//! orange-ish for the front one.
//!
//! ```text
//! cargo run -p intercourse-viewer --example fake_phone -- <data dir> <port> [rotation]
//! intercourse-core --ipc <pc pipe> pair 127.0.0.1:<port>
//! intercourse-viewer --ipc <pc pipe> "Test Phone"
//! ```
//!
//! `rotation` (0, 90, 180 or 270) pretends the phone is held that way: the
//! viewer should turn the picture so its white band ends up along the top.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use ic_core::config::Config;
use ic_core::identity::PlainKeys;
use ic_core::{Node, NodeOptions};
use ic_proto::ipc::NodeEvent;
use ic_proto::{CameraOpts, Facing};
use openh264::encoder::{Encoder, FrameType};
use openh264::formats::{RgbSliceU8, YUVBuffer};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().init();
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().context("data dir?")?);
    let port: u16 = args.next().context("port?")?.parse()?;
    let rotation: u16 = args.next().map(|r| r.parse()).transpose()?.unwrap_or(0);
    std::fs::create_dir_all(&dir)?;
    let mut config = Config::load_or_create(&dir)?;
    config.name = "Test Phone".into();
    config.port = port;
    config.discovery = false;
    let node = Node::start(NodeOptions::new(dir, config, Box::new(PlainKeys))).await?;
    node.set_camera_source(true);
    println!("Test Phone listening on UDP {}", node.port());

    let mut events = node.subscribe();
    let mut running: Option<Arc<AtomicBool>> = None;
    loop {
        match events.recv().await? {
            NodeEvent::PairPrompt(p) => {
                println!("pairing with {}, code {}", p.device.name, p.code);
                node.pair_decision(p.pair_id, true)?;
            }
            NodeEvent::CameraWanted { device, opts: Some(opts), .. } => {
                if let Some(stop) = running.take() {
                    stop.store(true, Ordering::Relaxed);
                }
                let (w, h) = size(opts.height);
                node.camera_started(&device, w as u16, h as u16, false).await?;
                let stop = Arc::new(AtomicBool::new(false));
                running = Some(stop.clone());
                let node = node.clone();
                std::thread::spawn(move || stream(node, opts, w, h, rotation, stop));
            }
            NodeEvent::CameraWanted { device, opts: None, .. } => {
                if let Some(stop) = running.take() {
                    stop.store(true, Ordering::Relaxed);
                }
                node.camera_stopped(&device, None).await;
            }
            _ => {}
        }
    }
}

fn size(height: u16) -> (usize, usize) {
    match height {
        480 => (640, 480),
        1080 => (1920, 1080),
        _ => (1280, 720),
    }
}

/// The edge of the picture that is "up" once it's turned `rotation` degrees
/// clockwise: is (x, y) within the band along it?
fn in_top_band(x: usize, y: usize, w: usize, h: usize, rotation: u16) -> bool {
    let band = h.min(w) / 10;
    match rotation {
        90 => x < band,
        180 => y >= h - band,
        270 => x >= w - band,
        _ => y < band,
    }
}

/// Encodes and sends ~30 frames a second until told to stop.
fn stream(node: Node, opts: CameraOpts, w: usize, h: usize, rotation: u16, stop: Arc<AtomicBool>) {
    let mut enc = Encoder::new().expect("encoder");
    let tint: [u8; 3] = if opts.facing == Facing::Front { [255, 140, 40] } else { [40, 130, 255] };
    let start = Instant::now();
    let mut rgb = vec![0u8; w * h * 3];
    let mut n = 0u64;
    while !stop.load(Ordering::Relaxed) {
        let shift = (n as usize * 8) % w;
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 3;
                if in_top_band(x, y, w, h, rotation) {
                    rgb[i..i + 3].fill(235);
                    continue;
                }
                let bar = ((x + shift) / (w / 8)).is_multiple_of(2);
                let fade = (y * 255 / h) as u32;
                for c in 0..3 {
                    let base = if bar { tint[c] as u32 } else { 30 };
                    rgb[i + c] = (base * (255 - fade / 2) / 255) as u8;
                }
            }
        }
        let frame = YUVBuffer::from_rgb8_source(RgbSliceU8::new(&rgb, (w, h)));
        let Ok(bits) = enc.encode(&frame) else { break };
        let key = matches!(bits.frame_type(), FrameType::IDR | FrameType::I);
        if bits.frame_type() == FrameType::Skip {
            n += 1;
            continue;
        }
        let data = bits.to_vec();
        let pts = start.elapsed().as_micros() as u64;
        if node.video_frame(&data, pts, key, rotation) {
            enc.force_intra_frame();
        }
        n += 1;
        let next = start + Duration::from_millis(n * 33);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}
