//! Sharing this PC's mouse and keyboard (PRD F2), and being controlled.
//!
//! **Capture** ([`start_capture`]): low-level mouse and keyboard hooks on a
//! thread of their own. Normally they only watch for the cursor reaching a
//! side edge of the desktop. While the mouse is on another device they
//! swallow everything: the cursor waits in the middle of the main screen
//! (hidden under a 1-pixel window with no cursor), each move is measured from
//! there, and keys and buttons go to the core. The hooks must answer within
//! a fraction of a second or Windows drops them, so they never block.
//!
//! **Injection** ([`SendInputInjector`]): `SendInput`, with keys by scan code
//! so the keyboard layout of this PC applies. Windows of programs running as
//! administrator ignore it (the core isn't elevated).
//!
//! While another device's cursor is here, the first use of this PC's own
//! mouse is reported ([`LocalInput::Active`]) so that device's mouse goes
//! back to it. And where another device left the cursor at a side edge, this
//! PC's own mouse must move away from the edge before pushing on it counts:
//! a nudge of the touchpad there isn't a push on to the next device.
//!
//! While the pointer was last used on another device, the keyboard types
//! there ([`InputCapture::set_keys_away`]): keys are swallowed and go to the
//! core, the mouse stays free, and its first real use (a click, the wheel or
//! a few pixels of movement, not a twitch) brings the typing back.
//!
//! A game holding the pointer (hidden, kept in its window) gets mouse motion
//! ([`InputEvent::MoveBy`], relative `SendInput`) rather than positions, so
//! its view turns without end.

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use ic_core::input::{Hotkey, InputCapture, InputInjector, LocalInput};

use crate::lockscreen::LockScreen;
use ic_proto::{InputEvent, MouseButton, ScreenInfo};
use tokio::sync::mpsc::UnboundedSender;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardLayout, SendInput, ToUnicodeEx, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClipCursor, GetCursorInfo,
    GetCursorPos, GetForegroundWindow, GetMessageW, GetShellWindow, GetSystemMetrics, GetWindowRect,
    GetWindowThreadProcessId, PostThreadMessageW, RegisterClassW, SetCursor, SetCursorPos,
    SetLayeredWindowAttributes, SetWindowPos, SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx, CURSORINFO,
    CURSOR_SHOWING, HWND_TOPMOST, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, LLKHF_UP, LLMHF_INJECTED,
    LWA_ALPHA, MSG, MSLLHOOKSTRUCT, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_XBUTTONDOWN, WM_XBUTTONUP,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// Edge pushes reported at most this often.
const EDGE_EVERY: Duration = Duration::from_millis(120);

/// This PC's own mouse counts as used when it moves this many pixels
/// within [`NUDGE_WITHIN`] (a twitch of the desk doesn't).
const NUDGE_PX: i32 = 4;
const NUDGE_WITHIN: Duration = Duration::from_millis(300);

/// This PC's whole desktop (all monitors): left, top, width, height.
pub fn virtual_screen() -> (i32, i32, u32, u32) {
    // SAFETY: plain queries.
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as u32,
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as u32,
        )
    }
}

/// This PC's screen as the other devices need it.
pub fn screen_info() -> ScreenInfo {
    let (_, _, width, height) = virtual_screen();
    // SAFETY: plain query (Windows 10 1607+).
    let dpi = unsafe { GetDpiForSystem() }.max(48);
    ScreenInfo { width, height, scale_pct: (dpi * 100 / 96) as u16 }
}

// ----- capture ----------------------------------------------------------------

/// What the hooks share with the rest of the process.
struct Shared {
    captured: AtomicBool,
    /// Where the real cursor waits while captured.
    park: Mutex<(i32, i32)>,
    tx: UnboundedSender<LocalInput>,
    /// The 1-pixel window that hides the parked cursor.
    blank: AtomicIsize,
    /// The keyboard types on another device (the mouse stays here).
    keys_away: AtomicBool,
    /// Treat injected input as real (automated tests only).
    test: bool,
}

static SHARED: OnceLock<Shared> = OnceLock::new();

/// Another device's cursor is here and this PC's own mouse hasn't been used
/// since it came: the next use is reported as [`LocalInput::Active`].
static CONTROLLED: AtomicBool = AtomicBool::new(false);

/// Another device put the cursor where it is: edge pushes don't count until
/// this PC's own mouse has moved it away from the side edges.
static EDGE_HOLD: AtomicBool = AtomicBool::new(false);

thread_local! {
    static LAST_EDGE: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Where the cursor was at the last mouse event (any, injected too).
    static LAST_PT: Cell<Option<(i32, i32)>> = const { Cell::new(None) };
    /// Movement of this PC's own mouse adding up, and since when.
    static NUDGE: Cell<(i32, Option<Instant>)> = const { Cell::new((0, None)) };
    static MODS: Cell<Mods> = const { Cell::new(Mods::NONE) };
    /// A hotkey's key is down: swallow its key up too.
    static HOTKEY_KEY: Cell<Option<u32>> = const { Cell::new(None) };
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Mods {
    ctrl: bool,
    alt: bool,
    shift: bool,
    altgr: bool,
    caps: bool,
}

impl Mods {
    const NONE: Mods = Mods { ctrl: false, alt: false, shift: false, altgr: false, caps: false };
}

/// The running hooks. Dropping it removes them.
pub struct HookCapture {
    thread: u32,
}

/// Starts watching this PC's mouse and keyboard. Edge pushes and, while
/// captured, all input go to `tx`.
pub fn start_capture(tx: UnboundedSender<LocalInput>) -> Result<HookCapture> {
    let test = std::env::var_os("IC_INPUT_TEST").is_some();
    let shared = Shared {
        captured: AtomicBool::new(false),
        park: Mutex::new((0, 0)),
        tx,
        blank: AtomicIsize::new(0),
        keys_away: AtomicBool::new(false),
        test,
    };
    if SHARED.set(shared).is_err() {
        bail!("the input hooks are already running");
    }
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("ic-input-hooks".into()).spawn(move || {
        // SAFETY: hooks and a window owned by this thread, which pumps messages until WM_QUIT.
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
            let module = GetModuleHandleW(std::ptr::null());
            let blank = make_blank_window(module);
            if let Some(s) = SHARED.get() {
                s.blank.store(blank as isize, Ordering::Relaxed);
            }
            let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0);
            let keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), module, 0);
            let ok = !mouse.is_null() && !keys.is_null();
            let _ = ready_tx.send(ok.then(|| GetCurrentThreadId()));
            if ok {
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    DispatchMessageW(&msg);
                }
            }
            if let Some(s) = SHARED.get() {
                s.captured.store(false, Ordering::Relaxed);
            }
            if !mouse.is_null() {
                UnhookWindowsHookEx(mouse);
            }
            if !keys.is_null() {
                UnhookWindowsHookEx(keys);
            }
        }
    })?;
    match ready_rx.recv() {
        Ok(Some(thread)) => Ok(HookCapture { thread }),
        _ => bail!("Windows refused the mouse and keyboard hooks"),
    }
}

impl Drop for HookCapture {
    fn drop(&mut self) {
        // SAFETY: asks the hook thread to stop.
        unsafe { PostThreadMessageW(self.thread, WM_QUIT, 0, 0) };
    }
}

impl InputCapture for HookCapture {
    fn set_captured(&self, captured: bool, at: Option<(i32, i32)>) {
        let Some(s) = SHARED.get() else { return };
        let blank = s.blank.load(Ordering::Relaxed) as HWND;
        // SAFETY: cursor and window calls with valid arguments; the window
        // belongs to the hook thread, which keeps pumping messages.
        unsafe {
            if captured {
                let park = (GetSystemMetrics(SM_CXSCREEN) / 2, GetSystemMetrics(SM_CYSCREEN) / 2);
                *s.park.lock().unwrap() = park;
                if !blank.is_null() {
                    SetWindowPos(
                        blank,
                        HWND_TOPMOST,
                        park.0 - 1,
                        park.1 - 1,
                        3,
                        3,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
                SetCursorPos(park.0, park.1);
                MODS.set(Mods::NONE);
                s.captured.store(true, Ordering::Relaxed);
            } else {
                s.captured.store(false, Ordering::Relaxed);
                if !blank.is_null() {
                    ShowWindow(blank, SW_HIDE);
                }
                if let Some((x, y)) = at {
                    SetCursorPos(x, y);
                }
            }
        }
    }

    fn screen(&self) -> (i32, i32, u32, u32) {
        virtual_screen()
    }

    fn set_keys_away(&self, away: bool) {
        if let Some(s) = SHARED.get() {
            s.keys_away.store(away, Ordering::Relaxed);
        }
    }
}

/// A tiny, almost transparent window with no cursor: parked on it, the
/// cursor disappears while the mouse is on another device.
unsafe fn make_blank_window(module: *mut core::ffi::c_void) -> HWND {
    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_SETCURSOR {
            SetCursor(std::ptr::null_mut());
            return 1;
        }
        DefWindowProcW(hwnd, msg, w, l)
    }
    let class: Vec<u16> = "IntercourseBlankCursor\0".encode_utf16().collect();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: module,
        lpszClassName: class.as_ptr(),
        ..std::mem::zeroed()
    };
    RegisterClassW(&wc);
    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class.as_ptr(),
        class.as_ptr(),
        WS_POPUP,
        0,
        0,
        3,
        3,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        module,
        std::ptr::null(),
    );
    if !hwnd.is_null() {
        SetLayeredWindowAttributes(hwnd, 0, 1, LWA_ALPHA);
    }
    hwnd
}

unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 {
        if let Some(s) = SHARED.get() {
            // SAFETY: Windows passes a valid MSLLHOOKSTRUCT for mouse hooks.
            let m = &*(l as *const MSLLHOOKSTRUCT);
            if on_mouse(s, w as u32, m) {
                return 1; // swallowed
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, w, l)
}

/// True: swallow the event.
fn on_mouse(s: &Shared, msg: u32, m: &MSLLHOOKSTRUCT) -> bool {
    let injected = m.flags & LLMHF_INJECTED != 0 && !s.test;
    if !s.captured.load(Ordering::Relaxed) {
        let watched = CONTROLLED.load(Ordering::Relaxed) || s.keys_away.load(Ordering::Relaxed);
        if !injected && watched && real_use(msg, m.pt) {
            let controlled = CONTROLLED.swap(false, Ordering::Relaxed);
            let away = s.keys_away.swap(false, Ordering::Relaxed); // typing here from now on
            if controlled || away {
                let _ = s.tx.send(LocalInput::Active); // before any edge push it makes
            }
        }
        LAST_PT.set(Some((m.pt.x, m.pt.y)));
        if msg == WM_MOUSEMOVE && !injected {
            check_edge(s, m.pt);
        }
        return false;
    }
    if injected {
        return false;
    }
    let wheel = ((m.mouseData >> 16) as u16 as i16) as i32;
    let ev = match msg {
        WM_MOUSEMOVE => {
            let park = *s.park.lock().unwrap();
            let (dx, dy) = (m.pt.x - park.0, m.pt.y - park.1);
            if dx == 0 && dy == 0 {
                return true;
            }
            LocalInput::Move { dx, dy }
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP => {
            LocalInput::Button { button: MouseButton::Left, down: msg == WM_LBUTTONDOWN }
        }
        WM_RBUTTONDOWN | WM_RBUTTONUP => {
            LocalInput::Button { button: MouseButton::Right, down: msg == WM_RBUTTONDOWN }
        }
        WM_MBUTTONDOWN | WM_MBUTTONUP => {
            LocalInput::Button { button: MouseButton::Middle, down: msg == WM_MBUTTONDOWN }
        }
        WM_XBUTTONDOWN | WM_XBUTTONUP => {
            let button =
                if (m.mouseData >> 16) & 0xffff == 2 { MouseButton::Forward } else { MouseButton::Back };
            LocalInput::Button { button, down: msg == WM_XBUTTONDOWN }
        }
        WM_MOUSEWHEEL => LocalInput::Wheel { dx: 0, dy: wheel },
        WM_MOUSEHWHEEL => LocalInput::Wheel { dx: wheel, dy: 0 },
        _ => return true,
    };
    let _ = s.tx.send(ev);
    true
}

/// A real use of this PC's own mouse, not a twitch: a button or the wheel,
/// or moves adding up to a few pixels within a moment.
fn real_use(msg: u32, pt: POINT) -> bool {
    if msg != WM_MOUSEMOVE {
        return true;
    }
    let Some((x, y)) = LAST_PT.get() else { return false };
    let step = (pt.x - x).abs() + (pt.y - y).abs();
    let now = Instant::now();
    let (sum, since) = match NUDGE.get() {
        (sum, Some(t)) if now - t < NUDGE_WITHIN => (sum + step, t),
        _ => (step, now),
    };
    if sum >= NUDGE_PX {
        NUDGE.set((0, None));
        true
    } else {
        NUDGE.set((sum, Some(since)));
        false
    }
}

fn check_edge(s: &Shared, pt: POINT) {
    let (l, t, w, h) = virtual_screen();
    let (w, h) = (w as i32, h as i32);
    if EDGE_HOLD.load(Ordering::Relaxed) {
        if pt.x > l + 1 && pt.x < l + w - 2 {
            EDGE_HOLD.store(false, Ordering::Relaxed);
        }
        return;
    }
    let right = pt.x >= l + w - 1;
    if !right && pt.x > l {
        return;
    }
    let now = Instant::now();
    if LAST_EDGE.get().is_some_and(|last| now - last < EDGE_EVERY) {
        return;
    }
    LAST_EDGE.set(Some(now));
    let frac = ((pt.y - t).clamp(0, h) as i64 * 1000 / i64::from(h.max(1))) as u16;
    let _ = s.tx.send(LocalInput::Edge { right, frac });
}

unsafe extern "system" fn key_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 {
        if let Some(s) = SHARED.get() {
            // SAFETY: Windows passes a valid KBDLLHOOKSTRUCT for keyboard hooks.
            let k = &*(l as *const KBDLLHOOKSTRUCT);
            if on_key(s, k) {
                return 1;
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, w, l)
}

const VK_SHIFT_L: u32 = 0xA0;
const VK_SHIFT_R: u32 = 0xA1;
const VK_CTRL_L: u32 = 0xA2;
const VK_CTRL_R: u32 = 0xA3;
const VK_ALT_L: u32 = 0xA4;
const VK_ALT_R: u32 = 0xA5;
const VK_CAPS: u32 = 0x14;

/// True: swallow the key.
fn on_key(s: &Shared, k: &KBDLLHOOKSTRUCT) -> bool {
    if k.flags & LLKHF_INJECTED != 0 && !s.test {
        return false;
    }
    let up = k.flags & LLKHF_UP != 0;
    // The mouse on another device, or the pointer last used there: keys go there.
    let captured = s.captured.load(Ordering::Relaxed) || s.keys_away.load(Ordering::Relaxed);
    let mut mods = MODS.get();
    match k.vkCode {
        VK_SHIFT_L | VK_SHIFT_R | 0x10 => mods.shift = !up,
        VK_CTRL_L | VK_CTRL_R | 0x11 => mods.ctrl = !up,
        VK_ALT_L | 0x12 => mods.alt = !up,
        VK_ALT_R => mods.altgr = !up,
        VK_CAPS if !up && captured => mods.caps = !mods.caps,
        _ => {}
    }
    if !captured {
        // Outside capture, the system tracks Caps Lock.
        // SAFETY: plain query.
        mods.caps = unsafe { GetKeyState(VK_CAPS as i32) } & 1 != 0;
    }
    MODS.set(mods);

    // Ctrl+Alt+Shift+Left/Right/H/Esc.
    if HOTKEY_KEY.get() == Some(k.vkCode) && up {
        HOTKEY_KEY.set(None);
        return true;
    }
    if !up && mods.ctrl && (mods.alt || mods.altgr) && mods.shift {
        let hotkey = match k.vkCode {
            0x25 => Some(Hotkey::Left),
            0x27 => Some(Hotkey::Right),
            0x48 | 0x1B => Some(Hotkey::Home),
            _ => None,
        };
        if let Some(h) = hotkey {
            HOTKEY_KEY.set(Some(k.vkCode));
            let _ = s.tx.send(LocalInput::Hotkey(h));
            return true;
        }
    }
    if !captured {
        return false;
    }
    let extended = k.flags & LLKHF_EXTENDED != 0;
    let Some(key) = scan_to_hid(k.scanCode as u16, extended) else { return true };
    let text = if up { None } else { typed_text(k.vkCode, k.scanCode, mods) };
    let _ = s.tx.send(LocalInput::Key { key, down: !up, text });
    true
}

/// What the key types on the current layout (for phones), if it types
/// something printable.
fn typed_text(vk: u32, scan: u32, mods: Mods) -> Option<String> {
    if (mods.ctrl || mods.alt) && !mods.altgr {
        return None; // a shortcut, not typing
    }
    let mut state = [0u8; 256];
    if mods.shift {
        state[0x10] = 0x80;
    }
    if mods.caps {
        state[VK_CAPS as usize] = 1;
    }
    if mods.altgr {
        state[0x11] = 0x80;
        state[0x12] = 0x80;
    }
    let mut buf = [0u16; 8];
    // SAFETY: valid buffers; flag 4 leaves the keyboard state (dead keys) alone.
    let n = unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut());
        ToUnicodeEx(
            vk,
            scan,
            state.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as i32,
            4,
            GetKeyboardLayout(thread),
        )
    };
    if n <= 0 {
        return None;
    }
    let text = String::from_utf16_lossy(&buf[..n as usize]);
    (!text.chars().any(char::is_control)).then_some(text)
}

// ----- injection ----------------------------------------------------------------

/// Puts another device's mouse and keyboard into this PC. While it's locked,
/// they go to the lock-screen helper instead (see [`crate::lockscreen`]).
#[derive(Default)]
pub struct SendInputInjector {
    held: Mutex<(HashSet<u16>, HashSet<MouseButton>)>,
    /// Always straight into Windows (the lock-screen agent itself).
    direct: bool,
    lock_screen: LockScreen,
}

/// The secure desktop (lock screen or an administrator prompt) takes input
/// now; checked at most this often.
static SECURE: AtomicBool = AtomicBool::new(false);
static SECURE_CHECKED: Mutex<Option<Instant>> = Mutex::new(None);
const SECURE_EVERY: Duration = Duration::from_millis(200);

fn on_secure_desktop() -> bool {
    let mut checked = SECURE_CHECKED.lock().unwrap();
    if checked.is_none_or(|t| t.elapsed() >= SECURE_EVERY) {
        *checked = Some(Instant::now());
        SECURE.store(crate::state::locked(), Ordering::Relaxed);
    }
    SECURE.load(Ordering::Relaxed)
}

impl SendInputInjector {
    /// Puts input straight into the desktop this thread is on.
    pub fn direct() -> Self {
        Self { direct: true, ..Self::default() }
    }
}

impl InputInjector for SendInputInjector {
    fn ready(&self) -> Result<()> {
        if !self.direct && on_secure_desktop() {
            return self.lock_screen.ready();
        }
        Ok(())
    }

    fn inject(&self, ev: &InputEvent) {
        if !self.direct {
            if on_secure_desktop() {
                self.lock_screen.send(ev);
                return;
            }
            self.lock_screen.close();
        }
        self.put(ev);
    }

    fn pointer_held(&self) -> bool {
        app_holds_pointer()
    }

    fn cursor_at(&self) -> Option<(u32, u32)> {
        let (l, t, w, h) = virtual_screen();
        let mut p = POINT { x: 0, y: 0 };
        // SAFETY: a valid out pointer.
        if unsafe { GetCursorPos(&mut p) } == 0 {
            return None;
        }
        Some(((p.x - l).clamp(0, w as i32 - 1) as u32, (p.y - t).clamp(0, h as i32 - 1) as u32))
    }
}

impl SendInputInjector {
    /// Into the desktop this thread is on, with `SendInput`.
    fn put(&self, ev: &InputEvent) {
        match ev {
            InputEvent::Enter { x, y } | InputEvent::Move { x, y } => {
                CONTROLLED.store(true, Ordering::Relaxed);
                EDGE_HOLD.store(true, Ordering::Relaxed);
                move_to(*x, *y);
            }
            InputEvent::MoveBy { dx, dy } => {
                CONTROLLED.store(true, Ordering::Relaxed);
                EDGE_HOLD.store(true, Ordering::Relaxed);
                // Relative: games reading raw mouse input get exactly this.
                send_mouse(*dx, *dy, 0, MOUSEEVENTF_MOVE);
            }
            InputEvent::Button { button, down } => {
                let mut held = self.held.lock().unwrap();
                if *down {
                    held.1.insert(*button);
                } else {
                    held.1.remove(button);
                }
                send_button(*button, *down);
            }
            InputEvent::Wheel { dx, dy } => {
                if *dy != 0 {
                    send_mouse(0, 0, *dy, MOUSEEVENTF_WHEEL);
                }
                if *dx != 0 {
                    send_mouse(0, 0, *dx, MOUSEEVENTF_HWHEEL);
                }
            }
            InputEvent::Key { key, down, .. } => {
                let mut held = self.held.lock().unwrap();
                if *down {
                    held.0.insert(*key);
                } else {
                    held.0.remove(key);
                }
                send_key(*key, *down);
            }
            InputEvent::Leave => {
                CONTROLLED.store(false, Ordering::Relaxed);
                let (keys, buttons) = std::mem::take(&mut *self.held.lock().unwrap());
                for k in keys {
                    send_key(k, false);
                }
                for b in buttons {
                    send_button(b, false);
                }
            }
        }
    }
}

/// Whether an app holds the pointer, the way games turn their view with the
/// mouse: the cursor is set to none (GLFW games such as Minecraft), or hidden
/// and kept inside a window or under a full-screen app. (A PC without a
/// mouse hides it too, but nothing keeps it in place there.)
fn app_holds_pointer() -> bool {
    // SAFETY: plain queries with valid, sized out structs.
    unsafe {
        let mut ci: CURSORINFO = std::mem::zeroed();
        ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) == 0 {
            return false;
        }
        let showing = ci.flags & CURSOR_SHOWING != 0;
        if showing {
            return ci.hCursor.is_null();
        }
        let mut clip: RECT = std::mem::zeroed();
        GetClipCursor(&mut clip);
        let (l, t, w, h) = virtual_screen();
        let clipped =
            clip.left > l || clip.top > t || clip.right < l + w as i32 || clip.bottom < t + h as i32;
        clipped || foreground_fills_its_screen()
    }
}

/// The window in front covers its whole monitor (a full-screen game).
unsafe fn foreground_fills_its_screen() -> bool {
    let fg = GetForegroundWindow();
    if fg.is_null() || fg == GetShellWindow() {
        return false;
    }
    let mut r: RECT = std::mem::zeroed();
    if GetWindowRect(fg, &mut r) == 0 {
        return false;
    }
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST), &mut mi) == 0 {
        return false;
    }
    let m = mi.rcMonitor;
    r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
}

fn send(input: INPUT) {
    // SAFETY: one valid INPUT.
    unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
}

fn send_mouse(dx: i32, dy: i32, data: i32, flags: u32) {
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: data as _, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    });
}

/// To (x, y) on this desktop (0, 0 = its top-left corner).
fn move_to(x: u32, y: u32) {
    let (_, _, w, h) = virtual_screen();
    let nx = ((f64::from(x.min(w - 1)) + 0.5) * 65536.0 / f64::from(w)) as i32;
    let ny = ((f64::from(y.min(h - 1)) + 0.5) * 65536.0 / f64::from(h)) as i32;
    send_mouse(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
}

fn send_button(button: MouseButton, down: bool) {
    let (flags, data) = match (button, down) {
        (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
        (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
        (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
        (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (MouseButton::Back, d) => (if d { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, 1),
        (MouseButton::Forward, d) => (if d { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, 2),
    };
    send_mouse(0, 0, data, flags);
}

fn send_key(key: u16, down: bool) {
    let Some(code) = hid_to_scan(key) else { return };
    let mut flags = KEYEVENTF_SCANCODE;
    if code & 0xE000 == 0xE000 {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    send(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: 0, wScan: code & 0xff, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    });
}

// ----- key codes ----------------------------------------------------------------

/// Windows scan codes (set 1; `0xE0xx` = extended) and USB HID usages
/// (keyboard page) of the keys on PC keyboards.
const KEYS: &[(u16, u16)] = &[
    (0x01, 0x29), // Esc
    (0x02, 0x1E), // 1
    (0x03, 0x1F),
    (0x04, 0x20),
    (0x05, 0x21),
    (0x06, 0x22),
    (0x07, 0x23),
    (0x08, 0x24),
    (0x09, 0x25),
    (0x0A, 0x26),
    (0x0B, 0x27), // 0
    (0x0C, 0x2D), // -
    (0x0D, 0x2E), // =
    (0x0E, 0x2A), // Backspace
    (0x0F, 0x2B), // Tab
    (0x10, 0x14), // Q
    (0x11, 0x1A), // W
    (0x12, 0x08), // E
    (0x13, 0x15), // R
    (0x14, 0x17), // T
    (0x15, 0x1C), // Y
    (0x16, 0x18), // U
    (0x17, 0x0C), // I
    (0x18, 0x12), // O
    (0x19, 0x13), // P
    (0x1A, 0x2F), // [
    (0x1B, 0x30), // ]
    (0x1C, 0x28), // Enter
    (0x1D, 0xE0), // Left Ctrl
    (0x1E, 0x04), // A
    (0x1F, 0x16), // S
    (0x20, 0x07), // D
    (0x21, 0x09), // F
    (0x22, 0x0A), // G
    (0x23, 0x0B), // H
    (0x24, 0x0D), // J
    (0x25, 0x0E), // K
    (0x26, 0x0F), // L
    (0x27, 0x33), // ;
    (0x28, 0x34), // '
    (0x29, 0x35), // `
    (0x2A, 0xE1), // Left Shift
    (0x2B, 0x31), // \
    (0x2C, 0x1D), // Z
    (0x2D, 0x1B), // X
    (0x2E, 0x06), // C
    (0x2F, 0x19), // V
    (0x30, 0x05), // B
    (0x31, 0x11), // N
    (0x32, 0x10), // M
    (0x33, 0x36), // ,
    (0x34, 0x37), // .
    (0x35, 0x38), // /
    (0x36, 0xE5), // Right Shift
    (0x37, 0x55), // Keypad *
    (0x38, 0xE2), // Left Alt
    (0x39, 0x2C), // Space
    (0x3A, 0x39), // Caps Lock
    (0x3B, 0x3A), // F1
    (0x3C, 0x3B),
    (0x3D, 0x3C),
    (0x3E, 0x3D),
    (0x3F, 0x3E),
    (0x40, 0x3F),
    (0x41, 0x40),
    (0x42, 0x41),
    (0x43, 0x42),
    (0x44, 0x43), // F10
    (0x45, 0x48), // Pause (Num Lock is extended, below)
    (0x46, 0x47), // Scroll Lock
    (0x47, 0x5F), // Keypad 7
    (0x48, 0x60),
    (0x49, 0x61),
    (0x4A, 0x56), // Keypad -
    (0x4B, 0x5C),
    (0x4C, 0x5D),
    (0x4D, 0x5E),
    (0x4E, 0x57), // Keypad +
    (0x4F, 0x59),
    (0x50, 0x5A),
    (0x51, 0x5B),
    (0x52, 0x62), // Keypad 0
    (0x53, 0x63), // Keypad .
    (0x56, 0x64), // the extra key left of Z on European keyboards
    (0x57, 0x44), // F11
    (0x58, 0x45), // F12
    (0x70, 0x88), // Japanese keys
    (0x73, 0x87),
    (0x79, 0x8A),
    (0x7B, 0x8B),
    (0x7D, 0x89),
    (0xE01C, 0x58), // Keypad Enter
    (0xE01D, 0xE4), // Right Ctrl
    (0xE020, 0x7F), // Mute
    (0xE02E, 0x81), // Volume down
    (0xE030, 0x80), // Volume up
    (0xE035, 0x54), // Keypad /
    (0xE037, 0x46), // Print Screen
    (0xE038, 0xE6), // Right Alt
    (0xE045, 0x53), // Num Lock
    (0xE047, 0x4A), // Home
    (0xE048, 0x52), // Up
    (0xE049, 0x4B), // Page Up
    (0xE04B, 0x50), // Left
    (0xE04D, 0x4F), // Right
    (0xE04F, 0x4D), // End
    (0xE050, 0x51), // Down
    (0xE051, 0x4E), // Page Down
    (0xE052, 0x49), // Insert
    (0xE053, 0x4C), // Delete
    (0xE05B, 0xE3), // Left Windows
    (0xE05C, 0xE7), // Right Windows
    (0xE05D, 0x65), // Menu
];

/// A scan code from a keyboard hook as a HID usage.
pub fn scan_to_hid(scan: u16, extended: bool) -> Option<u16> {
    let code = if extended { 0xE000 | scan } else { scan };
    let find = |c: u16| KEYS.iter().find(|(s, _)| *s == c).map(|(_, h)| *h);
    // Some keyboards flag Right Shift as extended.
    find(code).or_else(|| extended.then(|| find(scan)).flatten())
}

/// A HID usage as the scan code to send (`0xE0xx` = extended).
pub fn hid_to_scan(hid: u16) -> Option<u16> {
    if hid == 0x48 {
        return None; // Pause can't be sent as one scan code
    }
    KEYS.iter().find(|(_, h)| *h == hid).map(|(s, _)| *s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_codes_map_both_ways() {
        assert_eq!(scan_to_hid(0x1E, false), Some(0x04), "A");
        assert_eq!(scan_to_hid(0x4B, true), Some(0x50), "Left arrow");
        assert_eq!(scan_to_hid(0x4B, false), Some(0x5C), "Keypad 4");
        assert_eq!(scan_to_hid(0x36, true), Some(0xE5), "Right Shift, flagged extended");
        assert_eq!(hid_to_scan(0x50), Some(0xE04B));
        assert_eq!(hid_to_scan(0x48), None);
        for (scan, hid) in KEYS {
            if *hid != 0x48 {
                assert_eq!(hid_to_scan(*hid), Some(*scan), "{hid:#x} appears once");
            }
        }
    }

    #[test]
    fn screen_is_sensible() {
        let s = screen_info();
        assert!(s.width >= 640 && s.height >= 480 && s.scale_pct >= 100, "{s:?}");
    }
}
