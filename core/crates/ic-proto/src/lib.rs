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
        ];
        for m in msgs {
            let bytes = encode(&m).unwrap();
            let back: Msg = decode(&bytes).unwrap();
            assert_eq!(m, back);
        }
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
