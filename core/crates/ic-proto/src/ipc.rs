//! Messages between the background core and local clients (the UI, the tray,
//! the command line). Carried over a named pipe / Unix socket with the same
//! framing as the network protocol.
//!
//! Enums are encoded by variant position: only ever append new variants.

use serde::{Deserialize, Serialize};

use crate::{DeviceInfo, DeviceState, Permissions};

/// A device as the UI sees it: paired or just discovered, online or not.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct DeviceView {
    pub info: DeviceInfo,
    pub paired: bool,
    pub online: bool,
    pub addr: Option<String>,
    pub perms: Option<Permissions>,
    pub state: Option<DeviceState>,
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
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum NodeEvent {
    DeviceFound(DeviceView),
    DeviceLost { id: String },
    DeviceOnline { id: String, name: String },
    DeviceOffline { id: String, name: String },
    DeviceState { id: String, state: DeviceState },
    PairPrompt(PairPrompt),
    PairFinished { pair_id: u64, ok: bool, device: Option<DeviceInfo>, message: String },
    Unpaired { id: String, name: String },
    ClipReceived { from: String, chars: u32 },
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
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum IpcReply {
    Ok,
    Error(String),
    Status(StatusInfo),
    Devices(Vec<DeviceView>),
    PairStarted { pair_id: u64 },
    Event(NodeEvent),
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
            }]),
        ];
        for r in replies {
            assert_eq!(decode::<IpcReply>(&encode(&r).unwrap()).unwrap(), r);
        }
    }
}
