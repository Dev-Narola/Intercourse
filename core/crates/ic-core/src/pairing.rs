//! Pairing: both screens show the same 6-digit code only if nobody is in the
//! middle. See architecture doc §9.
//!
//! ```text
//! A (initiator)                         B (responder)
//!   ── QUIC, ALPN ic-pair/1, certificates exchanged but not trusted yet ──
//!   Commit { A, sha256(nonceA) }  ──▶
//!                                 ◀──  Nonce { B, nonceB }
//!   Reveal { nonceA }             ──▶   (B checks the commitment)
//!   code = HKDF(SHA-256(fpA ‖ fpB ‖ nonceA ‖ nonceB)) → 6 digits, shown on both
//!   Decision { accept }           ◀─▶   Decision { accept }   (either order)
//!                                 ◀──  Done   (B has saved A)
//!   A saves B, then connects with ALPN ic/1.
//! ```
//!
//! The commitment stops a man in the middle from choosing its nonce after
//! seeing ours, so it can't search for keys that produce a matching code.

use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure, Result};
use ic_net::quic;
use ic_net::util::{device_id_from_fingerprint, hex, now_ms, random_bytes, sha256};
use ic_proto::framing::{read_frame, write_frame};
use ic_proto::ipc::{NodeEvent, PairPrompt};
use ic_proto::{DeviceInfo, PairMsg, ALPN_PAIR, TLS_SERVER_NAME};
use tokio::sync::oneshot;
use tokio::time::timeout;
use tracing::{info, warn};

use crate::node::{close, Node, Peer, PendingPair, HANDSHAKE_TIMEOUT};
use crate::trust::PairedDevice;

const DECISION_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_INCOMING_PAIRINGS: usize = 2;

/// Six-digit comparison code from both fingerprints and both nonces.
pub(crate) fn sas_code(
    fp_init: &[u8; 32],
    fp_resp: &[u8; 32],
    nonce_init: &[u8; 32],
    nonce_resp: &[u8; 32],
) -> u32 {
    let mut ikm = Vec::with_capacity(128);
    ikm.extend_from_slice(fp_init);
    ikm.extend_from_slice(fp_resp);
    ikm.extend_from_slice(nonce_init);
    ikm.extend_from_slice(nonce_resp);
    let digest = sha256(&ikm);
    let salt = ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, b"intercourse/pair/v1");
    let prk = salt.extract(&digest);
    let okm = prk.expand(&[b"sas"], ring::hkdf::HKDF_SHA256).expect("HKDF length is valid");
    let mut out = [0u8; 32];
    okm.fill(&mut out).expect("HKDF length is valid");
    u32::from_be_bytes([out[0], out[1], out[2], out[3]]) % 1_000_000
}

pub(crate) fn format_code(code: u32) -> String {
    format!("{:03} {:03}", code / 1000, code % 1000)
}

fn check_peer_identity(peer: &DeviceInfo, peer_fp: &[u8; 32], my_id: &str) -> Result<()> {
    ensure!(
        peer.id == device_id_from_fingerprint(peer_fp),
        "the other device's identity doesn't match its certificate"
    );
    ensure!(peer.id != my_id, "a device can't pair with itself");
    Ok(())
}

async fn read_pair(recv: &mut quinn::RecvStream, wait: Duration) -> Result<PairMsg> {
    timeout(wait, read_frame(recv))
        .await
        .map_err(|_| anyhow!("the other device stopped responding"))?
        .map_err(|e| anyhow!("the other device left ({e})"))
}

/// Waits (briefly) for the other side to close, so our last message arrives.
async fn linger(conn: &quinn::Connection) {
    let _ = timeout(Duration::from_secs(3), conn.closed()).await;
}

/// Removes the prompt if the pairing ends before the user answers.
struct PromptGuard<'a> {
    node: &'a Node,
    pair_id: u64,
}

impl Drop for PromptGuard<'_> {
    fn drop(&mut self) {
        self.node.inner.pairs.lock().unwrap().remove(&self.pair_id);
    }
}

struct CountGuard<'a>(&'a Node);

impl Drop for CountGuard<'_> {
    fn drop(&mut self) {
        self.0.inner.incoming_pairings.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Node {
    pub(crate) async fn run_pair_initiator(&self, pair_id: u64, addr: SocketAddr) {
        let result = self.pair_initiator(pair_id, addr).await;
        let dial = result.as_ref().ok().map(|d| d.id.clone());
        self.finish_pairing(pair_id, result);
        if let Some(id) = dial {
            self.dial_now(&id);
        }
    }

    async fn pair_initiator(&self, pair_id: u64, addr: SocketAddr) -> Result<DeviceInfo> {
        let me = &self.inner.identity;
        let cfg = quic::client_config(&me.cert_der, &me.key_pkcs8, None, ALPN_PAIR)?;
        let conn = timeout(HANDSHAKE_TIMEOUT, self.inner.endpoint.connect_with(cfg, addr, TLS_SERVER_NAME)?)
            .await
            .map_err(|_| anyhow!("no answer from {addr}; is Intercourse running there?"))??;
        let peer_fp =
            quic::peer_fingerprint(&conn).ok_or_else(|| anyhow!("the other device sent no certificate"))?;
        let (mut send, mut recv) = conn.open_bi().await?;

        let nonce_a: [u8; 32] = random_bytes();
        write_frame(&mut send, &PairMsg::Commit { device: self.me(), commit: sha256(&nonce_a) }).await?;
        let (peer, nonce_b) = match read_pair(&mut recv, HANDSHAKE_TIMEOUT).await? {
            PairMsg::Nonce { device, nonce } => (device, nonce),
            other => bail!("unexpected pairing message: {other:?}"),
        };
        check_peer_identity(&peer, &peer_fp, &me.id)?;
        write_frame(&mut send, &PairMsg::Reveal { nonce: nonce_a }).await?;

        let code = sas_code(&me.fingerprint, &peer_fp, &nonce_a, &nonce_b);
        self.decide(pair_id, &peer, code, false, &conn, &mut send, &mut recv).await?;

        match read_pair(&mut recv, HANDSHAKE_TIMEOUT).await? {
            PairMsg::Done => {}
            other => bail!("unexpected pairing message: {other:?}"),
        }
        self.save_paired(&peer, &peer_fp, Some(addr), Duration::ZERO)?;
        conn.close(close::NORMAL, b"paired");
        Ok(peer)
    }

    pub(crate) async fn accept_pairing(&self, conn: quinn::Connection, peer_fp: [u8; 32]) -> Result<()> {
        let busy = self.inner.incoming_pairings.fetch_add(1, Ordering::SeqCst);
        let _count = CountGuard(self);
        if busy >= MAX_INCOMING_PAIRINGS {
            conn.close(close::PROTOCOL, b"busy");
            bail!("too many pairing requests at once");
        }
        let pair_id = self.new_pair_id();
        let result = self.pair_responder(pair_id, &conn, peer_fp).await;
        self.finish_pairing(pair_id, result);
        Ok(())
    }

    async fn pair_responder(
        &self,
        pair_id: u64,
        conn: &quinn::Connection,
        peer_fp: [u8; 32],
    ) -> Result<DeviceInfo> {
        let (mut send, mut recv) = timeout(HANDSHAKE_TIMEOUT, conn.accept_bi())
            .await
            .map_err(|_| anyhow!("pairing request timed out"))??;
        let (peer, commit) = match read_pair(&mut recv, HANDSHAKE_TIMEOUT).await? {
            PairMsg::Commit { device, commit } => (device, commit),
            other => bail!("unexpected pairing message: {other:?}"),
        };
        check_peer_identity(&peer, &peer_fp, &self.inner.identity.id)?;
        let nonce_b: [u8; 32] = random_bytes();
        write_frame(&mut send, &PairMsg::Nonce { device: self.me(), nonce: nonce_b }).await?;
        let nonce_a = match read_pair(&mut recv, HANDSHAKE_TIMEOUT).await? {
            PairMsg::Reveal { nonce } => nonce,
            other => bail!("unexpected pairing message: {other:?}"),
        };
        ensure!(sha256(&nonce_a) == commit, "pairing check failed (commitment mismatch)");

        let code = sas_code(&peer_fp, &self.inner.identity.fingerprint, &nonce_a, &nonce_b);
        self.decide(pair_id, &peer, code, true, conn, &mut send, &mut recv).await?;

        // The initiator connects right away; we only retry if that doesn't happen.
        self.save_paired(&peer, &peer_fp, Some(conn.remote_address()), Duration::from_secs(5))?;
        write_frame(&mut send, &PairMsg::Done).await?;
        let _ = send.finish();
        linger(conn).await;
        Ok(peer)
    }

    /// Shows the code, then waits for both users. Either side may answer first;
    /// a "no" from the other side cancels our prompt at once.
    #[allow(clippy::too_many_arguments)]
    async fn decide(
        &self,
        pair_id: u64,
        peer: &DeviceInfo,
        code: u32,
        incoming: bool,
        conn: &quinn::Connection,
        send: &mut quinn::SendStream,
        recv: &mut quinn::RecvStream,
    ) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        let prompt = PairPrompt { pair_id, device: peer.clone(), code: format_code(code), incoming };
        self.inner.pairs.lock().unwrap().insert(pair_id, PendingPair { prompt: prompt.clone(), decide: tx });
        let _guard = PromptGuard { node: self, pair_id };
        self.emit(NodeEvent::PairPrompt(prompt));

        let deadline = Instant::now() + DECISION_TIMEOUT;
        let mine = async { matches!(tokio::time::timeout_at(deadline.into(), rx).await, Ok(Ok(true))) };
        let theirs = read_pair(recv, DECISION_TIMEOUT + HANDSHAKE_TIMEOUT);
        tokio::pin!(mine, theirs);
        let (mut my_answer, mut their_answer) = (None::<bool>, None::<bool>);
        while my_answer.is_none() || their_answer.is_none() {
            tokio::select! {
                accept = &mut mine, if my_answer.is_none() => {
                    my_answer = Some(accept);
                    write_frame(send, &PairMsg::Decision { accept }).await?;
                    if !accept {
                        let _ = send.finish();
                        linger(conn).await;
                        bail!("Pairing with {} was cancelled", peer.name);
                    }
                }
                msg = &mut theirs, if their_answer.is_none() => match msg? {
                    PairMsg::Decision { accept: true } => their_answer = Some(true),
                    PairMsg::Decision { accept: false } => bail!("{} declined the pairing", peer.name),
                    other => bail!("unexpected pairing message: {other:?}"),
                },
            }
        }
        Ok(())
    }

    fn save_paired(
        &self,
        peer: &DeviceInfo,
        fp: &[u8; 32],
        addr: Option<SocketAddr>,
        dial_delay: Duration,
    ) -> Result<()> {
        {
            let mut trust = self.inner.trust.lock().unwrap();
            let perms = trust.get(&peer.id).map(|d| d.perms.clone()).unwrap_or_default();
            trust.upsert(PairedDevice {
                id: peer.id.clone(),
                name: peer.name.clone(),
                platform: peer.platform,
                fingerprint: hex(fp),
                last_addr: addr.map(|a| a.to_string()),
                paired_at_ms: now_ms(),
                perms,
            });
            trust.save()?;
        }
        let mut peers = self.inner.peers.lock().unwrap();
        let p = peers.entry(peer.id.clone()).or_insert_with(|| Peer::new(peer.clone()));
        p.info = peer.clone();
        if addr.is_some() {
            p.addr = addr;
        }
        p.fails = 0;
        p.next_dial = Instant::now() + dial_delay;
        Ok(())
    }

    fn finish_pairing(&self, pair_id: u64, result: Result<DeviceInfo>) {
        match result {
            Ok(dev) => {
                info!("paired with {}", dev.name);
                self.emit(NodeEvent::PairFinished {
                    pair_id,
                    ok: true,
                    message: format!("Paired with {}", dev.name),
                    device: Some(dev),
                });
            }
            Err(e) => {
                warn!("pairing failed: {e:#}");
                self.emit(NodeEvent::PairFinished {
                    pair_id,
                    ok: false,
                    device: None,
                    message: format!("{e:#}"),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_depends_on_every_input() {
        let (a, b, c, d) = ([1u8; 32], [2u8; 32], [3u8; 32], [4u8; 32]);
        let base = sas_code(&a, &b, &c, &d);
        assert!(base < 1_000_000);
        assert_eq!(base, sas_code(&a, &b, &c, &d));
        assert_ne!(base, sas_code(&b, &a, &c, &d));
        assert_ne!(base, sas_code(&a, &b, &d, &c));
        assert_ne!(base, sas_code(&[9u8; 32], &b, &c, &d));
    }

    #[test]
    fn code_format() {
        assert_eq!(format_code(42), "000 042");
        assert_eq!(format_code(123456), "123 456");
    }
}
