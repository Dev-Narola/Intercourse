//! Shares this PC's screen with a paired device (PRD F7): captures a monitor,
//! encodes it to H.264 and hands the frames to the core, which sends them.
//! Intercourse starts this after the user allowed it and ends it with
//! sharing; it also ends by itself once the core says sharing is over.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use ic_app::ipc::Client;
use ic_platform_windows::capture::{self, Capturer};
use ic_proto::ipc::IpcRequest;
use ic_proto::ScreenOpts;
use openh264::encoder::{
    BitRate, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, RateControlMode, UsageType,
};
use openh264::formats::{BgraSliceU8, YUVBuffer};
use openh264::OpenH264API;

/// Bits per second for a picture: enough for sharp text, scaled with size
/// and frame rate (about 6 Mbps at 1080p30, 3 Mbps at 720p30).
pub fn bitrate(width: usize, height: usize, fps: u32) -> u32 {
    let bps = (width * height) as f64 * fps as f64 * 0.1;
    (bps as u32).clamp(1_000_000, 10_000_000)
}

pub fn run(ipc: &str, device: &str, opts: ScreenOpts) -> Result<()> {
    capture::dpi_aware();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    rt.block_on(async {
        let mut c = Client::connect(ipc).await.context("Intercourse isn't running")?;
        if let Err(e) = share(&mut c, device, opts).await {
            // Tell the viewer why, then stop.
            let message = Some(format!("Sharing stopped: {e:#}"));
            let _ = c.call(&IpcRequest::ScreenStopped { device: device.to_string(), message }).await;
            return Err(e);
        }
        Ok(())
    })
}

async fn share(c: &mut Client, device: &str, opts: ScreenOpts) -> Result<()> {
    let monitors = capture::monitors();
    let monitor = capture::pick(&monitors, opts.monitor).context("no monitor to share")?;
    let mut cap = Capturer::new(monitor, opts.max_height.into())?;
    let (w, h) = (cap.width, cap.height);
    let fps = u32::from(opts.fps.clamp(5, 60));
    let config = EncoderConfig::new()
        .usage_type(UsageType::ScreenContentRealTime)
        .rate_control_mode(RateControlMode::Bitrate)
        .bitrate(BitRate::from_bps(bitrate(w, h, fps)))
        .max_frame_rate(FrameRate::from_hz(fps as f32))
        // A keyframe now and then, so a viewer that lost one recovers anyway.
        .intra_frame_period(IntraFramePeriod::from_num_frames(fps * 5))
        .skip_frames(true);
    let mut enc = Encoder::with_api_config(OpenH264API::from_source(), config).context("no H.264 encoder")?;

    c.call(&IpcRequest::ScreenStarted { device: device.to_string(), width: w as u16, height: h as u16 })
        .await?;

    // Grabbing a frame (GDI reads it back from the graphics card) takes about
    // as long as encoding one, so the two overlap: a thread captures while
    // this loop encodes and sends the frame before. At most three pictures
    // exist at once, and they're reused.
    let start = Instant::now();
    let (full_tx, mut full) = tokio::sync::mpsc::channel::<(Instant, YUVBuffer)>(1);
    let (empty_tx, empty) = std::sync::mpsc::channel::<YUVBuffer>();
    std::thread::Builder::new().name("capture".into()).spawn(move || {
        let period = Duration::from_secs(1) / fps;
        let mut next = Instant::now();
        loop {
            // A grab fails on the secure desktop (UAC, lock screen): the
            // viewer keeps the last picture until it's back.
            if let Ok(px) = cap.grab() {
                let at = Instant::now();
                let mut yuv = empty.try_recv().unwrap_or_else(|_| YUVBuffer::new(w, h));
                yuv.read_bgra8(BgraSliceU8::new(px, (w, h)));
                if full_tx.blocking_send((at, yuv)).is_err() {
                    return; // sharing ended
                }
            } else if full_tx.is_closed() {
                return;
            }
            next += period;
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else {
                next = now; // slower than asked: don't try to catch up
            }
        }
    })?;

    while let Some((at, yuv)) = full.recv().await {
        let au = enc.encode(&yuv).context("encoding failed")?;
        let key = matches!(au.frame_type(), FrameType::IDR | FrameType::I);
        let data = au.to_vec();
        let _ = empty_tx.send(yuv);
        if data.is_empty() {
            continue; // the encoder skipped it to keep to the bitrate
        }
        let pts = at.saturating_duration_since(start).as_micros() as u64;
        match c.screen_frame(pts, key, data).await {
            Ok(true) => enc.force_intra_frame(),
            Ok(false) => {}
            // Sharing ended (Stop, the viewer closed, disconnected).
            Err(_) => return Ok(()),
        }
    }
    anyhow::bail!("the screen capture stopped")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitrates_follow_size() {
        assert_eq!(bitrate(1920, 1080, 30), 6_220_800);
        assert_eq!(bitrate(1280, 720, 30), 2_764_800);
        assert_eq!(bitrate(320, 180, 5), 1_000_000, "a floor for sharp text");
        assert_eq!(bitrate(3840, 2160, 60), 10_000_000, "a ceiling for the network");
    }

    /// The real pipeline on this PC: capture, encode, decode back.
    #[test]
    fn a_captured_screen_encodes_and_decodes() {
        use openh264::decoder::Decoder;
        use openh264::formats::YUVSource;
        capture::dpi_aware();
        let list = capture::monitors();
        let mut cap = Capturer::new(capture::pick(&list, 0).unwrap(), 360).unwrap();
        let (w, h) = (cap.width, cap.height);
        let config = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .bitrate(BitRate::from_bps(bitrate(w, h, 30)))
            .max_frame_rate(FrameRate::from_hz(30.0));
        let mut enc = Encoder::with_api_config(OpenH264API::from_source(), config).unwrap();
        let mut dec = Decoder::new().unwrap();
        let mut yuv = YUVBuffer::new(w, h);
        let Ok(px) = cap.grab() else { return }; // no desktop in this session
        yuv.read_bgra8(BgraSliceU8::new(px, (w, h)));
        let au = enc.encode(&yuv).unwrap();
        assert!(matches!(au.frame_type(), FrameType::IDR | FrameType::I), "starts with a keyframe");
        let data = au.to_vec();
        let pic = dec.decode(&data).unwrap().expect("a picture");
        assert_eq!(pic.dimensions(), (w, h));
    }
}
