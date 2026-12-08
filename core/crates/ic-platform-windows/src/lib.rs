//! Windows backends for Intercourse. Empty on other platforms.

#[cfg(windows)]
mod dpapi;

#[cfg(windows)]
pub use dpapi::Dpapi;
