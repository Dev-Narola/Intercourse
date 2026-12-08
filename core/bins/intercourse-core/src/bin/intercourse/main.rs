//! `intercourse`: the Windows tray app. Runs the core inside this one small
//! process, with no console window, and lives in the notification area. The
//! command line (`intercourse-core status`, ...) talks to it as usual.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod app;

#[cfg(windows)]
fn main() {
    app::main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The tray app is for Windows. Use: intercourse-core run");
    std::process::exit(2);
}
