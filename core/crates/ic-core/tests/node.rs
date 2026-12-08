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
    let config = Config { name: name.into(), port: 0, beacon_port: 0, discovery: false };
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
