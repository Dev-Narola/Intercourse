//! Windows clipboard backend.
//!
//! One small thread owns a hidden message-only window. It
//! - listens for copies with `AddClipboardFormatListener` (`WM_CLIPBOARDUPDATE`),
//!   skipping content that apps mark as private (password managers set
//!   `ExcludeClipboardContentFromMonitorProcessing` or
//!   `CanIncludeInClipboardHistory = 0`);
//! - writes text from other devices when asked, so the clipboard owner is our
//!   window and our own writes are easy to recognise and not sent back.

use std::cell::RefCell;
use std::sync::mpsc as std_mpsc;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use ic_clipboard::{to_crlf, to_wire, ClipboardBackend};
use ic_proto::MAX_CLIP_BYTES;
use tokio::sync::mpsc::UnboundedSender;
use tracing::warn;
use windows_sys::Win32::Foundation::{GlobalFree, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardOwner,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, RemoveClipboardFormatListener,
    SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostMessageW, RegisterClassW,
    HWND_MESSAGE, MSG, WM_APP, WM_CLIPBOARDUPDATE, WNDCLASSW,
};

const CF_UNICODETEXT: u32 = 13;
const WM_APP_WRITE: u32 = WM_APP + 1;

pub struct WindowsClipboard {
    /// The window handle as an integer, so this type is Send + Sync.
    hwnd: isize,
    writes: Mutex<std_mpsc::Sender<String>>,
}

impl WindowsClipboard {
    /// Starts the clipboard thread. Text copied on this PC (`\n` line endings)
    /// is sent to `copies`.
    pub fn start(copies: UnboundedSender<String>) -> Result<Self> {
        let (ready_tx, ready_rx) = std_mpsc::channel::<Result<isize, String>>();
        let (write_tx, write_rx) = std_mpsc::channel::<String>();
        std::thread::Builder::new()
            .name("ic-clipboard".into())
            .stack_size(256 * 1024)
            // SAFETY: the thread owns its window and only touches it from this thread.
            .spawn(move || unsafe { thread_main(copies, write_rx, ready_tx) })?;
        let hwnd =
            ready_rx.recv().map_err(|_| anyhow!("clipboard thread exited"))?.map_err(|e| anyhow!(e))?;
        Ok(Self { hwnd, writes: Mutex::new(write_tx) })
    }
}

impl ClipboardBackend for WindowsClipboard {
    fn set_text(&self, text: &str) -> Result<()> {
        self.writes.lock().unwrap().send(to_crlf(text)).map_err(|_| anyhow!("clipboard thread stopped"))?;
        // SAFETY: posting to a window owned by our own live thread.
        if unsafe { PostMessageW(self.hwnd as HWND, WM_APP_WRITE, 0, 0) } == 0 {
            bail!("could not reach the clipboard thread: {}", std::io::Error::last_os_error());
        }
        Ok(())
    }
}

struct ThreadState {
    copies: UnboundedSender<String>,
    writes: std_mpsc::Receiver<String>,
    fmt_exclude: u32,
    fmt_history: u32,
    fmt_cloud: u32,
}

thread_local! {
    static STATE: RefCell<Option<ThreadState>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn thread_main(
    copies: UnboundedSender<String>,
    writes: std_mpsc::Receiver<String>,
    ready: std_mpsc::Sender<Result<isize, String>>,
) {
    let class = wide("IntercourseClipboard");
    let hinst = GetModuleHandleW(std::ptr::null());
    let mut wc: WNDCLASSW = std::mem::zeroed();
    wc.lpfnWndProc = Some(wndproc);
    wc.hInstance = hinst;
    wc.lpszClassName = class.as_ptr();
    RegisterClassW(&wc); // fails harmlessly if already registered
    let hwnd = CreateWindowExW(
        0,
        class.as_ptr(),
        class.as_ptr(),
        0,
        0,
        0,
        0,
        0,
        HWND_MESSAGE,
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        let _ = ready.send(Err(format!("CreateWindowExW failed: {}", std::io::Error::last_os_error())));
        return;
    }
    if AddClipboardFormatListener(hwnd) == 0 {
        let _ = ready
            .send(Err(format!("AddClipboardFormatListener failed: {}", std::io::Error::last_os_error())));
        return;
    }
    STATE.with(|s| {
        *s.borrow_mut() = Some(ThreadState {
            copies,
            writes,
            fmt_exclude: RegisterClipboardFormatW(
                wide("ExcludeClipboardContentFromMonitorProcessing").as_ptr(),
            ),
            fmt_history: RegisterClipboardFormatW(wide("CanIncludeInClipboardHistory").as_ptr()),
            fmt_cloud: RegisterClipboardFormatW(wide("CanUploadToCloudClipboard").as_ptr()),
        })
    });
    let _ = ready.send(Ok(hwnd as isize));

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        DispatchMessageW(&msg);
    }
    RemoveClipboardFormatListener(hwnd);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            on_update(hwnd);
            0
        }
        WM_APP_WRITE => {
            on_write(hwnd);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Closes the clipboard when dropped.
struct Opened;

impl Drop for Opened {
    fn drop(&mut self) {
        // SAFETY: only created after a successful OpenClipboard on this thread.
        unsafe { CloseClipboard() };
    }
}

/// Another app may hold the clipboard for a moment; retry briefly.
unsafe fn open(hwnd: HWND) -> Option<Opened> {
    for _ in 0..10 {
        if OpenClipboard(hwnd) != 0 {
            return Some(Opened);
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    None
}

unsafe fn on_update(hwnd: HWND) {
    if GetClipboardOwner() == hwnd {
        return; // our own write
    }
    STATE.with(|s| {
        let s = s.borrow();
        let Some(st) = s.as_ref() else { return };
        if let Some(text) = read_text(hwnd, st) {
            let _ = st.copies.send(to_wire(&text));
        }
    });
}

unsafe fn read_text(hwnd: HWND, st: &ThreadState) -> Option<String> {
    let _open = open(hwnd)?;
    if st.fmt_exclude != 0 && IsClipboardFormatAvailable(st.fmt_exclude) != 0 {
        return None;
    }
    if dword_is_zero(st.fmt_history) || dword_is_zero(st.fmt_cloud) {
        return None;
    }
    if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
        return None;
    }
    let h = GetClipboardData(CF_UNICODETEXT);
    if h.is_null() {
        return None;
    }
    let bytes = GlobalSize(h);
    // UTF-16 needs at most 4 bytes per UTF-8 byte of text; anything bigger is over the limit.
    if !(2..=(MAX_CLIP_BYTES + 1) * 4).contains(&bytes) {
        return None;
    }
    let p = GlobalLock(h) as *const u16;
    if p.is_null() {
        return None;
    }
    let units = std::slice::from_raw_parts(p, bytes / 2);
    let len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    let text = String::from_utf16_lossy(&units[..len]);
    GlobalUnlock(h);
    Some(text)
}

/// True if the clipboard carries `fmt` as a DWORD equal to 0.
unsafe fn dword_is_zero(fmt: u32) -> bool {
    if fmt == 0 || IsClipboardFormatAvailable(fmt) == 0 {
        return false;
    }
    let h = GetClipboardData(fmt);
    if h.is_null() || GlobalSize(h) < 4 {
        return false;
    }
    let p = GlobalLock(h) as *const u32;
    if p.is_null() {
        return false;
    }
    let v = std::ptr::read_unaligned(p);
    GlobalUnlock(h);
    v == 0
}

unsafe fn on_write(hwnd: HWND) {
    STATE.with(|s| {
        let s = s.borrow();
        let Some(st) = s.as_ref() else { return };
        // Only the newest text matters.
        let mut latest = None;
        while let Ok(t) = st.writes.try_recv() {
            latest = Some(t);
        }
        if let Some(text) = latest {
            if let Err(e) = write_text(hwnd, &text) {
                warn!("could not set the clipboard: {e:#}");
            }
        }
    });
}

unsafe fn write_text(hwnd: HWND, text: &str) -> Result<()> {
    let units = wide(text);
    let _open = open(hwnd).ok_or_else(|| anyhow!("the clipboard is busy"))?;
    if EmptyClipboard() == 0 {
        bail!("EmptyClipboard failed: {}", std::io::Error::last_os_error());
    }
    let h = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2);
    if h.is_null() {
        bail!("out of memory");
    }
    let p = GlobalLock(h) as *mut u16;
    if p.is_null() {
        GlobalFree(h);
        bail!("GlobalLock failed");
    }
    std::ptr::copy_nonoverlapping(units.as_ptr(), p, units.len());
    GlobalUnlock(h);
    if SetClipboardData(CF_UNICODETEXT, h).is_null() {
        GlobalFree(h);
        bail!("SetClipboardData failed: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Touches the real clipboard (restores text afterwards).
    /// Run with: cargo test -p ic-platform-windows -- --ignored
    #[tokio::test]
    #[ignore = "uses the real system clipboard"]
    async fn a_copy_made_elsewhere_is_reported_and_own_writes_are_not() {
        let (tx_a, mut rx_a) = tokio::sync::mpsc::unbounded_channel();
        let (tx_b, mut rx_b) = tokio::sync::mpsc::unbounded_channel();
        let a = WindowsClipboard::start(tx_a).unwrap();
        let b = WindowsClipboard::start(tx_b).unwrap(); // stands in for "another app"
        let saved = current_text();

        b.set_text("line one\nline two").unwrap();
        let got = tokio::time::timeout(Duration::from_secs(5), rx_a.recv()).await.unwrap().unwrap();
        assert_eq!(got, "line one\nline two", "CRLF on Windows, LF on the wire");
        // b wrote it, so b must not report it as a copy.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(rx_b.try_recv().is_err());

        if let Some(t) = saved {
            a.set_text(&to_wire(&t)).unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    fn current_text() -> Option<String> {
        unsafe {
            let _open = open(std::ptr::null_mut())?;
            let h = GetClipboardData(CF_UNICODETEXT);
            if h.is_null() {
                return None;
            }
            let p = GlobalLock(h) as *const u16;
            if p.is_null() {
                return None;
            }
            let units = std::slice::from_raw_parts(p, GlobalSize(h) / 2);
            let len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
            let t = String::from_utf16_lossy(&units[..len]);
            GlobalUnlock(h);
            Some(t)
        }
    }
}
