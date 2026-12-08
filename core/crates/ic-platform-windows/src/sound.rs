//! The PC's own output: mute it while its sound plays on another device, and
//! tell whether it is headphones (so sound can follow the earbuds).

use std::sync::Mutex;

use anyhow::Result;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, PKEY_AudioEndpoint_FormFactor,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Variant::VT_UI4;

fn default_output() -> windows::core::Result<IMMDevice> {
    unsafe {
        // Already initialised (in any mode) is fine.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        devices.GetDefaultAudioEndpoint(eRender, eConsole)
    }
}

/// Mutes or unmutes the default output. Returns whether it was muted before.
pub fn set_output_muted(muted: bool) -> Result<bool> {
    unsafe {
        let volume: IAudioEndpointVolume = default_output()?.Activate(CLSCTX_ALL, None)?;
        let was = volume.GetMute()?.as_bool();
        if was != muted {
            volume.SetMute(muted, std::ptr::null())?;
        }
        Ok(was)
    }
}

/// Whether the default output is headphones or a headset (wired or Bluetooth).
pub fn output_is_headphones() -> bool {
    let check = || -> windows::core::Result<bool> {
        unsafe {
            let store = default_output()?.OpenPropertyStore(STGM_READ)?;
            let value = store.GetValue(&PKEY_AudioEndpoint_FormFactor)?;
            let v = &value.Anonymous.Anonymous;
            // EndpointFormFactor: Headphones = 3, Headset = 5.
            Ok(v.vt == VT_UI4 && matches!(v.Anonymous.ulVal, 3 | 5))
        }
    };
    check().unwrap_or(false)
}

/// Mutes the speakers while sound plays elsewhere, and puts them back as
/// they were (a PC the user had muted stays muted).
#[derive(Default)]
pub struct SpeakerMute {
    was_muted: Mutex<Option<bool>>,
}

impl SpeakerMute {
    pub fn set(&self, mute: bool) {
        let mut was = self.was_muted.lock().unwrap();
        if mute {
            if was.is_none() {
                match set_output_muted(true) {
                    Ok(before) => *was = Some(before),
                    Err(e) => tracing::warn!("could not mute the speakers: {e:#}"),
                }
            }
        } else if let Some(before) = was.take() {
            if !before {
                if let Err(e) = set_output_muted(false) {
                    tracing::warn!("could not unmute the speakers: {e:#}");
                }
            }
        }
    }
}
