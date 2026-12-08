//! Two or three real nodes on loopback: pairing, sessions, reconnects, refusals.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use ic_core::config::Config;
use ic_core::identity::{Identity, PlainKeys};
use ic_core::{Node, NodeOptions};
use ic_proto::framing::{read_frame, write_frame};
use ic_proto::ipc::{NodeEvent, PairPrompt};
use ic_proto::{DeviceInfo, Hello, Msg, Platform, ALPN_MAIN, TLS_SERVER_NAME};
use tokio::sync::broadcast::Receiver;

fn temp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ic-test-{tag}-{}", ic_net::util::random_u64()))
}

async fn start(name: &str, dir: PathBuf) -> Node {
    let config = Config {
        name: name.into(),
        port: 0,
        beacon_port: 0,
        discovery: false,
        clipboard: true,
        downloads: Some(dir.join("Downloads")),
    };
    let opts = NodeOptions { data_dir: dir, config, keys: Box::new(PlainKeys), bind_ip: Ipv4Addr::LOCALHOST };
    Node::start(opts).await.expect("node starts")
}

async fn node(name: &str) -> Node {
    start(name, temp_dir(name)).await
}

fn addr(n: &Node) -> String {
    format!("127.0.0.1:{}", n.port())
}

async fn next(rx: &mut Receiver<NodeEvent>, what: &str, f: impl Fn(&NodeEvent) -> bool) -> NodeEvent {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let e = rx.recv().await.expect("event stream open");
            if f(&e) {
                return e;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

async fn prompt(rx: &mut Receiver<NodeEvent>) -> PairPrompt {
    match next(rx, "pair prompt", |e| matches!(e, NodeEvent::PairPrompt(_))).await {
        NodeEvent::PairPrompt(p) => p,
        _ => unreachable!(),
    }
}

async fn online(rx: &mut Receiver<NodeEvent>, id: &str) {
    next(rx, "device online", |e| matches!(e, NodeEvent::DeviceOnline { id: x, .. } if x == id)).await;
}

async fn pair(a: &Node, b: &Node) {
    let mut ea = a.subscribe();
    let mut eb = b.subscribe();
    let pair_id = a.pair(&addr(b)).await.unwrap();
    let pa = prompt(&mut ea).await;
    let pb = prompt(&mut eb).await;
    assert_eq!(pa.pair_id, pair_id);
    assert!(!pa.incoming && pb.incoming);
    assert_eq!(pa.code, pb.code, "both screens show the same code");
    assert_eq!(pa.code.len(), 7);
    assert_eq!(pa.device.id, b.id());
    assert_eq!(pb.device.id, a.id());

    // The responder answers first here; the other order is covered by `decline`.
    b.pair_decision(pb.pair_id, true).unwrap();
    a.pair_decision(pa.pair_id, true).unwrap();
    for rx in [&mut ea, &mut eb] {
        let e = next(rx, "pair finished", |e| matches!(e, NodeEvent::PairFinished { .. })).await;
        assert!(matches!(e, NodeEvent::PairFinished { ok: true, .. }), "{e:?}");
    }
    online(&mut ea, &b.id()).await;
    online(&mut eb, &a.id()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pair_connect_rename_unpair() {
    let a = node("A").await;
    let b = node("B").await;
    pair(&a, &b).await;

    let seen = a.devices();
    assert!(seen.iter().any(|d| d.info.id == b.id() && d.paired && d.online));
    eventually("B sees A online", || b.is_online(&a.id())).await;
    assert_eq!(a.status().online, 1);

    // A new name reaches the other side over the session.
    a.rename("Desk").unwrap();
    eventually("rename reaches B", || b.devices().iter().any(|d| d.info.name == "Desk")).await;

    let mut eb = b.subscribe();
    a.unpair(&b.id()).await.unwrap();
    next(&mut eb, "unpaired", |e| matches!(e, NodeEvent::Unpaired { id, .. } if id == &a.id())).await;
    assert!(a.devices().iter().all(|d| !d.paired));
    assert!(b.devices().iter().all(|d| !d.paired));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decline_stops_pairing() {
    let a = node("A").await;
    let b = node("B").await;
    let mut ea = a.subscribe();
    let mut eb = b.subscribe();
    a.pair(&addr(&b)).await.unwrap();
    let pa = prompt(&mut ea).await;
    let pb = prompt(&mut eb).await;

    // A says yes, then B says no: both end, nobody is paired.
    a.pair_decision(pa.pair_id, true).unwrap();
    b.pair_decision(pb.pair_id, false).unwrap();
    for rx in [&mut ea, &mut eb] {
        let e = next(rx, "pair finished", |e| matches!(e, NodeEvent::PairFinished { .. })).await;
        assert!(matches!(e, NodeEvent::PairFinished { ok: false, .. }), "{e:?}");
    }
    assert!(a.devices().iter().all(|d| !d.paired));
    assert!(b.devices().iter().all(|d| !d.paired));
    assert!(a.pending_pairs().is_empty() && b.pending_pairs().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnects_after_restart() {
    let a = node("A").await;
    let b_dir = temp_dir("B");
    let b = start("B", b_dir.clone()).await;
    pair(&a, &b).await;
    let b_id = b.id();

    let mut ea = a.subscribe();
    b.shutdown().await;
    drop(b);
    next(&mut ea, "offline", |e| matches!(e, NodeEvent::DeviceOffline { id, .. } if id == &b_id)).await;

    // Same data folder → same identity and paired list; it dials A's last address.
    let b2 = start("B", b_dir).await;
    assert_eq!(b2.id(), b_id);
    online(&mut ea, &b_id).await;
    // A marks B online on accept; B2 does so a moment later, once A's hello arrives.
    eventually("B2 sees A online", || b2.is_online(&a.id())).await;
}

/// Records what would be written to the system clipboard.
#[derive(Default)]
struct FakeClipboard(std::sync::Mutex<Vec<String>>);

impl ic_clipboard::ClipboardBackend for FakeClipboard {
    fn set_text(&self, text: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().push(text.to_string());
        Ok(())
    }
}

impl FakeClipboard {
    fn writes(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clipboard_latest_text_only() {
    use std::sync::Arc;
    let a = node("A").await;
    let b = node("B").await;
    let c = node("C").await;
    pair(&a, &b).await;
    pair(&a, &c).await;
    eventually("B and C see A", || b.is_online(&a.id()) && c.is_online(&a.id())).await;
    let (ca, cb, cc) = (
        Arc::new(FakeClipboard::default()),
        Arc::new(FakeClipboard::default()),
        Arc::new(FakeClipboard::default()),
    );
    a.set_clipboard_backend(ca.clone());
    b.set_clipboard_backend(cb.clone());
    c.set_clipboard_backend(cc.clone());

    let mut eb = b.subscribe();
    a.local_clipboard_changed("hello from A".into()).await;
    next(&mut eb, "clip received", |e| matches!(e, NodeEvent::ClipReceived { chars: 12, .. })).await;
    eventually("C got it too", || cc.writes() == ["hello from A"]).await;
    assert_eq!(cb.writes(), ["hello from A"]);

    // B's OS reports the change B just made: that must not bounce back to A.
    b.local_clipboard_changed("hello from A".into()).await;
    // A copy on B reaches A (B and C aren't paired with each other).
    b.local_clipboard_changed("reply from B".into()).await;
    eventually("A got B's copy", || ca.writes() == ["reply from B"]).await;

    // Switch clipboard off for C on A: A stops sending to C.
    let mut perms = a.permissions(&c.id()).unwrap();
    perms.clipboard = false;
    a.set_permissions(&c.id(), perms).unwrap();
    a.local_clipboard_changed("only for B".into()).await;
    eventually("B got the new text", || cb.writes().len() == 2).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(cc.writes(), ["hello from A"], "C no longer receives");
}

async fn finished(rx: &mut Receiver<NodeEvent>, id: u64) -> (bool, String, Option<String>) {
    let e = next(
        rx,
        "transfer finished",
        |e| matches!(e, NodeEvent::TransferFinished { transfer_id, .. } if *transfer_id == id),
    )
    .await;
    match e {
        NodeEvent::TransferFinished { ok, message, saved_to, .. } => (ok, message, saved_to),
        _ => unreachable!(),
    }
}

fn fixture(root: &std::path::Path) -> (PathBuf, PathBuf) {
    let folder = root.join("Trip");
    std::fs::create_dir_all(folder.join("day1")).unwrap();
    std::fs::write(folder.join("notes.txt"), b"see you there").unwrap();
    std::fs::write(folder.join("day1").join("empty.txt"), b"").unwrap();
    let big = root.join("big.bin");
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(31) % 251) as u8).collect();
    std::fs::write(&big, data).unwrap();
    (folder, big)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_arrive_intact() {
    let a = node("A").await;
    let b = node("B").await;
    pair(&a, &b).await;
    eventually("B sees A", || b.is_online(&a.id())).await;
    let src = temp_dir("src");
    let (folder, big) = fixture(&src);

    let mut ea = a.subscribe();
    let mut eb = b.subscribe();
    let id = a.send_files(&b.id(), vec![folder, big.clone()]).await.unwrap();
    let (ok, msg, _) = finished(&mut ea, id).await;
    assert!(ok, "{msg}");
    let (ok, msg, saved) = finished(&mut eb, id).await;
    assert!(ok, "{msg}");
    let dl = b.downloads_dir();
    assert_eq!(saved.as_deref(), Some(dl.display().to_string().as_str()));
    assert_eq!(std::fs::read(dl.join("Trip").join("notes.txt")).unwrap(), b"see you there");
    assert!(std::fs::read(dl.join("Trip").join("day1").join("empty.txt")).unwrap().is_empty());
    assert_eq!(std::fs::read(dl.join("big.bin")).unwrap(), std::fs::read(&big).unwrap());

    // Same name again: kept side by side, nothing overwritten, no leftovers.
    let id = a.send_files(&b.id(), vec![big]).await.unwrap();
    let (ok, msg, saved) = finished(&mut eb, id).await;
    assert!(ok, "{msg}");
    assert!(saved.unwrap().ends_with("big (1).bin"));
    let parts = std::fs::read_dir(&dl)
        .unwrap()
        .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".part"));
    assert_eq!(parts.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_respect_permission() {
    let a = node("A").await;
    let b = node("B").await;
    pair(&a, &b).await;
    eventually("B sees A", || b.is_online(&a.id())).await;
    let src = temp_dir("src");
    let (_, big) = fixture(&src);
    let mut ea = a.subscribe();
    let mut eb = b.subscribe();

    // "Ask": B is asked and says no.
    let mut perms = b.permissions(&a.id()).unwrap();
    perms.files = ic_proto::Access::Ask;
    b.set_permissions(&a.id(), perms.clone()).unwrap();
    let id = a.send_files(&b.id(), vec![big.clone()]).await.unwrap();
    let offer = match next(&mut eb, "file offer", |e| matches!(e, NodeEvent::FileOffer(_))).await {
        NodeEvent::FileOffer(f) => f,
        _ => unreachable!(),
    };
    assert_eq!((offer.transfer_id, offer.file_count, offer.total_bytes), (id, 1, 3_000_000));
    assert_eq!(b.pending_file_offers().len(), 1);
    b.file_decision(id, false).unwrap();
    let (ok, msg, _) = finished(&mut ea, id).await;
    assert!(!ok && msg.contains("declined"), "{msg}");

    // "Off": refused without asking.
    perms.files = ic_proto::Access::Off;
    b.set_permissions(&a.id(), perms).unwrap();
    let id = a.send_files(&b.id(), vec![big]).await.unwrap();
    let (ok, msg, _) = finished(&mut ea, id).await;
    assert!(!ok && msg.contains("turned off"), "{msg}");
    assert!(!b.downloads_dir().join("big.bin").exists());
}

async fn eventually(what: &str, cond: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !cond() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for: {what}"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stranger_is_refused() {
    let a = node("A").await;
    let stranger = Identity::load_or_create(&temp_dir("S"), &PlainKeys).unwrap();
    let ep = quinn::Endpoint::client(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
    let cfg = ic_net::quic::client_config(&stranger.cert_der, &stranger.key_pkcs8, None, ALPN_MAIN).unwrap();
    let a_addr: SocketAddr = addr(&a).parse().unwrap();
    // TLS itself succeeds (any client cert passes the TLS layer)…
    let conn = ep.connect_with(cfg, a_addr, TLS_SERVER_NAME).unwrap().await.unwrap();
    // …but the node refuses to talk to an unpaired device.
    let talk = async {
        let (mut send, mut recv) = conn.open_bi().await?;
        let me = DeviceInfo {
            id: stranger.id.clone(),
            name: "Mallory".into(),
            platform: Platform::Other,
            app_version: "0".into(),
        };
        write_frame(&mut send, &Msg::Hello(Hello::new(me))).await?;
        read_frame::<_, Msg>(&mut recv).await
    };
    assert!(tokio::time::timeout(Duration::from_secs(10), talk).await.unwrap().is_err());
    match conn.closed().await {
        quinn::ConnectionError::ApplicationClosed(c) => assert_eq!(c.error_code, quinn::VarInt::from_u32(1)),
        other => panic!("unexpected close: {other:?}"),
    }
    assert!(a.devices().is_empty());
}
