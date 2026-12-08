//! Sound I/O for the core through cpal: WASAPI on Windows (with loopback, to
//! capture what the PC plays), AAudio on Android, ALSA on Linux.
//!
//! Each capture or playback runs on its own thread, which owns the cpal stream
//! (streams aren't `Send` everywhere) and rebuilds it when the default device
//! changes, for example when earbuds connect.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, SampleFormat, StreamConfig};
use ic_core::audio::{AudioBackend, AudioHandle, PcmSink, PcmSource};
use ic_proto::AudioFormat;
use tracing::{debug, info, warn};

type MuteFn = Box<dyn Fn(bool) + Send + Sync>;

/// Name of the VB-Audio virtual cable's playback side. What plays into it
/// comes out of "CABLE Output", which call apps can pick as a microphone.
const CABLE_INPUT: &str = "CABLE Input";

/// The cpal-backed [`AudioBackend`].
#[derive(Default)]
pub struct CpalAudio {
    mute: Option<MuteFn>,
}

impl CpalAudio {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a way to silence this device's speakers while its sound plays elsewhere.
    pub fn with_mute(mut self, mute: impl Fn(bool) + Send + Sync + 'static) -> Self {
        self.mute = Some(Box::new(mute));
        self
    }
}

impl AudioBackend for CpalAudio {
    fn can_capture(&self) -> bool {
        // Loopback capture of everything the device plays: WASAPI only for now.
        cfg!(windows)
    }

    fn capture_playback(&self, on_pcm: PcmSink) -> Result<AudioHandle> {
        if !self.can_capture() {
            bail!("this device can't capture what it plays");
        }
        run(Target::Loopback, Callback::Capture(on_pcm))
    }

    fn open_output(&self, fill: PcmSource) -> Result<AudioHandle> {
        run(Target::Speakers, Callback::Play(fill))
    }

    fn mute_local(&self, muted: bool) {
        if let Some(m) = &self.mute {
            m(muted);
        }
    }

    fn capture_mic(&self, on_pcm: PcmSink) -> Result<AudioHandle> {
        run(Target::Mic, Callback::Capture(on_pcm))
    }

    fn open_mic_output(&self, fill: PcmSource) -> Result<AudioHandle> {
        run(Target::MicOut, Callback::Play(fill))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    /// Capture what the default output plays.
    Loopback,
    /// Capture the default microphone.
    Mic,
    /// Play on the default output.
    Speakers,
    /// Play another device's mic: into the virtual cable if installed, so
    /// call apps can use it, else on the default output.
    MicOut,
}

enum Callback {
    Capture(PcmSink),
    Play(PcmSource),
}

/// Starts the stream on its own thread and returns once it runs (or failed).
fn run(target: Target, cb: Callback) -> Result<AudioHandle> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<()>>();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let what = format!("{target:?}").to_lowercase();
    std::thread::Builder::new().name(format!("ic-audio-{what}")).spawn(move || {
        let cb = Arc::new(Mutex::new(cb));
        let mut ready = Some(ready_tx);
        loop {
            let failed = Arc::new(AtomicBool::new(false));
            match build(target, &cb, failed.clone()) {
                Ok((stream, format, device)) => {
                    info!(
                        "audio {what} running on {device}: {} Hz, {} channels",
                        format.rate, format.channels
                    );
                    if let Some(tx) = ready.take() {
                        let _ = tx.send(Ok(()));
                    }
                    loop {
                        match stop_rx.recv_timeout(Duration::from_millis(300)) {
                            Err(RecvTimeoutError::Timeout) if !failed.load(Ordering::Relaxed) => continue,
                            Err(RecvTimeoutError::Timeout) => break, // device went away: rebuild
                            _ => return,                             // stopped
                        }
                    }
                    drop(stream);
                    debug!("rebuilding the audio {what} stream");
                }
                Err(e) => {
                    if let Some(tx) = ready.take() {
                        let _ = tx.send(Err(e));
                        return;
                    }
                    debug!("audio {what} not available yet: {e:#}");
                    if !matches!(stop_rx.recv_timeout(Duration::from_secs(1)), Err(RecvTimeoutError::Timeout))
                    {
                        return;
                    }
                }
            }
        }
    })?;
    ready_rx.recv().map_err(|_| anyhow!("the audio thread stopped"))??;
    Ok(AudioHandle::new(stop_tx))
}

fn device_name(d: &cpal::Device) -> String {
    d.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "the default device".into())
}

/// The virtual cable's playback device, if it is installed.
fn find_cable(host: &cpal::Host) -> Option<cpal::Device> {
    if cfg!(target_os = "android") {
        return None;
    }
    host.output_devices().ok()?.find(|d| device_name(d).contains(CABLE_INPUT))
}

fn build(
    target: Target,
    cb: &Arc<Mutex<Callback>>,
    failed: Arc<AtomicBool>,
) -> Result<(cpal::Stream, AudioFormat, String)> {
    let host = cpal::default_host();
    let device = match target {
        Target::Mic => host.default_input_device().context("no microphone")?,
        Target::MicOut => match find_cable(&host) {
            Some(d) => d,
            None => host.default_output_device().context("no audio output device")?,
        },
        Target::Loopback | Target::Speakers => {
            host.default_output_device().context("no audio output device")?
        }
    };
    let (config, sample_format) = if cfg!(target_os = "android") {
        // AAudio converts to the device's own format itself.
        let channels = if target == Target::Mic { 1 } else { 2 };
        (
            StreamConfig { channels, sample_rate: 48_000, buffer_size: cpal::BufferSize::Default },
            SampleFormat::F32,
        )
    } else {
        let supported = match target {
            Target::Mic => device.default_input_config().context("no microphone format")?,
            _ => device.default_output_config().context("no output format")?,
        };
        (supported.config(), supported.sample_format())
    };
    let format = AudioFormat { rate: config.sample_rate, channels: config.channels.min(255) as u8 };
    let on_error = move |e: cpal::Error| {
        warn!("audio stream: {e}");
        if matches!(e.kind(), ErrorKind::DeviceNotAvailable | ErrorKind::DeviceChanged) {
            failed.store(true, Ordering::Relaxed);
        }
    };
    let capture = matches!(target, Target::Loopback | Target::Mic);
    let stream = match (capture, sample_format) {
        (true, SampleFormat::F32) => {
            let cb = cb.clone();
            let mut buf = Vec::<i16>::new();
            device.build_input_stream::<f32, _, _>(
                config,
                move |data: &[f32], _: &_| {
                    buf.clear();
                    buf.extend(data.iter().map(|&s| f32_to_i16(s)));
                    if let Callback::Capture(sink) = &mut *cb.lock().unwrap() {
                        sink(&buf, format);
                    }
                },
                on_error,
                None,
            )?
        }
        (true, SampleFormat::I16) => {
            let cb = cb.clone();
            device.build_input_stream::<i16, _, _>(
                config,
                move |data: &[i16], _: &_| {
                    if let Callback::Capture(sink) = &mut *cb.lock().unwrap() {
                        sink(data, format);
                    }
                },
                on_error,
                None,
            )?
        }
        (false, SampleFormat::F32) => {
            let cb = cb.clone();
            let mut buf = Vec::<i16>::new();
            device.build_output_stream::<f32, _, _>(
                config,
                move |data: &mut [f32], _: &_| {
                    buf.resize(data.len(), 0);
                    if let Callback::Play(fill) = &mut *cb.lock().unwrap() {
                        fill(&mut buf, format);
                    }
                    for (d, s) in data.iter_mut().zip(&buf) {
                        *d = *s as f32 / 32768.0;
                    }
                },
                on_error,
                None,
            )?
        }
        (false, SampleFormat::I16) => {
            let cb = cb.clone();
            device.build_output_stream::<i16, _, _>(
                config,
                move |data: &mut [i16], _: &_| {
                    if let Callback::Play(fill) = &mut *cb.lock().unwrap() {
                        fill(data, format);
                    }
                },
                on_error,
                None,
            )?
        }
        (_, other) => bail!("unsupported sample format {other}"),
    };
    stream.play()?;
    Ok((stream, format, device_name(&device)))
}

fn f32_to_i16(s: f32) -> i16 {
    (s * 32767.0).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_conversion() {
        assert_eq!(f32_to_i16(0.0), 0);
        assert_eq!(f32_to_i16(1.0), 32767);
        assert_eq!(f32_to_i16(-1.5), i16::MIN);
        assert_eq!(f32_to_i16(0.5), 16384);
    }
}
