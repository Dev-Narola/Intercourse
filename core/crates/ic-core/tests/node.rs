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
        sound_follow: true,
        layout: Vec::new(),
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

/// What the phone does: files shared from other apps arrive as open
/// descriptors whose paths can't be opened again. They're read from the
/// open handle and sent under their own names.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_files_are_read_from_their_handle() {
    let a = node("A").await;
    let b = node("B").await;
    pair(&a, &b).await;
    eventually("B sees A", || b.is_online(&a.id())).await;
    let src = temp_dir("src");
    let (_, big) = fixture(&src);
    let want = std::fs::read(&big).unwrap();
    let file = std::fs::File::open(&big).unwrap();
    std::fs::rename(&big, src.join("moved.bin")).unwrap(); // the old path is gone

    let mut ea = a.subscribe();
    let mut eb = b.subscribe();
    let id = a.send_open_files(&b.id(), vec![(file, "IMG_0042.jpg".into())]).await.unwrap();
    let (ok, msg, _) = finished(&mut ea, id).await;
    assert!(ok, "{msg}");
    let (ok, msg, _) = finished(&mut eb, id).await;
    assert!(ok, "{msg}");
    assert_eq!(std::fs::read(b.downloads_dir().join("IMG_0042.jpg")).unwrap(), want);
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

/// A pretend sound card: capturing yields a steady signal, the speaker records
/// what it is given.
struct FakeAudio {
    capture: bool,
    heard: std::sync::Arc<std::sync::Mutex<Vec<i16>>>,
    muted: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

struct StopOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl FakeAudio {
    fn new(capture: bool) -> Self {
        Self { capture, heard: Default::default(), muted: Default::default() }
    }

    /// Calls `f` every 10 ms on a thread until the handle is dropped.
    fn every_10ms(mut f: impl FnMut() + Send + 'static) -> ic_core::audio::AudioHandle {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let s = stop.clone();
        std::thread::spawn(move || {
            while !s.load(std::sync::atomic::Ordering::Relaxed) {
                f();
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        ic_core::audio::AudioHandle::new(StopOnDrop(stop))
    }
}

impl ic_core::audio::AudioBackend for FakeAudio {
    fn can_capture(&self) -> bool {
        self.capture
    }

    fn capture_playback(
        &self,
        mut on_pcm: ic_core::audio::PcmSink,
    ) -> anyhow::Result<ic_core::audio::AudioHandle> {
        let fmt = ic_proto::AudioFormat { rate: 48_000, channels: 2 };
        let chunk = vec![1000i16; 480 * 2];
        Ok(Self::every_10ms(move || on_pcm(&chunk, fmt)))
    }

    fn open_output(
        &self,
        mut fill: ic_core::audio::PcmSource,
    ) -> anyhow::Result<ic_core::audio::AudioHandle> {
        // A different rate than the sender's, so resampling is exercised too.
        let fmt = ic_proto::AudioFormat { rate: 44_100, channels: 2 };
        let heard = self.heard.clone();
        Ok(Self::every_10ms(move || {
            let mut buf = vec![0i16; 441 * 2];
            fill(&mut buf, fmt);
            heard.lock().unwrap().extend(buf);
        }))
    }

    fn mute_local(&self, muted: bool) {
        self.muted.store(muted, std::sync::atomic::Ordering::Relaxed);
    }

    fn capture_mic(
        &self,
        mut on_pcm: ic_core::audio::PcmSink,
    ) -> anyhow::Result<ic_core::audio::AudioHandle> {
        let fmt = ic_proto::AudioFormat { rate: 48_000, channels: 1 };
        let chunk = vec![700i16; 480];
        Ok(Self::every_10ms(move || on_pcm(&chunk, fmt)))
    }
}

async fn camera_feed(w: &mut ic_core::video::VideoWatch) -> ic_proto::ipc::CameraFeed {
    tokio::time::timeout(Duration::from_secs(10), w.feed.recv())
        .await
        .expect("a camera feed item in time")
        .expect("camera feed open")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phone_camera_and_mic_reach_the_pc() {
    use ic_proto::ipc::CameraFeed;
    use ic_proto::{Access, CameraOpts, Facing};
    use std::sync::Arc;

    let pc = node("PC").await;
    let phone = node("Phone").await;
    pair(&pc, &phone).await;
    let pc_audio = Arc::new(FakeAudio::new(true));
    pc.set_audio_backend(pc_audio.clone());
    phone.set_audio_backend(Arc::new(FakeAudio::new(false)));

    // No camera to share (not a phone app): refused with a reason.
    let mut w = pc.watch_camera(&phone.id(), CameraOpts::default()).await.unwrap();
    assert_eq!(camera_feed(&mut w).await, CameraFeed::Waiting);
    match camera_feed(&mut w).await {
        CameraFeed::Stopped { message } => assert!(message.contains("no camera"), "{message}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    pc.unwatch_camera(&w.device, w.viewer).await;

    // The phone app has a camera. Permission is "Ask" by default.
    phone.set_camera_source(true);
    let mut ev = phone.subscribe();
    let mut pc_ev = pc.subscribe();
    let opts = CameraOpts { facing: Facing::Front, height: 480, fps: 30, mic: true };
    let mut w = pc.watch_camera(&phone.id(), opts).await.unwrap();
    let e = next(&mut ev, "camera wanted", |e| matches!(e, NodeEvent::CameraWanted { .. })).await;
    assert_eq!(
        e,
        NodeEvent::CameraWanted { device: pc.id(), name: "PC".into(), opts: Some(opts), ask: true }
    );

    // The user allowed it; the app started the camera and its encoder.
    phone.camera_started(&pc.id(), 640, 480, true).await.unwrap();
    let frames = {
        let phone = phone.clone();
        tokio::spawn(async move {
            for i in 0..90u64 {
                let key = i % 30 == 0;
                let data = [0, 0, 0, 1, if key { 0x65 } else { 0x41 }, i as u8];
                phone.video_frame(&data, i * 33_333, key, 90);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
    };
    assert_eq!(camera_feed(&mut w).await, CameraFeed::Waiting);
    assert_eq!(camera_feed(&mut w).await, CameraFeed::Started { width: 640, height: 480 });
    let mut got = Vec::new();
    while got.len() < 20 {
        match camera_feed(&mut w).await {
            CameraFeed::Frame { pts_us, key, rotation, data } => {
                assert_eq!(rotation, 90, "the phone's orientation reaches the viewer");
                got.push((pts_us, key, data))
            }
            other => panic!("expected frames, got {other:?}"),
        }
    }
    assert!(got[0].1, "the viewer starts at a keyframe");
    assert!(got.windows(2).all(|p| p[0].0 < p[1].0), "frames arrive in order");
    assert_eq!(got[0].2[..4], [0, 0, 0, 1]);
    next(&mut pc_ev, "camera live", |e| matches!(e, NodeEvent::Camera { live: true, sending: false, .. }))
        .await;

    // The phone's mic plays on the PC.
    let heard_mic = || pc_audio.heard.lock().unwrap().iter().filter(|&&s| s == 700).count() > 4410;
    eventually("the PC hears the phone's mic", heard_mic).await;

    // Switching cameras from the PC: no new question for the user.
    pc.set_camera_opts(&phone.id(), CameraOpts { facing: Facing::Back, ..opts }).await.unwrap();
    let e =
        next(&mut ev, "new options", |e| matches!(e, NodeEvent::CameraWanted { opts: Some(_), .. })).await;
    assert!(
        matches!(e, NodeEvent::CameraWanted { opts: Some(o), ask: false, .. } if o.facing == Facing::Back)
    );

    // Closing the viewer stops the camera on the phone.
    frames.await.unwrap();
    pc.unwatch_camera(&w.device, w.viewer).await;
    next(&mut ev, "stop the camera", |e| matches!(e, NodeEvent::CameraWanted { opts: None, .. })).await;
    phone.camera_stopped(&pc.id(), None).await;
    assert!(!phone.video_frame(&[0, 0, 0, 1, 0x65], 0, true, 0), "nothing is sent any more");

    // The user said no on the phone: the viewer is told why.
    let mut w = pc.watch_camera(&phone.id(), opts).await.unwrap();
    assert_eq!(camera_feed(&mut w).await, CameraFeed::Waiting);
    next(&mut ev, "asked again", |e| matches!(e, NodeEvent::CameraWanted { opts: Some(_), .. })).await;
    phone.camera_stopped(&pc.id(), Some("Declined on Phone.".into())).await;
    match camera_feed(&mut w).await {
        CameraFeed::Stopped { message } => assert_eq!(message, "Declined on Phone."),
        other => panic!("expected a refusal, got {other:?}"),
    }
    pc.unwatch_camera(&w.device, w.viewer).await;

    // Camera turned off for the PC: refused.
    let mut perms = phone.permissions(&pc.id()).unwrap();
    perms.camera = Access::Off;
    phone.set_permissions(&pc.id(), perms).unwrap();
    let mut w = pc.watch_camera(&phone.id(), opts).await.unwrap();
    assert_eq!(camera_feed(&mut w).await, CameraFeed::Waiting);
    match camera_feed(&mut w).await {
        CameraFeed::Stopped { message } => assert!(message.contains("doesn't let"), "{message}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn screens_are_shared_after_asking_and_stop_on_request() {
    use ic_proto::ipc::CameraFeed;
    use ic_proto::{Access, CameraOpts, ScreenOpts};

    let desk = node("Desk").await;
    let laptop = node("Laptop").await;
    pair(&desk, &laptop).await;

    // Nothing can share the laptop's screen yet (no sharer running there).
    let mut w = desk.watch_screen(&laptop.id(), ScreenOpts::default()).await.unwrap();
    assert_eq!(camera_feed(&mut w).await, CameraFeed::Waiting);
    match camera_feed(&mut w).await {
        CameraFeed::Stopped { message } => assert_eq!(message, "Laptop can't share its screen."),
        other => panic!("expected a refusal, got {other:?}"),
    }
    desk.unwatch_video(&w.device, w.kind, w.viewer).await;

    // The sharer runs. Permission is "Ask" by default.
    laptop.set_screen_source(true);
    laptop.set_camera_source(true);
    let mut ev = laptop.subscribe();
    let mut desk_ev = desk.subscribe();
    let opts = ScreenOpts { monitor: 2, max_height: 720, fps: 15 };
    let mut w = desk.watch_screen(&laptop.id(), opts).await.unwrap();
    assert_eq!(camera_feed(&mut w).await, CameraFeed::Waiting);
    let e = next(&mut ev, "screen wanted", |e| matches!(e, NodeEvent::ScreenWanted { .. })).await;
    assert_eq!(
        e,
        NodeEvent::ScreenWanted { device: desk.id(), name: "Desk".into(), opts: Some(opts), ask: true }
    );

    // Allowed: frames flow. The camera runs at the same time without mixing in.
    laptop.screen_started(&desk.id(), 1280, 720).await.unwrap();
    assert_eq!(laptop.screen_shared_with(), Some(desk.id()));
    let mut cam =
        desk.watch_camera(&laptop.id(), CameraOpts { mic: false, ..Default::default() }).await.unwrap();
    next(&mut ev, "camera wanted", |e| matches!(e, NodeEvent::CameraWanted { opts: Some(_), .. })).await;
    laptop.camera_started(&desk.id(), 640, 480, false).await.unwrap();
    let frames = {
        let laptop = laptop.clone();
        tokio::spawn(async move {
            for i in 0..40u64 {
                let key = i % 10 == 0;
                let nal = if key { 0x65 } else { 0x41 };
                let _ = laptop.screen_frame(&[0, 0, 0, 1, nal, 0x5c], i * 66_666, key);
                laptop.video_frame(&[0, 0, 0, 1, nal, 0xca], i * 33_333, key, 0);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
    };
    assert_eq!(camera_feed(&mut w).await, CameraFeed::Started { width: 1280, height: 720 });
    for _ in 0..5 {
        match camera_feed(&mut w).await {
            CameraFeed::Frame { data, .. } => assert_eq!(data[5], 0x5c, "screen frames only"),
            other => panic!("expected screen frames, got {other:?}"),
        }
    }
    let mut saw_camera = false;
    while !saw_camera {
        match camera_feed(&mut cam).await {
            CameraFeed::Frame { data, .. } => {
                assert_eq!(data[5], 0xca, "camera frames only");
                saw_camera = true;
            }
            CameraFeed::Waiting | CameraFeed::Started { .. } => {}
            other => panic!("expected camera frames, got {other:?}"),
        }
    }
    next(&mut desk_ev, "screen live", |e| matches!(e, NodeEvent::Screen { live: true, sending: false, .. }))
        .await;
    frames.await.unwrap();
    desk.unwatch_camera(&cam.device, cam.viewer).await;

    // Another monitor: no new question.
    let opts1 = ScreenOpts { monitor: 1, ..opts };
    desk.set_video_want(&laptop.id(), ic_core::video::VideoWant::Screen(opts1)).await.unwrap();
    let e =
        next(&mut ev, "new monitor", |e| matches!(e, NodeEvent::ScreenWanted { opts: Some(_), .. })).await;
    assert_eq!(
        e,
        NodeEvent::ScreenWanted { device: desk.id(), name: "Desk".into(), opts: Some(opts1), ask: false }
    );

    // Stop pressed on the laptop: the viewer is told, the sharer stops.
    laptop.screen_stopped(&desk.id(), Some("Laptop stopped sharing.".into())).await;
    loop {
        // Frames still queued for the viewer come first.
        match camera_feed(&mut w).await {
            CameraFeed::Frame { .. } => continue,
            CameraFeed::Stopped { message } => break assert_eq!(message, "Laptop stopped sharing."),
            other => panic!("expected the stop, got {other:?}"),
        }
    }
    assert!(laptop.screen_frame(&[0, 0, 0, 1, 0x65], 0, true).is_err(), "the sharer learns it ended");
    assert_eq!(laptop.screen_shared_with(), None);
    desk.unwatch_video(&w.device, w.kind, w.viewer).await;

    // Screen sharing turned off for the desk: refused.
    let mut perms = laptop.permissions(&desk.id()).unwrap();
    perms.screen = Access::Off;
    laptop.set_permissions(&desk.id(), perms).unwrap();
    let mut w = desk.watch_screen(&laptop.id(), opts).await.unwrap();
    assert_eq!(camera_feed(&mut w).await, CameraFeed::Waiting);
    match camera_feed(&mut w).await {
        CameraFeed::Stopped { message } => assert!(message.contains("see its screen"), "{message}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sound_goes_where_asked_and_follows_earbuds() {
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    let pc = node("PC").await;
    let phone = node("Phone").await;
    pair(&pc, &phone).await;
    let pc_audio = Arc::new(FakeAudio::new(true));
    let phone_audio = Arc::new(FakeAudio::new(false));
    pc.set_audio_backend(pc_audio.clone());
    phone.set_audio_backend(phone_audio.clone());
    let heard_signal = || phone_audio.heard.lock().unwrap().iter().filter(|&&s| s == 1000).count() > 4410;

    // Chosen by the user.
    pc.set_sound_route(Some(&phone.id())).await.unwrap();
    assert_eq!(pc.sound_info().sending_to, Some(phone.id()));
    assert!(pc_audio.muted.load(Ordering::Relaxed), "the PC's speakers are muted meanwhile");
    eventually("the phone plays the PC's sound", heard_signal).await;
    assert_eq!(phone.sound_info().playing_from, vec![pc.id()]);
    pc.set_sound_route(None).await.unwrap();
    assert!(!pc_audio.muted.load(Ordering::Relaxed));
    eventually("the phone stops", || phone.sound_info().playing_from.is_empty()).await;

    // Follows the earbuds.
    let earbuds = |on| ic_proto::DeviceState { headphones: on, screen_on: true, ..Default::default() };
    phone.set_local_state(earbuds(true));
    eventually("sound follows the earbuds", || pc.sound_info().sending_to == Some(phone.id())).await;
    phone.set_local_state(earbuds(false));
    eventually("and comes back", || pc.sound_info().sending_to.is_none()).await;

    // Asked for by the phone.
    phone.want_sound(&pc.id(), true).await.unwrap();
    eventually("the phone asked for it", || pc.sound_info().sending_to == Some(phone.id())).await;
    phone.want_sound(&pc.id(), false).await.unwrap();
    eventually("and stopped it", || pc.sound_info().sending_to.is_none()).await;

    // Turned off for the phone: refused.
    let mut perms = pc.permissions(&phone.id()).unwrap();
    perms.sound = false;
    pc.set_permissions(&phone.id(), perms).unwrap();
    let err = pc.set_sound_route(Some(&phone.id())).await.unwrap_err();
    assert!(err.to_string().contains("turned off"), "{err}");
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

/// One `set_captured` call: captured, and where the cursor was put back.
type CaptureCall = (bool, Option<(i32, i32)>);

/// A PC's low-level hooks, pretend: remembers what the node asked of it.
#[derive(Default)]
struct FakeCapture {
    calls: std::sync::Mutex<Vec<CaptureCall>>,
    keys_away: std::sync::Mutex<Vec<bool>>,
}

impl ic_core::input::InputCapture for FakeCapture {
    fn set_captured(&self, captured: bool, at: Option<(i32, i32)>) {
        self.calls.lock().unwrap().push((captured, at));
    }
    fn screen(&self) -> (i32, i32, u32, u32) {
        (0, 0, 1920, 1080)
    }
    fn set_keys_away(&self, away: bool) {
        self.keys_away.lock().unwrap().push(away);
    }
}

/// A controlled device, pretend: remembers the input it got.
#[derive(Default)]
struct FakeInjector {
    got: std::sync::Mutex<Vec<ic_proto::InputEvent>>,
    not_ready: std::sync::Mutex<Option<String>>,
    /// A game holds the pointer.
    held: std::sync::atomic::AtomicBool,
    cursor: std::sync::Mutex<(u32, u32)>,
}

impl ic_core::input::InputInjector for FakeInjector {
    fn ready(&self) -> anyhow::Result<()> {
        match self.not_ready.lock().unwrap().clone() {
            Some(why) => anyhow::bail!(why),
            None => Ok(()),
        }
    }
    fn inject(&self, ev: &ic_proto::InputEvent) {
        self.got.lock().unwrap().push(ev.clone());
    }
    fn pointer_held(&self) -> bool {
        self.held.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn cursor_at(&self) -> Option<(u32, u32)> {
        Some(*self.cursor.lock().unwrap())
    }
}

impl FakeInjector {
    fn last(&self) -> Option<ic_proto::InputEvent> {
        self.got.lock().unwrap().last().cloned()
    }
    fn has(&self, ev: &ic_proto::InputEvent) -> bool {
        self.got.lock().unwrap().contains(ev)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_mouse_and_keyboard_for_a_row_of_devices() {
    use ic_core::input::{Hotkey, LocalInput};
    use ic_proto::{DeviceState, InputEvent, MouseButton, ScreenInfo};
    use std::sync::Arc;

    let pc = node("PC").await;
    let laptop = node("Laptop").await;
    let phone = node("Phone").await;
    pair(&pc, &laptop).await;
    pair(&pc, &phone).await;
    let capture = Arc::new(FakeCapture::default());
    pc.set_input_capture(capture.clone());
    pc.set_local_screen(ScreenInfo { width: 1920, height: 1080, scale_pct: 100 });
    let on_laptop = Arc::new(FakeInjector::default());
    laptop.set_input_injector(on_laptop.clone());
    laptop.set_local_screen(ScreenInfo { width: 1280, height: 800, scale_pct: 100 });
    let on_phone = Arc::new(FakeInjector::default());
    *on_phone.not_ready.lock().unwrap() = Some("Turn on Intercourse in Accessibility first.".into());
    phone.set_input_injector(on_phone.clone());
    phone.set_local_screen(ScreenInfo { width: 1080, height: 2400, scale_pct: 200 });
    let awake = DeviceState { screen_on: true, ..Default::default() };
    phone.set_local_state(awake.clone());

    // Nothing next to the PC yet: the edge is just an edge.
    pc.local_input(LocalInput::Edge { right: true, frac: 500 });
    assert_eq!(pc.control_info().controlling, None);

    // Laptop, then the phone, to the right of the PC.
    pc.set_layout(&["PC".into(), "Laptop".into(), phone.id()]).unwrap();
    assert_eq!(pc.control_info().row, vec![pc.id(), laptop.id(), phone.id()]);
    let mut ev = pc.subscribe();
    eventually("the mouse goes to the laptop", || {
        pc.local_input(LocalInput::Edge { right: true, frac: 500 });
        pc.control_info().controlling == Some(laptop.id())
    })
    .await;
    assert_eq!(capture.calls.lock().unwrap().last(), Some(&(true, None)), "the PC's mouse is taken");
    eventually("it arrives at the laptop's left edge", || on_laptop.has(&InputEvent::Enter { x: 0, y: 399 }))
        .await;
    eventually("the laptop knows", || laptop.control_info().controlled_by == Some(pc.id())).await;

    // Moves, clicks and keys.
    pc.local_input(LocalInput::Move { dx: 100, dy: 10 });
    eventually("it moves", || on_laptop.last() == Some(InputEvent::Move { x: 100, y: 409 })).await;
    pc.local_input(LocalInput::Button { button: MouseButton::Left, down: true });
    pc.local_input(LocalInput::Button { button: MouseButton::Left, down: false });
    pc.local_input(LocalInput::Wheel { dx: 0, dy: -120 });
    pc.local_input(LocalInput::Key { key: 0x04, down: true, text: Some("a".into()) });
    let key = InputEvent::Key { key: 0x04, down: true, text: Some("a".into()) };
    eventually("the key arrives", || on_laptop.has(&key)).await;
    {
        let got = on_laptop.got.lock().unwrap();
        let i = got
            .iter()
            .position(|e| *e == InputEvent::Button { button: MouseButton::Left, down: true })
            .unwrap();
        assert_eq!(got[i + 1], InputEvent::Button { button: MouseButton::Left, down: false }, "in order");
        assert_eq!(got[i + 2], InputEvent::Wheel { dx: 0, dy: -120 });
    }

    // On past the laptop's right edge: the phone isn't set up, so the mouse comes home.
    pc.local_input(LocalInput::Move { dx: 5000, dy: 0 });
    next(
        &mut ev,
        "a notice",
        |e| matches!(e, NodeEvent::ControlNotice { message, .. } if message.contains("Accessibility")),
    )
    .await;
    eventually("home", || pc.control_info().controlling.is_none()).await;
    assert_eq!(capture.calls.lock().unwrap().last(), Some(&(false, Some((960, 540)))), "back in the middle");
    eventually("the laptop lets go", || on_laptop.last() == Some(InputEvent::Leave)).await;

    // Set up, but locked: the cursor stays on the laptop, at its edge.
    *on_phone.not_ready.lock().unwrap() = None;
    phone.set_local_state(DeviceState { locked: true, ..awake.clone() });
    eventually("the PC knows the phone is locked", || {
        pc.devices().iter().any(|d| d.info.id == phone.id() && d.state.as_ref().is_some_and(|s| s.locked))
    })
    .await;
    pc.local_input(LocalInput::Edge { right: true, frac: 0 });
    pc.local_input(LocalInput::Move { dx: 5000, dy: 0 });
    next(
        &mut ev,
        "unlock first",
        |e| matches!(e, NodeEvent::ControlNotice { message, .. } if message.starts_with("Unlock Phone first.")),
    )
    .await;
    assert_eq!(pc.control_info().controlling, Some(laptop.id()));

    // Unlocked: on to the phone, at its left edge, top (moves are scaled to its pixels).
    phone.set_local_state(awake.clone());
    eventually("the mouse goes to the phone", || {
        pc.local_input(LocalInput::Move { dx: 50, dy: 0 });
        pc.control_info().controlling == Some(phone.id())
    })
    .await;
    eventually("it arrives on the phone", || on_phone.has(&InputEvent::Enter { x: 0, y: 0 })).await;
    pc.local_input(LocalInput::Move { dx: 10, dy: 10 });
    eventually("twice as far on the phone", || on_phone.last() == Some(InputEvent::Move { x: 20, y: 20 }))
        .await;

    // Back left: the laptop again, at its right edge.
    pc.local_input(LocalInput::Move { dx: -100, dy: 0 });
    eventually("back on the laptop", || pc.control_info().controlling == Some(laptop.id())).await;
    eventually("at its right edge", || {
        on_laptop.got.lock().unwrap().iter().any(|e| matches!(e, InputEvent::Enter { x: 1279, .. }))
    })
    .await;
    eventually("the phone lets go", || on_phone.last() == Some(InputEvent::Leave)).await;

    // Further left: home, at the PC's right edge.
    pc.local_input(LocalInput::Move { dx: -5000, dy: 0 });
    eventually("home", || pc.control_info().controlling.is_none()).await;
    let (captured, at) = *capture.calls.lock().unwrap().last().unwrap();
    assert!(!captured && at.is_some_and(|(x, _)| x == 1918), "{at:?}");

    // Hotkeys: straight to the laptop's middle, and home.
    pc.local_input(LocalInput::Hotkey(Hotkey::Right));
    eventually("hotkey right", || on_laptop.has(&InputEvent::Enter { x: 640, y: 400 })).await;
    pc.local_input(LocalInput::Hotkey(Hotkey::Home));
    eventually("hotkey home", || pc.control_info().controlling.is_none()).await;

    // The laptop doesn't let the PC control it.
    let mut perms = laptop.permissions(&pc.id()).unwrap();
    perms.control = false;
    laptop.set_permissions(&pc.id(), perms).unwrap();
    pc.local_input(LocalInput::Edge { right: true, frac: 500 });
    next(
        &mut ev,
        "refused",
        |e| matches!(e, NodeEvent::ControlNotice { message, .. } if message.contains("doesn't let")),
    )
    .await;
    eventually("home again", || pc.control_info().controlling.is_none()).await;
}

/// Two PCs, each with its own mouse and keyboard, each able to reach the
/// other. They must never send theirs to each other at the same time (each
/// would type on the other): the mouse in use wins.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_pcs_never_control_each_other_at_once() {
    use ic_core::input::LocalInput;
    use ic_proto::{InputEvent, ScreenInfo};
    use std::sync::Arc;

    let desk = node("Desk").await;
    let laptop = node("Laptop").await;
    pair(&desk, &laptop).await;
    let desk_hooks = Arc::new(FakeCapture::default());
    let laptop_hooks = Arc::new(FakeCapture::default());
    let on_desk = Arc::new(FakeInjector::default());
    let on_laptop = Arc::new(FakeInjector::default());
    desk.set_input_capture(desk_hooks.clone());
    desk.set_input_injector(on_desk.clone());
    laptop.set_input_capture(laptop_hooks.clone());
    laptop.set_input_injector(on_laptop.clone());
    desk.set_local_screen(ScreenInfo { width: 1920, height: 1080, scale_pct: 100 });
    laptop.set_local_screen(ScreenInfo { width: 1280, height: 800, scale_pct: 100 });
    // The laptop sits right of the desk, set up on both.
    desk.set_layout(&["Desk".into(), "Laptop".into()]).unwrap();
    laptop.set_layout(&["Desk".into(), "Laptop".into()]).unwrap();

    eventually("the desk's mouse goes to the laptop", || {
        desk.local_input(LocalInput::Edge { right: true, frac: 500 });
        desk.control_info().controlling == Some(laptop.id())
    })
    .await;
    eventually("the laptop knows", || laptop.control_info().controlled_by == Some(desk.id())).await;

    // The laptop's touchpad is used: the desk gets its mouse back, at the
    // edge facing the laptop, and the laptop is its own again.
    laptop.local_input(LocalInput::Active);
    eventually("the desk's mouse is home", || desk.control_info().controlling.is_none()).await;
    let (captured, at) = *desk_hooks.calls.lock().unwrap().last().unwrap();
    assert!(!captured && at == Some((1918, 539)), "{captured} {at:?}");
    eventually("the laptop is free", || laptop.control_info().controlled_by.is_none()).await;
    assert_eq!(on_laptop.last(), Some(InputEvent::Leave), "keys held for the desk are let go");

    // Now the touchpad pushes on to the desk: only the laptop controls.
    eventually("the laptop's mouse goes to the desk", || {
        laptop.local_input(LocalInput::Edge { right: false, frac: 500 });
        laptop.control_info().controlling == Some(desk.id())
    })
    .await;
    eventually("the desk knows", || desk.control_info().controlled_by == Some(laptop.id())).await;
    assert_eq!(desk.control_info().controlling, None);

    // The desk's own mouse is used: the laptop's goes home.
    desk.local_input(LocalInput::Active);
    eventually("the laptop's mouse is home", || laptop.control_info().controlling.is_none()).await;
    eventually("the desk is free", || desk.control_info().controlled_by.is_none()).await;

    // A laptop that doesn't say its own mouse moved (an older version), or
    // both pushing at once: the desk's mouse is on the laptop when the
    // laptop's comes over. The desk takes its own mouse back first.
    eventually("the desk's mouse goes to the laptop again", || {
        desk.local_input(LocalInput::Edge { right: true, frac: 500 });
        desk.control_info().controlling == Some(laptop.id())
    })
    .await;
    eventually("the laptop knows again", || laptop.control_info().controlled_by == Some(desk.id())).await;
    laptop.local_input(LocalInput::Edge { right: false, frac: 500 });
    eventually("only the laptop controls", || {
        let (d, l) = (desk.control_info(), laptop.control_info());
        d.controlling.is_none()
            && d.controlled_by == Some(laptop.id())
            && l.controlling == Some(desk.id())
            && l.controlled_by.is_none()
    })
    .await;
    assert_eq!(desk_hooks.calls.lock().unwrap().last(), Some(&(false, Some((960, 540)))), "not captured");
}

/// A PC's lock screen can be used over an Ethernet cable only: over Wi-Fi a
/// PC that locks sends the mouse back, and a locked one can't be entered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_locked_pc_needs_the_cable() {
    use ic_core::input::LocalInput;
    use ic_proto::{DeviceState, ScreenInfo};
    use std::sync::Arc;

    let desk = node("Desk").await;
    let laptop = node("Laptop").await;
    pair(&desk, &laptop).await;
    desk.set_input_capture(Arc::new(FakeCapture::default()));
    desk.set_local_screen(ScreenInfo { width: 1920, height: 1080, scale_pct: 100 });
    laptop.set_input_injector(Arc::new(FakeInjector::default()));
    laptop.set_local_screen(ScreenInfo { width: 1280, height: 800, scale_pct: 100 });
    desk.set_layout(&["Desk".into(), "Laptop".into()]).unwrap();
    let mut ev = desk.subscribe();
    eventually("the desk's mouse goes to the laptop", || {
        desk.local_input(LocalInput::Edge { right: true, frac: 500 });
        desk.control_info().controlling == Some(laptop.id())
    })
    .await;
    eventually("the laptop knows", || laptop.control_info().controlled_by == Some(desk.id())).await;

    // The laptop locks: over Wi-Fi, the mouse comes back.
    laptop.set_local_state(DeviceState { locked: true, ..Default::default() });
    eventually("home", || desk.control_info().controlling.is_none()).await;
    eventually("the laptop is free", || laptop.control_info().controlled_by.is_none()).await;
    eventually("the desk knows it's locked", || {
        desk.devices().iter().any(|d| d.info.id == laptop.id() && d.state.as_ref().is_some_and(|s| s.locked))
    })
    .await;

    // And it can't be entered while locked, saying the cable would do.
    desk.local_input(LocalInput::Edge { right: true, frac: 500 });
    next(&mut ev, "why", |e| {
        matches!(e, NodeEvent::ControlNotice { message, .. } if message.contains("over an Ethernet cable"))
    })
    .await;
    assert_eq!(desk.control_info().controlling, None);
}

/// A connection replaced by a new one (as when the devices move on to a
/// cable) hands over without the device going offline, and input carries on
/// over the new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_moves_without_dropping() {
    use ic_core::input::LocalInput;
    use ic_proto::{InputEvent, ScreenInfo};
    use std::sync::Arc;

    let a = node("A").await;
    let b = node("B").await;
    pair(&a, &b).await;
    // The device with the lower id moves connections.
    let (mover, other) = if a.id() < b.id() { (&a, &b) } else { (&b, &a) };
    let hooks = Arc::new(FakeCapture::default());
    let injector = Arc::new(FakeInjector::default());
    mover.set_input_capture(hooks.clone());
    mover.set_local_screen(ScreenInfo { width: 1920, height: 1080, scale_pct: 100 });
    other.set_input_injector(injector.clone());
    other.set_local_screen(ScreenInfo { width: 1280, height: 800, scale_pct: 100 });
    mover.set_layout(&[mover.id(), other.id()]).unwrap();

    let before = mover.connection_for_test(&other.id()).unwrap();
    let mut events = mover.subscribe();
    mover.reconnect_for_test(&other.id());
    eventually("a new connection", || mover.connection_for_test(&other.id()).is_some_and(|c| c != before))
        .await;
    eventually("the other side uses it too", || {
        other.connection_for_test(&mover.id()).is_some() && other.devices().iter().any(|d| d.online)
    })
    .await;
    // Past the old connection's linger: still online, never offline.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(mover.devices().iter().any(|d| d.info.id == other.id() && d.online));
    while let Ok(e) = events.try_recv() {
        assert!(!matches!(e, NodeEvent::DeviceOffline { .. }), "went offline: {e:?}");
    }
    // And the mouse goes over on the new connection.
    eventually("the mouse goes over", || {
        mover.local_input(LocalInput::Edge { right: true, frac: 500 });
        mover.control_info().controlling == Some(other.id())
    })
    .await;
    eventually("it arrives", || injector.has(&InputEvent::Enter { x: 0, y: 399 })).await;
    mover.local_input(LocalInput::Move { dx: 5, dy: 0 });
    eventually("moves arrive", || injector.has(&InputEvent::Move { x: 5, y: 399 })).await;
}

/// Keyboards follow the pointer: whichever PC it was last used on, every
/// PC's keyboard types there, while each mouse stays home.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keyboards_type_where_the_pointer_is() {
    use ic_core::input::LocalInput;
    use ic_proto::{InputEvent, ScreenInfo};
    use std::sync::Arc;

    let desk = node("Desk").await;
    let laptop = node("Laptop").await;
    pair(&desk, &laptop).await;
    let desk_hooks = Arc::new(FakeCapture::default());
    let laptop_hooks = Arc::new(FakeCapture::default());
    let on_desk = Arc::new(FakeInjector::default());
    let on_laptop = Arc::new(FakeInjector::default());
    desk.set_input_capture(desk_hooks.clone());
    desk.set_input_injector(on_desk.clone());
    laptop.set_input_capture(laptop_hooks.clone());
    laptop.set_input_injector(on_laptop.clone());
    desk.set_local_screen(ScreenInfo { width: 1920, height: 1080, scale_pct: 100 });
    laptop.set_local_screen(ScreenInfo { width: 1280, height: 800, scale_pct: 100 });
    desk.set_layout(&["Desk".into(), "Laptop".into()]).unwrap();
    laptop.set_layout(&["Desk".into(), "Laptop".into()]).unwrap();
    let key = |key: u16, down: bool| InputEvent::Key { key, down, text: None };

    // The desk's mouse is used: the laptop's keyboard types on the desk.
    desk.local_input(LocalInput::Active);
    eventually("the laptop types on the desk", || laptop.control_info().typing_to == Some(desk.id())).await;
    assert_eq!(laptop_hooks.keys_away.lock().unwrap().last(), Some(&true));
    assert_eq!(laptop.control_info().controlling, None, "its mouse stays home");
    laptop.local_input(LocalInput::Key { key: 0x04, down: true, text: None });
    eventually("A goes in on the desk", || on_desk.has(&key(0x04, true))).await;

    // The laptop's touchpad is used (A still down): typing comes home, A is
    // let go on the desk, and the desk's keyboard follows to the laptop.
    laptop.local_input(LocalInput::Active);
    eventually("the desk types on the laptop", || desk.control_info().typing_to == Some(laptop.id())).await;
    assert_eq!(laptop.control_info().typing_to, None);
    assert_eq!(laptop_hooks.keys_away.lock().unwrap().last(), Some(&false));
    eventually("A is let go on the desk", || on_desk.has(&key(0x04, false))).await;
    desk.local_input(LocalInput::Key { key: 0x05, down: true, text: None });
    eventually("B goes in on the laptop", || on_laptop.has(&key(0x05, true))).await;
    desk.local_input(LocalInput::Key { key: 0x05, down: false, text: None });

    // The desk's mouse goes over to the laptop: its keyboard is part of
    // that now. Back home, the pointer is on the desk again.
    eventually("the desk's mouse goes to the laptop", || {
        desk.local_input(LocalInput::Edge { right: true, frac: 500 });
        desk.control_info().controlling == Some(laptop.id())
    })
    .await;
    assert_eq!(desk.control_info().typing_to, None);
    desk.local_input(LocalInput::Move { dx: -5000, dy: 0 });
    eventually("the desk's mouse is home", || desk.control_info().controlling.is_none()).await;
    eventually("the laptop types on the desk again", || laptop.control_info().typing_to == Some(desk.id()))
        .await;

    // The desk goes offline: the laptop types on itself.
    desk.shutdown().await;
    eventually("the laptop types here", || laptop.control_info().typing_to.is_none()).await;
}

/// A game on the controlled PC holds the pointer and turns with the mouse:
/// it gets motion, without end, and the edges don't lead anywhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn games_turn_without_end() {
    use ic_core::input::LocalInput;
    use ic_proto::{InputEvent, ScreenInfo};
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    let desk = node("Desk").await;
    let laptop = node("Laptop").await;
    pair(&desk, &laptop).await;
    let desk_hooks = Arc::new(FakeCapture::default());
    let on_laptop = Arc::new(FakeInjector::default());
    desk.set_input_capture(desk_hooks.clone());
    laptop.set_input_injector(on_laptop.clone());
    desk.set_local_screen(ScreenInfo { width: 1920, height: 1080, scale_pct: 100 });
    laptop.set_local_screen(ScreenInfo { width: 1280, height: 800, scale_pct: 100 });
    desk.set_layout(&["Desk".into(), "Laptop".into()]).unwrap();
    eventually("the desk's mouse goes to the laptop", || {
        desk.local_input(LocalInput::Edge { right: true, frac: 500 });
        desk.control_info().controlling == Some(laptop.id())
    })
    .await;

    // A game takes hold of the pointer: the laptop notices as moves come.
    on_laptop.held.store(true, Ordering::Relaxed);
    eventually("the game gets motion", || {
        desk.local_input(LocalInput::Move { dx: 7, dy: 0 });
        on_laptop.has(&InputEvent::MoveBy { dx: 7, dy: 0 })
    })
    .await;
    // Far past the edge toward the desk, and down: the game keeps turning.
    desk.local_input(LocalInput::Move { dx: -5000, dy: 3000 });
    eventually("it turns", || on_laptop.has(&InputEvent::MoveBy { dx: -5000, dy: 3000 })).await;
    assert_eq!(desk.control_info().controlling, Some(laptop.id()), "still on the laptop");

    // The game lets go (its menu): positions again, from where it left the cursor.
    *on_laptop.cursor.lock().unwrap() = (640, 400);
    on_laptop.held.store(false, Ordering::Relaxed);
    eventually("positions again", || {
        desk.local_input(LocalInput::Move { dx: 1, dy: 0 });
        on_laptop.has(&InputEvent::Move { x: 641, y: 400 })
    })
    .await;
    // And the edge leads home again.
    desk.local_input(LocalInput::Move { dx: -5000, dy: 0 });
    eventually("the desk's mouse is home", || desk.control_info().controlling.is_none()).await;
}

/// A phone whose speaker won't open: opening it is slow, then fails.
#[derive(Default)]
struct BrokenSpeaker {
    opens: std::sync::atomic::AtomicUsize,
}

impl ic_core::audio::AudioBackend for BrokenSpeaker {
    fn can_capture(&self) -> bool {
        false
    }
    fn capture_playback(&self, _: ic_core::audio::PcmSink) -> anyhow::Result<ic_core::audio::AudioHandle> {
        anyhow::bail!("a phone can't capture what it plays")
    }
    fn open_output(&self, _: ic_core::audio::PcmSource) -> anyhow::Result<ic_core::audio::AudioHandle> {
        self.opens.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(300));
        anyhow::bail!("no audio device")
    }
}

/// The PC's sound streams to a phone while its mouse is on the phone. Even if
/// the phone can't play the sound, the mouse must keep moving: its moves
/// travel next to the sound, and must never wait for the speaker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mouse_keeps_moving_while_sound_streams() {
    use ic_core::input::LocalInput;
    use ic_proto::{DeviceState, ScreenInfo};
    use std::sync::atomic::Ordering::Relaxed;
    use std::sync::Arc;

    let pc = node("PC").await;
    let phone = node("Phone").await;
    pair(&pc, &phone).await;
    pc.set_audio_backend(Arc::new(FakeAudio::new(true)));
    let speaker = Arc::new(BrokenSpeaker::default());
    phone.set_audio_backend(speaker.clone());
    pc.set_input_capture(Arc::new(FakeCapture::default()));
    pc.set_local_screen(ScreenInfo { width: 1920, height: 1080, scale_pct: 100 });
    let on_phone = Arc::new(FakeInjector::default());
    phone.set_input_injector(on_phone.clone());
    phone.set_local_screen(ScreenInfo { width: 1080, height: 2400, scale_pct: 200 });
    phone.set_local_state(DeviceState { screen_on: true, ..Default::default() });
    pc.set_layout(&["PC".into(), phone.id()]).unwrap();
    eventually("the mouse goes to the phone", || {
        pc.local_input(LocalInput::Edge { right: true, frac: 500 });
        pc.control_info().controlling == Some(phone.id())
    })
    .await;
    eventually("the phone knows", || phone.control_info().controlled_by == Some(pc.id())).await;

    pc.set_sound_route(Some(&phone.id())).await.unwrap();
    eventually("the phone tries to play it", || speaker.opens.load(Relaxed) >= 1).await;
    let start = std::time::Instant::now();
    for _ in 0..10 {
        let before = on_phone.got.lock().unwrap().len();
        pc.local_input(LocalInput::Move { dx: 10, dy: 0 });
        eventually("the move arrives", || on_phone.got.lock().unwrap().len() > before).await;
    }
    assert!(start.elapsed() < Duration::from_secs(2), "moves were held up: {:?}", start.elapsed());
    assert_eq!(speaker.opens.load(Relaxed), 1, "a speaker that failed isn't retried for every packet");
}
