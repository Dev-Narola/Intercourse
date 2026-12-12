//! What this PC tells its paired devices about itself: locked or not,
//! battery, and whether its sound output is headphones.

use ic_proto::DeviceState;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_READOBJECTS, UOI_NAME,
};

/// Reads the current state. Takes a few milliseconds; call off the UI thread.
pub fn local_state() -> DeviceState {
    let (battery, charging) = battery();
    DeviceState {
        locked: locked(),
        screen_on: true,
        battery,
        charging,
        headphones: crate::sound::output_is_headphones(),
    }
}

/// Locked (or at a secure screen such as UAC): the input desktop isn't "Default".
pub(crate) fn locked() -> bool {
    unsafe {
        let desk = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desk.is_null() {
            return true;
        }
        let mut name = [0u16; 64];
        let mut needed = 0u32;
        let ok = GetUserObjectInformationW(
            desk,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            (name.len() * 2) as u32,
            &mut needed,
        );
        CloseDesktop(desk);
        if ok == 0 {
            return false;
        }
        let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        !String::from_utf16_lossy(&name[..len]).eq_ignore_ascii_case("Default")
    }
}

fn battery() -> (Option<u8>, bool) {
    unsafe {
        let mut s: SYSTEM_POWER_STATUS = std::mem::zeroed();
        if GetSystemPowerStatus(&mut s) == 0 {
            return (None, false);
        }
        // 128: no system battery (a desktop); 255: unknown.
        if s.BatteryFlag & 128 != 0 || s.BatteryFlag == 255 || s.BatteryLifePercent > 100 {
            return (None, false);
        }
        (Some(s.BatteryLifePercent), s.ACLineStatus == 1)
    }
}
