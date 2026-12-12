//! Messages between the background core and local clients (the UI, the tray,
//! the command line). Carried over a named pipe / Unix socket with the same
//! framing as the network protocol.
//!
//! Enums are encoded by variant position: only ever append new variants.

use serde::{Deserialize, Serialize};

use crate::{CameraOpts, DeviceInfo, DeviceState, Permissions, ScreenInfo, ScreenOpts};

/// A device as the UI sees it: paired or just discovered, online or not.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct DeviceView {
    pub info: DeviceInfo,
    pub paired: bool,
    pub online: bool,
    pub addr: Option<String>,
    pub perms: Option<Permissions>,
    pub state: Option<DeviceState>,
    /// Connected over a cable (Ethernet), not Wi-Fi.
    #[serde(default)]
    pub cable: bool,
}

/// "Do these codes match?" — shown on both devices during pairing.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct PairPrompt {
    pub pair_id: u64,
    pub device: DeviceInfo,
    /// Six digits, formatted "123 456".
    pub code: String,
    /// True when the other device started the pairing.
    pub incoming: bool,
}

/// Files another device wants to send, waiting for "Accept" (when that
/// device's file permission is "Ask").
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct FileOfferInfo {
    pub transfer_id: u64,
    pub from_id: String,
    pub from_name: String,
    pub file_count: u32,
    pub total_bytes: u64,
    /// The first few names, for display.
    pub names: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct StatusInfo {
    pub device: DeviceInfo,
    pub port: u16,
    pub addrs: Vec<String>,
    pub data_dir: String,
    pub paired: u32,
    pub online: u32,
    pub pending_pairs: Vec<PairPrompt>,
    pub clipboard: bool,
    pub pending_files: Vec<FileOfferInfo>,
    /// Where received files are saved.
    pub downloads: String,
}

/// Where sound goes (PRD F3).
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct SoundInfo {
    /// This device can send what it plays (PCs; not phones).
    pub can_send: bool,
    /// The device this one's sound is going to, if any.
    pub sending_to: Option<String>,
    /// Sound follows whichever device has earbuds or headphones connected.
    pub follow: bool,
    /// Devices whose sound is playing here.
    pub playing_from: Vec<String>,
}

/// One mouse and keyboard (PRD F2).
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct ControlInfo {
    /// Where the devices are, left to right (ids; this device included).
    /// The cursor crosses at the side edges.
    pub row: Vec<String>,
    /// The device this one's mouse and keyboard control now, if any.
    pub controlling: Option<String>,
    /// The device whose mouse and keyboard control this one now, if any.
    pub controlled_by: Option<String>,
    /// The device where the pointer is, while this one's keyboard types
    /// there (its mouse is here; the pointer was last used there).
    pub typing_to: Option<String>,
}

/// What a viewer receives after `IpcRequest::WatchCamera` or `WatchScreen`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum CameraFeed {
    /// Asked the device; it may be waiting for its user to allow it.
    Waiting,
    /// Video follows (H.264, Annex-B).
    Started {
        width: u16,
        height: u16,
    },
    Frame {
        pts_us: u64,
        key: bool,
        /// Turn the picture this far clockwise (0, 90, 180, 270) to show it upright.
        rotation: u16,
        data: Vec<u8>,
    },
    Stopped {
        message: String,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum NodeEvent {
    DeviceFound(DeviceView),
    DeviceLost {
        id: String,
    },
    DeviceOnline {
        id: String,
        name: String,
    },
    DeviceOffline {
        id: String,
        name: String,
    },
    DeviceState {
        id: String,
        state: DeviceState,
    },
    PairPrompt(PairPrompt),
    PairFinished {
        pair_id: u64,
        ok: bool,
        device: Option<DeviceInfo>,
        message: String,
    },
    Unpaired {
        id: String,
        name: String,
    },
    ClipReceived {
        from: String,
        chars: u32,
    },
    FileOffer(FileOfferInfo),
    TransferProgress {
        transfer_id: u64,
        device: String,
        incoming: bool,
        done_bytes: u64,
        total_bytes: u64,
    },
    TransferFinished {
        transfer_id: u64,
        device: String,
        incoming: bool,
        ok: bool,
        message: String,
        /// For received files: the file (one) or the downloads folder (several).
        saved_to: Option<String>,
    },
    Sound(SoundInfo),
    /// A device wants this device's camera (`opts`), or no longer (`None`).
    /// For the app that owns the camera; `ask`: confirm with the user first.
    CameraWanted {
        device: String,
        name: String,
        opts: Option<CameraOpts>,
        ask: bool,
    },
    /// A camera stream started or stopped. `sending`: this device's camera
    /// goes to `device`; otherwise `device`'s camera comes here.
    Camera {
        device: String,
        live: bool,
        sending: bool,
    },
    /// The mouse and keyboard moved to another device, or the row changed.
    Control(ControlInfo),
    /// Why the cursor didn't go to `device` ("Unlock Phone first").
    ControlNotice {
        device: String,
        message: String,
    },
    /// A device wants to see this device's screen (`opts`), or no longer
    /// (`None`). For whatever shares the screen here; `ask`: confirm first.
    ScreenWanted {
        device: String,
        name: String,
        opts: Option<ScreenOpts>,
        ask: bool,
    },
    /// Screen sharing started or stopped. `sending`: this device's screen
    /// goes to `device`; otherwise `device`'s screen shows here.
    Screen {
        device: String,
        live: bool,
        sending: bool,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum IpcRequest {
    Status,
    Devices,
    /// Announce ourselves and look for devices for the next minute.
    Discover,
    /// Start pairing with a discovered device (id prefix or name) or `ip[:port]`.
    Pair {
        target: String,
    },
    PairDecision {
        pair_id: u64,
        accept: bool,
    },
    Unpair {
        device: String,
    },
    Rename {
        name: String,
    },
    SetPermissions {
        device: String,
        perms: Permissions,
    },
    /// Turn this connection into a stream of `IpcReply::Event`.
    Watch,
    /// Clipboard sharing on/off for this device as a whole.
    SetClipboardSync {
        on: bool,
    },
    /// Send files and folders (absolute paths) to a paired device.
    SendFiles {
        device: String,
        paths: Vec<String>,
    },
    /// Answer to a `FileOffer` event.
    FileDecision {
        transfer_id: u64,
        accept: bool,
    },
    SoundStatus,
    /// Send this device's sound to a paired device (`None`: play it here).
    SetSoundRoute {
        target: Option<String>,
    },
    /// Ask a paired device to send (or stop sending) its sound here.
    WantSound {
        device: String,
        on: bool,
    },
    SetSoundFollow {
        on: bool,
    },
    /// Turn this connection into a `IpcReply::Camera` feed of a device's
    /// camera. The client may send `CameraOptions` later; closing stops it.
    WatchCamera {
        device: String,
        opts: CameraOpts,
    },
    /// New options for the camera being watched on this connection.
    CameraOptions {
        opts: CameraOpts,
    },
    /// (Phone app) This device's camera is running for `device`; video
    /// frames follow through the app's own channel.
    CameraStarted {
        device: String,
        width: u16,
        height: u16,
        mic: bool,
    },
    /// (Phone app) The camera stopped (`message`: why, if not asked to).
    /// Also the answer when the user declines (the camera never started).
    CameraStopped {
        device: String,
        message: Option<String>,
    },
    ControlStatus,
    /// Where the devices are, left to right (ids or names; this device
    /// included). Devices left out can't be reached with the mouse.
    SetLayout {
        row: Vec<String>,
    },
    /// (Phone app) This device's screen, for the shared cursor.
    SetScreen {
        screen: ScreenInfo,
    },
    /// Turn this connection into a `IpcReply::Camera` feed of a device's
    /// screen. The client may send `ScreenOptions` later; closing stops it.
    WatchScreen {
        device: String,
        opts: ScreenOpts,
    },
    /// New options for the screen being watched on this connection.
    ScreenOptions {
        opts: ScreenOpts,
    },
    /// (Screen sharer) This device's screen goes to `device` now; frames
    /// follow as `ScreenFrame` (or through the phone app's own channel).
    ScreenStarted {
        device: String,
        width: u16,
        height: u16,
    },
    /// (Screen sharer) One encoded frame (Annex-B; keyframes carry SPS and
    /// PPS). The reply is `FrameTaken`, or an error once sharing ended.
    ScreenFrame {
        pts_us: u64,
        key: bool,
        data: Vec<u8>,
    },
    /// Sharing with `device` stopped (`message`: why, if not asked to).
    /// Also the answer when the user declines, and how Stop is pressed.
    ScreenStopped {
        device: String,
        message: Option<String>,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum IpcReply {
    Ok,
    Error(String),
    Status(StatusInfo),
    Devices(Vec<DeviceView>),
    PairStarted {
        pair_id: u64,
    },
    Event(NodeEvent),
    TransferStarted {
        transfer_id: u64,
    },
    Sound(SoundInfo),
    Camera(CameraFeed),
    Control(ControlInfo),
    /// After `ScreenFrame`: whether the encoder should make a keyframe now,
    /// and whether the network dropped frames (send fewer bits).
    FrameTaken {
        keyframe: bool,
        congested: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode, encode, Platform};

    #[test]
    fn ipc_round_trip() {
        let dev = DeviceInfo {
            id: "00ff00ff00ff00ff".into(),
            name: "Phone".into(),
            platform: Platform::Android,
            app_version: "0.1.0".into(),
        };
        let replies = vec![
            IpcReply::Ok,
            IpcReply::Error("nope".into()),
            IpcReply::Event(NodeEvent::PairPrompt(PairPrompt {
                pair_id: 3,
                device: dev.clone(),
                code: "123 456".into(),
                incoming: true,
            })),
            IpcReply::Devices(vec![DeviceView {
                info: dev,
                paired: true,
                online: false,
                addr: Some("192.168.1.2:47801".into()),
                perms: Some(Permissions::default()),
                state: None,
                cable: true,
            }]),
            IpcReply::Camera(CameraFeed::Frame {
                pts_us: 5,
                key: true,
                rotation: 90,
                data: vec![0, 0, 0, 1, 0x65],
            }),
            IpcReply::Event(NodeEvent::CameraWanted {
                device: "ab".into(),
                name: "Desktop".into(),
                opts: Some(CameraOpts::default()),
                ask: true,
            }),
            IpcReply::Control(ControlInfo {
                row: vec!["a".into(), "b".into()],
                controlling: Some("b".into()),
                controlled_by: None,
                typing_to: Some("b".into()),
            }),
            IpcReply::Event(NodeEvent::ControlNotice { device: "b".into(), message: "Unlock it".into() }),
        ];
        for r in replies {
            assert_eq!(decode::<IpcReply>(&encode(&r).unwrap()).unwrap(), r);
        }
    }
}
