//! Paired devices (`devices.toml`): who we trust, their pinned certificate
//! fingerprint, last address and what they may do here.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use ic_net::util::{fingerprint_from_hex, write_atomic};
use ic_proto::{DeviceInfo, Permissions, Platform};
use serde::{Deserialize, Serialize};

const FILE: &str = "devices.toml";

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct PairedDevice {
    pub id: String,
    pub name: String,
    pub platform: Platform,
    /// SHA-256 of the device certificate, hex.
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_addr: Option<String>,
    #[serde(default)]
    pub paired_at_ms: u64,
    #[serde(default)]
    pub perms: Permissions,
}

impl PairedDevice {
    pub fn info(&self) -> DeviceInfo {
        DeviceInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            platform: self.platform,
            app_version: String::new(),
        }
    }

    pub fn fingerprint_bytes(&self) -> Result<[u8; 32]> {
        fingerprint_from_hex(&self.fingerprint)
    }
}

#[derive(Serialize, Deserialize, Default)]
struct TrustFile {
    #[serde(default, rename = "device")]
    devices: Vec<PairedDevice>,
}

pub struct TrustStore {
    path: PathBuf,
    devices: Vec<PairedDevice>,
}

impl TrustStore {
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE);
        let devices = if path.exists() {
            let text = std::fs::read_to_string(&path)?;
            toml::from_str::<TrustFile>(&text).with_context(|| format!("reading {}", path.display()))?.devices
        } else {
            Vec::new()
        };
        Ok(Self { path, devices })
    }

    pub fn save(&self) -> Result<()> {
        let file = TrustFile { devices: self.devices.clone() };
        write_atomic(&self.path, toml::to_string_pretty(&file)?.as_bytes())
    }

    pub fn list(&self) -> &[PairedDevice] {
        &self.devices
    }

    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&PairedDevice> {
        self.devices.iter().find(|d| d.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut PairedDevice> {
        self.devices.iter_mut().find(|d| d.id == id)
    }

    pub fn by_fingerprint(&self, fp: &[u8; 32]) -> Option<&PairedDevice> {
        self.devices.iter().find(|d| d.fingerprint_bytes().map(|f| &f == fp).unwrap_or(false))
    }

    /// Adds the device, or replaces the entry with the same id.
    pub fn upsert(&mut self, device: PairedDevice) {
        match self.devices.iter_mut().find(|d| d.id == device.id) {
            Some(existing) => *existing = device,
            None => self.devices.push(device),
        }
    }

    pub fn remove(&mut self, id: &str) -> Option<PairedDevice> {
        let i = self.devices.iter().position(|d| d.id == id)?;
        Some(self.devices.remove(i))
    }

    /// Finds a paired device by exact id, id prefix or name (case-insensitive).
    pub fn resolve(&self, query: &str) -> Result<&PairedDevice> {
        if let Some(d) = self.get(query) {
            return Ok(d);
        }
        let q = query.to_lowercase();
        let hits: Vec<&PairedDevice> =
            self.devices.iter().filter(|d| d.id.starts_with(&q) || d.name.to_lowercase() == q).collect();
        match hits.len() {
            1 => Ok(hits[0]),
            0 => anyhow::bail!("no paired device matches \"{query}\""),
            _ => anyhow::bail!("\"{query}\" matches more than one paired device; use its id"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ic_net::util::{hex, random_u64, sha256};

    fn dev(id: &str, name: &str) -> PairedDevice {
        PairedDevice {
            id: id.into(),
            name: name.into(),
            platform: Platform::Android,
            fingerprint: hex(&sha256(id.as_bytes())),
            last_addr: None,
            paired_at_ms: 1,
            perms: Permissions::default(),
        }
    }

    #[test]
    fn save_load_resolve() {
        let dir = std::env::temp_dir().join(format!("ic-trust-{}", random_u64()));
        let mut t = TrustStore::load(&dir).unwrap();
        assert!(t.is_empty());
        t.upsert(dev("aaaa1111", "Phone"));
        t.upsert(dev("bbbb2222", "Laptop"));
        t.save().unwrap();

        let t = TrustStore::load(&dir).unwrap();
        assert_eq!(t.list().len(), 2);
        assert_eq!(t.resolve("phone").unwrap().id, "aaaa1111");
        assert_eq!(t.resolve("bbbb").unwrap().name, "Laptop");
        assert!(t.resolve("cccc").is_err());
        assert!(t.by_fingerprint(&sha256(b"aaaa1111")).is_some());
        let _ = std::fs::remove_dir_all(dir);
    }
}
