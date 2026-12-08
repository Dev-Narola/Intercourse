//! Intercourse on Android: the core as a shared library (`libintercourse_android.so`)
//! that the app's foreground service loads. Kotlin drives it through the JNI
//! functions in [`jni_api`] (class `app.intercourse.Native`):
//!
//! - `start(dataDir, downloadsDir, deviceName)` starts the node (once);
//! - `request(json)` answers an `IpcRequest` with an `IpcReply`, both JSON;
//! - `nextEvent(timeoutMs)` waits for the next [`AppEvent`] as JSON, such as
//!   a node event or "put this text on the clipboard";
//! - `localCopy(text)` reports text copied on the phone;
//! - `sendFiles(device, json)` sends files the app opened, under their names;
//! - `setState(json)` reports the phone's state (`DeviceState` as JSON), such as
//!   earbuds connecting, so PC sound can follow them;
//! - `setCameraSource(on)` says whether this phone has a camera to share;
//! - `setControlReady(whyNot)` says whether the app's accessibility service
//!   can take a PC's mouse and keyboard (`{"input": ...}` events);
//! - `videoFrame(buffer, offset, size, ptsUs, flags, rotation)` passes one
//!   output buffer of the app's H.264 encoder (`MediaCodec`) to the PC that
//!   watches the camera (after `CameraStarted`, see [`Bridge::video_buffer`]);
//! - `stop()`.
//!
//! Sound from PCs plays through AAudio (`ic-audio`), straight from the core,
//! and so does the mic while a PC watches the camera.
//!
//! Kotlin calls these from its own threads, never the main thread: requests
//! may wait on the network.

mod jni_api;
mod logging;

use std::borrow::Cow;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Result};
use ic_clipboard::ClipboardBackend;
use ic_core::config::Config;
use ic_core::identity::PlainKeys;
use ic_core::input::InputInjector;
use ic_core::{Node, NodeOptions};
use ic_proto::ipc::{IpcReply, IpcRequest, NodeEvent};
use ic_proto::{DeviceState, InputEvent};
use serde::Serialize;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use tracing::{debug, info};

/// Something for the app to handle, sent to Kotlin as JSON:
/// `{"node": {...}}`, `{"set_clipboard": "text"}` or `{"input": {...}}`.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AppEvent {
    /// Anything the core reports: devices, pairing, transfers...
    Node(NodeEvent),
    /// Text copied on another device: put it on this phone's clipboard.
    SetClipboard(String),
    /// A PC's mouse or keyboard working this phone: for the app's
    /// accessibility service (`{"input":{"Move":{"x":10,"y":20}}}`).
    Input(InputEvent),
}

/// Received text goes to the app, which owns the Android clipboard.
struct AppClipboard(mpsc::UnboundedSender<AppEvent>);

impl ClipboardBackend for AppClipboard {
    fn set_text(&self, text: &str) -> Result<()> {
        self.0.send(AppEvent::SetClipboard(text.to_string())).map_err(|_| anyhow!("the app isn't listening"))
    }
}

/// Until the user turns the accessibility service on, PCs are told how.
const CONTROL_OFF: &str = "Turn on Intercourse in the phone's Accessibility settings first.";

/// A PC's mouse and keyboard go to the app, whose accessibility service
/// moves a pointer, taps and types.
struct AppInjector {
    tx: mpsc::UnboundedSender<AppEvent>,
    /// Why the app can't take input now, if it can't.
    not_ready: Mutex<Option<String>>,
}

impl InputInjector for AppInjector {
    fn ready(&self) -> Result<()> {
        match self.not_ready.lock().unwrap().as_deref() {
            Some(why) => Err(anyhow!("{why}")),
            None => Ok(()),
        }
    }

    fn inject(&self, ev: &InputEvent) {
        let _ = self.tx.send(AppEvent::Input(ev.clone()));
    }
}

/// A running core.
pub struct Bridge {
    rt: tokio::runtime::Runtime,
    node: Node,
    events: Mutex<mpsc::UnboundedReceiver<AppEvent>>,
    video: Mutex<H264Frames>,
    injector: Arc<AppInjector>,
}

/// `MediaCodec.BufferInfo` flags.
const BUFFER_FLAG_KEY_FRAME: i32 = 1;
const BUFFER_FLAG_CODEC_CONFIG: i32 = 2;

/// Turns MediaCodec's output into frames a decoder can start from: the codec
/// config (SPS/PPS) comes once, in its own buffer, and goes in front of every
/// keyframe, so a viewer that joins (or skips ahead) can decode.
#[derive(Default)]
struct H264Frames {
    config: Vec<u8>,
}

impl H264Frames {
    /// The frame to send and whether it is a keyframe, or `None` for config.
    fn push<'a>(&mut self, data: &'a [u8], flags: i32) -> Option<(Cow<'a, [u8]>, bool)> {
        if flags & BUFFER_FLAG_CODEC_CONFIG != 0 {
            self.config = data.to_vec();
            return None;
        }
        let key = flags & BUFFER_FLAG_KEY_FRAME != 0;
        if key && !self.config.is_empty() && first_nal_type(data) != Some(7) {
            return Some((Cow::Owned([&self.config[..], data].concat()), true));
        }
        Some((Cow::Borrowed(data), key))
    }
}

/// Type of the first NAL unit of an Annex-B buffer (7 = SPS).
fn first_nal_type(data: &[u8]) -> Option<u8> {
    let rest = data.strip_prefix(&[0, 0, 0, 1]).or_else(|| data.strip_prefix(&[0, 0, 1]))?;
    rest.first().map(|h| h & 0x1f)
}

impl Bridge {
    /// Starts the node. `name` names this device on first start only (it can
    /// be renamed later); `downloads` is where received files go unless the
    /// user chose another folder.
    pub fn start(data_dir: &Path, downloads: &Path, name: &str) -> Result<Bridge> {
        Self::start_with(data_dir, downloads, name, |_| {})
    }

    fn start_with(
        data_dir: &Path,
        downloads: &Path,
        name: &str,
        adjust: impl FnOnce(&mut NodeOptions),
    ) -> Result<Bridge> {
        std::fs::create_dir_all(data_dir)?;
        let fresh = !data_dir.join("config.toml").exists();
        let mut config = Config::load_or_create(data_dir)?;
        if fresh && !name.trim().is_empty() {
            config.name = name.trim().to_string();
            config.save(data_dir)?;
        }
        if config.downloads.is_none() {
            config.downloads = Some(downloads.to_path_buf());
        }

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("ic-core")
            .enable_all()
            .build()?;
        let mut opts = NodeOptions::new(data_dir.to_path_buf(), config, Box::new(PlainKeys));
        adjust(&mut opts);
        let node = rt.block_on(Node::start(opts))?;

        let (tx, rx) = mpsc::unbounded_channel();
        node.set_clipboard_backend(Arc::new(AppClipboard(tx.clone())));
        node.set_audio_backend(Arc::new(ic_audio::CpalAudio::new()));
        let injector =
            Arc::new(AppInjector { tx: tx.clone(), not_ready: Mutex::new(Some(CONTROL_OFF.into())) });
        node.set_input_injector(injector.clone());
        let mut sub = node.subscribe();
        rt.spawn(async move {
            loop {
                match sub.recv().await {
                    Ok(ev) => {
                        if tx.send(AppEvent::Node(ev)).is_err() {
                            break;
                        }
                    }
                    Err(RecvError::Lagged(n)) => debug!("app missed {n} events"),
                    Err(RecvError::Closed) => break,
                }
            }
        });
        info!("core started for the app");
        Ok(Bridge { rt, node, events: Mutex::new(rx), video: Mutex::default(), injector })
    }

    /// Whether the app's accessibility service can take a PC's mouse and
    /// keyboard: `None` when it can, else why not (told to the PC); an empty
    /// reason means the service is off.
    pub fn set_control_ready(&self, why_not: Option<String>) {
        let why_not = why_not.map(|w| if w.trim().is_empty() { CONTROL_OFF.to_string() } else { w });
        *self.injector.not_ready.lock().unwrap() = why_not;
    }

    /// Whether this phone has a camera to share with the PCs.
    pub fn set_camera_source(&self, on: bool) {
        self.node.set_camera_source(on);
    }

    /// One output buffer of the app's H.264 encoder (Annex-B), with the
    /// `MediaCodec.BufferInfo` flags. `rotation`: degrees clockwise to show it
    /// upright. Returns true when the encoder should make a keyframe now.
    pub fn video_buffer(&self, data: &[u8], pts_us: u64, flags: i32, rotation: u16) -> bool {
        let mut video = self.video.lock().unwrap();
        match video.push(data, flags) {
            Some((frame, key)) => self.node.video_frame(&frame, pts_us, key, rotation),
            None => false,
        }
    }

    /// `IpcRequest` JSON in, `IpcReply` JSON out.
    pub fn request_json(&self, json: &str) -> String {
        let reply = match serde_json::from_str::<IpcRequest>(json) {
            Ok(req) => self.rt.block_on(self.node.request(req)),
            Err(e) => IpcReply::Error(format!("bad request: {e}")),
        };
        to_json(&reply)
    }

    /// The next event, or `None` after `wait`.
    pub fn next_event(&self, wait: Duration) -> Option<AppEvent> {
        let mut rx = self.events.lock().unwrap();
        self.rt.block_on(async { tokio::time::timeout(wait, rx.recv()).await.ok().flatten() })
    }

    /// Text the user copied on the phone.
    pub fn local_copy(&self, text: String) {
        let node = self.node.clone();
        self.rt.spawn(async move { node.local_clipboard_changed(text).await });
    }

    /// The phone's state as JSON (`DeviceState`): locked, battery, earbuds...
    pub fn set_state_json(&self, json: &str) -> Result<()> {
        let state: DeviceState = serde_json::from_str(json)?;
        let _rt = self.rt.enter();
        self.node.set_local_state(state);
        Ok(())
    }

    /// Sends files the app opened: JSON `[[fd, "name"], ...]`. Takes
    /// ownership of the file descriptors and closes them when done.
    pub fn send_files_json(&self, device: &str, files_json: &str) -> String {
        let reply = match serde_json::from_str::<Vec<(i32, String)>>(files_json) {
            Ok(files) => match self.send_fds(device, files) {
                Ok(transfer_id) => IpcReply::TransferStarted { transfer_id },
                Err(e) => IpcReply::Error(format!("{e:#}")),
            },
            Err(e) => IpcReply::Error(format!("bad file list: {e}")),
        };
        to_json(&reply)
    }

    #[cfg(unix)]
    fn send_fds(&self, device: &str, files: Vec<(i32, String)>) -> Result<u64> {
        use std::os::fd::FromRawFd;
        // SAFETY: the app detached these descriptors and hands them to us.
        let open: Vec<std::fs::File> =
            files.iter().map(|(fd, _)| unsafe { std::fs::File::from_raw_fd(*fd) }).collect();
        let named = files
            .into_iter()
            .map(|(fd, name)| (std::path::PathBuf::from(format!("/proc/self/fd/{fd}")), name))
            .collect();
        self.rt.block_on(self.node.send_named_files(device, named, Box::new(open)))
    }

    #[cfg(not(unix))]
    fn send_fds(&self, _device: &str, _files: Vec<(i32, String)>) -> Result<u64> {
        Err(anyhow!("sending by file descriptor needs Android or Linux"))
    }

    /// Disconnects from every device and stops.
    pub fn stop(&self) {
        self.rt.block_on(self.node.shutdown());
    }
}

fn to_json<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|e| format!("{{\"Error\":\"couldn't encode the reply: {e}\"}}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_shapes_the_app_relies_on() {
        assert_eq!(serde_json::from_str::<IpcRequest>("\"Status\"").unwrap(), IpcRequest::Status);
        assert_eq!(
            serde_json::from_str::<IpcRequest>(r#"{"Pair":{"target":"Desk"}}"#).unwrap(),
            IpcRequest::Pair { target: "Desk".into() }
        );
        assert_eq!(to_json(&IpcReply::Ok), "\"Ok\"");
        assert_eq!(to_json(&AppEvent::SetClipboard("hi".into())), r#"{"set_clipboard":"hi"}"#);
        let ev = AppEvent::Node(NodeEvent::DeviceLost { id: "ab".into() });
        assert_eq!(to_json(&ev), r#"{"node":{"DeviceLost":{"id":"ab"}}}"#);
        // What Control.kt reads.
        let mv = AppEvent::Input(InputEvent::Move { x: 10, y: 20 });
        assert_eq!(to_json(&mv), r#"{"input":{"Move":{"x":10,"y":20}}}"#);
        assert_eq!(to_json(&AppEvent::Input(InputEvent::Leave)), r#"{"input":"Leave"}"#);
        let click = AppEvent::Input(InputEvent::Button { button: ic_proto::MouseButton::Left, down: true });
        assert_eq!(to_json(&click), r#"{"input":{"Button":{"button":"Left","down":true}}}"#);
        let wheel = AppEvent::Input(InputEvent::Wheel { dx: 0, dy: -120 });
        assert_eq!(to_json(&wheel), r#"{"input":{"Wheel":{"dx":0,"dy":-120}}}"#);
        assert_eq!(
            serde_json::from_str::<IpcRequest>(
                r#"{"SetScreen":{"screen":{"width":1080,"height":2400,"scale_pct":275}}}"#
            )
            .unwrap(),
            IpcRequest::SetScreen {
                screen: ic_proto::ScreenInfo { width: 1080, height: 2400, scale_pct: 275 }
            }
        );
    }

    #[test]
    fn control_waits_for_the_accessibility_service() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let i = AppInjector { tx, not_ready: Mutex::new(Some(CONTROL_OFF.into())) };
        assert!(i.ready().unwrap_err().to_string().contains("Accessibility"));
        *i.not_ready.lock().unwrap() = None;
        assert!(i.ready().is_ok());
        i.inject(&InputEvent::Enter { x: 1, y: 2 });
        assert_eq!(rx.try_recv().unwrap(), AppEvent::Input(InputEvent::Enter { x: 1, y: 2 }));
    }

    #[test]
    fn keyframes_carry_the_codec_config() {
        let mut v = H264Frames::default();
        let sps_pps = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3];
        let idr = [0, 0, 0, 1, 0x65, 9, 9];
        let p = [0, 0, 0, 1, 0x41, 7];
        // Before the config: passed as is.
        assert_eq!(v.push(&idr, BUFFER_FLAG_KEY_FRAME), Some((Cow::Borrowed(&idr[..]), true)));
        assert_eq!(v.push(&sps_pps, BUFFER_FLAG_CODEC_CONFIG), None);
        let (frame, key) = v.push(&idr, BUFFER_FLAG_KEY_FRAME).unwrap();
        assert!(key);
        assert_eq!(frame[..sps_pps.len()], sps_pps);
        assert_eq!(frame[sps_pps.len()..], idr);
        assert_eq!(v.push(&p, 0), Some((Cow::Borrowed(&p[..]), false)));
        // An encoder that already puts the config in front: not doubled.
        let whole = [&sps_pps[..], &idr[..]].concat();
        assert_eq!(v.push(&whole, BUFFER_FLAG_KEY_FRAME).unwrap().0.len(), whole.len());
        assert_eq!(first_nal_type(&[0, 0, 1, 0x67]), Some(7));
        assert_eq!(first_nal_type(&[1, 2, 3]), None);
    }

    #[test]
    fn starts_answers_and_stops() {
        let dir = std::env::temp_dir().join(format!("ic-android-{}", std::process::id()));
        let b = Bridge::start_with(&dir.join("data"), &dir.join("Download"), "Test Phone", |o| {
            o.bind_ip = std::net::Ipv4Addr::LOCALHOST;
            o.config.port = 0;
            o.config.discovery = false;
        })
        .unwrap();
        let status = b.request_json("\"Status\"");
        assert!(status.contains("\"Test Phone\""), "{status}");
        assert!(b.request_json("{\"Nope\":1}").starts_with("{\"Error\""));
        assert!(b.next_event(Duration::from_millis(10)).is_none());
        b.set_state_json(
            r#"{"locked":false,"screen_on":true,"battery":80,"charging":false,"headphones":true}"#,
        )
        .unwrap();
        assert!(b.set_state_json("{}").is_err());
        let sound = b.request_json("\"SoundStatus\"");
        assert!(sound.contains("\"follow\":true"), "{sound}");
        b.set_camera_source(true);
        assert!(!b.video_buffer(&[0, 0, 0, 1, 0x65], 0, BUFFER_FLAG_KEY_FRAME, 90), "nobody watches");
        let started =
            b.request_json(r#"{"CameraStarted":{"device":"nobody","width":640,"height":480,"mic":false}}"#);
        assert!(started.starts_with("{\"Error\""), "{started}");
        b.stop();
        let _ = std::fs::remove_dir_all(dir);
    }
}
