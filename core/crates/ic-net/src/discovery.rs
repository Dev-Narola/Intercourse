//! LAN discovery with a tiny UDP broadcast beacon (port 47800).
//!
//! A beacon says "I'm device X, called Y, listening for QUIC on port Z".
//! Devices announce every few seconds only while they need to (no peers yet,
//! a paired device is offline, or the user is adding a device) and answer an
//! announcement with one unicast reply, so both sides learn about each other.
//!
//! Beacons go out on every network, a bare Ethernet cable between two PCs
//! included: with no router there, Windows gives each end an automatic
//! 169.254.x.x address, and that network is how they find each other.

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
    for n in local_networks() {
        let target = SocketAddr::from((n.broadcast(), port));
        if !out.contains(&target) {
            out.push(target);
        }
    }
    out
}

/// One of this machine's IPv4 networks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalNet {
    pub ip: Ipv4Addr,
    /// Network prefix length (24 for 255.255.255.0).
    pub prefix: u8,
    /// A cable straight to another machine: Ethernet with no router (no
    /// gateway) behind it. A PC plugged into a router isn't one, since the
    /// device it talks to may be on that router's Wi-Fi.
    pub wired: bool,
}

impl LocalNet {
    fn mask(&self) -> u32 {
        match self.prefix {
            0 => 0,
            p => u32::MAX << (32 - u32::from(p.min(32))),
        }
    }

    /// Whether `addr` is on this network.
    pub fn contains(&self, addr: Ipv4Addr) -> bool {
        u32::from(self.ip) & self.mask() == u32::from(addr) & self.mask()
    }

    pub fn broadcast(&self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.ip) | !self.mask())
    }
}

/// Whether talking to `addr` goes over a cable: one of this machine's
/// Ethernet networks has it.
pub fn over_cable(addr: SocketAddr, nets: &[LocalNet]) -> bool {
    match addr {
        SocketAddr::V4(a) => nets.iter().any(|n| n.wired && n.contains(*a.ip())),
        SocketAddr::V6(_) => false,
    }
}

/// This machine's IPv4 networks that are up, loopback aside.
pub fn local_networks() -> Vec<LocalNet> {
    #[cfg(windows)]
    if let Some(nets) = windows::networks() {
        return nets;
    }
    // Elsewhere, a link-local address (169.254.x.x) means a bare cable: no
    // router gave out an address.
    let mut out = Vec::new();
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        for i in ifs {
            if let (false, if_addrs::IfAddr::V4(v4)) = (i.is_loopback(), &i.addr) {
                let prefix = u32::from(v4.netmask).count_ones() as u8;
                out.push(LocalNet { ip: v4.ip, prefix, wired: v4.ip.is_link_local() });
            }
        }
    }
    out
}

#[cfg(windows)]
mod windows {
    use std::net::Ipv4Addr;

    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    use super::LocalNet;

    const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
    const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
    const ERROR_BUFFER_OVERFLOW: u32 = 111;

    /// The adapters that are up; Ethernet ones without a gateway are a cable.
    pub(super) fn networks() -> Option<Vec<LocalNet>> {
        let flags = GAA_FLAG_SKIP_ANYCAST
            | GAA_FLAG_SKIP_MULTICAST
            | GAA_FLAG_SKIP_DNS_SERVER
            | GAA_FLAG_INCLUDE_GATEWAYS;
        let mut size: u32 = 16 * 1024;
        // u64s: the list needs 8-byte alignment.
        let mut buf: Vec<u64> = Vec::new();
        let mut ok = false;
        for _ in 0..3 {
            buf.resize((size as usize).div_ceil(8), 0);
            // SAFETY: the buffer holds `size` bytes, as the call is told.
            let r = unsafe {
                GetAdaptersAddresses(
                    u32::from(AF_INET),
                    flags,
                    std::ptr::null(),
                    buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>(),
                    &mut size,
                )
            };
            if r == 0 {
                ok = true;
                break;
            }
            if r != ERROR_BUFFER_OVERFLOW {
                return None;
            }
        }
        if !ok {
            return None;
        }
        let mut out = Vec::new();
        // SAFETY: Windows filled the buffer with a linked list that lives in it.
        unsafe {
            let mut a = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
            while let Some(ad) = a.as_ref() {
                if ad.OperStatus == IfOperStatusUp && ad.IfType != IF_TYPE_SOFTWARE_LOOPBACK {
                    let wired = ad.IfType == IF_TYPE_ETHERNET_CSMACD && ad.FirstGatewayAddress.is_null();
                    let mut u = ad.FirstUnicastAddress;
                    while let Some(ua) = u.as_ref() {
                        let sa = ua.Address.lpSockaddr;
                        if !sa.is_null() && (*sa).sa_family == AF_INET {
                            let sin = &*sa.cast::<SOCKADDR_IN>();
                            let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.S_un.S_addr));
                            out.push(LocalNet { ip, prefix: ua.OnLinkPrefixLength, wired });
                        }
                        u = ua.Next;
                    }
                }
                a = ad.Next;
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networks_and_the_cable() {
        let cable = LocalNet { ip: Ipv4Addr::new(169, 254, 10, 20), prefix: 16, wired: true };
        let wifi = LocalNet { ip: Ipv4Addr::new(10, 216, 185, 40), prefix: 24, wired: false };
        assert!(cable.contains(Ipv4Addr::new(169, 254, 200, 1)));
        assert!(!cable.contains(Ipv4Addr::new(169, 253, 0, 1)));
        assert_eq!(cable.broadcast(), Ipv4Addr::new(169, 254, 255, 255));
        assert_eq!(wifi.broadcast(), Ipv4Addr::new(10, 216, 185, 255));
        let nets = [cable, wifi];
        assert!(over_cable("169.254.3.4:47801".parse().unwrap(), &nets));
        assert!(!over_cable("10.216.185.199:47801".parse().unwrap(), &nets));
        assert!(!over_cable("127.0.0.1:47801".parse().unwrap(), &nets));
        // This machine's, for a look with --nocapture.
        for n in local_networks() {
            println!("{}/{} {}", n.ip, n.prefix, if n.wired { "cable" } else { "" });
        }
    }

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
