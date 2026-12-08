//! Networking for Intercourse: QUIC connections secured with TLS 1.3 where
//! each side pins the other's certificate fingerprint, plus a small UDP
//! broadcast beacon so devices find each other on a LAN or phone hotspot.

pub mod discovery;
pub mod quic;
pub mod util;
