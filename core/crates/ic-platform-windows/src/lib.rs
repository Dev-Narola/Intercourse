//! Windows backends for Intercourse. Empty on other platforms.

#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
mod dpapi;

#[cfg(windows)]
pub use clipboard::WindowsClipboard;
#[cfg(windows)]
pub use dpapi::Dpapi;
