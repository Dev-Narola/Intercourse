//! Lets a paired PC on the other end of an Ethernet cable type on this PC's
//! lock screen. Installed in Program Files as a Windows service by the
//! installer (with an administrator's OK); see `ic_platform_windows::lockscreen`.
//!
//!   intercourse-helper service   what the service runs
//!   intercourse-helper agent     what the service starts in the user's session

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use ic_platform_windows::lockscreen;
    match std::env::args().nth(1).as_deref() {
        Some("service") => lockscreen::run_service(),
        Some("agent") => lockscreen::run_agent(),
        _ => anyhow::bail!("intercourse-helper is started by Windows (service) or by itself (agent)"),
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("intercourse-helper is for Windows");
}
