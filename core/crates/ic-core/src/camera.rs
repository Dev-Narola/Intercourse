//! Phone camera and mic for the PCs (PRD F6).
//!
//! A PC asks a device for its camera (`Msg::CameraWant`). The device's app
//! confirms with its user when needed, starts the camera and an H.264
//! encoder, and hands the encoded frames to the core ([`Node::camera_started`],
//! [`Node::video_frame`]). The core sends them on a QUIC stream of their own;
//! the mic goes as audio datagrams (see `audio`). On the PC, viewers (local
//! IPC clients) get the frames through [`Node::watch_camera`] and decode them
//! in their own process, so the core stays small.
//!
//! If a viewer or the network falls behind, frames are dropped up to the next
//! keyframe, and a keyframe is asked for, so the delay never builds up.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use ic_proto::framing::write_frame;
use ic_proto::ipc::{CameraFeed, NodeEvent};
use ic_proto::{video, Access, CameraOpts, Msg, StreamHeader, VideoCodec, VideoHeader};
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

#[derive(Default)]
pub(crate) struct CameraState {
    /// This device has a camera it can share (the phone app says so).
    can_send: bool,
    /// Cameras this device watches, by device id.
    watching: HashMap<String, Watch>,
    /// This device's camera, while it is sending.
    source: Option<Source>,
    generation: u64,
    /// Devices whose request the app was told about (`CameraWanted`) and
    /// that hasn't ended: only those need a "stop" for the app.
    asked: HashSet<String>,
}

struct Watch {
    opts: CameraOpts,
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

struct OutFrame {
    pts_us: u64,
    key: bool,
    rotation: u16,
    data: Vec<u8>,
}

/// A running camera feed for one viewer.
pub struct CameraWatch {
    /// Id of the device whose camera this is.
    pub device: String,
    pub viewer: u64,
    pub feed: mpsc::Receiver<CameraFeed>,
}

impl Node {
    // ----- watching another device's camera (PC) ----------------------------

    /// Asks a paired device for its camera. Frames arrive on the returned
    /// feed; call [`Node::unwatch_camera`] when done.
    pub async fn watch_camera(&self, device: &str, opts: CameraOpts) -> Result<CameraWatch> {
        let id = self.inner.trust.lock().unwrap().resolve(device)?.id.clone();
        if self.session_tx(&id).is_none() {
            bail!("{} is offline", self.peer_name(&id));
        }
        let (tx, feed) = mpsc::channel(VIEWER_QUEUE);
        let viewer = NEXT_VIEWER.fetch_add(1, Ordering::Relaxed);
        let running = {
            let mut c = self.inner.camera.lock().unwrap();
            let w = c.watching.entry(id.clone()).or_insert_with(|| Watch {
                opts,
                viewers: Vec::new(),
                started: None,
                last_key_ask: None,
            });
            let _ = tx.try_send(match w.started {
                Some((width, height)) => CameraFeed::Started { width, height },
                None => CameraFeed::Waiting,
            });
            w.viewers.push(Viewer { id: viewer, tx, need_key: true });
            let running = w.started.is_some() && w.opts == opts;
            w.opts = opts;
            running
        };
        if running {
            self.send(&id, Msg::KeyframeWant).await?;
        } else {
            info!("asking {} for its camera", self.peer_name(&id));
            self.send(&id, Msg::CameraWant { on: true, opts }).await?;
        }
        Ok(CameraWatch { device: id, viewer, feed })
    }

    /// New options (front/back, quality, mic) for a camera being watched.
    pub async fn set_camera_opts(&self, device: &str, opts: CameraOpts) -> Result<()> {
        {
            let mut c = self.inner.camera.lock().unwrap();
            let w = c.watching.get_mut(device).context("that camera isn't open")?;
            if w.opts == opts {
                return Ok(());
            }
            w.opts = opts;
        }
        self.send(device, Msg::CameraWant { on: true, opts }).await
    }

    /// A viewer is done. The camera stops when its last viewer leaves.
    pub async fn unwatch_camera(&self, device: &str, viewer: u64) {
        let last = {
            let mut c = self.inner.camera.lock().unwrap();
            let Some(w) = c.watching.get_mut(device) else { return };
            w.viewers.retain(|v| v.id != viewer && !v.tx.is_closed());
            let last = w.viewers.is_empty();
            if last {
                c.watching.remove(device);
            }
            last
        };
        if last {
            info!("closed the camera of {}", self.peer_name(device));
            let _ = self.send(device, Msg::CameraWant { on: false, opts: CameraOpts::default() }).await;
            self.emit(NodeEvent::Camera { device: device.to_string(), live: false, sending: false });
        }
    }

    /// Whether this device watches `peer`'s camera (and so wants its mic).
    pub(crate) fn camera_watching(&self, peer: &str) -> bool {
        self.inner.camera.lock().unwrap().watching.contains_key(peer)
    }

    pub(crate) async fn on_video_stream(
        &self,
        peer: String,
        mut recv: quinn::RecvStream,
        header: VideoHeader,
    ) {
        let VideoCodec::H264 = header.codec;
        {
            let mut c = self.inner.camera.lock().unwrap();
            let Some(w) = c.watching.get_mut(&peer) else {
                drop(c);
                let _ = recv.stop(VIDEO_UNWANTED.into());
                return;
            };
            w.started = Some((header.width, header.height));
            for v in &mut w.viewers {
                v.need_key = true;
                let _ = v.tx.try_send(CameraFeed::Started { width: header.width, height: header.height });
            }
        }
        debug!("video from {}: {}x{}", self.peer_name(&peer), header.width, header.height);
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
            let (wanted, ask_key) = self.deliver_frame(&peer, f, data);
            if !wanted {
                let _ = recv.stop(VIDEO_UNWANTED.into());
                break;
            }
            if ask_key {
                if let Some(tx) = self.session_tx(&peer) {
                    let _ = tx.try_send(Msg::KeyframeWant);
                }
            }
        }
    }

    /// Hands a frame to every viewer. Returns (anyone watching, ask for a keyframe).
    fn deliver_frame(&self, peer: &str, f: video::FrameInfo, data: Vec<u8>) -> (bool, bool) {
        let mut c = self.inner.camera.lock().unwrap();
        let Some(w) = c.watching.get_mut(peer) else { return (false, false) };
        w.viewers.retain_mut(|v| {
            if v.need_key && !f.key {
                return !v.tx.is_closed();
            }
            let frame =
                CameraFeed::Frame { pts_us: f.pts_us, key: f.key, rotation: f.rotation, data: data.clone() };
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
    }

    fn on_camera_state(&self, peer: &str, live: bool, message: Option<String>) {
        if !live {
            let mut c = self.inner.camera.lock().unwrap();
            let Some(w) = c.watching.get_mut(peer) else { return };
            w.started = None;
            let message = message.unwrap_or_else(|| "The camera stopped.".into());
            for v in &w.viewers {
                let _ = v.tx.try_send(CameraFeed::Stopped { message: message.clone() });
            }
        }
        self.emit(NodeEvent::Camera { device: peer.to_string(), live, sending: false });
    }

    // ----- sending this device's camera (phone) -----------------------------

    /// This device has a camera to share (set by the phone app).
    pub fn set_camera_source(&self, on: bool) {
        self.inner.camera.lock().unwrap().can_send = on;
    }

    fn on_camera_want(&self, peer: &str, on: bool, opts: CameraOpts) {
        let name = self.peer_name(peer);
        let (can_send, busy_with, mine) = {
            let c = self.inner.camera.lock().unwrap();
            let src = c.source.as_ref().map(|s| s.peer.clone());
            (c.can_send, src.clone().filter(|p| p != peer), src.as_deref() == Some(peer))
        };
        if !on {
            // Asked to stop (or asked, then closed before the user answered):
            // the app stops the camera; the stream ends right away. The PC
            // knows, so no reply: a late one could end its next request.
            let (source, asked) = {
                let mut c = self.inner.camera.lock().unwrap();
                (c.source.take_if(|s| s.peer == peer), c.asked.remove(peer))
            };
            if source.is_none() && !asked {
                return; // refused, or already stopped here: nothing for the app
            }
            info!("{name} closed this device's camera");
            self.emit(NodeEvent::CameraWanted { device: peer.to_string(), name, opts: None, ask: false });
            if source.is_some() {
                drop(source);
                self.emit(NodeEvent::Camera { device: peer.to_string(), live: false, sending: true });
            }
            return;
        }
        let me = self.inner.config.lock().unwrap().name.clone();
        let refuse = |message: String| {
            if let Some(tx) = self.session_tx(peer) {
                let _ = tx.try_send(Msg::CameraState { live: false, message: Some(message) });
            }
        };
        if !can_send {
            return refuse(format!("{me} has no camera to share."));
        }
        let access = self.permissions(peer).map_or(Access::Off, |p| p.camera);
        if access == Access::Off {
            return refuse(format!(
                "{me} doesn't let {name} use its camera. You can allow it in Intercourse on {me}."
            ));
        }
        if let Some(other) = busy_with {
            return refuse(format!("{me}'s camera is in use by {}.", self.peer_name(&other)));
        }
        info!("{name} wants this device's camera");
        self.inner.camera.lock().unwrap().asked.insert(peer.to_string());
        self.emit(NodeEvent::CameraWanted {
            device: peer.to_string(),
            name,
            opts: Some(opts),
            ask: access == Access::Ask && !mine,
        });
    }

    /// The app started the camera for `device`: open the video stream (and the mic).
    pub async fn camera_started(&self, device: &str, width: u16, height: u16, mic: bool) -> Result<()> {
        let id = self.inner.trust.lock().unwrap().resolve(device)?.id.clone();
        let conn = self.session_conn(&id).context("that device is offline")?;
        let mut stream = conn.open_uni().await?;
        let header = VideoHeader { codec: VideoCodec::H264, width, height };
        write_frame(&mut stream, &StreamHeader::Video(header)).await?;
        let mic = if mic {
            self.start_mic(&id).map_err(|e| warn!("the mic didn't start: {e:#}")).ok()
        } else {
            None
        };
        let (tx, rx) = mpsc::channel(SEND_QUEUE);
        let generation = {
            let mut c = self.inner.camera.lock().unwrap();
            c.generation += 1;
            // Replaces (and so ends) any earlier stream.
            c.source = Some(Source {
                peer: id.clone(),
                generation: c.generation,
                frames: tx,
                want_key: false,
                skipping: false,
                _mic: mic,
            });
            c.generation
        };
        tokio::spawn(self.clone().video_writer(id.clone(), generation, stream, rx));
        info!("camera streaming to {} ({width}x{height})", self.peer_name(&id));
        self.send(&id, Msg::CameraState { live: true, message: None }).await?;
        self.emit(NodeEvent::Camera { device: id, live: true, sending: true });
        Ok(())
    }

    /// One encoded frame from the app (Annex-B; keyframes carry SPS/PPS).
    /// `rotation`: degrees clockwise to show it upright. Returns true when
    /// the encoder should make a keyframe soon.
    pub fn video_frame(&self, data: &[u8], pts_us: u64, key: bool, rotation: u16) -> bool {
        let mut c = self.inner.camera.lock().unwrap();
        let Some(s) = c.source.as_mut() else { return false };
        if s.skipping && !key {
            return true;
        }
        match s.frames.try_send(OutFrame { pts_us, key, rotation, data: data.to_vec() }) {
            Ok(()) => s.skipping = false,
            Err(_) => s.skipping = true,
        }
        s.skipping || std::mem::take(&mut s.want_key)
    }

    /// The app stopped the camera for `device`, or never started it.
    /// `message` tells the PC why ("Declined on Phone.", a camera error); it
    /// is needed when the camera never started, or the PC isn't told.
    pub async fn camera_stopped(&self, device: &str, message: Option<String>) {
        let id = match self.inner.trust.lock().unwrap().resolve(device) {
            Ok(d) => d.id.clone(),
            Err(_) => return,
        };
        let source = {
            let mut c = self.inner.camera.lock().unwrap();
            c.asked.remove(&id);
            c.source.take_if(|s| s.peer == id)
        };
        let was_live = source.is_some();
        drop(source);
        if !was_live && message.is_none() {
            return; // already stopped (the PC closed it)
        }
        info!("camera stopped");
        let _ = self.send(&id, Msg::CameraState { live: false, message }).await;
        if was_live {
            self.emit(NodeEvent::Camera { device: id, live: false, sending: true });
        }
    }

    async fn video_writer(
        self,
        peer: String,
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
                debug!("video stream to {} ended: {e}", self.peer_name(&peer));
                let current = {
                    let mut c = self.inner.camera.lock().unwrap();
                    let current = c.source.as_ref().is_some_and(|s| s.generation == generation);
                    if current {
                        c.asked.remove(&peer);
                    }
                    current
                };
                if current {
                    // The viewer is gone: let the app stop the camera.
                    let name = self.peer_name(&peer);
                    self.emit(NodeEvent::CameraWanted { device: peer, name, opts: None, ask: false });
                }
                return;
            }
        }
        let _ = stream.finish();
    }

    // ----- both sides -------------------------------------------------------

    pub(crate) fn on_camera_msg(&self, peer: &str, msg: Msg) {
        match msg {
            Msg::CameraWant { on, opts } => self.on_camera_want(peer, on, opts),
            Msg::CameraState { live, message } => self.on_camera_state(peer, live, message),
            Msg::KeyframeWant => {
                let mut c = self.inner.camera.lock().unwrap();
                if let Some(s) = c.source.as_mut().filter(|s| s.peer == peer) {
                    s.want_key = true;
                }
            }
            _ => {}
        }
    }

    /// A session came up: ask again for a camera that was being watched.
    pub(crate) fn camera_peer_back(&self, peer: &str) {
        let opts = {
            let mut c = self.inner.camera.lock().unwrap();
            let Some(w) = c.watching.get_mut(peer) else { return };
            for v in &w.viewers {
                let _ = v.tx.try_send(CameraFeed::Waiting);
            }
            w.opts
        };
        if let Some(tx) = self.session_tx(peer) {
            let _ = tx.try_send(Msg::CameraWant { on: true, opts });
        }
    }

    pub(crate) fn camera_peer_gone(&self, peer: &str) {
        let name = self.peer_name(peer);
        let (source, asked) = {
            let mut c = self.inner.camera.lock().unwrap();
            if let Some(w) = c.watching.get_mut(peer) {
                w.started = None;
                for v in &w.viewers {
                    let _ = v.tx.try_send(CameraFeed::Stopped { message: format!("{name} disconnected.") });
                }
            }
            (c.source.take_if(|s| s.peer == peer), c.asked.remove(peer))
        };
        // Also closes an "Allow?" question the PC can no longer use.
        if source.is_some() || asked {
            self.emit(NodeEvent::CameraWanted { device: peer.to_string(), name, opts: None, ask: false });
        }
        if source.is_some() {
            drop(source);
            self.emit(NodeEvent::Camera { device: peer.to_string(), live: false, sending: true });
        }
    }

    pub(crate) fn camera_shutdown(&self) {
        let (source, watched) = {
            let mut c = self.inner.camera.lock().unwrap();
            (c.source.take(), c.watching.drain().map(|(id, _)| id).collect::<Vec<_>>())
        };
        if let Some(s) = source {
            if let Some(tx) = self.session_tx(&s.peer) {
                let _ = tx.try_send(Msg::CameraState {
                    live: false,
                    message: Some("Intercourse was closed.".into()),
                });
            }
        }
        for id in watched {
            if let Some(tx) = self.session_tx(&id) {
                let _ = tx.try_send(Msg::CameraWant { on: false, opts: CameraOpts::default() });
            }
        }
    }
}
