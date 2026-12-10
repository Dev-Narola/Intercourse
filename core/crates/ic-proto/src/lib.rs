//! Intercourse wire protocol: the message types every device speaks.
//!
//! Messages are encoded with `postcard` and sent as length-prefixed frames
//! (`u32` little-endian length, then the bytes) on QUIC streams. See
//! `docs/TECH_STACK_AND_ARCHITECTURE.md` §8 for the channel layout.

use serde::{de::DeserializeOwned, Deserialize, Serialize};

pub mod framing;
pub mod ipc;

/// Bumped on incompatible changes. Devices with a different major refuse to talk.
pub const PROTO_MAJOR: u16 = 1;
/// Bumped on compatible additions. Unknown newer messages are ignored.
pub const PROTO_MINOR: u16 = 0;

/// ALPN for normal sessions between paired devices.
pub const ALPN_MAIN: &[u8] = b"ic/1";
/// ALPN for the one-time pairing handshake.
pub const ALPN_PAIR: &[u8] = b"ic-pair/1";
/// Name put in (and expected from) device certificates. Trust comes from pinned
/// fingerprints, not from this name.
pub const TLS_SERVER_NAME: &str = "intercourse";

/// Default UDP port for QUIC.
pub const DEFAULT_PORT: u16 = 47801;
/// UDP port of the discovery beacon.
pub const BEACON_PORT: u16 = 47800;
/// mDNS / DNS-SD service type.
pub const MDNS_SERVICE_TYPE: &str = "_intercourse._udp.local.";

/// Largest control frame we accept.
pub const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
/// Largest clipboard text we send or accept (PRD F1.4).
pub const MAX_CLIP_BYTES: usize = 1024 * 1024;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Platform {
    Windows,
    Linux,
    Android,
    Other,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Platform::Windows
        } else if cfg!(target_os = "android") {
            Platform::Android
        } else if cfg!(target_os = "linux") {
            Platform::Linux
        } else {
            Platform::Other
        }
    }

    /// Short lowercase label used in discovery TXT records.
    pub fn label(self) -> &'static str {
        match self {
            Platform::Windows => "windows",
            Platform::Linux => "linux",
            Platform::Android => "android",
            Platform::Other => "other",
        }
    }

    pub fn from_label(s: &str) -> Self {
        match s {
            "windows" => Platform::Windows,
            "linux" => Platform::Linux,
            "android" => Platform::Android,
            _ => Platform::Other,
        }
    }

    /// Human-readable name for UI.
    pub fn display(self) -> &'static str {
        match self {
            Platform::Windows => "Windows",
            Platform::Linux => "Linux",
            Platform::Android => "Android",
            Platform::Other => "Device",
        }
    }
}

/// Who a device is. `id` is derived from the device certificate fingerprint.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub platform: Platform,
    pub app_version: String,
}

/// First message on the control stream of every session.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub proto_major: u16,
    pub proto_minor: u16,
    pub device: DeviceInfo,
}

impl Hello {
    pub fn new(device: DeviceInfo) -> Self {
        Self { proto_major: PROTO_MAJOR, proto_minor: PROTO_MINOR, device }
    }
}

/// How much a paired device may do on this device without asking.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Off,
    Ask,
    On,
}

/// Per-device permissions. Defaults follow architecture doc §9.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Permissions {
    pub clipboard: bool,
    /// Receiving files: `On` = auto-accept.
    pub files: Access,
    /// Being controlled by this device's mouse and keyboard.
    pub control: bool,
    pub sound: bool,
    pub camera: Access,
    pub screen: Access,
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            clipboard: true,
            files: Access::On,
            control: true,
            sound: true,
            camera: Access::Ask,
            screen: Access::Ask,
        }
    }
}

/// Live state a device shares with its peers.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceState {
    pub locked: bool,
    pub screen_on: bool,
    pub battery: Option<u8>,
    pub charging: bool,
    pub headphones: bool,
}

/// The latest copied text (PRD F1: latest text only, no history).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ClipText {
    pub id: u64,
    pub text: String,
    pub ts_ms: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// File name only.
    pub name: String,
    /// Path relative to the transfer root, `/`-separated (folders keep their structure).
    pub rel_path: String,
    pub size: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct FileOffer {
    pub transfer_id: u64,
    pub files: Vec<FileEntry>,
    pub total_bytes: u64,
}

/// First frame of every file stream. The stream then carries exactly `size`
/// raw bytes followed by the 32-byte BLAKE3 hash of those bytes.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct FileStreamHeader {
    pub transfer_id: u64,
    pub index: u32,
    pub size: u64,
}

/// First frame of every unidirectional stream: what the stream carries.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum StreamHeader {
    File(FileStreamHeader),
    /// Camera video; then frames as described in [`video`].
    Video(VideoHeader),
    /// Screen video (PRD F7); frames as for the camera.
    Screen(VideoHeader),
}

/// Which picture a video stream carries.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoKind {
    Camera,
    Screen,
}

/// What a viewer asks of a shared screen (PRD F7).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenOpts {
    /// 0: the main monitor; 1, 2, ...: that monitor (PCs).
    pub monitor: u8,
    /// At most this many lines (720 or 1080); smaller screens go as they are.
    pub max_height: u16,
    pub fps: u8,
}

impl Default for ScreenOpts {
    fn default() -> Self {
        Self { monitor: 0, max_height: 1080, fps: 30 }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    /// Annex-B access units; every keyframe carries its SPS and PPS.
    H264,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct VideoHeader {
    pub codec: VideoCodec,
    pub width: u16,
    pub height: u16,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Facing {
    #[default]
    Back,
    Front,
}

/// What a PC asks of a phone camera (PRD F6.6).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct CameraOpts {
    pub facing: Facing,
    /// 480, 720 or 1080 (the shorter side).
    pub height: u16,
    pub fps: u8,
    /// Also send the microphone.
    pub mic: bool,
}

impl Default for CameraOpts {
    fn default() -> Self {
        Self { facing: Facing::Back, height: 720, fps: 30, mic: true }
    }
}

/// A device's screen, for sharing the mouse (PRD F2): its whole desktop (all
/// monitors) in pixels, and how big its pixels are (`scale_pct`: 100 = a
/// 96-dpi PC pixel, 275 = a phone at 2.75× density), so the cursor moves at
/// the same speed everywhere.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenInfo {
    pub width: u32,
    pub height: u32,
    pub scale_pct: u16,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// Mouse and keyboard input as a controlled device applies it (from
/// `InputEnter`, pointer datagrams, `InputButton`, ...).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    /// The cursor arrived at (x, y) on this screen.
    Enter {
        x: u32,
        y: u32,
    },
    Move {
        x: u32,
        y: u32,
    },
    Button {
        button: MouseButton,
        down: bool,
    },
    /// In 1/120ths of a notch; positive = up / right.
    Wheel {
        dx: i32,
        dy: i32,
    },
    /// `key`: USB HID usage (keyboard page). `text`: what it types, on key down.
    Key {
        key: u16,
        down: bool,
        text: Option<String>,
    },
    /// The cursor left: release whatever is held.
    Leave,
    /// An app here holds the pointer (a game turning its view): the mouse
    /// moved this far (the controlling device's pixels).
    MoveBy {
        dx: i32,
        dy: i32,
    },
}

/// Video frames on a video stream: a 13-byte header (data length `u32` LE,
/// flags `u8`, presentation time in microseconds `u64` LE), then the data.
///
/// Flags: bit 0 keyframe; bits 1–2 how far to turn the picture clockwise to
/// show it upright, in quarter turns (a phone's camera sensor is usually
/// mounted sideways, and the phone may turn while streaming).
pub mod video {
    pub const FRAME_HEADER: usize = 13;
    pub const FLAG_KEY: u8 = 1;
    /// Largest frame accepted.
    pub const MAX_FRAME: usize = 4 * 1024 * 1024;

    /// What the header says about a frame.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct FrameInfo {
        pub len: usize,
        pub key: bool,
        /// 0, 90, 180 or 270 degrees clockwise.
        pub rotation: u16,
        pub pts_us: u64,
    }

    pub fn frame_header(len: usize, key: bool, rotation: u16, pts_us: u64) -> [u8; FRAME_HEADER] {
        let mut h = [0u8; FRAME_HEADER];
        h[..4].copy_from_slice(&(len as u32).to_le_bytes());
        let turns = ((rotation / 90) % 4) as u8;
        h[4] = u8::from(key) | (turns << 1);
        h[5..].copy_from_slice(&pts_us.to_le_bytes());
        h
    }

    pub fn parse_frame_header(h: &[u8; FRAME_HEADER]) -> FrameInfo {
        let mut pts = [0u8; 8];
        pts.copy_from_slice(&h[5..]);
        FrameInfo {
            len: u32::from_le_bytes([h[0], h[1], h[2], h[3]]) as usize,
            key: h[4] & FLAG_KEY != 0,
            rotation: ((h[4] >> 1) & 3) as u16 * 90,
            pts_us: u64::from_le_bytes(pts),
        }
    }
}

/// Messages on the control stream of a session between paired devices.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum Msg {
    Hello(Hello),
    Ping,
    Pong,
    State(DeviceState),
    Clip(ClipText),
    FileOffer(FileOffer),
    FileAccept {
        transfer_id: u64,
    },
    FileReject {
        transfer_id: u64,
        reason: String,
    },
    FileDone {
        transfer_id: u64,
        ok: bool,
        error: Option<String>,
    },
    Unpair,
    /// I'm sending you what I play, as audio datagrams tagged `stream`.
    AudioStart {
        stream: u8,
        format: AudioFormat,
    },
    AudioStop {
        stream: u8,
    },
    /// Please start (or stop) sending me what you play.
    AudioWant {
        on: bool,
    },
    /// Please send me your camera (and mic), or stop. Sent again to change options.
    CameraWant {
        on: bool,
        opts: CameraOpts,
    },
    /// The camera started (a video stream follows) or stopped / was refused.
    CameraState {
        live: bool,
        message: Option<String>,
    },
    /// The viewer lost frames: please send a keyframe soon.
    KeyframeWant,
    /// I'm sending you my microphone, as audio datagrams tagged `stream`.
    MicStart {
        stream: u8,
        format: AudioFormat,
    },
    MicStop {
        stream: u8,
    },
    /// My screen (on connect and when it changes), for mouse sharing.
    Screen(ScreenInfo),
    /// Mouse and keyboard (PRD F2), from the device they belong to: the
    /// cursor arrives at (x, y) on your screen. Moves follow as pointer
    /// datagrams; the rest as the messages below.
    InputEnter {
        x: u32,
        y: u32,
    },
    /// The cursor left your screen: release anything held.
    InputLeave,
    InputButton {
        button: MouseButton,
        down: bool,
    },
    /// In 1/120ths of a notch; positive = up / right.
    InputWheel {
        dx: i32,
        dy: i32,
    },
    /// A key by USB HID usage (so keyboard layouts don't matter between PCs),
    /// with the text it types on the sender's layout on key down (for phones).
    InputKey {
        key: u16,
        down: bool,
        text: Option<String>,
    },
    /// You can't control me now (not allowed, not set up): why.
    InputRefused {
        message: String,
    },
    /// Please share your screen with me, or stop. Sent again to change options.
    ScreenWant {
        on: bool,
        opts: ScreenOpts,
    },
    /// Sharing started (a screen stream follows) or stopped / was refused.
    ScreenState {
        live: bool,
        message: Option<String>,
    },
    /// The screen viewer lost frames: please send a keyframe soon.
    ScreenKeyframeWant,
    /// My own mouse was just used here while yours was on my screen: yours
    /// goes back to you, so the two of us never send ours to each other.
    InputTakenBack,
    /// The pointer is on my screen now (my own mouse moved it, or another
    /// device's came here): what's typed on your keyboard comes to me
    /// (`InputKey`), until another device says the same.
    InputFocus,
    /// While your cursor is on my screen: an app here took hold of the
    /// pointer (a game turning its view with the mouse), so send how far the
    /// mouse moves (motion datagrams) instead of where it is, and the edges
    /// don't lead anywhere; or it let go, with the cursor at (x, y).
    InputHeld {
        held: bool,
        x: u32,
        y: u32,
    },
}

/// Raw PCM: signed 16-bit little-endian, interleaved.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    pub rate: u32,
    pub channels: u8,
}

/// QUIC datagrams between paired devices start with a kind byte.
pub mod datagram {
    pub const AUDIO: u8 = 1;
    /// kind, stream, sequence number (u32 LE)
    pub const AUDIO_HEADER: usize = 6;
    /// Audio streams with this bit set are a microphone (`Msg::MicStart`),
    /// the others are what a device plays (`Msg::AudioStart`).
    pub const MIC_STREAM: u8 = 0x80;

    /// An audio datagram: header, then the samples as i16 LE.
    pub fn audio(stream: u8, seq: u32, samples: &[i16]) -> Vec<u8> {
        let mut out = Vec::with_capacity(AUDIO_HEADER + samples.len() * 2);
        out.push(AUDIO);
        out.push(stream);
        out.extend_from_slice(&seq.to_le_bytes());
        for s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    /// `(stream, seq, samples)` of an audio datagram.
    pub fn parse_audio(d: &[u8]) -> Option<(u8, u32, impl Iterator<Item = i16> + '_)> {
        if d.len() < AUDIO_HEADER || d[0] != AUDIO {
            return None;
        }
        let seq = u32::from_le_bytes([d[2], d[3], d[4], d[5]]);
        let body = &d[AUDIO_HEADER..];
        Some((d[1], seq, body.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b))))
    }

    /// Where the shared cursor is on the controlled device's screen. A lost
    /// one doesn't matter: the next one says where it is now.
    pub const POINTER: u8 = 2;
    /// kind, sequence number, x, y (`u32` LE each)
    pub const POINTER_LEN: usize = 13;

    pub fn pointer(seq: u32, x: u32, y: u32) -> [u8; POINTER_LEN] {
        let mut d = [0u8; POINTER_LEN];
        d[0] = POINTER;
        d[1..5].copy_from_slice(&seq.to_le_bytes());
        d[5..9].copy_from_slice(&x.to_le_bytes());
        d[9..].copy_from_slice(&y.to_le_bytes());
        d
    }

    /// `(seq, x, y)` of a pointer datagram.
    pub fn parse_pointer(d: &[u8]) -> Option<(u32, u32, u32)> {
        let d: &[u8; POINTER_LEN] = d.try_into().ok()?;
        if d[0] != POINTER {
            return None;
        }
        let word = |i: usize| u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
        Some((word(1), word(5), word(9)))
    }

    /// How far the mouse moved, while an app on the controlled device holds
    /// the pointer (`Msg::InputHeld`). A lost one is a tiny jump.
    pub const MOTION: u8 = 3;
    /// kind, sequence number (`u32` LE), dx, dy (`i32` LE each)
    pub const MOTION_LEN: usize = 13;

    pub fn motion(seq: u32, dx: i32, dy: i32) -> [u8; MOTION_LEN] {
        let mut d = [0u8; MOTION_LEN];
        d[0] = MOTION;
        d[1..5].copy_from_slice(&seq.to_le_bytes());
        d[5..9].copy_from_slice(&dx.to_le_bytes());
        d[9..].copy_from_slice(&dy.to_le_bytes());
        d
    }

    /// `(seq, dx, dy)` of a motion datagram.
    pub fn parse_motion(d: &[u8]) -> Option<(u32, i32, i32)> {
        let d: &[u8; MOTION_LEN] = d.try_into().ok()?;
        if d[0] != MOTION {
            return None;
        }
        let word = |i: usize| [d[i], d[i + 1], d[i + 2], d[i + 3]];
        Some((u32::from_le_bytes(word(1)), i32::from_le_bytes(word(5)), i32::from_le_bytes(word(9))))
    }
}

/// Messages of the pairing handshake (commit-then-reveal, then both users confirm
/// the same 6-digit code). See architecture doc §9.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum PairMsg {
    /// Initiator → responder: who I am + SHA-256 commitment to my nonce.
    Commit { device: DeviceInfo, commit: [u8; 32] },
    /// Responder → initiator: who I am + my nonce.
    Nonce { device: DeviceInfo, nonce: [u8; 32] },
    /// Initiator → responder: the nonce behind the commitment.
    Reveal { nonce: [u8; 32] },
    /// Each side: did the user confirm the code?
    Decision { accept: bool },
    /// Responder → initiator: pairing saved; you may connect.
    Done,
}

pub fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, postcard::Error> {
    postcard::to_stdvec(value)
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, postcard::Error> {
    postcard::from_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev() -> DeviceInfo {
        DeviceInfo {
            id: "0123456789abcdef".into(),
            name: "Desktop".into(),
            platform: Platform::Windows,
            app_version: "0.1.0".into(),
        }
    }

    #[test]
    fn msg_round_trip() {
        let msgs = vec![
            Msg::Hello(Hello::new(dev())),
            Msg::Ping,
            Msg::Clip(ClipText { id: 7, text: "héllo 👋".into(), ts_ms: 42 }),
            Msg::FileOffer(FileOffer {
                transfer_id: 9,
                files: vec![FileEntry { name: "a.txt".into(), rel_path: "dir/a.txt".into(), size: 3 }],
                total_bytes: 3,
            }),
            Msg::FileDone { transfer_id: 9, ok: false, error: Some("x".into()) },
            Msg::State(DeviceState { locked: true, battery: Some(80), ..Default::default() }),
            Msg::Unpair,
            Msg::AudioStart { stream: 3, format: AudioFormat { rate: 48_000, channels: 2 } },
            Msg::AudioStop { stream: 3 },
            Msg::AudioWant { on: true },
            Msg::CameraWant { on: true, opts: CameraOpts { facing: Facing::Front, ..Default::default() } },
            Msg::CameraState { live: false, message: Some("busy".into()) },
            Msg::KeyframeWant,
            Msg::MicStart { stream: 0x81, format: AudioFormat { rate: 48_000, channels: 1 } },
            Msg::MicStop { stream: 0x81 },
            Msg::Screen(ScreenInfo { width: 3840, height: 1080, scale_pct: 100 }),
            Msg::ScreenWant { on: true, opts: ScreenOpts { monitor: 2, ..Default::default() } },
            Msg::ScreenState { live: false, message: Some("Declined on Desk.".into()) },
            Msg::ScreenKeyframeWant,
            Msg::InputEnter { x: 0, y: 540 },
            Msg::InputButton { button: MouseButton::Right, down: true },
            Msg::InputWheel { dx: 0, dy: -120 },
            Msg::InputKey { key: 0x04, down: true, text: Some("a".into()) },
            Msg::InputLeave,
            Msg::InputRefused { message: "no".into() },
            Msg::InputTakenBack,
            Msg::InputFocus,
            Msg::InputHeld { held: false, x: 640, y: 400 },
        ];
        for m in msgs {
            let bytes = encode(&m).unwrap();
            let back: Msg = decode(&bytes).unwrap();
            assert_eq!(m, back);
        }
    }

    #[test]
    fn pointer_datagrams() {
        let d = datagram::pointer(7, 1919, 1079);
        assert_eq!(datagram::parse_pointer(&d), Some((7, 1919, 1079)));
        assert_eq!(datagram::parse_pointer(&d[..12]), None);
        assert_eq!(datagram::parse_pointer(&datagram::audio(1, 2, &[0; 4])[..]), None);
        assert!(datagram::parse_audio(&d).is_none());
        let m = datagram::motion(8, -12, 30);
        assert_eq!(datagram::parse_motion(&m), Some((8, -12, 30)));
        assert_eq!(datagram::parse_pointer(&m), None, "older versions skip motion");
        assert_eq!(datagram::parse_motion(&d), None);
        // The phone app gets input events as JSON.
        let ev = InputEvent::Key { key: 0x28, down: true, text: Some("\n".into()) };
        assert_eq!(serde_json::to_string(&ev).unwrap(), r#"{"Key":{"key":40,"down":true,"text":"\n"}}"#);
    }

    #[test]
    fn stream_headers_and_video_frames() {
        for h in [
            StreamHeader::File(FileStreamHeader { transfer_id: 1, index: 2, size: 3 }),
            StreamHeader::Video(VideoHeader { codec: VideoCodec::H264, width: 1280, height: 720 }),
            StreamHeader::Screen(VideoHeader { codec: VideoCodec::H264, width: 1920, height: 1080 }),
        ] {
            assert_eq!(decode::<StreamHeader>(&encode(&h).unwrap()).unwrap(), h);
        }
        let h = video::frame_header(70_000, true, 270, 1_234_567);
        let f = video::parse_frame_header(&h);
        assert_eq!(f, video::FrameInfo { len: 70_000, key: true, rotation: 270, pts_us: 1_234_567 });
        let f = video::parse_frame_header(&video::frame_header(5, false, 90, 0));
        assert_eq!((f.len, f.key, f.rotation, f.pts_us), (5, false, 90, 0));
    }

    #[test]
    fn pair_msg_round_trip() {
        let m = PairMsg::Commit { device: dev(), commit: [5u8; 32] };
        let back: PairMsg = decode(&encode(&m).unwrap()).unwrap();
        assert_eq!(m, back);
    }

    #[test]
    fn audio_datagrams() {
        let d = datagram::audio(7, 0x0102_0304, &[1, -2, i16::MAX, i16::MIN]);
        assert_eq!(d.len(), datagram::AUDIO_HEADER + 8);
        let (stream, seq, samples) = datagram::parse_audio(&d).unwrap();
        assert_eq!((stream, seq), (7, 0x0102_0304));
        assert_eq!(samples.collect::<Vec<_>>(), vec![1, -2, i16::MAX, i16::MIN]);
        assert!(datagram::parse_audio(&[2, 0, 0, 0, 0, 0]).is_none());
        assert!(datagram::parse_audio(&[1, 0]).is_none());
    }

    #[test]
    fn platform_labels() {
        for p in [Platform::Windows, Platform::Linux, Platform::Android, Platform::Other] {
            assert_eq!(Platform::from_label(p.label()), p);
        }
    }
}
