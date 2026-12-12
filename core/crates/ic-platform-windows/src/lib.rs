//! Windows backends for Intercourse. Empty on other platforms.

pub mod art;
#[cfg(windows)]
pub mod autostart;
#[cfg(windows)]
pub mod capture;
#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
pub mod dialogs;
#[cfg(windows)]
mod dpapi;
#[cfg(windows)]
mod icon;
#[cfg(windows)]
pub mod input;
#[cfg(windows)]
pub mod lockscreen;
#[cfg(windows)]
pub mod sound;
#[cfg(windows)]
pub mod state;
#[cfg(windows)]
mod tray;

#[cfg(windows)]
pub use clipboard::WindowsClipboard;
#[cfg(windows)]
pub use dpapi::Dpapi;
#[cfg(windows)]
pub use tray::{Tray, TrayAction, TrayDevice, TrayState};
