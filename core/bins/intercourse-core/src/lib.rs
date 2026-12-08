//! Shared by the two Windows programs, the command line (`intercourse-core`)
//! and the tray app (`intercourse`): starting the core, and local IPC.

pub mod daemon;
pub mod ipc;
