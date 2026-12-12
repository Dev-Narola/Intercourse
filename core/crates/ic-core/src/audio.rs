//! Sound to the device with the earbuds (PRD F3).
//!
//! A PC captures what it plays (loopback) and sends it to one paired device as
//! raw 16-bit PCM in QUIC datagrams of about 5 ms each. Silent packets are not
//! sent. The receiving device mixes every incoming stream into its own output
//! through a small jitter buffer per stream.
//!
//! Routing: the user picks a device ("Play sound on Laptop"), a device asks for
//! the sound ("Play Desktop's sound here"), or, with *follow* on, the sound
//! goes wherever earbuds or headphones are connected.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use ic_net::quic::DATAGRAM_SEND_BUFFER;
use ic_proto::ipc::{NodeEvent, SoundInfo};
use ic_proto::{datagram, AudioFormat, DeviceState, Msg};
use tracing::{debug, info, warn};

use crate::node::Node;

/// Interleaved samples captured from this device's output, and their format.
pub type PcmSink = Box<dyn FnMut(&[i16], AudioFormat) + Send>;
/// Fills an output buffer (interleaved, in the given device format).
pub type PcmSource = Box<dyn FnMut(&mut [i16], AudioFormat) + Send>;

/// A running capture or playback. Stops when dropped.
pub struct AudioHandle {
    _guard: Box<dyn Send>,
}

impl AudioHandle {
    pub fn new(guard: impl Send + 'static) -> Self {
        Self { _guard: Box::new(guard) }
    }
}

/// What the platform provides for sound.
pub trait AudioBackend: Send + Sync {
    /// Whether this device can capture what it plays (PCs can; phones can't).
    fn can_capture(&self) -> bool;
    /// Starts capturing everything this device plays.
    fn capture_playback(&self, on_pcm: PcmSink) -> Result<AudioHandle>;
    /// Opens the default output; `fill` is called for every buffer.
    fn open_output(&self, fill: PcmSource) -> Result<AudioHandle>;
    /// Silences or restores this device's own speakers while its sound plays elsewhere.
    fn mute_local(&self, _muted: bool) {}
    /// Starts capturing the microphone (a phone sending it to a PC).
    fn capture_mic(&self, _on_pcm: PcmSink) -> Result<AudioHandle> {
        bail!("this device has no microphone")
    }
    /// Where another device's microphone plays: a virtual cable that other
    /// apps record from, if there is one, else the default output.
    fn open_mic_output(&self, fill: PcmSource) -> Result<AudioHandle> {
        self.open_output(fill)
    }
}

/// Buffered before a stream starts playing, and kept after a hiccup.
const TARGET_MS: u32 = 60;
/// More than this is dropped, so the delay can't grow.
const MAX_MS: u32 = 200;
/// The same over a cable, where nothing arrives late: half the delay.
const CABLE_TARGET_MS: u32 = 30;
const CABLE_MAX_MS: u32 = 100;
/// The output closes after this long without sound, to save power.
const IDLE_CLOSE: Duration = Duration::from_secs(30);
/// Packet length.
const PACKET_MS: u32 = 5;
/// Sound waiting to be sent beyond this (about 0.1 s of PC sound) is skipped.
const MAX_BACKLOG: usize = 20 * 1024;
/// After the output failed to open, wait this long before trying again.
const OUTPUT_RETRY: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct AudioState {
    backend: Option<Arc<dyn AudioBackend>>,
    route: Option<Route>,
    next_stream: u8,
    mixer: Arc<Mutex<Mixer>>,
    output: Option<AudioHandle>,
    /// Other devices' microphones (camera & mic, PRD F6), played apart from their sound.
    mic_mixer: Arc<Mutex<Mixer>>,
    mic_output: Option<AudioHandle>,
    next_mic_stream: u8,
    /// What this device last told its peers about itself.
    pub(crate) local_state: Option<DeviceState>,
    /// Peers that currently report earbuds or headphones, most recent last.
    headphones: Vec<String>,
    output_opening: Opening,
    mic_opening: Opening,
}

/// An output being opened, or one that failed to open recently.
#[derive(Default)]
struct Opening {
    busy: bool,
    retry_at: Option<Instant>,
}

struct Route {
    target: String,
    stream: u8,
    /// Chosen by "follow my earbuds" (as opposed to by the user).
    auto: bool,
    _capture: AudioHandle,
}

impl Node {
    // ----- public API -------------------------------------------------------

    pub fn set_audio_backend(&self, backend: Arc<dyn AudioBackend>) {
        self.inner.audio.lock().unwrap().backend = Some(backend);
    }

    pub fn sound_info(&self) -> SoundInfo {
        let a = self.inner.audio.lock().unwrap();
        let mut playing_from: Vec<String> =
            a.mixer.lock().unwrap().sources.keys().map(|(p, _)| p.clone()).collect();
        playing_from.sort();
        playing_from.dedup();
        SoundInfo {
            can_send: a.backend.as_ref().is_some_and(|b| b.can_capture()),
            sending_to: a.route.as_ref().map(|r| r.target.clone()),
            follow: self.inner.config.lock().unwrap().sound_follow,
            playing_from,
        }
    }

    /// Sends this device's sound to a paired device, or plays it here again (`None`).
    pub async fn set_sound_route(&self, target: Option<&str>) -> Result<()> {
        match target {
            None => self.stop_route(),
            Some(t) => {
                let id = self.inner.trust.lock().unwrap().resolve(t)?.id.clone();
                self.start_route(&id, false)?;
            }
        }
        Ok(())
    }

    /// Asks a paired device to send its sound here (or to stop).
    pub async fn want_sound(&self, device: &str, on: bool) -> Result<()> {
        let id = self.inner.trust.lock().unwrap().resolve(device)?.id.clone();
        self.send(&id, Msg::AudioWant { on }).await
    }

    pub fn set_sound_follow(&self, on: bool) -> Result<()> {
        {
            let mut cfg = self.inner.config.lock().unwrap();
            cfg.sound_follow = on;
            cfg.save(self.data_dir())?;
        }
        if on {
            self.follow_headphones();
        } else if self.inner.audio.lock().unwrap().route.as_ref().is_some_and(|r| r.auto) {
            self.stop_route();
        }
        self.emit_sound();
        Ok(())
    }

    /// This device's own state (locked, battery, headphones...), shared with
    /// every paired device now and whenever one connects.
    pub fn set_local_state(&self, state: DeviceState) {
        let changed_headphones = {
            let mut a = self.inner.audio.lock().unwrap();
            if a.local_state.as_ref() == Some(&state) {
                return;
            }
            let before = a.local_state.as_ref().is_some_and(|s| s.headphones);
            a.local_state = Some(state.clone());
            before != state.headphones
        };
        let node = self.clone();
        tokio::spawn(async move {
            for id in node.online_peers() {
                let _ = node.send(&id, Msg::State(state.clone())).await;
            }
        });
        if changed_headphones {
            self.follow_headphones();
        }
        self.input_local_state();
    }

    // ----- sending ----------------------------------------------------------

    fn start_route(&self, target: &str, auto: bool) -> Result<()> {
        let conn = self.session_conn(target).context("that device is offline")?;
        let tx = self.session_tx(target).context("that device is offline")?;
        if !self.permissions(target).is_some_and(|p| p.sound) {
            bail!("sound is turned off for {}", self.peer_name(target));
        }
        let (backend, stream) = {
            let mut a = self.inner.audio.lock().unwrap();
            if a.route.as_ref().is_some_and(|r| r.target == target) {
                if let Some(r) = a.route.as_mut() {
                    r.auto &= auto;
                }
                return Ok(());
            }
            let backend = a.backend.clone().context("this device can't send its sound")?;
            if !backend.can_capture() {
                bail!("this device can't send its sound");
            }
            a.next_stream = (a.next_stream + 1) % datagram::MIC_STREAM;
            (backend, a.next_stream)
        };
        self.stop_route();

        let mut sender =
            Packetizer::new(stream, conn, tx, |stream, format| Msg::AudioStart { stream, format });
        let capture = backend.capture_playback(Box::new(move |pcm, format| sender.push(pcm, format)))?;
        backend.mute_local(true);
        info!("sending sound to {}", self.peer_name(target));
        self.inner.audio.lock().unwrap().route =
            Some(Route { target: target.to_string(), stream, auto, _capture: capture });
        self.emit_sound();
        Ok(())
    }

    fn stop_route(&self) {
        let (route, backend) = {
            let mut a = self.inner.audio.lock().unwrap();
            (a.route.take(), a.backend.clone())
        };
        let Some(route) = route else { return };
        if let Some(b) = backend {
            b.mute_local(false);
        }
        if let Some(tx) = self.session_tx(&route.target) {
            let _ = tx.try_send(Msg::AudioStop { stream: route.stream });
        }
        info!("stopped sending sound to {}", self.peer_name(&route.target));
        drop(route);
        self.emit_sound();
    }

    /// With follow on: send the sound to the device that most recently
    /// connected earbuds, unless this device has its own.
    fn follow_headphones(&self) {
        if !self.inner.config.lock().unwrap().sound_follow {
            return;
        }
        let (want, current_auto, current) = {
            let a = self.inner.audio.lock().unwrap();
            if !a.backend.as_ref().is_some_and(|b| b.can_capture()) {
                return;
            }
            let mine = a.local_state.as_ref().is_some_and(|s| s.headphones);
            let want = if mine { None } else { a.headphones.last().cloned() };
            (want, a.route.as_ref().is_none_or(|r| r.auto), a.route.as_ref().map(|r| r.target.clone()))
        };
        if !current_auto || want == current {
            return;
        }
        match want {
            Some(id) => {
                if let Err(e) = self.start_route(&id, true) {
                    debug!("sound can't follow the earbuds to {}: {e:#}", self.peer_name(&id));
                }
            }
            None => self.stop_route(),
        }
    }

    // ----- receiving --------------------------------------------------------

    pub(crate) fn on_audio_msg(&self, peer: &str, msg: Msg) {
        match msg {
            Msg::AudioStart { stream, format } => {
                if !self.permissions(peer).is_some_and(|p| p.sound) {
                    debug!("ignoring sound from {}: not allowed", self.peer_name(peer));
                    return;
                }
                if format.channels == 0 || format.rate < 8_000 || format.rate > 192_000 {
                    return;
                }
                let cable = self.on_cable(peer);
                let mixer = self.inner.audio.lock().unwrap().mixer.clone();
                mixer.lock().unwrap().add(peer, stream, format, cable);
                let how = if cable { " (by cable)" } else { "" };
                info!("playing sound from {}{how}", self.peer_name(peer));
                self.open_output_soon(false);
                self.emit_sound();
            }
            Msg::AudioStop { stream } => {
                let mixer = self.inner.audio.lock().unwrap().mixer.clone();
                let removed = mixer.lock().unwrap().sources.remove(&(peer.to_string(), stream)).is_some();
                if removed {
                    self.close_output_if_unused();
                    self.emit_sound();
                }
            }
            Msg::MicStart { stream, format } => {
                if !self.camera_watching(peer) {
                    debug!("ignoring the mic of {}: not watching its camera", self.peer_name(peer));
                    return;
                }
                if format.channels == 0 || format.rate < 8_000 || format.rate > 192_000 {
                    return;
                }
                let cable = self.on_cable(peer);
                let mixer = self.inner.audio.lock().unwrap().mic_mixer.clone();
                mixer.lock().unwrap().add(peer, stream, format, cable);
                info!("playing the mic of {}", self.peer_name(peer));
                self.open_output_soon(true);
            }
            Msg::MicStop { stream } => {
                let mixer = self.inner.audio.lock().unwrap().mic_mixer.clone();
                mixer.lock().unwrap().sources.remove(&(peer.to_string(), stream));
                self.close_output_if_unused();
            }
            Msg::AudioWant { on } => {
                let to_peer =
                    self.inner.audio.lock().unwrap().route.as_ref().is_some_and(|r| r.target == peer);
                if on {
                    if let Err(e) = self.start_route(peer, false) {
                        warn!("{} asked for this device's sound: {e:#}", self.peer_name(peer));
                    }
                } else if to_peer {
                    self.stop_route();
                }
            }
            _ => {}
        }
    }

    pub(crate) fn on_peer_state(&self, peer: &str, state: &DeviceState) {
        let changed = {
            let mut a = self.inner.audio.lock().unwrap();
            let had = a.headphones.iter().any(|p| p == peer);
            if state.headphones && !had {
                a.headphones.push(peer.to_string());
            } else if !state.headphones && had {
                a.headphones.retain(|p| p != peer);
            }
            had != state.headphones
        };
        if changed {
            self.follow_headphones();
        }
    }

    /// The connection to `peer` was replaced (moved on to a cable): sound
    /// being sent there starts again on the new one.
    pub(crate) fn audio_peer_moved(&self, peer: &str) {
        let auto =
            self.inner.audio.lock().unwrap().route.as_ref().filter(|r| r.target == peer).map(|r| r.auto);
        if let Some(auto) = auto {
            self.stop_route();
            if let Err(e) = self.start_route(peer, auto) {
                debug!("sound to {} didn't start again: {e:#}", self.peer_name(peer));
            }
        }
    }

    pub(crate) fn audio_peer_gone(&self, peer: &str) {
        let (sending, mixer) = {
            let mut a = self.inner.audio.lock().unwrap();
            a.headphones.retain(|p| p != peer);
            (a.route.as_ref().is_some_and(|r| r.target == peer), a.mixer.clone())
        };
        if sending {
            self.stop_route();
        }
        let removed = {
            let mut m = mixer.lock().unwrap();
            let before = m.sources.len();
            m.sources.retain(|(p, _), _| p != peer);
            before != m.sources.len()
        };
        let mic = self.inner.audio.lock().unwrap().mic_mixer.clone();
        mic.lock().unwrap().sources.retain(|(p, _), _| p != peer);
        if removed {
            self.close_output_if_unused();
            self.emit_sound();
        }
        self.follow_headphones();
    }

    /// Reads datagrams from one session until it closes.
    pub(crate) async fn datagram_loop(self, peer: String, conn: quinn::Connection) {
        while let Ok(d) = conn.read_datagram().await {
            if let Some((seq, x, y)) = datagram::parse_pointer(&d) {
                self.on_pointer(&peer, seq, x, y);
                continue;
            }
            if let Some((_, dx, dy)) = datagram::parse_motion(&d) {
                self.on_motion(&peer, dx, dy);
                continue;
            }
            let Some((stream, seq, samples)) = datagram::parse_audio(&d) else { continue };
            let mic = stream & datagram::MIC_STREAM != 0;
            let mixer = {
                let a = self.inner.audio.lock().unwrap();
                if mic {
                    a.mic_mixer.clone()
                } else {
                    a.mixer.clone()
                }
            };
            let known = mixer.lock().unwrap().push(&peer, stream, seq, samples);
            if known {
                // Never opened here: this loop also carries the mouse.
                self.open_output_soon(mic);
            }
        }
    }

    /// Stops sending and playing (on quit): the speakers are unmuted again.
    pub(crate) fn audio_shutdown(&self) {
        self.stop_route();
        let (mixer, mic) = {
            let mut a = self.inner.audio.lock().unwrap();
            a.output = None;
            a.mic_output = None;
            (a.mixer.clone(), a.mic_mixer.clone())
        };
        mixer.lock().unwrap().sources.clear();
        mic.lock().unwrap().sources.clear();
    }

    /// Closes outputs after a while without sound (checked by the maintenance loop).
    pub(crate) fn audio_tick(&self) {
        let mut a = self.inner.audio.lock().unwrap();
        if a.output.is_some() && a.mixer.lock().unwrap().idle_for() > IDLE_CLOSE {
            debug!("no sound for a while: closing the output");
            a.output = None;
        }
        if a.mic_output.is_some() && a.mic_mixer.lock().unwrap().idle_for() > IDLE_CLOSE {
            a.mic_output = None;
        }
    }

    /// Starts sending this device's microphone to `peer`. Stops when dropped.
    pub(crate) fn start_mic(&self, peer: &str) -> Result<MicSend> {
        let conn = self.session_conn(peer).context("that device is offline")?;
        let tx = self.session_tx(peer).context("that device is offline")?;
        let (backend, stream) = {
            let mut a = self.inner.audio.lock().unwrap();
            let backend = a.backend.clone().context("this device has no microphone")?;
            a.next_mic_stream = a.next_mic_stream.wrapping_add(1) & !datagram::MIC_STREAM;
            (backend, a.next_mic_stream | datagram::MIC_STREAM)
        };
        let mut sender =
            Packetizer::new(stream, conn, tx.clone(), |stream, format| Msg::MicStart { stream, format });
        sender.keep_silence = true;
        let capture = backend.capture_mic(Box::new(move |pcm, format| sender.push(pcm, format)))?;
        info!("sending the mic to {}", self.peer_name(peer));
        Ok(MicSend { stream, tx, _capture: capture })
    }

    /// Opens the output for sound (or for a mic) unless it's open. Opening a
    /// sound device can take a while, and the loops that call this also carry
    /// mouse moves and clicks, so it happens on a blocking thread: one attempt
    /// at a time, and after a failure not again for a few seconds.
    fn open_output_soon(&self, mic: bool) {
        {
            let mut a = self.inner.audio.lock().unwrap();
            let open = if mic { a.mic_output.is_some() } else { a.output.is_some() };
            let o = if mic { &mut a.mic_opening } else { &mut a.output_opening };
            if open || o.busy || o.retry_at.is_some_and(|t| Instant::now() < t) {
                return;
            }
            o.busy = true;
        }
        let node = self.clone();
        tokio::task::spawn_blocking(move || {
            let ok = node.open_output(mic);
            let mut a = node.inner.audio.lock().unwrap();
            let o = if mic { &mut a.mic_opening } else { &mut a.output_opening };
            o.busy = false;
            o.retry_at = (!ok).then(|| Instant::now() + OUTPUT_RETRY);
        });
    }

    /// Whether the output is open now.
    fn open_output(&self, mic: bool) -> bool {
        let what = if mic { "an output for the mic" } else { "the audio output" };
        let (backend, mixer) = {
            let a = self.inner.audio.lock().unwrap();
            let open = if mic { a.mic_output.is_some() } else { a.output.is_some() };
            if open {
                return true;
            }
            let mixer = if mic { a.mic_mixer.clone() } else { a.mixer.clone() };
            match &a.backend {
                Some(b) => (b.clone(), mixer),
                None => {
                    warn!("sound arrived but this device has no audio output");
                    return false;
                }
            }
        };
        mixer.lock().unwrap().touch();
        let fill = mixer.clone();
        let fill: PcmSource = Box::new(move |out, format| fill.lock().unwrap().fill(out, format));
        let opened = if mic { backend.open_mic_output(fill) } else { backend.open_output(fill) };
        match opened {
            Ok(h) => {
                let mut a = self.inner.audio.lock().unwrap();
                let slot = if mic { &mut a.mic_output } else { &mut a.output };
                if slot.is_none() {
                    *slot = Some(h);
                }
                true
            }
            Err(e) => {
                warn!("could not open {what}: {e:#}");
                false
            }
        }
    }

    fn close_output_if_unused(&self) {
        let mut a = self.inner.audio.lock().unwrap();
        if a.mixer.lock().unwrap().sources.is_empty() {
            a.output = None;
        }
        if a.mic_mixer.lock().unwrap().sources.is_empty() {
            a.mic_output = None;
        }
    }

    fn emit_sound(&self) {
        self.emit(NodeEvent::Sound(self.sound_info()));
    }
}

/// A microphone being sent to a device. Dropping it stops the capture.
pub(crate) struct MicSend {
    stream: u8,
    tx: tokio::sync::mpsc::Sender<Msg>,
    _capture: AudioHandle,
}

impl Drop for MicSend {
    fn drop(&mut self) {
        let _ = self.tx.try_send(Msg::MicStop { stream: self.stream });
    }
}

/// Cuts captured sound into datagrams.
struct Packetizer {
    stream: u8,
    conn: quinn::Connection,
    tx: tokio::sync::mpsc::Sender<Msg>,
    start: fn(u8, AudioFormat) -> Msg,
    format: Option<AudioFormat>,
    pending: Vec<i16>,
    seq: u32,
    /// Send silent packets too (a mic: the gap would read as a dropout).
    keep_silence: bool,
    /// Packets skipped because the network was behind.
    skipped: u64,
}

impl Packetizer {
    fn new(
        stream: u8,
        conn: quinn::Connection,
        tx: tokio::sync::mpsc::Sender<Msg>,
        start: fn(u8, AudioFormat) -> Msg,
    ) -> Self {
        Self {
            stream,
            conn,
            tx,
            start,
            format: None,
            pending: Vec::new(),
            seq: 0,
            keep_silence: false,
            skipped: 0,
        }
    }

    /// Called on the capture thread: never blocks.
    fn push(&mut self, pcm: &[i16], input: AudioFormat) {
        let in_ch = input.channels.max(1) as usize;
        let out = AudioFormat { rate: input.rate, channels: input.channels.clamp(1, 2) };
        if self.format != Some(out) {
            self.format = Some(out);
            self.pending.clear();
            let _ = self.tx.try_send((self.start)(self.stream, out));
        }
        let out_ch = out.channels as usize;
        for frame in pcm.chunks_exact(in_ch) {
            self.pending.extend_from_slice(&frame[..out_ch]);
        }
        let max_frames = self
            .conn
            .max_datagram_size()
            .map_or(0, |m| m.saturating_sub(datagram::AUDIO_HEADER) / (2 * out_ch));
        let frames = ((out.rate * PACKET_MS / 1000) as usize).min(max_frames).max(1);
        let chunk = frames * out_ch;
        while self.pending.len() >= chunk {
            let samples = &self.pending[..chunk];
            let backlog = DATAGRAM_SEND_BUFFER.saturating_sub(self.conn.datagram_send_buffer_space());
            if backlog > MAX_BACKLOG {
                // The network isn't keeping up: skip sound rather than queue
                // it, so mouse moves (datagrams too) aren't held up behind it.
                self.skipped += 1;
                if self.skipped.is_power_of_two() {
                    debug!("network busy: {} sound packets skipped", self.skipped);
                }
            } else if self.keep_silence || samples.iter().any(|&s| s != 0) {
                let d = datagram::audio(self.stream, self.seq, samples);
                if let Err(e) = self.conn.send_datagram(d.into()) {
                    debug!("audio datagram not sent: {e}");
                }
            }
            self.seq = self.seq.wrapping_add(1);
            self.pending.drain(..chunk);
        }
    }
}

/// Every stream playing here, at the output's format.
#[derive(Default)]
pub(crate) struct Mixer {
    out: Option<AudioFormat>,
    pub(crate) sources: HashMap<(String, u8), Source>,
    last_sound: Option<Instant>,
    scratch: Vec<i32>,
}

pub(crate) struct Source {
    format: AudioFormat,
    buf: VecDeque<i16>,
    /// Buffered before playing, and the most kept (see [`TARGET_MS`]).
    target_ms: u32,
    max_ms: u32,
    priming: bool,
    last_seq: Option<u32>,
    resampler: Resampler,
}

impl Mixer {
    /// `cable`: it comes over a cable, so a smaller buffer is enough.
    fn add(&mut self, peer: &str, stream: u8, format: AudioFormat, cable: bool) {
        let (target_ms, max_ms) = if cable { (CABLE_TARGET_MS, CABLE_MAX_MS) } else { (TARGET_MS, MAX_MS) };
        self.sources.retain(|(p, _), _| p != peer);
        self.sources.insert(
            (peer.to_string(), stream),
            Source {
                format,
                buf: VecDeque::new(),
                target_ms,
                max_ms,
                priming: true,
                last_seq: None,
                resampler: Resampler::default(),
            },
        );
        self.touch();
    }

    fn touch(&mut self) {
        self.last_sound = Some(Instant::now());
    }

    fn idle_for(&self) -> Duration {
        self.last_sound.map_or(Duration::MAX, |t| t.elapsed())
    }

    /// Adds received samples. Returns whether the stream is known.
    fn push(&mut self, peer: &str, stream: u8, seq: u32, samples: impl Iterator<Item = i16>) -> bool {
        let out = self.out;
        let Some(src) = self.sources.get_mut(&(peer.to_string(), stream)) else { return false };
        // Late (reordered) packets are dropped; the buffer covers the gap.
        if src.last_seq.is_some_and(|last| seq.wrapping_sub(last) > u32::MAX / 2 || seq == last) {
            return true;
        }
        src.last_seq = Some(seq);
        let Some(out) = out else {
            self.touch();
            return true;
        };
        src.resampler.convert(samples, src.format, out, &mut src.buf);
        let max = (out.rate * src.max_ms / 1000) as usize * out.channels as usize;
        if src.buf.len() > max {
            let keep = (out.rate * src.target_ms / 1000) as usize * out.channels as usize;
            let drop = src.buf.len() - keep;
            src.buf.drain(..drop - drop % out.channels as usize);
        }
        self.touch();
        true
    }

    /// The output callback: mixes every ready stream into `out`.
    fn fill(&mut self, out: &mut [i16], format: AudioFormat) {
        if self.out != Some(format) {
            self.out = Some(format);
            for s in self.sources.values_mut() {
                s.buf.clear();
                s.priming = true;
                s.resampler = Resampler::default();
            }
        }
        out.fill(0);
        // Reused between calls: no allocation on the audio thread once warmed up.
        let mut mixed = std::mem::take(&mut self.scratch);
        mixed.clear();
        mixed.resize(out.len(), 0);
        for s in self.sources.values_mut() {
            let target = (format.rate * s.target_ms / 1000) as usize * format.channels as usize;
            if s.priming {
                if s.buf.len() < target {
                    continue;
                }
                s.priming = false;
            }
            let n = out.len().min(s.buf.len());
            for (m, v) in mixed.iter_mut().zip(s.buf.drain(..n)) {
                *m += v as i32;
            }
            if n < out.len() {
                s.priming = true; // ran dry: buffer up again
            }
        }
        for (o, m) in out.iter_mut().zip(&mixed) {
            *o = (*m).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        }
        self.scratch = mixed;
    }
}

/// Converts channels (mono/stereo/more) and sample rate (linear interpolation).
#[derive(Default)]
struct Resampler {
    /// Position of the next output frame, in input frames, relative to `prev`.
    pos: f64,
    prev: Vec<f32>,
}

impl Resampler {
    fn convert(
        &mut self,
        samples: impl Iterator<Item = i16>,
        from: AudioFormat,
        to: AudioFormat,
        out: &mut VecDeque<i16>,
    ) {
        let in_ch = from.channels.max(1) as usize;
        let out_ch = to.channels.max(1) as usize;
        let step = from.rate as f64 / to.rate as f64;
        let mut frame = Vec::with_capacity(in_ch);
        let mut mapped = vec![0f32; out_ch];
        for s in samples {
            frame.push(s as f32);
            if frame.len() < in_ch {
                continue;
            }
            map_channels(&frame, &mut mapped);
            frame.clear();
            if self.prev.len() != out_ch {
                // First frame: nothing to interpolate from yet (output lags one frame).
                self.prev = mapped.clone();
                self.pos = 0.0;
                continue;
            }
            // Emit every output frame that falls between prev (0.0) and this frame (1.0).
            while self.pos < 1.0 {
                let t = self.pos as f32;
                for c in 0..out_ch {
                    let v = self.prev[c] + (mapped[c] - self.prev[c]) * t;
                    out.push_back(v.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16);
                }
                self.pos += step;
            }
            self.pos -= 1.0;
            self.prev.copy_from_slice(&mapped);
        }
    }
}

fn map_channels(input: &[f32], out: &mut [f32]) {
    match (input.len(), out.len()) {
        (i, o) if i == o => out.copy_from_slice(input),
        (1, _) => out.fill(input[0]),
        (_, 1) => out[0] = (input[0] + input[1]) / 2.0,
        _ => {
            for (c, v) in out.iter_mut().enumerate() {
                *v = if c < input.len() {
                    input[c]
                } else if c % 2 == 0 {
                    input[0]
                } else {
                    input[1]
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEREO_48K: AudioFormat = AudioFormat { rate: 48_000, channels: 2 };

    #[test]
    fn resampler_keeps_length_and_level() {
        let mut r = Resampler::default();
        let mut out = VecDeque::new();
        let input: Vec<i16> = std::iter::repeat_n([1000i16, -1000], 4410).flatten().collect();
        r.convert(input.into_iter(), AudioFormat { rate: 44_100, channels: 2 }, STEREO_48K, &mut out);
        let frames = out.len() / 2;
        assert!((4795..=4805).contains(&frames), "{frames} frames");
        assert!(out.iter().skip(2).step_by(2).all(|&v| v == 1000));
    }

    #[test]
    fn mono_to_stereo_and_back() {
        // Output lags one input frame.
        let mut r = Resampler::default();
        let mut out = VecDeque::new();
        r.convert([5i16, 7, 9].into_iter(), AudioFormat { rate: 48_000, channels: 1 }, STEREO_48K, &mut out);
        assert_eq!(out.iter().copied().collect::<Vec<_>>(), vec![5, 5, 7, 7]);
        let mut r = Resampler::default();
        let mut out = VecDeque::new();
        r.convert(
            [4i16, 8, 1, 1].into_iter(),
            STEREO_48K,
            AudioFormat { rate: 48_000, channels: 1 },
            &mut out,
        );
        assert_eq!(out.iter().copied().collect::<Vec<_>>(), vec![6]);
    }

    #[test]
    fn mixer_buffers_then_plays_and_mixes() {
        let mut m = Mixer::default();
        let mut out = vec![0i16; 480];
        m.fill(&mut out, STEREO_48K); // learns the output format
        m.add("a", 1, STEREO_48K, false);
        m.add("b", 1, STEREO_48K, false);
        let packet = vec![100i16; 480]; // 5 ms stereo
        for seq in 0..11 {
            assert!(m.push("a", 1, seq, packet.iter().copied()));
            assert!(m.push("b", 1, seq, packet.iter().copied()));
        }
        // 55 ms buffered: still priming.
        m.fill(&mut out, STEREO_48K);
        assert!(out.iter().all(|&v| v == 0));
        for seq in 11..13 {
            m.push("a", 1, seq, packet.iter().copied());
            m.push("b", 1, seq, packet.iter().copied());
        }
        m.fill(&mut out, STEREO_48K);
        assert!(out.iter().all(|&v| v == 200), "both streams mixed");
        // Late duplicate is ignored; unknown streams are reported.
        assert!(m.push("a", 1, 3, packet.iter().copied()));
        assert!(!m.push("c", 1, 0, packet.iter().copied()));
    }

    #[test]
    fn mixer_caps_delay() {
        let mut m = Mixer::default();
        let mut out = vec![0i16; 480];
        m.fill(&mut out, STEREO_48K);
        m.add("a", 1, STEREO_48K, false);
        for seq in 0..100 {
            m.push("a", 1, seq, std::iter::repeat_n(1i16, 480));
        }
        let buffered = m.sources.values().next().unwrap().buf.len();
        assert!(buffered <= 48 * 200 * 2, "{buffered}");
    }
}
