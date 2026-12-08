//! Device identity: an Ed25519 key and a self-signed certificate, created once.
//! The SHA-256 of the certificate is the device fingerprint that peers pin.

use std::path::Path;

use anyhow::{Context, Result};
use ic_net::util::{device_id_from_fingerprint, sha256, write_atomic};
use ic_proto::TLS_SERVER_NAME;

/// Protects the private key at rest (DPAPI on Windows, Keystore on Android).
pub trait KeyProtector: Send + Sync {
    fn protect(&self, data: &[u8]) -> Result<Vec<u8>>;
    fn unprotect(&self, data: &[u8]) -> Result<Vec<u8>>;
}

/// Stores the key as-is (tests, and platforms without a key store yet).
pub struct PlainKeys;

impl KeyProtector for PlainKeys {
    fn protect(&self, data: &[u8]) -> Result<Vec<u8>> {
        Ok(data.to_vec())
    }
    fn unprotect(&self, data: &[u8]) -> Result<Vec<u8>> {
        Ok(data.to_vec())
    }
}

#[derive(Clone)]
pub struct Identity {
    pub cert_der: Vec<u8>,
    pub key_pkcs8: Vec<u8>,
    pub fingerprint: [u8; 32],
    pub id: String,
}

const CERT_FILE: &str = "identity.cert.der";
const KEY_FILE: &str = "identity.key.bin";

impl Identity {
    pub fn load_or_create(dir: &Path, protector: &dyn KeyProtector) -> Result<Self> {
        let cert_path = dir.join(CERT_FILE);
        let key_path = dir.join(KEY_FILE);
        if cert_path.exists() && key_path.exists() {
            let cert = std::fs::read(&cert_path)?;
            let key =
                protector.unprotect(&std::fs::read(&key_path)?).context("could not unlock the device key")?;
            return Ok(Self::from_parts(cert, key));
        }

        let key_pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519)?;
        let mut params = rcgen::CertificateParams::new(vec![TLS_SERVER_NAME.to_string()])?;
        params.distinguished_name.push(rcgen::DnType::CommonName, "Intercourse device");
        let cert = params.self_signed(&key_pair)?;
        let cert_der = cert.der().to_vec();
        let key = key_pair.serialize_der();

        write_atomic(&key_path, &protector.protect(&key)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600))?;
        }
        write_atomic(&cert_path, &cert_der)?;
        Ok(Self::from_parts(cert_der, key))
    }

    fn from_parts(cert_der: Vec<u8>, key_pkcs8: Vec<u8>) -> Self {
        let fingerprint = sha256(&cert_der);
        Self { id: device_id_from_fingerprint(&fingerprint), cert_der, key_pkcs8, fingerprint }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn created_once_then_reloaded() {
        let dir = std::env::temp_dir().join(format!("ic-id-{}", ic_net::util::random_u64()));
        let a = Identity::load_or_create(&dir, &PlainKeys).unwrap();
        let b = Identity::load_or_create(&dir, &PlainKeys).unwrap();
        assert_eq!(a.fingerprint, b.fingerprint);
        assert_eq!(a.id, b.id);
        assert_eq!(a.id.len(), 16);
        let _ = std::fs::remove_dir_all(dir);
    }
}
