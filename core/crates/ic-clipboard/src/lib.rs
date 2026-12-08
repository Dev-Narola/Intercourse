//! Clipboard sync: only the latest copied text, never a history or a queue
//! (PRD F1). A device that is offline when you copy simply misses that copy.
//!
//! Rules kept here so every platform behaves the same:
//! - plain text only, 1 byte to 1 MB;
//! - line endings travel as `\n` (platform backends convert);
//! - echo suppression: text we just received (or just sent) isn't sent again
//!   when the OS reports the clipboard change it caused.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use anyhow::Result;
use ic_proto::{ClipText, MAX_CLIP_BYTES};

/// Writes to the local clipboard. Implemented per platform.
pub trait ClipboardBackend: Send + Sync {
    /// Replace the clipboard with `text` (`\n` line endings).
    fn set_text(&self, text: &str) -> Result<()>;
}

fn hash(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// Accepts text worth syncing.
fn acceptable(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_CLIP_BYTES
}

#[derive(Default)]
pub struct ClipSync {
    /// Hash of what is on the clipboard as far as sync is concerned.
    current: Option<u64>,
    next_id: u64,
}

impl ClipSync {
    pub fn new() -> Self {
        Self::default()
    }

    /// The user copied `text` here. Returns the message to send to peers, or
    /// `None` if it shouldn't be sent (empty, too big, or an echo).
    pub fn local_copy(&mut self, text: &str, now_ms: u64) -> Option<ClipText> {
        if !acceptable(text) {
            return None;
        }
        let h = hash(text);
        if self.current == Some(h) {
            return None;
        }
        self.current = Some(h);
        self.next_id = self.next_id.wrapping_add(1);
        Some(ClipText { id: self.next_id, text: text.to_string(), ts_ms: now_ms })
    }

    /// A peer copied something. Returns the text to put on our clipboard, or
    /// `None` if it's already there or not acceptable.
    pub fn remote(&mut self, clip: &ClipText) -> Option<String> {
        if !acceptable(&clip.text) {
            return None;
        }
        let h = hash(&clip.text);
        if self.current == Some(h) {
            return None;
        }
        self.current = Some(h);
        Some(clip.text.clone())
    }
}

/// `\r\n` → `\n` (what goes on the wire).
pub fn to_wire(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// `\n` → `\r\n` (for Windows), without doubling existing `\r\n`.
pub fn to_crlf(text: &str) -> String {
    to_wire(text).replace('\n', "\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_copy_then_its_echo_is_ignored() {
        let mut s = ClipSync::new();
        let m = s.local_copy("hello", 1).expect("first copy is sent");
        assert_eq!(m.text, "hello");
        assert!(s.local_copy("hello", 2).is_none(), "OS echo of the same text");
        assert!(s.local_copy("world", 3).is_some());
    }

    #[test]
    fn remote_text_is_applied_once_and_not_sent_back() {
        let mut s = ClipSync::new();
        let clip = ClipText { id: 9, text: "from phone".into(), ts_ms: 5 };
        assert_eq!(s.remote(&clip).as_deref(), Some("from phone"));
        assert!(s.remote(&clip).is_none(), "duplicate delivery");
        // Setting it locally makes the OS report a change: that must not echo.
        assert!(s.local_copy("from phone", 6).is_none());
    }

    #[test]
    fn limits() {
        let mut s = ClipSync::new();
        assert!(s.local_copy("", 1).is_none());
        let big = "x".repeat(MAX_CLIP_BYTES + 1);
        assert!(s.local_copy(&big, 1).is_none());
        let max = "x".repeat(MAX_CLIP_BYTES);
        assert!(s.local_copy(&max, 1).is_some());
    }

    #[test]
    fn line_endings() {
        assert_eq!(to_wire("a\r\nb\nc"), "a\nb\nc");
        assert_eq!(to_crlf("a\nb\r\nc"), "a\r\nb\r\nc");
    }
}
