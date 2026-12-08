//! One entry point for local clients: the desktop IPC server and the Android
//! bridge both answer `IpcRequest`s through [`Node::request`].

use std::path::PathBuf;

use anyhow::Result;
use ic_proto::ipc::{IpcReply, IpcRequest};

use crate::node::Node;

impl Node {
    /// Answers one request. Errors come back as `IpcReply::Error`.
    /// (`Watch` is the caller's business: subscribe to events instead.)
    pub async fn request(&self, req: IpcRequest) -> IpcReply {
        let result: Result<IpcReply> = async {
            Ok(match req {
                IpcRequest::Status => IpcReply::Status(self.status()),
                IpcRequest::Devices => IpcReply::Devices(self.devices()),
                IpcRequest::Discover => {
                    self.discover();
                    IpcReply::Ok
                }
                IpcRequest::Pair { target } => IpcReply::PairStarted { pair_id: self.pair(&target).await? },
                IpcRequest::PairDecision { pair_id, accept } => {
                    self.pair_decision(pair_id, accept)?;
                    IpcReply::Ok
                }
                IpcRequest::Unpair { device } => {
                    self.unpair(&device).await?;
                    IpcReply::Ok
                }
                IpcRequest::Rename { name } => {
                    self.rename(&name)?;
                    IpcReply::Ok
                }
                IpcRequest::SetPermissions { device, perms } => {
                    self.set_permissions(&device, perms)?;
                    IpcReply::Ok
                }
                IpcRequest::Watch => IpcReply::Ok,
                IpcRequest::SetClipboardSync { on } => {
                    self.set_clipboard_sync(on)?;
                    IpcReply::Ok
                }
                IpcRequest::SendFiles { device, paths } => {
                    let paths = paths.into_iter().map(PathBuf::from).collect();
                    IpcReply::TransferStarted { transfer_id: self.send_files(&device, paths).await? }
                }
                IpcRequest::FileDecision { transfer_id, accept } => {
                    self.file_decision(transfer_id, accept)?;
                    IpcReply::Ok
                }
                IpcRequest::SoundStatus => IpcReply::Sound(self.sound_info()),
                IpcRequest::SetSoundRoute { target } => {
                    self.set_sound_route(target.as_deref()).await?;
                    IpcReply::Sound(self.sound_info())
                }
                IpcRequest::WantSound { device, on } => {
                    self.want_sound(&device, on).await?;
                    IpcReply::Ok
                }
                IpcRequest::SetSoundFollow { on } => {
                    self.set_sound_follow(on)?;
                    IpcReply::Sound(self.sound_info())
                }
                IpcRequest::WatchCamera { .. }
                | IpcRequest::CameraOptions { .. }
                | IpcRequest::WatchScreen { .. }
                | IpcRequest::ScreenOptions { .. } => {
                    anyhow::bail!("a video feed needs a connection of its own (see the IPC server)")
                }
                IpcRequest::CameraStarted { device, width, height, mic } => {
                    self.camera_started(&device, width, height, mic).await?;
                    IpcReply::Ok
                }
                IpcRequest::CameraStopped { device, message } => {
                    self.camera_stopped(&device, message).await;
                    IpcReply::Ok
                }
                IpcRequest::ControlStatus => IpcReply::Control(self.control_info()),
                IpcRequest::SetLayout { row } => {
                    self.set_layout(&row)?;
                    IpcReply::Control(self.control_info())
                }
                IpcRequest::SetScreen { screen } => {
                    self.set_local_screen(screen);
                    IpcReply::Ok
                }
                IpcRequest::ScreenStarted { device, width, height } => {
                    self.screen_started(&device, width, height).await?;
                    IpcReply::Ok
                }
                IpcRequest::ScreenFrame { pts_us, key, data } => {
                    let ack = self.screen_frame(&data, pts_us, key)?;
                    IpcReply::FrameTaken { keyframe: ack.keyframe, congested: ack.congested }
                }
                IpcRequest::ScreenStopped { device, message } => {
                    self.screen_stopped(&device, message).await;
                    IpcReply::Ok
                }
            })
        }
        .await;
        result.unwrap_or_else(|e| IpcReply::Error(format!("{e:#}")))
    }
}
