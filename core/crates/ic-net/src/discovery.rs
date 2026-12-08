//! LAN discovery with a tiny UDP broadcast beacon (port 47800).
//!
//! A beacon says "I'm device X, called Y, listening for QUIC on port Z".
//! Devices announce every few seconds only while they need to (no peers yet,
//! a paired device is offline, or the user is adding a device) and answer an
//! announcement with one unicast reply, so both sides learn about each other.

use std::net::{Ipv4Addr, SocketAddr};

use anyhow::Result;
use ic_proto::Platform;
use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;
use tracing::debug;

pub const BEACON_MAGIC: [u8; 4] = *b"ICB1";

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Beacon {
    pub magic: [u8; 4],
    pub proto_major: u16,
    pub id: String,
    pub name: String,
    pub platform: Platform,
    /// QUIC port.
    pub port: u16,
    /// Asks receivers to answer with their own beacon.
    pub want_reply: bool,
}

impl Beacon {
    pub fn new(id: String, name: String, platform: Platform, port: u16, want_reply: bool) -> Self {
        Self { magic: BEACON_MAGIC, proto_major: ic_proto::PROTO_MAJOR, id, name, platform, port, want_reply }
    }
}

pub struct Discovery {
    sock: UdpSocket,
    port: u16,
}

impl Discovery {
    /// Binds the beacon port with address reuse, so a second local instance
    /// (for testing) can share it. `ip` is normally `0.0.0.0`.
    pub fn bind(ip: Ipv4Addr, port: u16) -> Result<Self> {
        use socket2::{Domain, Protocol, SockAddr, Socket, Type};
        let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        s.set_reuse_address(true)?;
        s.set_broadcast(true)?;
        s.set_nonblocking(true)?;
        s.bind(&SockAddr::from(SocketAddr::from((ip, port))))?;
        let std: std::net::UdpSocket = s.into();
        let sock = UdpSocket::from_std(std)?;
        let port = sock.local_addr()?.port();
        Ok(Self { sock, port })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Broadcast on every IPv4 interface (and the limited broadcast address).
    pub async fn announce(&self, beacon: &Beacon) {
        let Ok(bytes) = ic_proto::encode(beacon) else { return };
        for target in broadcast_targets(self.port) {
            if let Err(e) = self.sock.send_to(&bytes, target).await {
                debug!(%target, "beacon send failed: {e}");
            }
        }
    }

    pub async fn send_to(&self, beacon: &Beacon, to: SocketAddr) {
        if let Ok(bytes) = ic_proto::encode(beacon) {
            if let Err(e) = self.sock.send_to(&bytes, to).await {
                debug!(%to, "beacon reply failed: {e}");
            }
        }
    }

    /// Next valid beacon and the address it came from.
    pub async fn recv(&self) -> Result<(Beacon, SocketAddr)> {
        let mut buf = [0u8; 1500];
        loop {
            let (n, from) = match self.sock.recv_from(&mut buf).await {
                Ok(v) => v,
                // Windows reports ICMP "port unreachable" from earlier sends here.
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => continue,
                Err(e) => return Err(e.into()),
            };
            if let Ok(b) = ic_proto::decode::<Beacon>(&buf[..n]) {
                if b.magic == BEACON_MAGIC {
                    return Ok((b, from));
                }
            }
        }
    }
}

/// Non-loopback IPv4 addresses of this machine (for display).
pub fn local_ipv4s() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        for i in ifs {
            if i.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = &i.addr {
                if !v4.ip.is_link_local() && !out.contains(&v4.ip) {
                    out.push(v4.ip);
                }
            }
        }
    }
    out
}

fn broadcast_targets(port: u16) -> Vec<SocketAddr> {
    let mut out = vec![SocketAddr::from((Ipv4Addr::BROADCAST, port))];
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        for i in ifs {
            if i.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = &i.addr {
                if v4.ip.is_link_local() {
                    continue;
                }
                let b =
                    v4.broadcast.unwrap_or_else(|| Ipv4Addr::from(u32::from(v4.ip) | !u32::from(v4.netmask)));
                let target = SocketAddr::from((b, port));
                if !out.contains(&target) {
                    out.push(target);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beacon_round_trip() {
        let b = Beacon::new("0011223344556677".into(), "Desk".into(), Platform::Windows, 47801, true);
        let back: Beacon = ic_proto::decode(&ic_proto::encode(&b).unwrap()).unwrap();
        assert_eq!(b, back);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unicast_beacon_is_received() {
        let a = Discovery::bind(Ipv4Addr::LOCALHOST, 0).unwrap();
        let b = Discovery::bind(Ipv4Addr::LOCALHOST, 0).unwrap();
        let beacon = Beacon::new("aa".into(), "A".into(), Platform::Windows, 1, false);
        a.send_to(&beacon, SocketAddr::from((Ipv4Addr::LOCALHOST, b.port()))).await;
        let (got, _) =
            tokio::time::timeout(std::time::Duration::from_secs(5), b.recv()).await.unwrap().unwrap();
        assert_eq!(got, beacon);
    }
}
