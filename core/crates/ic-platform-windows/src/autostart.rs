//! "Open at Login": a value under HKCU\...\Run pointing at the running app
//! (the tray app, `intercourse.exe`).

use anyhow::{bail, Result};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "Intercourse";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn autostart_enabled() -> bool {
    let (key, value) = (wide(RUN_KEY), wide(VALUE));
    let mut size = 0u32;
    // SAFETY: querying the size only; all pointers valid or null.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        ) == 0
    }
}

pub fn set_autostart(on: bool) -> Result<()> {
    let (key, value) = (wide(RUN_KEY), wide(VALUE));
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: plain registry calls with valid buffers; the key is closed below.
    unsafe {
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        );
        if rc != 0 {
            bail!("couldn't open the startup list (error {rc})");
        }
        let rc = if on {
            let cmd = wide(&format!("\"{}\"", std::env::current_exe()?.display()));
            RegSetValueExW(hkey, value.as_ptr(), 0, REG_SZ, cmd.as_ptr() as *const u8, (cmd.len() * 2) as u32)
        } else {
            match RegDeleteValueW(hkey, value.as_ptr()) {
                2 => 0, // not there: already off
                rc => rc,
            }
        };
        RegCloseKey(hkey);
        if rc != 0 {
            bail!("couldn't change the startup list (error {rc})");
        }
    }
    Ok(())
}
