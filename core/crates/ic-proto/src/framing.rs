//! Length-prefixed `postcard` frames on any async byte stream:
//! `u32` little-endian length, then that many bytes.

use anyhow::{ensure, Result};
use serde::{de::DeserializeOwned, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::MAX_FRAME_BYTES;

pub async fn write_frame<W, T>(w: &mut W, value: &T) -> Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let bytes = crate::encode(value)?;
    ensure!(bytes.len() <= MAX_FRAME_BYTES, "frame too large ({} bytes)", bytes.len());
    let mut buf = Vec::with_capacity(4 + bytes.len());
    buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    buf.extend_from_slice(&bytes);
    w.write_all(&buf).await?;
    w.flush().await?;
    Ok(())
}

/// Reads one frame without decoding it. Errors only on I/O problems or an
/// oversized frame, so callers can skip messages they can't decode (newer peers).
pub async fn read_raw<R>(r: &mut R) -> Result<Vec<u8>>
where
    R: AsyncRead + Unpin,
{
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let len = u32::from_le_bytes(len) as usize;
    ensure!(len <= MAX_FRAME_BYTES, "peer sent an oversized frame ({len} bytes)");
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(buf)
}

pub async fn read_frame<R, T>(r: &mut R) -> Result<T>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let raw = read_raw(r).await?;
    Ok(crate::decode(&raw)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClipText, Msg};

    #[tokio::test]
    async fn frames_round_trip_over_a_pipe() {
        let (mut a, mut b) = tokio::io::duplex(64 * 1024);
        let m = Msg::Clip(ClipText { id: 1, text: "x".repeat(10_000), ts_ms: 2 });
        write_frame(&mut a, &m).await.unwrap();
        write_frame(&mut a, &Msg::Ping).await.unwrap();
        let got: Msg = read_frame(&mut b).await.unwrap();
        assert_eq!(got, m);
        let got: Msg = read_frame(&mut b).await.unwrap();
        assert_eq!(got, Msg::Ping);
    }

    #[tokio::test]
    async fn rejects_oversized_frames() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&((MAX_FRAME_BYTES as u32) + 1).to_le_bytes()).await.unwrap();
        let r: Result<Msg> = read_frame(&mut b).await;
        assert!(r.is_err());
    }
}
