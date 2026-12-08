//! Shares this PC's screen with a paired device (PRD F7): captures a monitor,
//! encodes it to H.264 and hands the frames to the core, which sends them.
//! Intercourse starts this after the user allowed it and ends it with
//! sharing; it also ends by itself once the core says sharing is over.
//!
//! When the network drops frames, the bitrate backs off, and it creeps back
//! up once the network keeps up ([`Adaptive`], PRD F7.6). If even the lowest
//! bitrate is too much at 1080 lines, sharing goes on at 720.

use std::os::raw::{c_int, c_void};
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

/// Lines to fall back to when 1080 is too much for the network.
const FEWER_LINES: u16 = 720;

/// Bits per second for a picture: enough for sharp text, scaled with size
/// and frame rate (about 6 Mbps at 1080p30, 3 Mbps at 720p30).
pub fn bitrate(width: usize, height: usize, fps: u32) -> u32 {
    let bps = (width * height) as f64 * fps as f64 * 0.1;
    (bps as u32).clamp(1_000_000, 10_000_000)
}

/// A bitrate that backs off quickly when the network drops frames and creeps
/// back up while it keeps up: a busy 2.4 GHz hotspot gets fewer bits, a quiet
/// 5 GHz Wi-Fi the full rate. The phone app's sharer follows the same rule.
#[derive(Debug)]
pub struct Adaptive {
    full: u32,
    now: u32,
    last_cut: Option<Instant>,
    calm_since: Instant,
    /// Seconds spent dropping frames at the lowest bitrate.
    stuck: u32,
}

impl Adaptive {
    /// At most one cut a second: the network needs a moment to drain.
    const CUT_EVERY: Duration = Duration::from_secs(1);
    /// This long without dropped frames before trying more bits.
    const CALM_FOR: Duration = Duration::from_secs(8);

    pub fn new(full: u32, at: Instant) -> Adaptive {
        Adaptive { full, now: full, last_cut: None, calm_since: at, stuck: 0 }
    }

    #[cfg(test)]
    fn bitrate(&self) -> u32 {
        self.now
    }

    fn lowest(&self) -> u32 {
        self.full / 4
    }

    /// After a frame was handed over: the bitrate to switch to, if it changes.
    pub fn after(&mut self, congested: bool, at: Instant) -> Option<u32> {
        if congested {
            self.calm_since = at;
            if self.last_cut.is_some_and(|t| at.duration_since(t) < Self::CUT_EVERY) {
                return None;
            }
            self.last_cut = Some(at);
            if self.now <= self.lowest() {
                self.stuck += 1;
                return None;
            }
            self.now = (self.now * 7 / 10).max(self.lowest());
            return Some(self.now);
        }
        if self.now < self.full && at.duration_since(self.calm_since) >= Self::CALM_FOR {
            self.calm_since = at;
            self.stuck = 0;
            self.now = (self.now * 5 / 4).min(self.full);
            return Some(self.now);
        }
        None
    }

    /// Still dropping frames at the lowest bitrate after a few seconds: fewer
    /// lines look better than a picture that keeps breaking up.
    pub fn too_slow(&self) -> bool {
        self.stuck >= 5
    }
}

/// Changes the encoder's bitrate on the fly. False if it refused.
fn set_bitrate(enc: &mut Encoder, bps: u32) -> bool {
    /// OpenH264's `SBitrateInfo` (codec_app_def.h).
    #[repr(C)]
    struct BitrateInfo {
        layer: c_int,
        bitrate: c_int,
    }
    const ENCODER_OPTION_BITRATE: c_int = 5;
    const SPATIAL_LAYER_ALL: c_int = 4;
    let mut info = BitrateInfo { layer: SPATIAL_LAYER_ALL, bitrate: c_int::try_from(bps).unwrap_or(c_int::MAX) };
    // SAFETY: the option id and the struct layout are OpenH264's; the
    // encoder only reads the struct during the call. The bitrate is a
    // setting the encoder is meant to take while running.
    unsafe { enc.raw_api().set_option(ENCODER_OPTION_BITRATE, (&raw mut info).cast::<c_void>()) == 0 }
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

/// How sharing at one size ended.
enum Ended {
    /// Sharing is over (Stop, the viewer closed, disconnected).
    Done,
    /// The network can't keep up even at the lowest bitrate.
    TooSlow,
}

async fn share(c: &mut Client, device: &str, mut opts: ScreenOpts) -> Result<()> {
    loop {
        match share_at(c, device, opts).await? {
            Ended::Done => return Ok(()),
            // A new stream at the new size: the viewer follows.
            Ended::TooSlow => opts.max_height = FEWER_LINES,
        }
    }
}

async fn share_at(c: &mut Client, device: &str, opts: ScreenOpts) -> Result<Ended> {
    let monitors = capture::monitors();
    let monitor = capture::pick(&monitors, opts.monitor).context("no monitor to share")?;
    let mut cap = Capturer::new(monitor, opts.max_height.into())?;
    let (w, h) = (cap.width, cap.height);
    let fps = u32::from(opts.fps.clamp(5, 60));
    let full_rate = bitrate(w, h, fps);
    let config = EncoderConfig::new()
        .usage_type(UsageType::ScreenContentRealTime)
        .rate_control_mode(RateControlMode::Bitrate)
        .bitrate(BitRate::from_bps(full_rate))
        .max_frame_rate(FrameRate::from_hz(fps as f32))
        // A keyframe now and then, so a viewer that lost one recovers anyway.
        .intra_frame_period(IntraFramePeriod::from_num_frames(fps * 5))
        .skip_frames(true);
    let mut enc = Encoder::with_api_config(OpenH264API::from_source(), config).context("no H.264 encoder")?;
    let mut rate = Adaptive::new(full_rate, Instant::now());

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
                    return; // sharing ended, or goes on at another size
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
        let Ok(ack) = c.screen_frame(pts, key, data).await else {
            return Ok(Ended::Done); // sharing ended (Stop, the viewer closed, disconnected)
        };
        if let Some(bps) = rate.after(ack.congested, Instant::now()) {
            let _ = set_bitrate(&mut enc, bps);
        }
        if rate.too_slow() && h > usize::from(FEWER_LINES) {
            return Ok(Ended::TooSlow);
        }
        if ack.keyframe {
            enc.force_intra_frame();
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

    #[test]
    fn the_bitrate_follows_the_network() {
        let t0 = Instant::now();
        let s = |secs: f64| t0 + Duration::from_secs_f64(secs);
        let mut r = Adaptive::new(4_000_000, t0);
        assert_eq!(r.after(false, s(1.0)), None, "all fine: full rate");
        // Frames dropped: 70% at once, then at most one cut a second.
        assert_eq!(r.after(true, s(2.0)), Some(2_800_000));
        assert_eq!(r.after(true, s(2.5)), None);
        assert_eq!(r.after(true, s(3.0)), Some(1_960_000));
        assert_eq!(r.after(true, s(4.0)), Some(1_372_000));
        assert_eq!(r.after(true, s(5.0)), Some(1_000_000), "never below a quarter");
        assert!(!r.too_slow());
        for i in 0..5 {
            assert_eq!(r.after(true, s(6.0 + f64::from(i))), None);
        }
        assert!(r.too_slow(), "still dropping frames at the lowest rate");
        // The network keeps up again: a quarter more every 8 quiet seconds.
        assert_eq!(r.after(false, s(17.0)), None);
        assert_eq!(r.after(false, s(18.0)), Some(1_250_000));
        assert!(!r.too_slow());
        assert_eq!(r.after(false, s(20.0)), None);
        assert_eq!(r.after(false, s(26.0)), Some(1_562_500));
        let mut at = 26.0;
        while r.bitrate() < 4_000_000 {
            at += 8.0;
            r.after(false, s(at));
        }
        assert_eq!(r.bitrate(), 4_000_000, "back to full, not past it");
        assert_eq!(r.after(false, s(at + 100.0)), None);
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
        // Adaptive quality changes the bitrate while encoding.
        assert!(set_bitrate(&mut enc, 1_000_000), "the encoder takes a new bitrate");
        let data = enc.encode(&yuv).unwrap().to_vec();
        assert!(data.is_empty() || dec.decode(&data).is_ok(), "and goes on encoding");
    }
}
