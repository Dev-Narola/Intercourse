//! Video from one device to viewers on another: the phone's camera and mic
//! (PRD F6) and screen sharing (PRD F7).
//!
//! A viewer asks a device for its camera (`Msg::CameraWant`) or its screen
//! (`Msg::ScreenWant`). Whatever owns that picture on the device (the phone
//! app, or the PC's screen sharer) confirms with its user when needed, starts
//! capturing and an H.264 encoder, and hands the encoded frames to the core
//! ([`Node::camera_started`], [`Node::video_frame`], [`Node::screen_started`],
//! [`Node::screen_frame`]). The core sends them on a QUIC stream of their
//! own; the camera's mic goes as audio datagrams (see `audio`). On the viewing
//! device, viewers (local IPC clients) get the frames through
//! [`Node::watch_video`] and decode them in their own process, so the core
//! stays small.
//!
//! If a viewer or the network falls behind, frames are dropped up to the next
//! keyframe, and a keyframe is asked for, so the delay never builds up. The
//! screen sharer also learns when the network dropped frames
//! ([`FrameAck::congested`]) and sends fewer bits (PRD F7.6).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use ic_proto::framing::write_frame;
use ic_proto::ipc::{CameraFeed, NodeEvent};
use ic_proto::{
    video, Access, CameraOpts, Msg, ScreenOpts, StreamHeader, VideoCodec, VideoHeader, VideoKind,
};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::audio::MicSend;
use crate::node::Node;

/// Frames a viewer may fall behind before it skips to the next keyframe.
const VIEWER_QUEUE: usize = 30;
/// Frames waiting for the network before the sender skips to the next keyframe.
const SEND_QUEUE: usize = 8;
/// At most one keyframe request this often.
const KEYFRAME_ASK_EVERY: Duration = Duration::from_millis(500);
/// QUIC stream error code: the receiver doesn't want this video (any more).
const VIDEO_UNWANTED: u32 = 0x56;

static NEXT_VIEWER: AtomicU64 = AtomicU64::new(1);

/// What the sender learns from handing over a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameAck {
    /// Make a keyframe soon: a viewer joined or lost frames.
    pub keyframe: bool,
    /// The network didn't keep up and frames were dropped: send fewer bits.
    pub congested: bool,
}

/// What a viewer asks a device for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoWant {
    Camera(CameraOpts),
    Screen(ScreenOpts),
}

impl VideoWant {
    pub fn kind(self) -> VideoKind {
        match self {
            VideoWant::Camera(_) => VideoKind::Camera,
            VideoWant::Screen(_) => VideoKind::Screen,
        }
    }

    fn msg(self) -> Msg {
        match self {
            VideoWant::Camera(opts) => Msg::CameraWant { on: true, opts },
            VideoWant::Screen(opts) => Msg::ScreenWant { on: true, opts },
        }
    }
}

// ----- what differs between the camera and the screen ------------------------

fn stop_msg(kind: VideoKind) -> Msg {
    match kind {
        VideoKind::Camera => Msg::CameraWant { on: false, opts: CameraOpts::default() },
        VideoKind::Screen => Msg::ScreenWant { on: false, opts: ScreenOpts::default() },
    }
}

fn state_msg(kind: VideoKind, live: bool, message: Option<String>) -> Msg {
    match kind {
        VideoKind::Camera => Msg::CameraState { live, message },
        VideoKind::Screen => Msg::ScreenState { live, message },
    }
}

fn keyframe_msg(kind: VideoKind) -> Msg {
    match kind {
        VideoKind::Camera => Msg::KeyframeWant,
        VideoKind::Screen => Msg::ScreenKeyframeWant,
    }
}

fn stream_header(kind: VideoKind, header: VideoHeader) -> StreamHeader {
    match kind {
        VideoKind::Camera => StreamHeader::Video(header),
        VideoKind::Screen => StreamHeader::Screen(header),
    }
}

/// For the app or sharer: start (`want`) or stop (`None`).
fn wanted_event(
    kind: VideoKind,
    device: &str,
    name: String,
    want: Option<VideoWant>,
    ask: bool,
) -> NodeEvent {
    let device = device.to_string();
    match kind {
        VideoKind::Camera => {
            let opts = match want {
                Some(VideoWant::Camera(o)) => Some(o),
                _ => None,
            };
            NodeEvent::CameraWanted { device, name, opts, ask }
        }
        VideoKind::Screen => {
            let opts = match want {
                Some(VideoWant::Screen(o)) => Some(o),
                _ => None,
            };
            NodeEvent::ScreenWanted { device, name, opts, ask }
        }
    }
}

fn live_event(kind: VideoKind, device: &str, live: bool, sending: bool) -> NodeEvent {
    let device = device.to_string();
    match kind {
        VideoKind::Camera => NodeEvent::Camera { device, live, sending },
        VideoKind::Screen => NodeEvent::Screen { device, live, sending },
    }
}

fn noun(kind: VideoKind) -> &'static str {
    match kind {
        VideoKind::Camera => "camera",
        VideoKind::Screen => "screen",
    }
}

// ----- state -------------------------------------------------------------------

#[derive(Default)]
pub(crate) struct VideoState {
    camera: Side,
    screen: Side,
}

impl VideoState {
    fn side(&mut self, kind: VideoKind) -> &mut Side {
        match kind {
            VideoKind::Camera => &mut self.camera,
            VideoKind::Screen => &mut self.screen,
        }
    }
}

/// One kind of picture: watching other devices', and sending this device's.
#[derive(Default)]
struct Side {
    /// This device can send this picture (the phone app or the PC's sharer says so).
    can_send: bool,
    /// Devices whose picture this device watches, by id.
    watching: HashMap<String, Watch>,
    /// This device's picture, while it is sending.
    source: Option<Source>,
    generation: u64,
    /// Devices whose request the app or sharer was told about and that
    /// hasn't ended: only those need a "stop".
    asked: HashSet<String>,
}

struct Watch {
    want: VideoWant,
    viewers: Vec<Viewer>,
    /// Size of the running video, for viewers that join late.
    started: Option<(u16, u16)>,
    last_key_ask: Option<Instant>,
}

struct Viewer {
    id: u64,
    tx: mpsc::Sender<CameraFeed>,
    /// Lost a frame (or just joined): skip until the next keyframe.
    need_key: bool,
}

struct Source {
    peer: String,
    generation: u64,
    frames: mpsc::Sender<OutFrame>,
    /// The viewer asked for a keyframe.
    want_key: bool,
    /// A frame was dropped: drop the rest up to the next keyframe.
    skipping: bool,
    _mic: Option<MicSend>,
}

impl Source {
    /// Queues a frame for the network, unless it can't be decoded anyway
    /// (an earlier one was dropped and this isn't a keyframe). The frame is
    /// only copied when it's sent.
    fn queue(&mut self, key: bool, frame: impl FnOnce() -> OutFrame) -> FrameAck {
        if self.skipping && !key {
            return FrameAck { keyframe: true, congested: true };
        }
        self.skipping = self.frames.try_send(frame()).is_err();
        let keyframe = self.skipping || std::mem::take(&mut self.want_key);
        FrameAck { keyframe, congested: self.skipping }
    }
}

struct OutFrame {
    pts_us: u64,
    key: bool,
    rotation: u16,
    data: Vec<u8>,
}

/// A running feed for one viewer.
pub struct VideoWatch {
    /// Id of the device whose picture this is.
    pub device: String,
    pub kind: VideoKind,
    pub viewer: u64,
    pub feed: mpsc::Receiver<CameraFeed>,
}

impl Node {
    fn with_side<R>(&self, kind: VideoKind, f: impl FnOnce(&mut Side) -> R) -> R {
        f(self.inner.video.lock().unwrap().side(kind))
    }

    /// Whether a camera or screen goes to or comes from `peer` now.
    pub(crate) fn video_with(&self, peer: &str) -> bool {
        [VideoKind::Camera, VideoKind::Screen].into_iter().any(|kind| {
            self.with_side(kind, |s| {
                s.watching.contains_key(peer) || s.source.as_ref().is_some_and(|src| src.peer == peer)
            })
        })
    }

    // ----- watching another device's camera or screen -------------------------

    /// Asks a paired device for its camera or screen. Frames arrive on the
    /// returned feed; call [`Node::unwatch_video`] when done.
    pub async fn watch_video(&self, device: &str, want: VideoWant) -> Result<VideoWatch> {
        let kind = want.kind();
        let id = self.inner.trust.lock().unwrap().resolve(device)?.id.clone();
        if self.session_tx(&id).is_none() {
            bail!("{} is offline", self.peer_name(&id));
        }
        let (tx, feed) = mpsc::channel(VIEWER_QUEUE);
        let viewer = NEXT_VIEWER.fetch_add(1, Ordering::Relaxed);
        let running = self.with_side(kind, |s| {
            let w = s.watching.entry(id.clone()).or_insert_with(|| Watch {
                want,
                viewers: Vec::new(),
                started: None,
                last_key_ask: None,
            });
            let _ = tx.try_send(match w.started {
                Some((width, height)) => CameraFeed::Started { width, height },
                None => CameraFeed::Waiting,
            });
            w.viewers.push(Viewer { id: viewer, tx, need_key: true });
            let running = w.started.is_some() && w.want == want;
            w.want = want;
            running
        });
        if running {
            self.send(&id, keyframe_msg(kind)).await?;
        } else {
            info!("asking {} for its {}", self.peer_name(&id), noun(kind));
            self.send(&id, want.msg()).await?;
        }
        Ok(VideoWatch { device: id, kind, viewer, feed })
    }

    pub async fn watch_camera(&self, device: &str, opts: CameraOpts) -> Result<VideoWatch> {
        self.watch_video(device, VideoWant::Camera(opts)).await
    }

    pub async fn watch_screen(&self, device: &str, opts: ScreenOpts) -> Result<VideoWatch> {
        self.watch_video(device, VideoWant::Screen(opts)).await
    }

    /// New options (front/back, quality, mic; monitor) for a picture being watched.
    pub async fn set_video_want(&self, device: &str, want: VideoWant) -> Result<()> {
        let changed = self.with_side(want.kind(), |s| {
            let w = s.watching.get_mut(device).context("that video isn't open")?;
            let changed = w.want != want;
            w.want = want;
            anyhow::Ok(changed)
        })?;
        if changed {
            self.send(device, want.msg()).await?;
        }
        Ok(())
    }

    pub async fn set_camera_opts(&self, device: &str, opts: CameraOpts) -> Result<()> {
        self.set_video_want(device, VideoWant::Camera(opts)).await
    }

    /// A viewer is done. The picture stops when its last viewer leaves.
    pub async fn unwatch_video(&self, device: &str, kind: VideoKind, viewer: u64) {
        let last = self.with_side(kind, |s| {
            let Some(w) = s.watching.get_mut(device) else { return false };
            w.viewers.retain(|v| v.id != viewer && !v.tx.is_closed());
            let last = w.viewers.is_empty();
            if last {
                s.watching.remove(device);
            }
            last
        });
        if last {
            info!("closed the {} of {}", noun(kind), self.peer_name(device));
            let _ = self.send(device, stop_msg(kind)).await;
            self.emit(live_event(kind, device, false, false));
        }
    }

    pub async fn unwatch_camera(&self, device: &str, viewer: u64) {
        self.unwatch_video(device, VideoKind::Camera, viewer).await
    }

    /// Whether this device watches `peer`'s camera (and so wants its mic).
    pub(crate) fn camera_watching(&self, peer: &str) -> bool {
        self.with_side(VideoKind::Camera, |s| s.watching.contains_key(peer))
    }

    pub(crate) async fn on_video_stream(
        &self,
        peer: String,
        kind: VideoKind,
        mut recv: quinn::RecvStream,
        header: VideoHeader,
    ) {
        let VideoCodec::H264 = header.codec;
        let wanted = self.with_side(kind, |s| {
            let Some(w) = s.watching.get_mut(&peer) else { return false };
            w.started = Some((header.width, header.height));
            for v in &mut w.viewers {
                v.need_key = true;
                let _ = v.tx.try_send(CameraFeed::Started { width: header.width, height: header.height });
            }
            true
        });
        if !wanted {
            let _ = recv.stop(VIDEO_UNWANTED.into());
            return;
        }
        debug!("{} from {}: {}x{}", noun(kind), self.peer_name(&peer), header.width, header.height);
        let mut head = [0u8; video::FRAME_HEADER];
        loop {
            if recv.read_exact(&mut head).await.is_err() {
                break;
            }
            let f = video::parse_frame_header(&head);
            if f.len > video::MAX_FRAME {
                warn!("{} sent an oversized video frame", self.peer_name(&peer));
                let _ = recv.stop(VIDEO_UNWANTED.into());
                break;
            }
            let mut data = vec![0u8; f.len];
            if recv.read_exact(&mut data).await.is_err() {
                break;
            }
            let (wanted, ask_key) = self.deliver_frame(&peer, kind, f, data);
            if !wanted {
                let _ = recv.stop(VIDEO_UNWANTED.into());
                break;
            }
            if ask_key {
                if let Some(tx) = self.session_tx(&peer) {
                    let _ = tx.try_send(keyframe_msg(kind));
                }
            }
        }
    }

    /// Hands a frame to every viewer. Returns (anyone watching, ask for a keyframe).
    fn deliver_frame(&self, peer: &str, kind: VideoKind, f: video::FrameInfo, data: Vec<u8>) -> (bool, bool) {
        self.with_side(kind, |s| {
            let Some(w) = s.watching.get_mut(peer) else { return (false, false) };
            w.viewers.retain_mut(|v| {
                if v.need_key && !f.key {
                    return !v.tx.is_closed();
                }
                let frame = CameraFeed::Frame {
                    pts_us: f.pts_us,
                    key: f.key,
                    rotation: f.rotation,
                    data: data.clone(),
                };
                match v.tx.try_send(frame) {
                    Ok(()) => {
                        v.need_key = false;
                        true
                    }
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        v.need_key = true;
                        true
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => false,
                }
            });
            let waiting = w.viewers.iter().any(|v| v.need_key);
            let ask = waiting && w.last_key_ask.is_none_or(|t| t.elapsed() >= KEYFRAME_ASK_EVERY);
            if ask {
                w.last_key_ask = Some(Instant::now());
            }
            (!w.viewers.is_empty(), ask)
        })
    }

    fn on_video_state(&self, peer: &str, kind: VideoKind, live: bool, message: Option<String>) {
        if !live {
            let watched = self.with_side(kind, |s| {
                let Some(w) = s.watching.get_mut(peer) else { return false };
                w.started = None;
                let message = message.unwrap_or_else(|| match kind {
                    VideoKind::Camera => "The camera stopped.".into(),
                    VideoKind::Screen => "Sharing stopped.".into(),
                });
                for v in &w.viewers {
                    let _ = v.tx.try_send(CameraFeed::Stopped { message: message.clone() });
                }
                true
            });
            if !watched {
                return;
            }
        }
        self.emit(live_event(kind, peer, live, false));
    }

    // ----- sending this device's camera or screen ---------------------------

    /// This device has a camera to share (set by the phone app).
    pub fn set_camera_source(&self, on: bool) {
        self.with_side(VideoKind::Camera, |s| s.can_send = on);
    }

    /// This device can share its screen (the phone app, or the PC's sharer).
    pub fn set_screen_source(&self, on: bool) {
        self.with_side(VideoKind::Screen, |s| s.can_send = on);
    }

    /// The device this device's screen goes to now, if any.
    pub fn screen_shared_with(&self) -> Option<String> {
        self.with_side(VideoKind::Screen, |s| s.source.as_ref().map(|s| s.peer.clone()))
    }

    fn on_video_want(&self, peer: &str, on: bool, want: VideoWant) {
        let kind = want.kind();
        let name = self.peer_name(peer);
        if !on {
            // Asked to stop (or asked, then closed before the user answered):
            // the app stops; the stream ends right away. The viewer knows, so
            // no reply: a late one could end its next request.
            let (source, asked) =
                self.with_side(kind, |s| (s.source.take_if(|s| s.peer == peer), s.asked.remove(peer)));
            if source.is_none() && !asked {
                return; // refused, or already stopped here: nothing for the app
            }
            info!("{name} closed this device's {}", noun(kind));
            self.emit(wanted_event(kind, peer, name, None, false));
            if source.is_some() {
                drop(source);
                self.emit(live_event(kind, peer, false, true));
            }
            return;
        }
        let (can_send, busy_with, mine) = self.with_side(kind, |s| {
            let src = s.source.as_ref().map(|s| s.peer.clone());
            (s.can_send, src.clone().filter(|p| p != peer), src.as_deref() == Some(peer))
        });
        let me = self.inner.config.lock().unwrap().name.clone();
        let refuse = |message: String| {
            if let Some(tx) = self.session_tx(peer) {
                let _ = tx.try_send(state_msg(kind, false, Some(message)));
            }
        };
        if !can_send {
            return refuse(match kind {
                VideoKind::Camera => format!("{me} has no camera to share."),
                VideoKind::Screen => format!("{me} can't share its screen."),
            });
        }
        let access = self.permissions(peer).map_or(Access::Off, |p| match kind {
            VideoKind::Camera => p.camera,
            VideoKind::Screen => p.screen,
        });
        if access == Access::Off {
            let what = match kind {
                VideoKind::Camera => "use its camera",
                VideoKind::Screen => "see its screen",
            };
            return refuse(format!(
                "{me} doesn't let {name} {what}. You can allow it in Intercourse on {me}."
            ));
        }
        if let Some(other) = busy_with {
            let other = self.peer_name(&other);
            return refuse(match kind {
                VideoKind::Camera => format!("{me}'s camera is in use by {other}."),
                VideoKind::Screen => format!("{me}'s screen is being shared with {other}."),
            });
        }
        info!("{name} wants this device's {}", noun(kind));
        self.with_side(kind, |s| s.asked.insert(peer.to_string()));
        let ask = access == Access::Ask && !mine;
        self.emit(wanted_event(kind, peer, name, Some(want), ask));
    }

    /// The app started the camera for `device`: open the video stream (and the mic).
    pub async fn camera_started(&self, device: &str, width: u16, height: u16, mic: bool) -> Result<()> {
        self.video_started(VideoKind::Camera, device, width, height, mic).await
    }

    /// The sharer started capturing this device's screen for `device`.
    pub async fn screen_started(&self, device: &str, width: u16, height: u16) -> Result<()> {
        self.video_started(VideoKind::Screen, device, width, height, false).await
    }

    async fn video_started(
        &self,
        kind: VideoKind,
        device: &str,
        width: u16,
        height: u16,
        mic: bool,
    ) -> Result<()> {
        let id = self.inner.trust.lock().unwrap().resolve(device)?.id.clone();
        let conn = self.session_conn(&id).context("that device is offline")?;
        let mut stream = conn.open_uni().await?;
        let header = VideoHeader { codec: VideoCodec::H264, width, height };
        write_frame(&mut stream, &stream_header(kind, header)).await?;
        let mic = if mic {
            self.start_mic(&id).map_err(|e| warn!("the mic didn't start: {e:#}")).ok()
        } else {
            None
        };
        let (tx, rx) = mpsc::channel(SEND_QUEUE);
        let generation = self.with_side(kind, |s| {
            s.generation += 1;
            // Replaces (and so ends) any earlier stream.
            s.source = Some(Source {
                peer: id.clone(),
                generation: s.generation,
                frames: tx,
                want_key: false,
                skipping: false,
                _mic: mic,
            });
            s.generation
        });
        tokio::spawn(self.clone().video_writer(id.clone(), kind, generation, stream, rx));
        info!("{} streaming to {} ({width}x{height})", noun(kind), self.peer_name(&id));
        self.send(&id, state_msg(kind, true, None)).await?;
        self.emit(live_event(kind, &id, true, true));
        Ok(())
    }

    /// One encoded camera frame from the app (Annex-B; keyframes carry
    /// SPS/PPS). `rotation`: degrees clockwise to show it upright. Returns
    /// true when the encoder should make a keyframe soon.
    pub fn video_frame(&self, data: &[u8], pts_us: u64, key: bool, rotation: u16) -> bool {
        self.queue_frame(VideoKind::Camera, data, pts_us, key, rotation).is_some_and(|a| a.keyframe)
    }

    /// One encoded screen frame (as for [`Node::video_frame`]). An error
    /// means sharing ended: the sharer should stop.
    pub fn screen_frame(&self, data: &[u8], pts_us: u64, key: bool) -> Result<FrameAck> {
        self.queue_frame(VideoKind::Screen, data, pts_us, key, 0).context("Sharing ended.")
    }

    /// `None` when nothing is being sent.
    fn queue_frame(
        &self,
        kind: VideoKind,
        data: &[u8],
        pts_us: u64,
        key: bool,
        rotation: u16,
    ) -> Option<FrameAck> {
        self.with_side(kind, |side| {
            let s = side.source.as_mut()?;
            Some(s.queue(key, || OutFrame { pts_us, key, rotation, data: data.to_vec() }))
        })
    }

    /// The app stopped the camera for `device`, or never started it.
    /// `message` tells the viewer why ("Declined on Phone.", a camera error);
    /// it is needed when the camera never started, or the viewer isn't told.
    pub async fn camera_stopped(&self, device: &str, message: Option<String>) {
        self.video_stopped(VideoKind::Camera, device, message).await
    }

    /// Sharing with `device` stopped (Stop pressed, declined, an error).
    pub async fn screen_stopped(&self, device: &str, message: Option<String>) {
        self.video_stopped(VideoKind::Screen, device, message).await
    }

    async fn video_stopped(&self, kind: VideoKind, device: &str, message: Option<String>) {
        let id = match self.inner.trust.lock().unwrap().resolve(device) {
            Ok(d) => d.id.clone(),
            Err(_) => return,
        };
        let source = self.with_side(kind, |s| {
            s.asked.remove(&id);
            s.source.take_if(|s| s.peer == id)
        });
        let was_live = source.is_some();
        drop(source);
        if !was_live && message.is_none() {
            return; // already stopped (the viewer closed it)
        }
        info!("{} stopped", noun(kind));
        let _ = self.send(&id, state_msg(kind, false, message)).await;
        if was_live {
            self.emit(live_event(kind, &id, false, true));
        }
    }

    async fn video_writer(
        self,
        peer: String,
        kind: VideoKind,
        generation: u64,
        mut stream: quinn::SendStream,
        mut rx: mpsc::Receiver<OutFrame>,
    ) {
        while let Some(f) = rx.recv().await {
            let head = video::frame_header(f.data.len(), f.key, f.rotation, f.pts_us);
            if let Err(e) = async {
                stream.write_all(&head).await?;
                stream.write_all(&f.data).await
            }
            .await
            {
                debug!("{} stream to {} ended: {e}", noun(kind), self.peer_name(&peer));
                let current = self.with_side(kind, |s| {
                    let current = s.source.as_ref().is_some_and(|s| s.generation == generation);
                    if current {
                        s.asked.remove(&peer);
                    }
                    current
                });
                if current {
                    // The viewer is gone: let the app or sharer stop.
                    let name = self.peer_name(&peer);
                    self.emit(wanted_event(kind, &peer, name, None, false));
                }
                return;
            }
        }
        let _ = stream.finish();
    }

    // ----- both sides -------------------------------------------------------

    pub(crate) fn on_video_msg(&self, peer: &str, msg: Msg) {
        match msg {
            Msg::CameraWant { on, opts } => self.on_video_want(peer, on, VideoWant::Camera(opts)),
            Msg::ScreenWant { on, opts } => self.on_video_want(peer, on, VideoWant::Screen(opts)),
            Msg::CameraState { live, message } => self.on_video_state(peer, VideoKind::Camera, live, message),
            Msg::ScreenState { live, message } => self.on_video_state(peer, VideoKind::Screen, live, message),
            Msg::KeyframeWant => self.keyframe_wanted(peer, VideoKind::Camera),
            Msg::ScreenKeyframeWant => self.keyframe_wanted(peer, VideoKind::Screen),
            _ => {}
        }
    }

    fn keyframe_wanted(&self, peer: &str, kind: VideoKind) {
        self.with_side(kind, |s| {
            if let Some(src) = s.source.as_mut().filter(|src| src.peer == peer) {
                src.want_key = true;
            }
        });
    }

    /// A session came up: ask again for pictures that were being watched.
    pub(crate) fn video_peer_back(&self, peer: &str) {
        for kind in [VideoKind::Camera, VideoKind::Screen] {
            let want = self.with_side(kind, |s| {
                let w = s.watching.get_mut(peer)?;
                for v in &w.viewers {
                    let _ = v.tx.try_send(CameraFeed::Waiting);
                }
                Some(w.want)
            });
            if let (Some(want), Some(tx)) = (want, self.session_tx(peer)) {
                let _ = tx.try_send(want.msg());
            }
        }
    }

    pub(crate) fn video_peer_gone(&self, peer: &str) {
        let name = self.peer_name(peer);
        for kind in [VideoKind::Camera, VideoKind::Screen] {
            let (source, asked) = self.with_side(kind, |s| {
                if let Some(w) = s.watching.get_mut(peer) {
                    w.started = None;
                    for v in &w.viewers {
                        let _ =
                            v.tx.try_send(CameraFeed::Stopped { message: format!("{name} disconnected.") });
                    }
                }
                (s.source.take_if(|s| s.peer == peer), s.asked.remove(peer))
            });
            // Also closes an "Allow?" question the viewer can no longer use.
            if source.is_some() || asked {
                self.emit(wanted_event(kind, peer, name.clone(), None, false));
            }
            if source.is_some() {
                drop(source);
                self.emit(live_event(kind, peer, false, true));
            }
        }
    }

    pub(crate) fn video_shutdown(&self) {
        for kind in [VideoKind::Camera, VideoKind::Screen] {
            let (source, watched) = self.with_side(kind, |s| {
                (s.source.take(), s.watching.drain().map(|(id, _)| id).collect::<Vec<_>>())
            });
            if let Some(s) = source {
                if let Some(tx) = self.session_tx(&s.peer) {
                    let _ = tx.try_send(state_msg(kind, false, Some("Intercourse was closed.".into())));
                }
            }
            for id in watched {
                if let Some(tx) = self.session_tx(&id) {
                    let _ = tx.try_send(stop_msg(kind));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(key: bool) -> OutFrame {
        OutFrame { pts_us: 0, key, rotation: 0, data: vec![1] }
    }

    /// A network that can't keep up: the sender hears it, and frames that
    /// can't be decoded any more aren't sent.
    #[test]
    fn a_full_queue_means_congestion() {
        let (tx, mut rx) = mpsc::channel(2);
        let mut s = Source {
            peer: "pc".into(),
            generation: 1,
            frames: tx,
            want_key: false,
            skipping: false,
            _mic: None,
        };
        let fine = FrameAck::default();
        assert_eq!(s.queue(true, || frame(true)), fine);
        assert_eq!(s.queue(false, || frame(false)), fine);
        // The queue is full: this frame is dropped, so the next ones can't be decoded.
        let dropped = FrameAck { keyframe: true, congested: true };
        assert_eq!(s.queue(false, || frame(false)), dropped);
        rx.try_recv().unwrap();
        rx.try_recv().unwrap();
        assert_eq!(s.queue(false, || panic!("not copied: it would be dropped")), dropped);
        // A keyframe gets through and things are back to normal.
        assert_eq!(s.queue(true, || frame(true)), fine);
        assert!(rx.try_recv().unwrap().key);
        // A viewer asked for a keyframe: told once.
        s.want_key = true;
        assert_eq!(s.queue(false, || frame(false)), FrameAck { keyframe: true, congested: false });
        assert_eq!(s.queue(false, || frame(false)), fine);
    }
}
