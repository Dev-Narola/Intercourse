//! The running node.
//!
//! - Listens for QUIC on one UDP port. Paired devices connect with ALPN
//!   `ic/1`; new devices pair with ALPN `ic-pair/1` (see `pairing.rs`).
//! - Keeps one session per paired device that is online. The device with the
//!   lower id is the preferred dialer; if both dial at once the connection it
//!   opened wins and the other is closed.
//! - Finds devices with the discovery beacon and remembers the addresses each
//!   paired device was heard at, so reconnecting after sleep or a network
//!   change is automatic.
//! - Prefers an Ethernet cable between two PCs: a connection moves on to it
//!   when it's plugged in, and back to Wi-Fi within seconds when it's pulled
//!   out (see `check_cable`).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use ic_clipboard::{ClipSync, ClipboardBackend};
use ic_net::discovery::{self, Beacon, Discovery, LocalNet};
use ic_net::quic;
use ic_net::util::fingerprint_from_hex;
use ic_proto::framing::{read_frame, read_raw, write_frame};
use ic_proto::ipc::{DeviceView, NodeEvent, PairPrompt, StatusInfo};
use ic_proto::{
    DeviceInfo, DeviceState, Hello, Msg, Permissions, Platform, ALPN_MAIN, ALPN_PAIR, DEFAULT_PORT,
    PROTO_MAJOR, TLS_SERVER_NAME,
};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::time::{timeout, MissedTickBehavior};
use tracing::{debug, info, warn};

use crate::config::Config;
use crate::identity::{Identity, KeyProtector};
use crate::trust::TrustStore;

pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const BEACON_EVERY: Duration = Duration::from_secs(5);
const DISCOVER_FOR: Duration = Duration::from_secs(60);
const DISCOVERED_TTL: Duration = Duration::from_secs(30);
const REPLY_EVERY: Duration = Duration::from_secs(3);
/// Addresses remembered for each device.
const MAX_PATHS: usize = 4;
/// An address over a cable heard this recently is worth moving to.
const PATH_FRESH: Duration = Duration::from_secs(20);
/// An address that failed is tried after the others for this long.
const PATH_FAILED_FOR: Duration = Duration::from_secs(30);
/// A connection replaced by one over a better path stays open this long,
/// so what was already on its way still arrives.
const REPLACED_LINGER: Duration = Duration::from_secs(2);
const MAX_NAME_CHARS: usize = 64;

/// QUIC application close codes.
pub(crate) mod close {
    use quinn::VarInt;
    pub const NORMAL: VarInt = VarInt::from_u32(0);
    pub const NOT_PAIRED: VarInt = VarInt::from_u32(1);
    pub const DUPLICATE: VarInt = VarInt::from_u32(2);
    pub const PROTOCOL: VarInt = VarInt::from_u32(3);
    pub const UNPAIRED: VarInt = VarInt::from_u32(4);
}

pub struct NodeOptions {
    pub data_dir: PathBuf,
    pub config: Config,
    /// Protects the device key on disk.
    pub keys: Box<dyn KeyProtector>,
    /// `0.0.0.0` normally; loopback in tests.
    pub bind_ip: Ipv4Addr,
}

impl NodeOptions {
    pub fn new(data_dir: PathBuf, config: Config, keys: Box<dyn KeyProtector>) -> Self {
        Self { data_dir, config, keys, bind_ip: Ipv4Addr::UNSPECIFIED }
    }
}

/// Cheap to clone; all clones are the same node.
#[derive(Clone)]
pub struct Node {
    pub(crate) inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) identity: Identity,
    me: RwLock<DeviceInfo>,
    pub(crate) data_dir: PathBuf,
    pub(crate) config: Mutex<Config>,
    pub(crate) endpoint: quinn::Endpoint,
    port: u16,
    // Lock order when holding more than one: trust → peers → pairs.
    pub(crate) trust: Mutex<TrustStore>,
    pub(crate) peers: Mutex<HashMap<String, Peer>>,
    pub(crate) pairs: Mutex<HashMap<u64, PendingPair>>,
    pub(crate) incoming_pairings: AtomicUsize,
    events: broadcast::Sender<NodeEvent>,
    discovery: Option<Discovery>,
    discover_until: Mutex<Option<Instant>>,
    shutdown: watch::Sender<bool>,
    clip: Mutex<ClipSync>,
    clip_backend: RwLock<Option<Arc<dyn ClipboardBackend>>>,
    pub(crate) transfers: Mutex<crate::transfers::Transfers>,
    pub(crate) audio: Mutex<crate::audio::AudioState>,
    pub(crate) video: Mutex<crate::video::VideoState>,
    pub(crate) input: Mutex<crate::input::InputState>,
}

pub(crate) struct PendingPair {
    pub(crate) prompt: PairPrompt,
    pub(crate) decide: oneshot::Sender<bool>,
}

/// An address a device was heard at (Wi-Fi, a cable...).
#[derive(Clone, Copy)]
struct PathSeen {
    addr: SocketAddr,
    seen: Instant,
    /// Connecting there failed then: try others first for a while.
    failed: Option<Instant>,
}

/// Everything we know about another device, paired or merely discovered.
pub(crate) struct Peer {
    pub(crate) info: DeviceInfo,
    pub(crate) addr: Option<SocketAddr>,
    /// Every address it was heard at lately, newest first.
    paths: Vec<PathSeen>,
    last_seen: Option<Instant>,
    last_reply: Option<Instant>,
    session: Option<Session>,
    state: Option<DeviceState>,
    dialing: bool,
    pub(crate) next_dial: Instant,
    pub(crate) fails: u32,
}

impl Peer {
    pub(crate) fn new(info: DeviceInfo) -> Self {
        Self {
            info,
            addr: None,
            paths: Vec::new(),
            last_seen: None,
            last_reply: None,
            session: None,
            state: None,
            dialing: false,
            next_dial: Instant::now(),
            fails: 0,
        }
    }

    fn online(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.alive())
    }

    /// Connected over a cable now.
    fn on_cable(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.alive() && s.cable)
    }

    /// Remembers that it was heard at `addr` (a few addresses at most).
    fn heard_at(&mut self, addr: SocketAddr, now: Instant) {
        match self.paths.iter().position(|p| p.addr == addr) {
            Some(i) => {
                let mut p = self.paths.remove(i);
                p.seen = now;
                self.paths.insert(0, p);
            }
            None => self.paths.insert(0, PathSeen { addr, seen: now, failed: None }),
        }
        self.paths.truncate(MAX_PATHS);
    }

    /// Where to connect: over a cable if there is one, else the address
    /// heard most recently; addresses on no network this device is on now
    /// (a cable pulled out) and ones that just failed come last.
    fn best_path(&self, nets: &[LocalNet], now: Instant) -> Option<SocketAddr> {
        let failed = |p: &PathSeen| p.failed.is_some_and(|t| now.duration_since(t) < PATH_FAILED_FOR);
        let gone = |p: &PathSeen| match p.addr.ip() {
            IpAddr::V4(ip) if !ip.is_loopback() && !nets.is_empty() => !nets.iter().any(|n| n.contains(ip)),
            _ => false,
        };
        let rank = |p: &PathSeen| (failed(p), gone(p), !discovery::over_cable(p.addr, nets));
        // Stable: among equals, the newest (first) wins.
        self.paths.iter().min_by_key(|p| rank(p)).map(|p| p.addr).or(self.addr)
    }

    /// A fresh address over a cable, while connected some other way.
    fn cable_path(&self, nets: &[LocalNet], now: Instant) -> Option<SocketAddr> {
        self.paths
            .iter()
            .find(|p| {
                discovery::over_cable(p.addr, nets)
                    && now.duration_since(p.seen) < PATH_FRESH
                    && p.failed.is_none_or(|t| now.duration_since(t) >= PATH_FAILED_FOR)
            })
            .map(|p| p.addr)
    }

    fn path_failed(&mut self, addr: SocketAddr, now: Instant) {
        if let Some(p) = self.paths.iter_mut().find(|p| p.addr == addr) {
            p.failed = Some(now);
        }
    }
}

#[derive(Clone)]
struct Session {
    sid: usize,
    conn: quinn::Connection,
    tx: mpsc::Sender<Msg>,
    dialer_is_me: bool,
    /// Over a cable (Ethernet), not Wi-Fi.
    cable: bool,
}

impl Session {
    fn alive(&self) -> bool {
        self.conn.close_reason().is_none()
    }
}

impl Node {
    pub async fn start(opts: NodeOptions) -> Result<Node> {
        let NodeOptions { data_dir, config, keys, bind_ip } = opts;
        std::fs::create_dir_all(&data_dir)
            .with_context(|| format!("creating data folder {}", data_dir.display()))?;
        let identity = Identity::load_or_create(&data_dir, keys.as_ref())?;
        let trust = TrustStore::load(&data_dir)?;

        let server = quic::server_config(&identity.cert_der, &identity.key_pkcs8)?;
        let endpoint = quinn::Endpoint::server(server, SocketAddr::from((bind_ip, config.port)))
            .with_context(|| {
                format!("could not open UDP port {} (is Intercourse already running?)", config.port)
            })?;
        let port = endpoint.local_addr()?.port();

        let discovery = if config.discovery {
            match Discovery::bind(bind_ip, config.beacon_port) {
                Ok(d) => Some(d),
                Err(e) => {
                    warn!("discovery is off: could not open UDP port {}: {e}", config.beacon_port);
                    None
                }
            }
        } else {
            None
        };

        let me = DeviceInfo {
            id: identity.id.clone(),
            name: config.name.clone(),
            platform: Platform::current(),
            app_version: env!("CARGO_PKG_VERSION").into(),
        };
        info!(id = %me.id, port, "Intercourse started as \"{}\"", me.name);

        let (events, _) = broadcast::channel(256);
        let (shutdown, _) = watch::channel(false);
        let node = Node {
            inner: Arc::new(Inner {
                identity,
                me: RwLock::new(me),
                data_dir,
                config: Mutex::new(config),
                endpoint,
                port,
                trust: Mutex::new(trust),
                peers: Mutex::new(HashMap::new()),
                pairs: Mutex::new(HashMap::new()),
                incoming_pairings: AtomicUsize::new(0),
                events,
                discovery,
                discover_until: Mutex::new(None),
                clip: Mutex::new(ClipSync::new()),
                clip_backend: RwLock::new(None),
                transfers: Mutex::new(Default::default()),
                audio: Mutex::new(Default::default()),
                video: Mutex::new(Default::default()),
                input: Mutex::new(Default::default()),
                shutdown,
            }),
        };
        tokio::spawn(node.clone().accept_loop());
        if node.inner.discovery.is_some() {
            tokio::spawn(node.clone().discovery_loop());
        }
        tokio::spawn(node.clone().maintain_loop());
        Ok(node)
    }

    // ----- public API -------------------------------------------------------

    pub fn id(&self) -> String {
        self.inner.identity.id.clone()
    }

    pub fn me(&self) -> DeviceInfo {
        self.inner.me.read().unwrap().clone()
    }

    pub fn port(&self) -> u16 {
        self.inner.port
    }

    pub fn data_dir(&self) -> &Path {
        &self.inner.data_dir
    }

    pub fn subscribe(&self) -> broadcast::Receiver<NodeEvent> {
        self.inner.events.subscribe()
    }

    pub fn status(&self) -> StatusInfo {
        let (paired, online) = {
            let trust = self.inner.trust.lock().unwrap();
            let peers = self.inner.peers.lock().unwrap();
            let online = trust.list().iter().filter(|d| peers.get(&d.id).is_some_and(|p| p.online())).count();
            (trust.list().len(), online)
        };
        StatusInfo {
            device: self.me(),
            port: self.port(),
            addrs: discovery::local_ipv4s().iter().map(|ip| ip.to_string()).collect(),
            data_dir: self.inner.data_dir.display().to_string(),
            paired: paired as u32,
            online: online as u32,
            pending_pairs: self.pending_pairs(),
            clipboard: self.clipboard_sync_enabled(),
            pending_files: self.pending_file_offers(),
            downloads: self.downloads_dir().display().to_string(),
        }
    }

    pub fn pending_pairs(&self) -> Vec<PairPrompt> {
        self.inner.pairs.lock().unwrap().values().map(|p| p.prompt.clone()).collect()
    }

    /// Paired devices first, then devices found nearby.
    pub fn devices(&self) -> Vec<DeviceView> {
        let trust = self.inner.trust.lock().unwrap();
        let peers = self.inner.peers.lock().unwrap();
        let mut out = Vec::new();
        for d in trust.list() {
            let p = peers.get(&d.id);
            out.push(DeviceView {
                info: p.map(|p| p.info.clone()).unwrap_or_else(|| d.info()),
                paired: true,
                online: p.is_some_and(|p| p.online()),
                addr: p.and_then(|p| p.addr).map(|a| a.to_string()).or_else(|| d.last_addr.clone()),
                perms: Some(d.perms.clone()),
                state: p.and_then(|p| p.state.clone()),
                cable: p.is_some_and(|p| p.on_cable()),
            });
        }
        let mut nearby: Vec<DeviceView> = peers
            .values()
            .filter(|p| trust.get(&p.info.id).is_none())
            .map(|p| DeviceView {
                info: p.info.clone(),
                paired: false,
                online: false,
                addr: p.addr.map(|a| a.to_string()),
                perms: None,
                state: None,
                cable: false,
            })
            .collect();
        nearby.sort_by(|a, b| a.info.name.cmp(&b.info.name));
        out.extend(nearby);
        out
    }

    pub fn is_online(&self, id: &str) -> bool {
        self.inner.peers.lock().unwrap().get(id).is_some_and(|p| p.online())
    }

    /// Ids of paired devices that are online now.
    pub fn online_peers(&self) -> Vec<String> {
        let peers = self.inner.peers.lock().unwrap();
        peers.iter().filter(|(_, p)| p.online()).map(|(id, _)| id.clone()).collect()
    }

    // ----- clipboard (latest text only) --------------------------------------

    /// Where text from other devices is written. Without one, received text is dropped.
    pub fn set_clipboard_backend(&self, backend: Arc<dyn ClipboardBackend>) {
        *self.inner.clip_backend.write().unwrap() = Some(backend);
    }

    pub fn clipboard_sync_enabled(&self) -> bool {
        self.inner.config.lock().unwrap().clipboard
    }

    pub fn set_clipboard_sync(&self, on: bool) -> Result<()> {
        let mut cfg = self.inner.config.lock().unwrap();
        cfg.clipboard = on;
        cfg.save(&self.inner.data_dir)
    }

    /// The user copied text on this device (`\n` line endings). Sends it to
    /// every online paired device allowed to share the clipboard.
    pub async fn local_clipboard_changed(&self, text: String) {
        if !self.clipboard_sync_enabled() {
            return;
        }
        let Some(clip) = self.inner.clip.lock().unwrap().local_copy(&text, ic_net::util::now_ms()) else {
            return;
        };
        let targets: Vec<String> = {
            let trust = self.inner.trust.lock().unwrap();
            let peers = self.inner.peers.lock().unwrap();
            trust
                .list()
                .iter()
                .filter(|d| d.perms.clipboard && peers.get(&d.id).is_some_and(|p| p.online()))
                .map(|d| d.id.clone())
                .collect()
        };
        debug!("sending {} copied characters to {} device(s)", clip.text.chars().count(), targets.len());
        for id in targets {
            if let Err(e) = self.send(&id, Msg::Clip(clip.clone())).await {
                debug!(peer = %id, "clipboard not sent: {e:#}");
            }
        }
    }

    fn on_remote_clip(&self, id: &str, clip: ic_proto::ClipText) {
        let allowed = self.clipboard_sync_enabled() && self.permissions(id).is_some_and(|p| p.clipboard);
        if !allowed {
            return;
        }
        let Some(text) = self.inner.clip.lock().unwrap().remote(&clip) else { return };
        let backend = self.inner.clip_backend.read().unwrap().clone();
        if let Some(b) = backend {
            if let Err(e) = b.set_text(&text) {
                warn!("could not update the clipboard: {e:#}");
                return;
            }
        }
        let from = self.inner.peers.lock().unwrap().get(id).map(|p| p.info.name.clone()).unwrap_or_default();
        self.emit(NodeEvent::ClipReceived { from, chars: text.chars().count() as u32 });
    }

    /// Where received files are saved.
    pub fn downloads_dir(&self) -> PathBuf {
        self.inner
            .config
            .lock()
            .unwrap()
            .downloads
            .clone()
            .unwrap_or_else(crate::config::default_downloads_dir)
    }

    /// Connected to `id` over a cable now.
    pub(crate) fn on_cable(&self, id: &str) -> bool {
        self.inner.peers.lock().unwrap().get(id).is_some_and(|p| p.on_cable())
    }

    pub(crate) fn session_conn(&self, id: &str) -> Option<quinn::Connection> {
        let peers = self.inner.peers.lock().unwrap();
        peers.get(id).and_then(|p| p.session.as_ref().filter(|s| s.alive()).map(|s| s.conn.clone()))
    }

    /// The control-message queue of an online peer (for sending from non-async code).
    pub(crate) fn session_tx(&self, id: &str) -> Option<mpsc::Sender<Msg>> {
        let peers = self.inner.peers.lock().unwrap();
        peers.get(id).and_then(|p| p.session.as_ref().filter(|s| s.alive()).map(|s| s.tx.clone()))
    }

    pub(crate) fn peer_name(&self, id: &str) -> String {
        if let Some(p) = self.inner.peers.lock().unwrap().get(id) {
            return p.info.name.clone();
        }
        self.inner.trust.lock().unwrap().get(id).map(|d| d.name.clone()).unwrap_or_else(|| id.to_string())
    }

    pub fn permissions(&self, id: &str) -> Option<Permissions> {
        self.inner.trust.lock().unwrap().get(id).map(|d| d.perms.clone())
    }

    /// What an online paired device last said about itself (locked, ...).
    pub(crate) fn peer_state(&self, id: &str) -> Option<DeviceState> {
        self.inner.peers.lock().unwrap().get(id).and_then(|p| p.state.clone())
    }

    pub(crate) fn peer_platform(&self, id: &str) -> Option<Platform> {
        if let Some(p) = self.inner.peers.lock().unwrap().get(id) {
            return Some(p.info.platform);
        }
        self.inner.trust.lock().unwrap().get(id).map(|d| d.platform)
    }

    /// Announce ourselves and ask everyone nearby to answer, for the next minute.
    pub fn discover(&self) {
        *self.inner.discover_until.lock().unwrap() = Some(Instant::now() + DISCOVER_FOR);
        let node = self.clone();
        tokio::spawn(async move {
            if let Some(d) = &node.inner.discovery {
                d.announce(&node.beacon(true)).await;
            }
        });
    }

    /// Starts pairing with a device found nearby (id prefix or name) or at
    /// `ip[:port]`. Progress arrives as `PairPrompt` and `PairFinished` events.
    pub async fn pair(&self, target: &str) -> Result<u64> {
        let addr = self.resolve_addr(target)?;
        let pair_id = self.new_pair_id();
        let node = self.clone();
        tokio::spawn(async move { node.run_pair_initiator(pair_id, addr).await });
        Ok(pair_id)
    }

    /// The user's answer to a `PairPrompt`.
    pub fn pair_decision(&self, pair_id: u64, accept: bool) -> Result<()> {
        let p = self
            .inner
            .pairs
            .lock()
            .unwrap()
            .remove(&pair_id)
            .context("no pairing is waiting with that number")?;
        let _ = p.decide.send(accept);
        Ok(())
    }

    /// Removes a paired device on both sides (the other side is told if online).
    pub async fn unpair(&self, device: &str) -> Result<()> {
        let id = self.inner.trust.lock().unwrap().resolve(device)?.id.clone();
        if let Ok(()) = self.send(&id, Msg::Unpair).await {
            // Give the message a moment; the close code below also carries it.
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        self.forget(&id);
        Ok(())
    }

    pub fn rename(&self, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
            bail!("the name must be 1-{MAX_NAME_CHARS} characters");
        }
        self.inner.me.write().unwrap().name = name.to_string();
        {
            let mut cfg = self.inner.config.lock().unwrap();
            cfg.name = name.to_string();
            cfg.save(&self.inner.data_dir)?;
        }
        let hello = Msg::Hello(Hello::new(self.me()));
        let node = self.clone();
        tokio::spawn(async move {
            for id in node.online_peers() {
                let _ = node.send(&id, hello.clone()).await;
            }
        });
        Ok(())
    }

    pub fn set_permissions(&self, device: &str, perms: Permissions) -> Result<()> {
        let mut trust = self.inner.trust.lock().unwrap();
        let id = trust.resolve(device)?.id.clone();
        trust.get_mut(&id).expect("just resolved").perms = perms;
        trust.save()
    }

    /// Sends a control message to an online paired device.
    pub async fn send(&self, id: &str, msg: Msg) -> Result<()> {
        let tx = {
            let peers = self.inner.peers.lock().unwrap();
            peers.get(id).and_then(|p| p.session.as_ref().filter(|s| s.alive()).map(|s| s.tx.clone()))
        }
        .context("that device is offline")?;
        tx.send(msg).await.map_err(|_| anyhow!("the connection just closed"))
    }

    pub async fn shutdown(&self) {
        self.input_shutdown();
        self.video_shutdown();
        self.audio_shutdown();
        let _ = self.inner.shutdown.send(true);
        self.inner.endpoint.close(close::NORMAL, b"bye");
        let _ = timeout(Duration::from_secs(2), self.inner.endpoint.wait_idle()).await;
    }

    // ----- internals --------------------------------------------------------

    pub(crate) fn emit(&self, event: NodeEvent) {
        let _ = self.inner.events.send(event);
    }

    pub(crate) fn new_pair_id(&self) -> u64 {
        // Short, easy to type on the command line; only needs to be unique
        // among the few pairings waiting at once.
        loop {
            let id = 1000 + ic_net::util::random_u64() % 9000;
            if !self.inner.pairs.lock().unwrap().contains_key(&id) {
                return id;
            }
        }
    }

    fn beacon(&self, want_reply: bool) -> Beacon {
        let me = self.me();
        Beacon::new(me.id, me.name, me.platform, self.port(), want_reply)
    }

    fn resolve_addr(&self, target: &str) -> Result<SocketAddr> {
        let t = target.trim();
        if let Ok(a) = t.parse::<SocketAddr>() {
            return Ok(a);
        }
        if let Ok(ip) = t.parse::<IpAddr>() {
            return Ok(SocketAddr::new(ip, DEFAULT_PORT));
        }
        let q = t.to_lowercase();
        let peers = self.inner.peers.lock().unwrap();
        let hits: Vec<SocketAddr> = peers
            .values()
            .filter(|p| p.info.id.starts_with(&q) || p.info.name.to_lowercase() == q)
            .filter_map(|p| p.addr)
            .collect();
        match hits.len() {
            1 => Ok(hits[0]),
            0 => bail!("no device called \"{target}\" was found nearby; try its IP address instead"),
            _ => bail!("\"{target}\" matches more than one device; use its id"),
        }
    }

    /// Removes a device from the paired list and drops its session.
    pub(crate) fn forget(&self, id: &str) {
        let removed = {
            let mut trust = self.inner.trust.lock().unwrap();
            let removed = trust.remove(id);
            if removed.is_some() {
                if let Err(e) = trust.save() {
                    warn!("could not save paired devices: {e:#}");
                }
            }
            removed
        };
        let session = self.inner.peers.lock().unwrap().remove(id).and_then(|p| p.session);
        if let Some(s) = session {
            s.conn.close(close::UNPAIRED, b"unpaired");
        }
        if let Some(d) = removed {
            info!("unpaired {}", d.name);
            self.transfers_peer_gone(id);
            self.audio_peer_gone(id);
            self.video_peer_gone(id);
            self.input_peer_gone(id);
            self.emit(NodeEvent::Unpaired { id: d.id, name: d.name });
        }
    }

    async fn accept_loop(self) {
        while let Some(incoming) = self.inner.endpoint.accept().await {
            let node = self.clone();
            tokio::spawn(async move {
                let remote = incoming.remote_address();
                let conn = match incoming.accept() {
                    Ok(connecting) => match timeout(HANDSHAKE_TIMEOUT, connecting).await {
                        Ok(Ok(c)) => c,
                        Ok(Err(e)) => return debug!(%remote, "handshake failed: {e}"),
                        Err(_) => return debug!(%remote, "handshake timed out"),
                    },
                    Err(e) => return debug!(%remote, "refused: {e}"),
                };
                let alpn = quic::negotiated_alpn(&conn);
                let res = match (alpn.as_deref(), quic::peer_fingerprint(&conn)) {
                    (Some(a), Some(fp)) if a == ALPN_MAIN => node.accept_session(conn, fp).await,
                    (Some(a), Some(fp)) if a == ALPN_PAIR => node.accept_pairing(conn, fp).await,
                    _ => {
                        conn.close(close::PROTOCOL, b"unsupported");
                        Ok(())
                    }
                };
                if let Err(e) = res {
                    debug!(%remote, "incoming connection ended: {e:#}");
                }
            });
        }
    }

    async fn accept_session(&self, conn: quinn::Connection, fp: [u8; 32]) -> Result<()> {
        let paired = self.inner.trust.lock().unwrap().by_fingerprint(&fp).cloned();
        let Some(paired) = paired else {
            conn.close(close::NOT_PAIRED, b"not paired");
            bail!("refused a device that isn't paired");
        };
        let (mut send, mut recv) =
            timeout(HANDSHAKE_TIMEOUT, conn.accept_bi()).await.map_err(|_| anyhow!("no hello"))??;
        let first: Msg =
            timeout(HANDSHAKE_TIMEOUT, read_frame(&mut recv)).await.map_err(|_| anyhow!("no hello"))??;
        let Msg::Hello(hello) = first else { bail!("expected Hello") };
        self.check_hello(&hello, &paired.id, &conn)?;
        write_frame(&mut send, &Msg::Hello(Hello::new(self.me()))).await?;
        self.register_session(conn, send, recv, hello.device, false);
        Ok(())
    }

    async fn dial(&self, id: &str, addr: SocketAddr) -> Result<()> {
        let fp = {
            let trust = self.inner.trust.lock().unwrap();
            fingerprint_from_hex(&trust.get(id).context("not paired")?.fingerprint)?
        };
        let me = &self.inner.identity;
        let mut cfg = quic::client_config(&me.cert_der, &me.key_pkcs8, Some(fp), ALPN_MAIN)?;
        if discovery::over_cable(addr, &discovery::local_networks()) {
            cfg.transport_config(quic::cable_transport());
        }
        let conn = timeout(HANDSHAKE_TIMEOUT, self.inner.endpoint.connect_with(cfg, addr, TLS_SERVER_NAME)?)
            .await
            .map_err(|_| anyhow!("no answer from {addr}"))??;
        let (mut send, mut recv) = conn.open_bi().await?;
        write_frame(&mut send, &Msg::Hello(Hello::new(self.me()))).await?;
        let reply: Msg =
            timeout(HANDSHAKE_TIMEOUT, read_frame(&mut recv)).await.map_err(|_| anyhow!("no hello"))??;
        let Msg::Hello(hello) = reply else { bail!("expected Hello") };
        self.check_hello(&hello, id, &conn)?;
        self.register_session(conn, send, recv, hello.device, true);
        Ok(())
    }

    fn check_hello(&self, hello: &Hello, expected_id: &str, conn: &quinn::Connection) -> Result<()> {
        if hello.proto_major != PROTO_MAJOR {
            conn.close(close::PROTOCOL, b"version");
            bail!(
                "{} runs protocol v{}, this device v{}: update Intercourse on both",
                hello.device.name,
                hello.proto_major,
                PROTO_MAJOR
            );
        }
        if hello.device.id != expected_id {
            conn.close(close::PROTOCOL, b"identity");
            bail!("device identity mismatch");
        }
        Ok(())
    }

    fn register_session(
        &self,
        conn: quinn::Connection,
        send: quinn::SendStream,
        recv: quinn::RecvStream,
        info: DeviceInfo,
        dialer_is_me: bool,
    ) {
        let id = info.id.clone();
        let lower_dials = self.inner.identity.id < id; // true: I am the preferred dialer
        let preferred = dialer_is_me == lower_dials;
        let sid = conn.stable_id();
        let addr = conn.remote_address();
        let (tx, rx) = mpsc::channel::<Msg>(64);
        let cable = discovery::over_cable(addr, &discovery::local_networks());

        let (was_online, was_cable) = {
            let mut peers = self.inner.peers.lock().unwrap();
            let p = peers.entry(id.clone()).or_insert_with(|| Peer::new(info.clone()));
            let was_online = p.online();
            let was_cable = p.on_cable();
            if let Some(old) = p.session.as_ref().filter(|s| s.alive()) {
                let old_preferred = old.dialer_is_me == lower_dials;
                if old_preferred && !preferred {
                    conn.close(close::DUPLICATE, b"duplicate");
                    return;
                }
            }
            p.info = info.clone();
            p.addr = Some(addr);
            p.heard_at(addr, Instant::now());
            p.fails = 0;
            let new = Session { sid, conn: conn.clone(), tx, dialer_is_me, cable };
            if let Some(old) = p.session.replace(new).filter(|s| s.alive()) {
                // Replaced (by a connection over the cable, say). The old one
                // stays whole for a moment, its control stream too: ended
                // now, the other device could see that before it switches
                // and think this one went offline. What was already on its
                // way over it still arrives.
                tokio::spawn(async move {
                    tokio::time::sleep(REPLACED_LINGER).await;
                    old.conn.close(close::DUPLICATE, b"replaced");
                    drop(old); // the whole session, its control stream too, until now
                });
            }
            (was_online, was_cable)
        };
        {
            let mut trust = self.inner.trust.lock().unwrap();
            if let Some(d) = trust.get_mut(&id) {
                d.name = info.name.clone();
                d.platform = info.platform;
                d.last_addr = Some(addr.to_string());
                if let Err(e) = trust.save() {
                    warn!("could not save paired devices: {e:#}");
                }
            }
        }
        tokio::spawn(write_loop(send, rx));
        tokio::spawn(self.clone().uni_loop(id.clone(), conn.clone()));
        tokio::spawn(self.clone().datagram_loop(id.clone(), conn.clone()));
        tokio::spawn(self.clone().read_loop(id.clone(), sid, recv, conn));
        let state = self.inner.audio.lock().unwrap().local_state.clone();
        if let Some(state) = state {
            let node = self.clone();
            let peer = id.clone();
            tokio::spawn(async move {
                let _ = node.send(&peer, Msg::State(state)).await;
            });
        }
        self.video_peer_back(&id);
        self.input_peer_back(&id);
        let how = if cable { "by cable" } else { "over the network" };
        if !was_online {
            info!("{} is online {how} ({addr})", info.name);
            self.emit(NodeEvent::DeviceOnline { id, name: info.name });
        } else {
            // Same device, new connection: sound being sent there moves too.
            self.audio_peer_moved(&id);
            if cable != was_cable {
                info!("{} is now connected {how} ({addr})", info.name);
                self.emit(NodeEvent::DeviceOnline { id, name: info.name });
            }
        }
    }

    async fn read_loop(self, id: String, sid: usize, mut recv: quinn::RecvStream, conn: quinn::Connection) {
        loop {
            let raw = match read_raw(&mut recv).await {
                Ok(r) => r,
                Err(e) => {
                    debug!(peer = %id, "control stream ended: {e:#}");
                    break;
                }
            };
            match ic_proto::decode::<Msg>(&raw) {
                Ok(Msg::Unpair) => {
                    self.forget(&id);
                    return;
                }
                Ok(msg) => self.handle_msg(&id, msg).await,
                Err(_) => debug!(peer = %id, "skipping a message this version doesn't know"),
            }
        }
        let unpaired = matches!(
            conn.close_reason(),
            Some(quinn::ConnectionError::ApplicationClosed(ref c)) if c.error_code == close::UNPAIRED
        );
        if unpaired {
            self.forget(&id);
            return;
        }
        conn.close(close::NORMAL, b"");
        self.on_session_closed(&id, sid);
    }

    async fn handle_msg(&self, id: &str, msg: Msg) {
        match msg {
            Msg::Ping => {
                let _ = self.send(id, Msg::Pong).await;
            }
            Msg::Pong => {}
            Msg::Hello(h) if h.device.id == id => self.update_peer_info(h.device),
            Msg::Hello(_) => {}
            Msg::State(state) => {
                if let Some(p) = self.inner.peers.lock().unwrap().get_mut(id) {
                    p.state = Some(state.clone());
                }
                self.on_peer_state(id, &state);
                self.input_peer_state(id, &state);
                self.emit(NodeEvent::DeviceState { id: id.to_string(), state });
            }
            m @ (Msg::AudioStart { .. }
            | Msg::AudioStop { .. }
            | Msg::AudioWant { .. }
            | Msg::MicStart { .. }
            | Msg::MicStop { .. }) => self.on_audio_msg(id, m),
            m @ (Msg::CameraWant { .. }
            | Msg::CameraState { .. }
            | Msg::KeyframeWant
            | Msg::ScreenWant { .. }
            | Msg::ScreenState { .. }
            | Msg::ScreenKeyframeWant) => self.on_video_msg(id, m),
            m @ (Msg::Screen(_)
            | Msg::InputEnter { .. }
            | Msg::InputLeave
            | Msg::InputButton { .. }
            | Msg::InputWheel { .. }
            | Msg::InputKey { .. }
            | Msg::InputRefused { .. }
            | Msg::InputTakenBack
            | Msg::InputFocus
            | Msg::InputHeld { .. }) => self.on_input_msg(id, m),
            Msg::Unpair => self.forget(id),
            Msg::Clip(clip) => self.on_remote_clip(id, clip),
            Msg::FileOffer(offer) => self.on_file_offer(id, offer),
            Msg::FileAccept { transfer_id } => self.on_file_answer(id, transfer_id, Ok(())),
            Msg::FileReject { transfer_id, reason } => self.on_file_answer(id, transfer_id, Err(reason)),
            Msg::FileDone { transfer_id, ok, error } => self.on_file_done(id, transfer_id, ok, error),
        }
    }

    fn update_peer_info(&self, info: DeviceInfo) {
        let mut trust = self.inner.trust.lock().unwrap();
        if let Some(d) = trust.get_mut(&info.id) {
            if d.name != info.name {
                d.name = info.name.clone();
                if let Err(e) = trust.save() {
                    warn!("could not save paired devices: {e:#}");
                }
            }
        }
        if let Some(p) = self.inner.peers.lock().unwrap().get_mut(&info.id) {
            p.info = info;
        }
    }

    fn on_session_closed(&self, id: &str, sid: usize) {
        let me_lower = self.inner.identity.id.as_str() < id;
        let name = {
            let mut peers = self.inner.peers.lock().unwrap();
            match peers.get_mut(id) {
                Some(p) if p.session.as_ref().is_some_and(|s| s.sid == sid) => {
                    let now = Instant::now();
                    if let Some(s) = p.session.take().filter(|s| s.cable) {
                        // Most likely pulled out: reconnect some other way first.
                        p.path_failed(s.conn.remote_address(), now);
                    }
                    p.state = None;
                    p.next_dial = now + Duration::from_secs(if me_lower { 1 } else { 4 });
                    Some(p.info.name.clone())
                }
                _ => None,
            }
        };
        if let Some(name) = name {
            info!("{name} went offline");
            self.transfers_peer_gone(id);
            self.audio_peer_gone(id);
            self.video_peer_gone(id);
            self.input_peer_gone(id);
            self.emit(NodeEvent::DeviceOffline { id: id.to_string(), name });
        }
    }

    /// Paired devices that are offline, have an address and are due a retry.
    fn take_dial_candidates(&self, now: Instant) -> Vec<(String, SocketAddr)> {
        let nets = discovery::local_networks();
        let trust = self.inner.trust.lock().unwrap();
        let mut peers = self.inner.peers.lock().unwrap();
        let mut out = Vec::new();
        for d in trust.list() {
            let p = peers.entry(d.id.clone()).or_insert_with(|| {
                let mut p = Peer::new(d.info());
                p.addr = d.last_addr.as_deref().and_then(|a| a.parse().ok());
                p
            });
            if p.online() || p.dialing || now < p.next_dial {
                continue;
            }
            if let Some(addr) = p.best_path(&nets, now) {
                p.dialing = true;
                out.push((d.id.clone(), addr));
            }
        }
        out
    }

    /// Tests: connects to `id` again while connected, the way moving on to a
    /// cable does (only the device with the lower id's new connection wins).
    #[doc(hidden)]
    pub fn reconnect_for_test(&self, id: &str) {
        let addr = {
            let mut peers = self.inner.peers.lock().unwrap();
            match peers.get_mut(id) {
                Some(p) if p.online() && !p.dialing => {
                    p.dialing = true;
                    p.session.as_ref().map(|s| s.conn.remote_address())
                }
                _ => None,
            }
        };
        if let Some(addr) = addr {
            self.spawn_dial(id.to_string(), addr);
        }
    }

    /// Tests: which connection to `id` is in use.
    #[doc(hidden)]
    pub fn connection_for_test(&self, id: &str) -> Option<usize> {
        self.inner.peers.lock().unwrap().get(id).and_then(|p| p.session.as_ref()).map(|s| s.sid)
    }

    /// Dial a paired device now unless already online or dialing.
    pub(crate) fn dial_now(&self, id: &str) {
        let nets = discovery::local_networks();
        let addr = {
            let mut peers = self.inner.peers.lock().unwrap();
            match peers.get_mut(id) {
                Some(p) if !p.online() && !p.dialing && p.addr.is_some() => {
                    p.dialing = true;
                    p.best_path(&nets, Instant::now())
                }
                _ => None,
            }
        };
        if let Some(addr) = addr {
            self.spawn_dial(id.to_string(), addr);
        }
    }

    fn spawn_dial(&self, id: String, addr: SocketAddr) {
        let node = self.clone();
        tokio::spawn(async move {
            let res = node.dial(&id, addr).await;
            let mut peers = node.inner.peers.lock().unwrap();
            if let Some(p) = peers.get_mut(&id) {
                p.dialing = false;
                if let Err(e) = res {
                    let now = Instant::now();
                    p.path_failed(addr, now);
                    if p.online() {
                        // Trying a better way (the cable) while connected: stay as is.
                        debug!(peer = %id, %addr, "couldn't move the connection there: {e:#}");
                    } else if p
                        .paths
                        .iter()
                        .any(|s| s.addr != addr && s.failed.is_none_or(|t| now - t >= PATH_FAILED_FOR))
                    {
                        // Another address to try (Wi-Fi when the cable failed): right away.
                        p.next_dial = now + Duration::from_millis(300);
                        debug!(peer = %id, %addr, "connect failed, trying another address: {e:#}");
                    } else {
                        p.fails = (p.fails + 1).min(5);
                        let secs = (3u64 << p.fails).min(60);
                        p.next_dial = now + Duration::from_secs(secs);
                        debug!(peer = %id, %addr, "connect failed, retry in {secs}s: {e:#}");
                    }
                }
            }
        });
    }

    async fn maintain_loop(self) {
        let mut shutdown = self.inner.shutdown.subscribe();
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut last_announce = Instant::now(); // discovery_loop announces at start
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = shutdown.changed() => return,
            }
            let now = Instant::now();
            for (id, addr) in self.take_dial_candidates(now) {
                self.spawn_dial(id, addr);
            }
            self.check_cable(now);
            if let Some(d) = &self.inner.discovery {
                if now.duration_since(last_announce) >= BEACON_EVERY && self.wants_beacon(now) {
                    d.announce(&self.beacon(true)).await;
                    last_announce = now;
                }
            }
            self.expire_discovered(now);
            self.audio_tick();
        }
    }

    fn wants_beacon(&self, now: Instant) -> bool {
        if self.inner.discover_until.lock().unwrap().is_some_and(|t| now < t) {
            return true;
        }
        let trust = self.inner.trust.lock().unwrap();
        if trust.is_empty() {
            return true;
        }
        let peers = self.inner.peers.lock().unwrap();
        if trust.list().iter().any(|d| !peers.get(&d.id).is_some_and(|p| p.online())) {
            return true;
        }
        // A cable is plugged in: until the PCs connected some other way are
        // on it too, tell them where this one is on it.
        let cable = discovery::local_networks().iter().any(|n| n.wired);
        cable
            && peers
                .values()
                .any(|p| p.online() && !p.on_cable() && p.info.platform != ic_proto::Platform::Android)
    }

    /// Moves connections on to a cable when one is plugged in, and off it as
    /// soon as it's pulled out (rather than after the connection times out).
    fn check_cable(&self, now: Instant) {
        let nets = discovery::local_networks();
        let me = self.inner.identity.id.clone();
        let mut better = Vec::new();
        {
            let mut peers = self.inner.peers.lock().unwrap();
            for (id, p) in peers.iter_mut() {
                let Some(s) = p.session.as_ref().filter(|s| s.alive()) else { continue };
                let (addr, cable, conn) = (s.conn.remote_address(), s.cable, s.conn.clone());
                if cable {
                    if !discovery::over_cable(addr, &nets) {
                        info!("the cable to {} was pulled out", p.info.name);
                        conn.close(close::NORMAL, b"cable pulled out");
                        p.path_failed(addr, now);
                    }
                    continue;
                }
                // The device with the lower id moves it (the other's new
                // connection would lose to the current one).
                if me.as_str() < id.as_str() && !p.dialing {
                    if let Some(to) = p.cable_path(&nets, now).filter(|to| *to != addr) {
                        better.push((id.clone(), to));
                    }
                }
            }
        }
        for (id, to) in better {
            // A file or a picture on its way would break: move when it's done.
            if self.transfers_with(&id) || self.video_with(&id) {
                continue;
            }
            let go = {
                let mut peers = self.inner.peers.lock().unwrap();
                match peers.get_mut(&id) {
                    Some(p) if !p.dialing => {
                        p.dialing = true;
                        true
                    }
                    _ => false,
                }
            };
            if go {
                info!("moving the connection to {} on to the cable", self.peer_name(&id));
                self.spawn_dial(id, to);
            }
        }
    }

    fn expire_discovered(&self, now: Instant) {
        let lost: Vec<String> = {
            let trust = self.inner.trust.lock().unwrap();
            let mut peers = self.inner.peers.lock().unwrap();
            let lost: Vec<String> = peers
                .iter()
                .filter(|(id, p)| {
                    trust.get(id).is_none()
                        && !p.online()
                        && p.last_seen.is_none_or(|t| now.duration_since(t) > DISCOVERED_TTL)
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in &lost {
                peers.remove(id);
            }
            lost
        };
        for id in lost {
            self.emit(NodeEvent::DeviceLost { id });
        }
    }

    async fn discovery_loop(self) {
        let Some(disc) = self.inner.discovery.as_ref() else { return };
        let mut shutdown = self.inner.shutdown.subscribe();
        disc.announce(&self.beacon(true)).await;
        loop {
            let (b, from) = tokio::select! {
                r = disc.recv() => match r {
                    Ok(v) => v,
                    Err(e) => return warn!("discovery stopped: {e}"),
                },
                _ = shutdown.changed() => return,
            };
            if b.id == self.inner.identity.id || b.proto_major != PROTO_MAJOR {
                continue;
            }
            let quic_addr = SocketAddr::new(from.ip(), b.port);
            if self.on_beacon(&b, quic_addr) {
                disc.send_to(&self.beacon(false), from).await;
            }
        }
    }

    /// Records a beacon. Returns whether to answer it.
    fn on_beacon(&self, b: &Beacon, addr: SocketAddr) -> bool {
        let now = Instant::now();
        let paired = self.inner.trust.lock().unwrap().get(&b.id).is_some();
        let me_lower = self.inner.identity.id < b.id;
        let (found, reply) = {
            let mut peers = self.inner.peers.lock().unwrap();
            let is_new = !peers.contains_key(&b.id);
            let p = peers.entry(b.id.clone()).or_insert_with(|| {
                Peer::new(DeviceInfo {
                    id: b.id.clone(),
                    name: b.name.clone(),
                    platform: b.platform,
                    app_version: String::new(),
                })
            });
            p.info.name = b.name.clone();
            p.info.platform = b.platform;
            let moved = !p.paths.iter().any(|s| s.addr == addr);
            p.heard_at(addr, now);
            if !p.online() {
                p.addr = Some(addr);
            }
            p.last_seen = Some(now);
            if paired && !p.online() && (moved || p.fails > 0) {
                p.fails = 0;
                p.next_dial = if me_lower { now } else { now + Duration::from_secs(3) };
            }
            let reply = b.want_reply && p.last_reply.is_none_or(|t| now.duration_since(t) >= REPLY_EVERY);
            if reply {
                p.last_reply = Some(now);
            }
            let found = (is_new && !paired).then(|| DeviceView {
                info: p.info.clone(),
                paired: false,
                online: false,
                addr: Some(addr.to_string()),
                perms: None,
                state: None,
                cable: false,
            });
            (found, reply)
        };
        if let Some(v) = found {
            debug!("found {} at {addr}", v.info.name);
            self.emit(NodeEvent::DeviceFound(v));
        }
        reply
    }
}

async fn write_loop(mut send: quinn::SendStream, mut rx: mpsc::Receiver<Msg>) {
    while let Some(msg) = rx.recv().await {
        if let Err(e) = write_frame(&mut send, &msg).await {
            debug!("control write failed: {e:#}");
            break;
        }
    }
    let _ = send.finish();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(ip: [u8; 4], prefix: u8, wired: bool) -> LocalNet {
        LocalNet { ip: Ipv4Addr::from(ip), prefix, wired }
    }

    #[test]
    fn the_cable_is_preferred_while_it_works() {
        let now = Instant::now();
        let wifi: SocketAddr = "10.216.185.199:47801".parse().unwrap();
        let cable: SocketAddr = "169.254.7.8:47801".parse().unwrap();
        let both = [net([10, 216, 185, 66], 24, false), net([169, 254, 1, 2], 16, true)];
        let mut p = Peer::new(DeviceInfo {
            id: "b".into(),
            name: "Laptop".into(),
            platform: ic_proto::Platform::Windows,
            app_version: String::new(),
        });
        p.heard_at(cable, now);
        p.heard_at(wifi, now); // heard over Wi-Fi more recently
        assert_eq!(p.best_path(&both, now), Some(cable), "the cable wins");
        assert_eq!(p.cable_path(&both, now), Some(cable));

        // Pulled out: its network is gone here, so Wi-Fi comes first.
        let wifi_only = [both[0]];
        assert_eq!(p.best_path(&wifi_only, now), Some(wifi));
        assert_eq!(p.cable_path(&wifi_only, now), None);

        // Failed: Wi-Fi first for a while, then the cable again.
        p.path_failed(cable, now);
        assert_eq!(p.best_path(&both, now), Some(wifi));
        assert_eq!(p.cable_path(&both, now), None);
        let later = now + PATH_FAILED_FOR;
        p.heard_at(cable, later);
        assert_eq!(p.best_path(&both, later), Some(cable));

        // Not heard over the cable for a while: not worth moving to.
        assert_eq!(p.cable_path(&both, later + PATH_FRESH), None);
    }
}
