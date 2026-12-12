//! File transfers between paired devices (architecture doc §10.2).
//!
//! ```text
//! sender                                   receiver
//!   FileOffer { id, files, total }  ──▶    auto-accept / ask the user / refuse
//!                                   ◀──    FileAccept | FileReject { reason }
//!   one QUIC stream per file:
//!   header, bytes, BLAKE3           ──▶    name.part → check hash → rename
//!                                   ◀──    FileDone { ok, error }
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure, Context, Result};
use ic_files::{part_path, receive_file, sanitize_rel_path, send_file, unique_path, Outgoing, MAX_FILES};
use ic_proto::framing::read_frame;
use ic_proto::ipc::{FileOfferInfo, NodeEvent};
use ic_proto::{Access, FileOffer, FileStreamHeader, Msg, StreamHeader};
use tokio::sync::oneshot;
use tokio::time::timeout;
use tracing::{debug, info, warn};

use crate::node::Node;

/// How long the other side may take to say yes (the user may need to look).
const ANSWER_TIMEOUT: Duration = Duration::from_secs(300);
/// How long to wait for the receiver's confirmation after the last byte.
const DONE_TIMEOUT: Duration = Duration::from_secs(120);
const PROGRESS_EVERY: Duration = Duration::from_millis(250);
const STREAM_REFUSED: quinn::VarInt = quinn::VarInt::from_u32(1);

#[derive(Default)]
pub(crate) struct Transfers {
    outgoing: HashMap<u64, OutgoingState>,
    incoming: HashMap<u64, IncomingState>,
    pending: HashMap<u64, PendingOffer>,
}

struct OutgoingState {
    peer: String,
    answer: Option<oneshot::Sender<Result<(), String>>>,
    done: Option<oneshot::Sender<(bool, Option<String>)>>,
}

struct IncomingState {
    peer: String,
    peer_name: String,
    root: PathBuf,
    /// Destination and size of each file, in offer order.
    files: Vec<(PathBuf, u64)>,
    started: Vec<bool>,
    finished: usize,
    total: u64,
    received: Arc<AtomicU64>,
    saved: Vec<PathBuf>,
}

struct PendingOffer {
    peer: String,
    info: FileOfferInfo,
    decide: oneshot::Sender<bool>,
}

/// "1.5 MB" style sizes.
pub fn human_bytes(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

fn describe(count: usize, bytes: u64) -> String {
    let files = if count == 1 { "1 file".to_string() } else { format!("{count} files") };
    format!("{files} ({})", human_bytes(bytes))
}

/// The single file, the common top folder, or the downloads folder.
fn saved_location(root: &Path, saved: &[PathBuf]) -> PathBuf {
    if let [one] = saved {
        return one.clone();
    }
    let tops: Vec<_> = saved.iter().filter_map(|p| p.strip_prefix(root).ok()?.components().next()).collect();
    match tops.first() {
        Some(first) if tops.len() == saved.len() && tops.iter().all(|t| t == first) => root.join(first),
        _ => root.to_path_buf(),
    }
}

impl Node {
    /// Whether files are on their way to or from `peer` now.
    pub(crate) fn transfers_with(&self, peer: &str) -> bool {
        let t = self.inner.transfers.lock().unwrap();
        t.outgoing.values().any(|o| o.peer == peer) || t.incoming.values().any(|i| i.peer == peer)
    }

    // ----- sending ----------------------------------------------------------

    /// Sends files and folders to a paired device. Progress and the result
    /// arrive as `TransferProgress` / `TransferFinished` events.
    pub async fn send_files(&self, device: &str, paths: Vec<PathBuf>) -> Result<u64> {
        self.start_send(device, move || ic_files::collect(&paths)).await
    }

    /// Like [`Node::send_files`] for files the caller already opened, sent
    /// under the given names. Android gets shared files from other apps as
    /// open descriptors; they're read from those and closed when done.
    pub async fn send_open_files(&self, device: &str, files: Vec<(std::fs::File, String)>) -> Result<u64> {
        self.start_send(device, move || ic_files::collect_open(files)).await
    }

    async fn start_send(
        &self,
        device: &str,
        collect: impl FnOnce() -> Result<Vec<Outgoing>> + Send + 'static,
    ) -> Result<u64> {
        let (peer, name) = {
            let trust = self.inner.trust.lock().unwrap();
            let d = trust.resolve(device)?;
            (d.id.clone(), d.name.clone())
        };
        ensure!(self.is_online(&peer), "{name} is offline");
        let files = tokio::task::spawn_blocking(collect).await.map_err(|e| anyhow!(e))??;
        let transfer_id = ic_net::util::random_u64() >> 11;
        let node = self.clone();
        tokio::spawn(async move { node.run_send(peer, name, transfer_id, files).await });
        Ok(transfer_id)
    }

    async fn run_send(&self, peer: String, name: String, transfer_id: u64, files: Vec<Outgoing>) {
        let result = self.send_inner(&peer, &name, transfer_id, &files).await;
        self.inner.transfers.lock().unwrap().outgoing.remove(&transfer_id);
        let (ok, message) = match result {
            Ok(m) => (true, m),
            Err(e) => (false, format!("{e:#}")),
        };
        if ok {
            info!("{message}");
        } else {
            warn!("sending to {name} failed: {message}");
        }
        self.emit(NodeEvent::TransferFinished {
            transfer_id,
            device: name,
            incoming: false,
            ok,
            message,
            saved_to: None,
        });
    }

    async fn send_inner(
        &self,
        peer: &str,
        name: &str,
        transfer_id: u64,
        files: &[Outgoing],
    ) -> Result<String> {
        let (answer_tx, answer_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        self.inner.transfers.lock().unwrap().outgoing.insert(
            transfer_id,
            OutgoingState { peer: peer.to_string(), answer: Some(answer_tx), done: Some(done_tx) },
        );
        let total: u64 = files.iter().map(|f| f.entry.size).sum();
        let offer = FileOffer {
            transfer_id,
            files: files.iter().map(|f| f.entry.clone()).collect(),
            total_bytes: total,
        };
        self.send(peer, Msg::FileOffer(offer)).await?;
        match timeout(ANSWER_TIMEOUT, answer_rx).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(reason))) => bail!("{name} declined: {reason}"),
            Ok(Err(_)) => bail!("{name} went offline"),
            Err(_) => bail!("{name} didn't answer"),
        }

        let conn = self.session_conn(peer).with_context(|| format!("{name} went offline"))?;
        let mut sent = 0u64;
        let mut last = Instant::now();
        for (i, f) in files.iter().enumerate() {
            let mut stream = conn.open_uni().await?;
            let header = FileStreamHeader { transfer_id, index: i as u32, size: f.entry.size };
            let mut progress = |n: u64| {
                sent += n;
                if last.elapsed() >= PROGRESS_EVERY {
                    last = Instant::now();
                    self.emit(NodeEvent::TransferProgress {
                        transfer_id,
                        device: name.to_string(),
                        incoming: false,
                        done_bytes: sent,
                        total_bytes: total,
                    });
                }
            };
            send_file(&mut stream, &header, f, &mut progress).await?;
        }
        self.emit(NodeEvent::TransferProgress {
            transfer_id,
            device: name.to_string(),
            incoming: false,
            done_bytes: total,
            total_bytes: total,
        });

        match timeout(DONE_TIMEOUT, done_rx).await {
            Ok(Ok((true, _))) => Ok(format!("Sent {} to {name}", describe(files.len(), total))),
            Ok(Ok((false, err))) => bail!("{name} couldn't save the files: {}", err.unwrap_or_default()),
            Ok(Err(_)) => bail!("{name} went offline"),
            Err(_) => bail!("{name} didn't confirm the files"),
        }
    }

    pub(crate) fn on_file_answer(&self, peer: &str, transfer_id: u64, answer: Result<(), String>) {
        let mut t = self.inner.transfers.lock().unwrap();
        if let Some(tx) =
            t.outgoing.get_mut(&transfer_id).filter(|o| o.peer == peer).and_then(|o| o.answer.take())
        {
            let _ = tx.send(answer);
        }
    }

    pub(crate) fn on_file_done(&self, peer: &str, transfer_id: u64, ok: bool, error: Option<String>) {
        let mut t = self.inner.transfers.lock().unwrap();
        if let Some(tx) =
            t.outgoing.get_mut(&transfer_id).filter(|o| o.peer == peer).and_then(|o| o.done.take())
        {
            let _ = tx.send((ok, error));
        }
    }

    // ----- receiving --------------------------------------------------------

    pub fn pending_file_offers(&self) -> Vec<FileOfferInfo> {
        self.inner.transfers.lock().unwrap().pending.values().map(|p| p.info.clone()).collect()
    }

    /// The user's answer to a `FileOffer` event.
    pub fn file_decision(&self, transfer_id: u64, accept: bool) -> Result<()> {
        let p = self
            .inner
            .transfers
            .lock()
            .unwrap()
            .pending
            .remove(&transfer_id)
            .context("no files are waiting with that number")?;
        let _ = p.decide.send(accept);
        Ok(())
    }

    pub(crate) fn on_file_offer(&self, peer: &str, offer: FileOffer) {
        let node = self.clone();
        let peer = peer.to_string();
        tokio::spawn(async move { node.handle_offer(peer, offer).await });
    }

    async fn handle_offer(&self, peer: String, offer: FileOffer) {
        let name = self.peer_name(&peer);
        let access = self.permissions(&peer).map(|p| p.files).unwrap_or(Access::Off);
        let decision = match access {
            Access::Off => Err(format!("receiving files is turned off on {}", self.me().name)),
            Access::On => Ok(()),
            Access::Ask => self.ask_offer(&peer, &name, &offer).await,
        };
        let result =
            decision.and_then(|()| self.prepare_incoming(&peer, &name, &offer).map_err(|e| format!("{e:#}")));
        let transfer_id = offer.transfer_id;
        match result {
            Ok(()) => {
                let _ = self.send(&peer, Msg::FileAccept { transfer_id }).await;
                self.emit(NodeEvent::TransferProgress {
                    transfer_id,
                    device: name,
                    incoming: true,
                    done_bytes: 0,
                    total_bytes: offer.total_bytes,
                });
            }
            Err(reason) => {
                debug!("refused files from {name}: {reason}");
                let _ = self.send(&peer, Msg::FileReject { transfer_id, reason }).await;
            }
        }
    }

    async fn ask_offer(&self, peer: &str, name: &str, offer: &FileOffer) -> Result<(), String> {
        let info = FileOfferInfo {
            transfer_id: offer.transfer_id,
            from_id: peer.to_string(),
            from_name: name.to_string(),
            file_count: offer.files.len() as u32,
            total_bytes: offer.total_bytes,
            names: offer.files.iter().take(5).map(|f| f.rel_path.clone()).collect(),
        };
        let (tx, rx) = oneshot::channel();
        self.inner.transfers.lock().unwrap().pending.insert(
            offer.transfer_id,
            PendingOffer { peer: peer.to_string(), info: info.clone(), decide: tx },
        );
        self.emit(NodeEvent::FileOffer(info));
        let accepted = matches!(timeout(ANSWER_TIMEOUT, rx).await, Ok(Ok(true)));
        self.inner.transfers.lock().unwrap().pending.remove(&offer.transfer_id);
        if accepted {
            Ok(())
        } else {
            Err(format!("{} said no", self.me().name))
        }
    }

    fn prepare_incoming(&self, peer: &str, name: &str, offer: &FileOffer) -> Result<()> {
        ensure!(!offer.files.is_empty() && offer.files.len() <= MAX_FILES, "invalid file list");
        let total: u64 = offer.files.iter().map(|f| f.size).sum();
        ensure!(total == offer.total_bytes, "invalid file list");
        let root = self.downloads_dir();
        std::fs::create_dir_all(&root).with_context(|| format!("can't create {}", root.display()))?;
        let files = offer
            .files
            .iter()
            .map(|f| {
                let rel = sanitize_rel_path(&f.rel_path)
                    .with_context(|| format!("unusable file name \"{}\"", f.rel_path))?;
                Ok((root.join(rel), f.size))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut t = self.inner.transfers.lock().unwrap();
        ensure!(!t.incoming.contains_key(&offer.transfer_id), "duplicate transfer");
        let n = files.len();
        t.incoming.insert(
            offer.transfer_id,
            IncomingState {
                peer: peer.to_string(),
                peer_name: name.to_string(),
                root,
                files,
                started: vec![false; n],
                finished: 0,
                total,
                received: Arc::new(AtomicU64::new(0)),
                saved: Vec::new(),
            },
        );
        Ok(())
    }

    /// Accepts the streams a paired device opens on its session: files, camera and screen video.
    pub(crate) async fn uni_loop(self, peer: String, conn: quinn::Connection) {
        while let Ok(mut recv) = conn.accept_uni().await {
            let node = self.clone();
            let peer = peer.clone();
            tokio::spawn(async move {
                match timeout(Duration::from_secs(10), read_frame(&mut recv)).await {
                    Ok(Ok(StreamHeader::File(h))) => node.on_file_stream(peer, recv, h).await,
                    Ok(Ok(StreamHeader::Video(h))) => {
                        node.on_video_stream(peer, ic_proto::VideoKind::Camera, recv, h).await
                    }
                    Ok(Ok(StreamHeader::Screen(h))) => {
                        node.on_video_stream(peer, ic_proto::VideoKind::Screen, recv, h).await
                    }
                    _ => {
                        let _ = recv.stop(STREAM_REFUSED);
                    }
                }
            });
        }
    }

    async fn on_file_stream(&self, peer: String, mut recv: quinn::RecvStream, header: FileStreamHeader) {
        let tid = header.transfer_id;
        let slot = {
            let mut t = self.inner.transfers.lock().unwrap();
            t.incoming.get_mut(&tid).filter(|s| s.peer == peer).and_then(|s| {
                let i = header.index as usize;
                let (dest, size) = s.files.get(i)?.clone();
                if size != header.size || s.started[i] {
                    return None;
                }
                s.started[i] = true;
                Some((dest, s.received.clone(), s.total, s.peer_name.clone()))
            })
        };
        let Some((dest, received, total, name)) = slot else {
            // Not an accepted transfer from this device.
            let _ = recv.stop(STREAM_REFUSED);
            return;
        };

        let part = part_path(&dest);
        let mut last = Instant::now();
        let mut progress = |n: u64| {
            let done = received.fetch_add(n, Ordering::Relaxed) + n;
            if last.elapsed() >= PROGRESS_EVERY {
                last = Instant::now();
                self.emit(NodeEvent::TransferProgress {
                    transfer_id: tid,
                    device: name.clone(),
                    incoming: true,
                    done_bytes: done,
                    total_bytes: total,
                });
            }
        };
        let result = match receive_file(&mut recv, &part, header.size, &mut progress).await {
            Ok(()) => {
                let final_path = unique_path(&dest);
                std::fs::rename(&part, &final_path)
                    .with_context(|| format!("can't save {}", final_path.display()))
                    .map(|()| final_path)
            }
            Err(e) => Err(e),
        };
        match result {
            Ok(path) => self.file_saved(&peer, tid, path).await,
            Err(e) => {
                let _ = tokio::fs::remove_file(&part).await;
                self.fail_incoming(&peer, tid, format!("{e:#}")).await;
            }
        }
    }

    async fn file_saved(&self, peer: &str, tid: u64, path: PathBuf) {
        let finished = {
            let mut t = self.inner.transfers.lock().unwrap();
            let Some(s) = t.incoming.get_mut(&tid) else { return };
            s.finished += 1;
            s.saved.push(path);
            if s.finished < s.files.len() {
                None
            } else {
                t.incoming.remove(&tid)
            }
        };
        let Some(s) = finished else { return };
        let _ = self.send(peer, Msg::FileDone { transfer_id: tid, ok: true, error: None }).await;
        let saved_to = saved_location(&s.root, &s.saved);
        let message = format!("Received {} from {}", describe(s.files.len(), s.total), s.peer_name);
        info!("{message}, saved to {}", saved_to.display());
        self.emit(NodeEvent::TransferProgress {
            transfer_id: tid,
            device: s.peer_name.clone(),
            incoming: true,
            done_bytes: s.total,
            total_bytes: s.total,
        });
        self.emit(NodeEvent::TransferFinished {
            transfer_id: tid,
            device: s.peer_name,
            incoming: true,
            ok: true,
            message,
            saved_to: Some(saved_to.display().to_string()),
        });
    }

    async fn fail_incoming(&self, peer: &str, tid: u64, error: String) {
        let removed = self.inner.transfers.lock().unwrap().incoming.remove(&tid);
        if let Some(s) = removed {
            warn!("receiving from {} failed: {error}", s.peer_name);
            let _ = self
                .send(peer, Msg::FileDone { transfer_id: tid, ok: false, error: Some(error.clone()) })
                .await;
            self.emit(NodeEvent::TransferFinished {
                transfer_id: tid,
                device: s.peer_name,
                incoming: true,
                ok: false,
                message: error,
                saved_to: None,
            });
        }
    }

    /// A device went offline or was removed: end its transfers.
    pub(crate) fn transfers_peer_gone(&self, peer: &str) {
        let dropped: Vec<(u64, IncomingState)> = {
            let mut t = self.inner.transfers.lock().unwrap();
            // Dropping the reply channels wakes the sending tasks with "went offline".
            t.outgoing.retain(|_, o| o.peer != peer);
            t.pending.retain(|_, p| p.peer != peer);
            let ids: Vec<u64> =
                t.incoming.iter().filter(|(_, s)| s.peer == peer).map(|(id, _)| *id).collect();
            ids.into_iter().filter_map(|id| t.incoming.remove(&id).map(|s| (id, s))).collect()
        };
        for (transfer_id, s) in dropped {
            self.emit(NodeEvent::TransferFinished {
                transfer_id,
                device: s.peer_name.clone(),
                incoming: true,
                ok: false,
                message: format!("{} went offline", s.peer_name),
                saved_to: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_well() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(1023), "1023 B");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(describe(1, 10), "1 file (10 B)");
        assert_eq!(describe(3, 2048), "3 files (2.0 KB)");
    }

    #[test]
    fn saved_location_picks_file_folder_or_root() {
        let root = PathBuf::from("D:/Downloads/Intercourse");
        let one = vec![root.join("a.txt")];
        assert_eq!(saved_location(&root, &one), root.join("a.txt"));
        let folder = vec![root.join("Trip/a.jpg"), root.join("Trip/day1/b.jpg")];
        assert_eq!(saved_location(&root, &folder), root.join("Trip"));
        let mixed = vec![root.join("Trip/a.jpg"), root.join("b.txt")];
        assert_eq!(saved_location(&root, &mixed), root);
    }
}
