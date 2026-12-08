//! The Intercourse node: one running device. Owns the identity, the list of
//! paired devices and their permissions, pairing, discovery and the secure
//! session to every online paired device.

mod api;
pub mod audio;
pub mod camera;
pub mod config;
pub mod identity;
pub mod input;
pub mod node;
mod pairing;
mod transfers;
pub mod trust;

pub use ic_proto as proto;
pub use node::{Node, NodeOptions};
pub use transfers::human_bytes;
