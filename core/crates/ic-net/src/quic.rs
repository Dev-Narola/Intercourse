//! QUIC endpoint configuration.
//!
//! Trust model: there is no certificate authority. Each device has a
//! self-signed certificate; after pairing, both sides store the other's
//! SHA-256 fingerprint.
//! - Dialing side: the server certificate must match the pinned fingerprint
//!   (or anything during pairing, where the code comparison protects it).
//! - Accepting side: any client certificate passes the TLS layer (its
//!   signature is still verified, proving the peer holds the key); the node
//!   then checks the fingerprint against its paired devices before talking.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use ic_proto::{ALPN_MAIN, ALPN_PAIR};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};

use crate::util::sha256;

/// The `ring` provider: builds with only a C compiler (aws-lc-rs needs cmake and
/// nasm, too heavy for the low-RAM dev box and Android cross-builds). rustls marks
/// it deprecated because it lacks post-quantum key exchange; on a pinned-cert LAN
/// link that's acceptable for now. Revisit when switching providers is cheap.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn transport() -> Arc<quinn::TransportConfig> {
    // Keep NAT/hotspot mappings alive; declare the peer gone after 30 s of silence.
    tuned(Duration::from_secs(10), Duration::from_secs(30))
}

/// For a link over a cable: nothing gets lost there, so a few quiet seconds
/// mean it was pulled out, and the devices move to Wi-Fi without waiting
/// 30 s. (The shorter idle time of the two ends applies.)
pub fn cable_transport() -> Arc<quinn::TransportConfig> {
    tuned(Duration::from_millis(800), Duration::from_secs(4))
}

fn tuned(keep_alive: Duration, idle: Duration) -> Arc<quinn::TransportConfig> {
    let mut t = quinn::TransportConfig::default();
    t.keep_alive_interval(Some(keep_alive));
    t.max_idle_timeout(Some(quinn::IdleTimeout::try_from(idle).expect("seconds fit")));
    t.max_concurrent_bidi_streams(quinn::VarInt::from_u32(16));
    t.max_concurrent_uni_streams(quinn::VarInt::from_u32(64));
    // Modest windows: plenty for LAN speeds, small memory ceiling.
    t.stream_receive_window(quinn::VarInt::from_u32(2 * 1024 * 1024));
    t.receive_window(quinn::VarInt::from_u32(8 * 1024 * 1024));
    t.send_window(8 * 1024 * 1024);
    // Datagrams (sound, mouse moves) are only useful when fresh: a short
    // queue, so a busy network drops old sound instead of delaying the mouse.
    t.datagram_send_buffer_size(DATAGRAM_SEND_BUFFER);
    t.datagram_receive_buffer_size(Some(256 * 1024));
    Arc::new(t)
}

/// Bytes of datagrams that may wait to be sent (about 0.3 s of PC sound).
/// When it's full, the oldest are dropped.
pub const DATAGRAM_SEND_BUFFER: usize = 64 * 1024;

fn key_der(key_pkcs8: &[u8]) -> PrivateKeyDer<'static> {
    PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pkcs8.to_vec()))
}

pub fn server_config(cert_der: &[u8], key_pkcs8: &[u8]) -> Result<quinn::ServerConfig> {
    let p = provider();
    let algs = p.signature_verification_algorithms;
    let mut tls = rustls::ServerConfig::builder_with_provider(p)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(AnyClientCert { algs }))
        .with_single_cert(vec![CertificateDer::from(cert_der.to_vec())], key_der(key_pkcs8))?;
    tls.alpn_protocols = vec![ALPN_MAIN.to_vec(), ALPN_PAIR.to_vec()];
    let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls)?;
    let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    cfg.transport_config(transport());
    Ok(cfg)
}

/// `expected`: the pinned fingerprint of the server, or `None` while pairing.
pub fn client_config(
    cert_der: &[u8],
    key_pkcs8: &[u8],
    expected: Option<[u8; 32]>,
    alpn: &[u8],
) -> Result<quinn::ClientConfig> {
    let p = provider();
    let algs = p.signature_verification_algorithms;
    let mut tls = rustls::ClientConfig::builder_with_provider(p)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedServerCert { expected, algs }))
        .with_client_auth_cert(vec![CertificateDer::from(cert_der.to_vec())], key_der(key_pkcs8))?;
    tls.alpn_protocols = vec![alpn.to_vec()];
    let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls)?;
    let mut cfg = quinn::ClientConfig::new(Arc::new(crypto));
    cfg.transport_config(transport());
    Ok(cfg)
}

/// SHA-256 of the peer's certificate, once the handshake is done.
pub fn peer_fingerprint(conn: &quinn::Connection) -> Option<[u8; 32]> {
    let any = conn.peer_identity()?;
    let certs = any.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    certs.first().map(|c| sha256(c.as_ref()))
}

pub fn negotiated_alpn(conn: &quinn::Connection) -> Option<Vec<u8>> {
    let data = conn.handshake_data()?;
    let data = data.downcast::<quinn::crypto::rustls::HandshakeData>().ok()?;
    data.protocol
}

#[derive(Debug)]
struct PinnedServerCert {
    expected: Option<[u8; 32]>,
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedServerCert {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match self.expected {
            Some(fp) if sha256(end_entity.as_ref()) != fp => Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            )),
            _ => Ok(ServerCertVerified::assertion()),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

#[derive(Debug)]
struct AnyClientCert {
    algs: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for AnyClientCert {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, SocketAddr};

    fn cert() -> (Vec<u8>, Vec<u8>) {
        let kp = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).unwrap();
        let params = rcgen::CertificateParams::new(vec![ic_proto::TLS_SERVER_NAME.into()]).unwrap();
        let c = params.self_signed(&kp).unwrap();
        (c.der().to_vec(), kp.serialize_der())
    }

    async fn try_connect(pin: Option<[u8; 32]>) -> Result<(quinn::Connection, quinn::Connection)> {
        let (s_cert, s_key) = cert();
        let (c_cert, c_key) = cert();
        let server = quinn::Endpoint::server(
            server_config(&s_cert, &s_key)?,
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        )?;
        let addr = server.local_addr()?;
        let client = quinn::Endpoint::client(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
        let pin = pin.map(|p| if p == [0u8; 32] { sha256(&s_cert) } else { p });
        let cfg = client_config(&c_cert, &c_key, pin, ALPN_MAIN)?;
        let accept = tokio::spawn(async move { server.accept().await.unwrap().await });
        let c = client.connect_with(cfg, addr, ic_proto::TLS_SERVER_NAME)?.await?;
        let s = accept.await??;
        assert_eq!(peer_fingerprint(&s), Some(sha256(&c_cert)));
        assert_eq!(peer_fingerprint(&c), Some(sha256(&s_cert)));
        assert_eq!(negotiated_alpn(&s).as_deref(), Some(ALPN_MAIN));
        Ok((c, s))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pinned_fingerprint_connects() {
        // [0; 32] = "pin the real server fingerprint"
        try_connect(Some([0u8; 32])).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unpinned_connects_for_pairing() {
        try_connect(None).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wrong_fingerprint_is_rejected() {
        assert!(try_connect(Some([7u8; 32])).await.is_err());
    }
}
