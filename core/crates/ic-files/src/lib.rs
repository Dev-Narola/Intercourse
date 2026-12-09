//! File transfer pieces (architecture doc §10.2):
//! - which files a list of paths expands to (folders keep their structure);
//! - safe names on the receiving side (no `..`, no absolute paths, no Windows
//!   reserved names or characters);
//! - the per-file stream: a header frame, exactly `size` raw bytes, then the
//!   32-byte BLAKE3 hash of those bytes. Data lands in `name.part` and is only
//!   renamed into place once the hash matches.

use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, ensure, Context, Result};
use ic_proto::framing::write_frame;
use ic_proto::{FileEntry, FileStreamHeader, StreamHeader};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const CHUNK: usize = 64 * 1024;
pub const MAX_FILES: usize = 10_000;
const MAX_DEPTH: usize = 32;
const MAX_COMPONENT_CHARS: usize = 200;
/// QUIC stream error code: the sender couldn't read the file.
const SEND_FAILED: u32 = 0x46;

/// One file to send.
#[derive(Debug, Clone)]
pub struct Outgoing {
    pub source: Source,
    pub entry: FileEntry,
}

/// Where a file's bytes come from.
#[derive(Debug, Clone)]
pub enum Source {
    Path(PathBuf),
    /// A file the caller already opened. Android apps get files from other
    /// apps as open descriptors, and opening them again by path is refused.
    Open(Arc<std::fs::File>),
}

impl Source {
    async fn open(&self, name: &str) -> Result<tokio::fs::File> {
        match self {
            Source::Path(p) => {
                tokio::fs::File::open(p).await.with_context(|| format!("can't open {}", p.display()))
            }
            Source::Open(file) => {
                let mut f = file.try_clone().with_context(|| format!("can't read {name}"))?;
                f.seek(SeekFrom::Start(0)).with_context(|| format!("can't read {name}"))?;
                Ok(tokio::fs::File::from_std(f))
            }
        }
    }
}

/// Expands files and folders into the files to send. A folder's own name
/// becomes the top of each `rel_path`. Links and special files are skipped.
pub fn collect(paths: &[PathBuf]) -> Result<Vec<Outgoing>> {
    let mut out = Vec::new();
    for p in paths {
        let meta = std::fs::metadata(p).with_context(|| format!("can't open {}", p.display()))?;
        let name = p
            .file_name()
            .with_context(|| format!("{} has no file name", p.display()))?
            .to_string_lossy()
            .to_string();
        if meta.is_dir() {
            walk(p, &name, 1, &mut out)?;
        } else if meta.is_file() {
            out.push(Outgoing {
                source: Source::Path(p.clone()),
                entry: FileEntry { name: name.clone(), rel_path: name, size: meta.len() },
            });
        }
        ensure!(out.len() <= MAX_FILES, "too many files (the limit is {MAX_FILES})");
    }
    ensure!(!out.is_empty(), "there is nothing to send (empty folder?)");
    Ok(out)
}

/// Files the caller already opened, with the names to send them under.
pub fn collect_open(items: Vec<(std::fs::File, String)>) -> Result<Vec<Outgoing>> {
    ensure!(items.len() <= MAX_FILES, "too many files (the limit is {MAX_FILES})");
    let mut out = Vec::with_capacity(items.len());
    for (file, name) in items {
        let meta = file.metadata().with_context(|| format!("can't read {name}"))?;
        ensure!(meta.is_file(), "{name} isn't a file");
        let name = name.rsplit(['/', '\\']).next().unwrap_or(&name).trim().to_string();
        let name = if name.is_empty() { "file".to_string() } else { name };
        out.push(Outgoing {
            source: Source::Open(Arc::new(file)),
            entry: FileEntry { name: name.clone(), rel_path: name, size: meta.len() },
        });
    }
    ensure!(!out.is_empty(), "there is nothing to send");
    Ok(out)
}

fn walk(dir: &Path, rel: &str, depth: usize, out: &mut Vec<Outgoing>) -> Result<()> {
    ensure!(depth <= MAX_DEPTH, "folders are nested too deeply");
    let mut entries = std::fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let kind = e.file_type()?;
        let name = e.file_name().to_string_lossy().to_string();
        let child = format!("{rel}/{name}");
        if kind.is_dir() {
            walk(&e.path(), &child, depth + 1, out)?;
        } else if kind.is_file() {
            out.push(Outgoing {
                source: Source::Path(e.path()),
                entry: FileEntry { name, rel_path: child, size: e.metadata()?.len() },
            });
        }
        if out.len() > MAX_FILES {
            bail!("too many files (the limit is {MAX_FILES})");
        }
    }
    Ok(())
}

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn sanitize_component(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s == "." || s == ".." {
        return None;
    }
    let mut c: String =
        s.chars().map(|ch| if ch.is_control() || "<>:\"/\\|?*".contains(ch) { '_' } else { ch }).collect();
    while c.ends_with('.') || c.ends_with(' ') {
        c.pop();
    }
    if c.is_empty() {
        return None;
    }
    let stem = c.split('.').next().unwrap_or("").to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        c.insert(0, '_');
    }
    if c.chars().count() > MAX_COMPONENT_CHARS {
        c = c.chars().take(MAX_COMPONENT_CHARS).collect();
    }
    Some(c)
}

/// Turns a sender-supplied relative path into a safe relative path, or `None`
/// if nothing usable is left. Never contains `..`, a root or a drive.
pub fn sanitize_rel_path(rel: &str) -> Option<PathBuf> {
    let parts: Vec<String> = rel.split(['/', '\\']).filter_map(sanitize_component).collect();
    if parts.is_empty() || parts.len() > MAX_DEPTH {
        return None;
    }
    Some(parts.iter().collect())
}

/// `path`, or `name (1).ext`, `name (2).ext`… if it already exists.
pub fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    (1..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).expect("some name is free")
}

/// Where a file is written while it arrives.
pub fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_os_string();
    s.push(".part");
    PathBuf::from(s)
}

/// Sends one file on its own stream. `progress` gets byte counts as they go.
/// If the file can't be read, the stream is reset, so the receiver hears it
/// failed rather than seeing it end early.
pub async fn send_file(
    send: &mut quinn::SendStream,
    header: &FileStreamHeader,
    file: &Outgoing,
    progress: &mut (dyn FnMut(u64) + Send),
) -> Result<()> {
    let result = send_bytes(send, header, file, progress).await;
    if result.is_err() {
        let _ = send.reset(quinn::VarInt::from_u32(SEND_FAILED));
    }
    result
}

async fn send_bytes(
    send: &mut quinn::SendStream,
    header: &FileStreamHeader,
    file: &Outgoing,
    progress: &mut (dyn FnMut(u64) + Send),
) -> Result<()> {
    let name = &file.entry.rel_path;
    let mut f = file.source.open(name).await?;
    write_frame(send, &StreamHeader::File(header.clone())).await?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    let mut left = header.size;
    while left > 0 {
        let want = (left as usize).min(CHUNK);
        let n = f.read(&mut buf[..want]).await.with_context(|| format!("can't read {name}"))?;
        ensure!(n > 0, "{name} got shorter while it was being sent");
        hasher.update(&buf[..n]);
        send.write_all(&buf[..n]).await?;
        left -= n as u64;
        progress(n as u64);
    }
    send.write_all(hasher.finalize().as_bytes()).await?;
    send.finish()?;
    Ok(())
}

/// Receives one file's bytes into `part` and checks the hash. On error the
/// caller deletes `part`.
pub async fn receive_file(
    recv: &mut quinn::RecvStream,
    part: &Path,
    size: u64,
    progress: &mut (dyn FnMut(u64) + Send),
) -> Result<()> {
    if let Some(dir) = part.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let mut f =
        tokio::fs::File::create(part).await.with_context(|| format!("can't create {}", part.display()))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    let mut left = size;
    while left > 0 {
        let want = (left as usize).min(CHUNK);
        let n = match recv.read(&mut buf[..want]).await {
            Ok(Some(n)) => n,
            Ok(None) => bail!("the sender stopped early"),
            Err(quinn::ReadError::Reset(code)) if code == quinn::VarInt::from_u32(SEND_FAILED) => {
                bail!("the sender couldn't read the file")
            }
            Err(e) => return Err(e.into()),
        };
        hasher.update(&buf[..n]);
        f.write_all(&buf[..n]).await?;
        left -= n as u64;
        progress(n as u64);
    }
    let mut theirs = [0u8; 32];
    recv.read_exact(&mut theirs).await.context("the checksum didn't arrive")?;
    f.flush().await?;
    f.sync_all().await?;
    drop(f);
    ensure!(hasher.finalize().as_bytes() == &theirs, "the file arrived damaged (checksum mismatch)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_safe() {
        let p = |s: &str| sanitize_rel_path(s).map(|p| p.to_string_lossy().replace('\\', "/"));
        assert_eq!(p("a.txt").as_deref(), Some("a.txt"));
        assert_eq!(p("dir/sub/a.txt").as_deref(), Some("dir/sub/a.txt"));
        assert_eq!(p("../../etc/passwd").as_deref(), Some("etc/passwd"));
        assert_eq!(p("/abs/path").as_deref(), Some("abs/path"));
        assert_eq!(p("C:\\Windows\\x.dll").as_deref(), Some("C_/Windows/x.dll"));
        assert_eq!(p("CON.txt").as_deref(), Some("_CON.txt"));
        assert_eq!(p("what?.txt").as_deref(), Some("what_.txt"));
        assert_eq!(p("trailing. ").as_deref(), Some("trailing"));
        assert_eq!(p("a\u{0}b").as_deref(), Some("a_b"));
        assert!(p("..").is_none());
        assert!(p("/").is_none());
        assert!(p("").is_none());
    }

    #[test]
    fn unique_and_part_names() {
        let dir = std::env::temp_dir().join(format!("ic-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("photo.jpg");
        assert_eq!(unique_path(&a), a);
        std::fs::write(&a, b"x").unwrap();
        assert_eq!(unique_path(&a), dir.join("photo (1).jpg"));
        assert_eq!(part_path(&a), dir.join("photo.jpg.part"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn collect_keeps_folder_structure() {
        let root = std::env::temp_dir().join(format!("ic-collect-{}", std::process::id()));
        let top = root.join("Trip");
        std::fs::create_dir_all(top.join("day1")).unwrap();
        std::fs::write(top.join("notes.txt"), b"hi").unwrap();
        std::fs::write(top.join("day1").join("a.jpg"), b"abc").unwrap();
        let single = root.join("single.bin");
        std::fs::write(&single, b"1234").unwrap();

        let got = collect(&[top.clone(), single]).unwrap();
        let rels: Vec<(&str, u64)> = got.iter().map(|o| (o.entry.rel_path.as_str(), o.entry.size)).collect();
        assert_eq!(rels, [("Trip/day1/a.jpg", 3), ("Trip/notes.txt", 2), ("single.bin", 4)]);
        assert!(collect(&[root.join("missing")]).is_err());
        let _ = std::fs::remove_dir_all(root);
    }
}
