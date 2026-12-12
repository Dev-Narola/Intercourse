//! The notification-area ("tray") icon and its menu: Intercourse's face on
//! Windows until the full app arrives.
//!
//! One small thread owns a hidden window, the icon and the menu. The app
//! feeds it a [`TrayState`] whenever something changes and hears back
//! through [`TrayAction`]s. The menu is built fresh each time it opens, so
//! it always shows the current devices.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use anyhow::{anyhow, Result};
use tokio::sync::mpsc::UnboundedSender;
use tracing::warn;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_LARGE_ICON,
    NIIF_RESPECT_QUIET_TIME, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_BALLOONUSERCLICK, NIN_SELECT, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DeleteMenu, DestroyIcon, DestroyMenu, DispatchMessageW,
    GetMenuItemCount, GetMessageW, GetSystemMetrics, InsertMenuItemW, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, TrackPopupMenuEx, TranslateMessage, HICON,
    HMENU, MENUITEMINFOW, MFS_CHECKED, MFS_DEFAULT, MFS_GRAYED, MFT_RADIOCHECK, MFT_SEPARATOR, MFT_STRING,
    MF_BYPOSITION, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU, MSG, SM_CXICON, SM_CXSMICON,
    SM_MENUDROPALIGNMENT, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTALIGN, TPM_RIGHTBUTTON,
    WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_INITMENUPOPUP, WM_NULL, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_POPUP,
};

use crate::{autostart, dialogs, icon};

const WM_TRAY: u32 = WM_APP + 1;
const WM_REFRESH: u32 = WM_APP + 2;
const WM_BALLOON: u32 = WM_APP + 3;
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
const ICON_ID: u32 = 1;
/// Menu ids from here up are entries of the "Add a Device" list.
const NEARBY_BASE: u32 = 1000;

/// A device as the menu lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayDevice {
    pub id: String,
    pub name: String,
    /// "Android", "Windows", ...
    pub kind: String,
    pub online: bool,
    /// Connected by an Ethernet cable.
    pub cable: bool,
}

/// Everything the icon and menu show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayState {
    pub this_device: String,
    pub paired: Vec<TrayDevice>,
    pub nearby: Vec<TrayDevice>,
    pub clipboard: bool,
    /// A transfer in progress, e.g. "Receiving from Pixel: 40%".
    pub activity: Option<String>,
    /// This PC can send its sound elsewhere.
    pub can_send_sound: bool,
    /// The device this PC's sound plays on (`None`: here).
    pub sound_to: Option<String>,
    /// Sound follows whichever device has earbuds connected.
    pub sound_follow: bool,
    /// Names of devices whose sound plays here.
    pub sound_from: Vec<String>,
    /// Names of devices whose camera is open here.
    pub camera_from: Vec<String>,
    /// This PC's device id (as in `row`).
    pub this_id: String,
    /// One mouse and keyboard: device ids left to right, this PC included.
    pub row: Vec<String>,
    /// Name of the device this PC's mouse and keyboard work now.
    pub controlling: Option<String>,
    /// Name of the device whose mouse and keyboard work this PC now.
    pub controlled_by: Option<String>,
    /// Name of the device this PC's keyboard types on (the pointer is there).
    pub typing_to: Option<String>,
    /// Id of the device this PC's screen is shared with now.
    pub sharing_with: Option<String>,
}

/// Where a device sits for the mouse and keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Left,
    Right,
    Off,
}

/// `row` with `dev` moved right next to `this`, on that side (or taken out).
pub fn row_with(row: &[String], this: &str, dev: &str, place: Place) -> Vec<String> {
    let mut out: Vec<String> = row.iter().filter(|d| *d != dev).cloned().collect();
    if !out.iter().any(|d| d == this) {
        out.push(this.to_string());
    }
    let at = out.iter().position(|d| d == this).unwrap_or(0);
    match place {
        Place::Left => out.insert(at, dev.to_string()),
        Place::Right => out.insert(at + 1, dev.to_string()),
        Place::Off => {}
    }
    out
}

impl TrayState {
    fn place_of(&self, id: &str) -> Place {
        let me = self.row.iter().position(|d| *d == self.this_id);
        match (self.row.iter().position(|d| d == id), me) {
            (Some(i), Some(m)) if i < m => Place::Left,
            (Some(_), Some(_)) => Place::Right,
            _ => Place::Off,
        }
    }

    /// "Pixel · This PC · Laptop", or `None` while no device is placed.
    fn row_line(&self) -> Option<String> {
        if self.row.len() < 2 {
            return None;
        }
        let names: Vec<&str> = self
            .row
            .iter()
            .map(|id| if *id == self.this_id { "This PC" } else { self.name_of(id).unwrap_or("?") })
            .collect();
        Some(names.join("  \u{00B7}  "))
    }

    fn online(&self) -> Vec<&TrayDevice> {
        self.paired.iter().filter(|d| d.online).collect()
    }

    /// Online devices with a camera to share (phones).
    fn cameras(&self) -> Vec<&TrayDevice> {
        self.paired.iter().filter(|d| d.online && d.kind == "Android").collect()
    }

    fn name_of(&self, id: &str) -> Option<&str> {
        self.paired.iter().find(|d| d.id == id).map(|d| d.name.as_str())
    }

    /// The text shown when hovering over the icon.
    pub fn tooltip(&self) -> String {
        let line = match (&self.activity, self.paired.len(), self.online().as_slice()) {
            (Some(a), _, _) => a.clone(),
            (None, 0, _) => "No devices yet".into(),
            (None, _, []) => "No devices connected".into(),
            (None, _, [one]) => format!("Connected to {}", one.name),
            (None, _, many) => format!("{} devices connected", many.len()),
        };
        let mut tip = format!("Intercourse\n{line}");
        if let Some(to) = self.sound_to.as_deref().and_then(|id| self.name_of(id)) {
            tip.push_str(&format!("\nSound plays on {to}"));
        }
        if !self.camera_from.is_empty() {
            tip.push_str(&format!("\nCamera from {}", self.camera_from.join(", ")));
        }
        if let Some(name) = &self.controlling {
            tip.push_str(&format!("\nMouse and keyboard on {name}"));
        }
        if let Some(id) = &self.sharing_with {
            tip.push_str(&format!("\nScreen shared with {}", self.name_of(id).unwrap_or("a device")));
        }
        tip
    }
}

/// What the user picked in the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayAction {
    /// The menu opened: a good moment to look for nearby devices.
    MenuOpened,
    Pair(String),
    SendFiles(String),
    Unpair(String),
    SetClipboard(bool),
    OpenDownloads,
    /// Play this PC's sound on a device (`None`: here).
    SoundTo(Option<String>),
    SetSoundFollow(bool),
    /// Show a phone's camera (and play its mic) on this PC.
    OpenCamera(String),
    /// Where the devices sit for the mouse and keyboard (ids, left to right).
    SetRow(Vec<String>),
    /// Show a device's screen on this PC.
    ViewScreen(String),
    /// Stop sharing this PC's screen with a device.
    StopSharing(String),
    Quit,
}

struct Balloon {
    title: String,
    text: String,
    open: Option<PathBuf>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<TrayState>,
    balloons: Mutex<VecDeque<Balloon>>,
}

/// The tray icon. Dropping (or [`Tray::close`]) removes it.
pub struct Tray {
    /// The window handle as an integer, so this type is Send + Sync.
    hwnd: isize,
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Tray {
    pub fn start(initial: TrayState, actions: UnboundedSender<TrayAction>) -> Result<Tray> {
        let shared = Arc::new(Shared { state: Mutex::new(initial), ..Default::default() });
        let (ready_tx, ready_rx) = std_mpsc::channel::<Result<isize, String>>();
        let s = shared.clone();
        let thread = std::thread::Builder::new()
            .name("ic-tray".into())
            // SAFETY: the thread owns its window and only touches it from this thread.
            .spawn(move || unsafe { thread_main(s, actions, ready_tx) })?;
        let hwnd = ready_rx.recv().map_err(|_| anyhow!("tray thread exited"))?.map_err(|e| anyhow!(e))?;
        Ok(Tray { hwnd, shared, thread: Mutex::new(Some(thread)) })
    }

    /// Replaces what the icon and menu show.
    pub fn set_state(&self, state: TrayState) {
        {
            let mut cur = self.shared.state.lock().unwrap();
            if *cur == state {
                return;
            }
            *cur = state;
        }
        self.post(WM_REFRESH);
    }

    /// A notification. Clicking it opens `open` (a file is shown in its folder).
    pub fn notify(&self, title: &str, text: &str, open: Option<PathBuf>) {
        let b = Balloon { title: title.into(), text: text.into(), open };
        self.shared.balloons.lock().unwrap().push_back(b);
        self.post(WM_BALLOON);
    }

    /// Removes the icon and stops the thread.
    pub fn close(&self) {
        let thread = self.thread.lock().unwrap().take();
        if let Some(t) = thread {
            self.post(WM_CLOSE);
            let _ = t.join();
        }
    }

    fn post(&self, msg: u32) {
        // SAFETY: posting to a window owned by our own thread (a no-op once it is gone).
        unsafe { PostMessageW(self.hwnd as HWND, msg, 0, 0) };
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.close();
    }
}

// ----- the tray thread ------------------------------------------------------

struct Ctx {
    shared: Arc<Shared>,
    actions: UnboundedSender<TrayAction>,
    taskbar_created: u32,
    /// Offline, online.
    icons: [HICON; 2],
    balloon_icon: HICON,
    /// What the icon shows now: (online, tooltip).
    shown: Option<(bool, String)>,
    balloon_target: Option<PathBuf>,
    nearby_menu: HMENU,
    nearby_ids: Vec<String>,
    menu_open: bool,
}

impl Ctx {
    fn make_icons(&mut self) {
        self.free_icons();
        let small = icon::metric(SM_CXSMICON, 16);
        self.icons = [icon::make_icon(small, false), icon::make_icon(small, true)];
        self.balloon_icon = icon::make_icon(icon::metric(SM_CXICON, 32), true);
    }

    fn free_icons(&mut self) {
        for i in self.icons.into_iter().chain([self.balloon_icon]) {
            if !i.is_null() {
                // SAFETY: icons we created and no longer hand out.
                unsafe { DestroyIcon(i) };
            }
        }
        self.icons = [std::ptr::null_mut(); 2];
        self.balloon_icon = std::ptr::null_mut();
    }
}

thread_local! {
    static CTX: RefCell<Option<Ctx>> = const { RefCell::new(None) };
}

/// Runs `f` on the thread's state. Never call anything that may re-enter the
/// window procedure (menus, dialogs, shell calls) inside `f`.
fn with_ctx<R>(f: impl FnOnce(&mut Ctx) -> R) -> Option<R> {
    CTX.with(|c| {
        let mut guard = c.try_borrow_mut().ok()?;
        guard.as_mut().map(f)
    })
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copies `s` into a fixed buffer, NUL-terminated, cutting at a character boundary.
fn copy_wide(dst: &mut [u16], s: &str) {
    let mut i = 0;
    let mut buf = [0u16; 2];
    for ch in s.chars() {
        let enc = ch.encode_utf16(&mut buf);
        if i + enc.len() >= dst.len() {
            break;
        }
        dst[i..i + enc.len()].copy_from_slice(enc);
        i += enc.len();
    }
    dst[i] = 0;
}

fn nid(hwnd: HWND) -> NOTIFYICONDATAW {
    // SAFETY: a plain C struct; all-zero is a valid starting value.
    let mut n: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    n.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = hwnd;
    n.uID = ICON_ID;
    n
}

unsafe fn thread_main(
    shared: Arc<Shared>,
    actions: UnboundedSender<TrayAction>,
    ready: std_mpsc::Sender<Result<isize, String>>,
) {
    let class = wide("IntercourseTray");
    let title = wide("Intercourse");
    let hinst = GetModuleHandleW(std::ptr::null());
    let mut wc: WNDCLASSW = std::mem::zeroed();
    wc.lpfnWndProc = Some(wndproc);
    wc.hInstance = hinst;
    wc.lpszClassName = class.as_ptr();
    RegisterClassW(&wc); // fails harmlessly if already registered
                         // A hidden top-level window: it receives the icon's messages, and the
                         // "TaskbarCreated" broadcast that message-only windows miss.
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        class.as_ptr(),
        title.as_ptr(),
        WS_POPUP,
        0,
        0,
        0,
        0,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        let _ = ready.send(Err(format!("CreateWindowExW failed: {}", std::io::Error::last_os_error())));
        return;
    }
    let mut ctx = Ctx {
        shared,
        actions,
        taskbar_created: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
        icons: [std::ptr::null_mut(); 2],
        balloon_icon: std::ptr::null_mut(),
        shown: None,
        balloon_target: None,
        nearby_menu: std::ptr::null_mut(),
        nearby_ids: Vec::new(),
        menu_open: false,
    };
    ctx.make_icons();
    CTX.with(|c| *c.borrow_mut() = Some(ctx));
    add_icon(hwnd);
    let _ = ready.send(Ok(hwnd as isize));

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    if let Some(mut ctx) = CTX.with(|c| c.borrow_mut().take()) {
        ctx.free_icons();
    }
}

/// The icon and tooltip for the current state, remembered as shown.
fn current_look() -> Option<(HICON, String)> {
    with_ctx(|c| {
        let s = c.shared.state.lock().unwrap();
        let online = !s.online().is_empty();
        let tip = s.tooltip();
        drop(s);
        c.shown = Some((online, tip.clone()));
        (c.icons[online as usize], tip)
    })
}

unsafe fn add_icon(hwnd: HWND) {
    let Some((icon, tip)) = current_look() else { return };
    let mut n = nid(hwnd);
    n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    n.uCallbackMessage = WM_TRAY;
    n.hIcon = icon;
    copy_wide(&mut n.szTip, &tip);
    if Shell_NotifyIconW(NIM_ADD, &n) == 0 && Shell_NotifyIconW(NIM_MODIFY, &n) == 0 {
        // Usually the taskbar isn't up yet (early at sign-in); "TaskbarCreated" brings us back.
        warn!("couldn't show the tray icon yet");
        return;
    }
    n.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    Shell_NotifyIconW(NIM_SETVERSION, &n);
}

unsafe fn refresh(hwnd: HWND) {
    let unchanged = with_ctx(|c| {
        let s = c.shared.state.lock().unwrap();
        c.shown.as_ref() == Some(&(!s.online().is_empty(), s.tooltip()))
    });
    if unchanged != Some(false) {
        return;
    }
    let Some((icon, tip)) = current_look() else { return };
    let mut n = nid(hwnd);
    n.uFlags = NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    n.hIcon = icon;
    copy_wide(&mut n.szTip, &tip);
    Shell_NotifyIconW(NIM_MODIFY, &n);
}

unsafe fn show_balloons(hwnd: HWND) {
    while let Some(Some((b, icon))) = with_ctx(|c| {
        let b = c.shared.balloons.lock().unwrap().pop_front()?;
        c.balloon_target = b.open.clone();
        Some((b, c.balloon_icon))
    }) {
        let mut n = nid(hwnd);
        n.uFlags = NIF_INFO;
        copy_wide(&mut n.szInfoTitle, &b.title);
        copy_wide(&mut n.szInfo, if b.text.is_empty() { " " } else { &b.text });
        n.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON | NIIF_RESPECT_QUIET_TIME;
        n.hBalloonIcon = icon;
        Shell_NotifyIconW(NIM_MODIFY, &n);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            match (lparam & 0xFFFF) as u32 {
                WM_CONTEXTMENU | NIN_SELECT | NIN_KEYSELECT => {
                    // Version-4 icons pass the anchor point in wParam.
                    let x = (wparam & 0xFFFF) as u16 as i16 as i32;
                    let y = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
                    show_menu(hwnd, x, y);
                }
                NIN_BALLOONUSERCLICK => {
                    if let Some(Some(path)) = with_ctx(|c| c.balloon_target.take()) {
                        std::thread::spawn(move || dialogs::reveal(&path));
                    }
                }
                _ => {}
            }
            0
        }
        WM_REFRESH => {
            refresh(hwnd);
            0
        }
        WM_BALLOON => {
            show_balloons(hwnd);
            0
        }
        WM_INITMENUPOPUP => {
            if with_ctx(|c| c.nearby_menu as usize == wparam) == Some(true) {
                fill_nearby(wparam as HMENU);
            }
            0
        }
        WM_DESTROY => {
            Shell_NotifyIconW(NIM_DELETE, &nid(hwnd));
            PostQuitMessage(0);
            0
        }
        m if m != 0 && with_ctx(|c| c.taskbar_created == m) == Some(true) => {
            // Explorer restarted, or the display scale changed: redraw and re-add.
            with_ctx(|c| c.make_icons());
            add_icon(hwnd);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ----- the menu ---------------------------------------------------------------

#[derive(Clone)]
enum Cmd {
    Do(TrayAction),
    ToggleAutostart,
}

#[derive(Default, Clone, Copy)]
struct Look {
    grayed: bool,
    checked: bool,
    /// A round bullet instead of a tick when checked.
    radio: bool,
    bold: bool,
}

const GRAY: Look = Look { grayed: true, checked: false, radio: false, bold: false };
const PLAIN: Look = Look { grayed: false, checked: false, radio: false, bold: false };

unsafe fn insert(menu: HMENU, text: &str, id: u32, sub: HMENU, look: Look) {
    let mut w = wide(text);
    let mut mii: MENUITEMINFOW = std::mem::zeroed();
    mii.cbSize = std::mem::size_of::<MENUITEMINFOW>() as u32;
    mii.fMask = MIIM_STRING | MIIM_ID | MIIM_STATE | MIIM_FTYPE;
    if !sub.is_null() {
        mii.fMask |= MIIM_SUBMENU;
        mii.hSubMenu = sub;
    }
    mii.fType = MFT_STRING | if look.radio { MFT_RADIOCHECK } else { 0 };
    mii.fState = (if look.grayed { MFS_GRAYED } else { 0 })
        | (if look.checked { MFS_CHECKED } else { 0 })
        | (if look.bold { MFS_DEFAULT } else { 0 });
    mii.wID = id;
    mii.dwTypeData = w.as_mut_ptr();
    mii.cch = (w.len() - 1) as u32;
    InsertMenuItemW(menu, GetMenuItemCount(menu).max(0) as u32, 1, &mii);
}

unsafe fn separator(menu: HMENU) {
    let mut mii: MENUITEMINFOW = std::mem::zeroed();
    mii.cbSize = std::mem::size_of::<MENUITEMINFOW>() as u32;
    mii.fMask = MIIM_FTYPE;
    mii.fType = MFT_SEPARATOR;
    InsertMenuItemW(menu, GetMenuItemCount(menu).max(0) as u32, 1, &mii);
}

/// Collects the commands behind menu ids (id = index + 1).
#[derive(Default)]
struct Menu {
    cmds: Vec<Cmd>,
}

impl Menu {
    unsafe fn add(&mut self, menu: HMENU, text: &str, cmd: Cmd, look: Look) {
        self.cmds.push(cmd);
        insert(menu, text, self.cmds.len() as u32, std::ptr::null_mut(), look);
    }

    unsafe fn build(&mut self, root: HMENU, nearby: HMENU, s: &TrayState) {
        insert(root, "Intercourse", 0, std::ptr::null_mut(), Look { bold: true, ..GRAY });
        insert(root, &format!("This PC: {}", s.this_device), 0, std::ptr::null_mut(), GRAY);
        separator(root);
        // Sharing the screen always shows, with its Stop first (PRD F7.7).
        if let Some(id) = &s.sharing_with {
            let name = s.name_of(id).unwrap_or("a device");
            let stop = Cmd::Do(TrayAction::StopSharing(id.clone()));
            self.add(root, &format!("Stop Sharing Screen with {name}"), stop, Look { bold: true, ..PLAIN });
            separator(root);
        }

        if s.paired.is_empty() {
            insert(root, "No devices yet", 0, std::ptr::null_mut(), GRAY);
        }
        for d in &s.paired {
            let sub = CreatePopupMenu();
            let status = match (d.online, d.cable) {
                (true, true) => "Connected by Cable",
                (true, false) => "Connected",
                (false, _) => "Not Connected",
            };
            insert(sub, &format!("{} \u{00B7} {status}", d.kind), 0, std::ptr::null_mut(), GRAY);
            separator(sub);
            let send = Cmd::Do(TrayAction::SendFiles(d.id.clone()));
            self.add(sub, "Send Files\u{2026}", send, Look { grayed: !d.online, ..PLAIN });
            if d.kind == "Android" {
                let cam = Cmd::Do(TrayAction::OpenCamera(d.id.clone()));
                self.add(sub, "Open Camera", cam, Look { grayed: !d.online, ..PLAIN });
            }
            let screen = Cmd::Do(TrayAction::ViewScreen(d.id.clone()));
            self.add(sub, "View Screen", screen, Look { grayed: !d.online, ..PLAIN });
            self.add(sub, "Remove Device\u{2026}", Cmd::Do(TrayAction::Unpair(d.id.clone())), PLAIN);
            let look = Look { checked: d.online, radio: true, ..PLAIN };
            insert(root, &format!("{}\t{}", d.name, d.kind), 0, sub, look);
        }
        separator(root);

        match s.online().as_slice() {
            [] => insert(root, "Send Files\u{2026}", 0, std::ptr::null_mut(), GRAY),
            [one] => {
                let cmd = Cmd::Do(TrayAction::SendFiles(one.id.clone()));
                self.add(root, &format!("Send Files to {}\u{2026}", one.name), cmd, PLAIN)
            }
            many => {
                let sub = CreatePopupMenu();
                for d in many {
                    self.add(
                        sub,
                        &format!("{}\u{2026}", d.name),
                        Cmd::Do(TrayAction::SendFiles(d.id.clone())),
                        PLAIN,
                    );
                }
                insert(root, "Send Files", 0, sub, PLAIN);
            }
        }
        if s.can_send_sound {
            let sub = CreatePopupMenu();
            let here = Cmd::Do(TrayAction::SoundTo(None));
            self.add(sub, "This PC", here, Look { checked: s.sound_to.is_none(), radio: true, ..PLAIN });
            for d in s.online() {
                let on = s.sound_to.as_deref() == Some(d.id.as_str());
                let cmd = Cmd::Do(TrayAction::SoundTo(Some(d.id.clone())));
                self.add(sub, &d.name, cmd, Look { checked: on, radio: true, ..PLAIN });
            }
            separator(sub);
            let follow = Cmd::Do(TrayAction::SetSoundFollow(!s.sound_follow));
            self.add(sub, "Follow My Earbuds", follow, Look { checked: s.sound_follow, ..PLAIN });
            insert(root, "Play Sound On", 0, sub, PLAIN);
        }
        if !s.sound_from.is_empty() {
            let text = format!("Playing sound from {}", s.sound_from.join(", "));
            insert(root, &text, 0, std::ptr::null_mut(), GRAY);
        }
        match s.cameras().as_slice() {
            [] => {}
            [one] => {
                let cmd = Cmd::Do(TrayAction::OpenCamera(one.id.clone()));
                self.add(root, &format!("Open {} Camera", one.name), cmd, PLAIN);
            }
            many => {
                let sub = CreatePopupMenu();
                for d in many {
                    self.add(sub, &d.name, Cmd::Do(TrayAction::OpenCamera(d.id.clone())), PLAIN);
                }
                insert(root, "Open Phone Camera", 0, sub, PLAIN);
            }
        }
        if !s.camera_from.is_empty() {
            let text = format!("Camera from {} is on", s.camera_from.join(", "));
            insert(root, &text, 0, std::ptr::null_mut(), GRAY);
        }
        match s.online().as_slice() {
            [] => {}
            [one] => {
                let cmd = Cmd::Do(TrayAction::ViewScreen(one.id.clone()));
                self.add(root, &format!("View {} Screen", one.name), cmd, PLAIN);
            }
            many => {
                let sub = CreatePopupMenu();
                for d in many {
                    self.add(sub, &d.name, Cmd::Do(TrayAction::ViewScreen(d.id.clone())), PLAIN);
                }
                insert(root, "View Screen", 0, sub, PLAIN);
            }
        }
        if !s.paired.is_empty() {
            self.mouse_and_keyboard(root, s);
        }
        fill_nearby(nearby);
        insert(root, "Add a Device", 0, nearby, PLAIN);
        separator(root);

        let clip = Cmd::Do(TrayAction::SetClipboard(!s.clipboard));
        self.add(root, "Share Clipboard", clip, Look { checked: s.clipboard, ..PLAIN });
        let login = autostart::autostart_enabled();
        self.add(root, "Open at Login", Cmd::ToggleAutostart, Look { checked: login, ..PLAIN });
        self.add(root, "Open Received Files", Cmd::Do(TrayAction::OpenDownloads), PLAIN);
        separator(root);
        self.add(root, "Quit Intercourse", Cmd::Do(TrayAction::Quit), PLAIN);
    }

    /// "Mouse and Keyboard ▸ Pixel ▸ Left of This PC / Right of This PC / Not Used".
    unsafe fn mouse_and_keyboard(&mut self, root: HMENU, s: &TrayState) {
        let null = std::ptr::null_mut();
        let sub = CreatePopupMenu();
        match s.row_line() {
            Some(line) => insert(sub, &line, 0, null, GRAY),
            None => insert(sub, "Put a device beside this PC", 0, null, GRAY),
        }
        separator(sub);
        let places =
            [("Left of This PC", Place::Left), ("Right of This PC", Place::Right), ("Not Used", Place::Off)];
        for d in &s.paired {
            let now = s.place_of(&d.id);
            let dsub = CreatePopupMenu();
            for (text, place) in places {
                let row = row_with(&s.row, &s.this_id, &d.id, place);
                let look = Look { checked: now == place, radio: true, ..PLAIN };
                self.add(dsub, text, Cmd::Do(TrayAction::SetRow(row)), look);
            }
            insert(sub, &d.name, 0, dsub, PLAIN);
        }
        separator(sub);
        insert(sub, "Push the pointer past the screen edge to move over", 0, null, GRAY);
        insert(sub, "Ctrl+Alt+Shift+\u{2190} / \u{2192} also moves; +H comes back", 0, null, GRAY);
        insert(root, "Mouse and Keyboard", 0, sub, PLAIN);
        if let Some(name) = &s.controlling {
            insert(root, &format!("Mouse and keyboard on {name}"), 0, null, GRAY);
        }
        if let Some(name) = &s.controlled_by {
            insert(root, &format!("{name} is using this PC"), 0, null, GRAY);
        }
        if let Some(name) = &s.typing_to {
            insert(root, &format!("Keyboard types on {name} (the pointer is there)"), 0, null, GRAY);
        }
    }
}

/// (Re)fills the "Add a Device" list from the latest state. Runs when the
/// menu is built and again each time the list opens, so devices that answer
/// while the menu is up appear on the next hover.
unsafe fn fill_nearby(menu: HMENU) {
    let nearby = with_ctx(|c| c.shared.state.lock().unwrap().nearby.clone()).unwrap_or_default();
    while GetMenuItemCount(menu) > 0 {
        if DeleteMenu(menu, 0, MF_BYPOSITION) == 0 {
            break;
        }
    }
    if nearby.is_empty() {
        insert(menu, "Looking for nearby devices\u{2026}", 0, std::ptr::null_mut(), GRAY);
        insert(menu, "Open Intercourse on the other device", 0, std::ptr::null_mut(), GRAY);
    }
    for (i, d) in nearby.iter().enumerate() {
        insert(menu, &format!("{}\t{}", d.name, d.kind), NEARBY_BASE + i as u32, std::ptr::null_mut(), PLAIN);
    }
    with_ctx(|c| c.nearby_ids = nearby.into_iter().map(|d| d.id).collect());
}

unsafe fn show_menu(hwnd: HWND, x: i32, y: i32) {
    let state = with_ctx(|c| {
        if c.menu_open {
            return None;
        }
        c.menu_open = true;
        let _ = c.actions.send(TrayAction::MenuOpened);
        Some(c.shared.state.lock().unwrap().clone())
    });
    let Some(Some(state)) = state else { return };

    let root = CreatePopupMenu();
    let nearby = CreatePopupMenu();
    with_ctx(|c| c.nearby_menu = nearby);
    let mut menu = Menu::default();
    menu.build(root, nearby, &state);

    // Without this the menu doesn't close when clicking elsewhere.
    SetForegroundWindow(hwnd);
    let align = if GetSystemMetrics(SM_MENUDROPALIGNMENT) != 0 { TPM_RIGHTALIGN } else { TPM_LEFTALIGN };
    let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | align;
    let picked = TrackPopupMenuEx(root, flags, x, y, hwnd, std::ptr::null()) as u32;
    PostMessageW(hwnd, WM_NULL, 0, 0);

    let nearby_ids = with_ctx(|c| {
        c.menu_open = false;
        c.nearby_menu = std::ptr::null_mut();
        std::mem::take(&mut c.nearby_ids)
    })
    .unwrap_or_default();
    DestroyMenu(root); // and its submenus

    let cmd = if picked >= NEARBY_BASE {
        nearby_ids.get((picked - NEARBY_BASE) as usize).map(|id| Cmd::Do(TrayAction::Pair(id.clone())))
    } else if picked > 0 {
        menu.cmds.get(picked as usize - 1).cloned()
    } else {
        None
    };
    match cmd {
        Some(Cmd::Do(action)) => {
            with_ctx(|c| c.actions.send(action));
        }
        Some(Cmd::ToggleAutostart) => {
            if let Err(e) = autostart::set_autostart(!autostart::autostart_enabled()) {
                let msg = format!("{e:#}");
                std::thread::spawn(move || {
                    dialogs::notice("Intercourse", "Couldn't change Open at Login", &msg)
                });
            }
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, online: bool) -> TrayDevice {
        TrayDevice {
            id: name.to_lowercase(),
            name: name.into(),
            kind: "Android".into(),
            online,
            cable: false,
        }
    }

    #[test]
    fn devices_go_beside_this_pc() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(row_with(&[], "me", "pixel", Place::Left), ids(&["pixel", "me"]));
        let row = ids(&["pixel", "me"]);
        assert_eq!(row_with(&row, "me", "laptop", Place::Right), ids(&["pixel", "me", "laptop"]));
        assert_eq!(row_with(&row, "me", "pixel", Place::Right), ids(&["me", "pixel"]));
        assert_eq!(row_with(&row, "me", "pixel", Place::Off), ids(&["me"]));
        let row = ids(&["tab", "pixel", "me"]);
        assert_eq!(row_with(&row, "me", "tab", Place::Left), ids(&["pixel", "tab", "me"]));

        let mut s = TrayState { this_id: "me".into(), ..Default::default() };
        s.paired = vec![dev("Pixel", true), dev("Laptop", true)];
        assert_eq!(s.row_line(), None);
        assert_eq!(s.place_of("pixel"), Place::Off);
        s.row = ids(&["pixel", "me", "laptop"]);
        assert_eq!(s.place_of("pixel"), Place::Left);
        assert_eq!(s.place_of("laptop"), Place::Right);
        assert_eq!(s.row_line().unwrap(), "Pixel  \u{00B7}  This PC  \u{00B7}  Laptop");
    }

    #[test]
    fn tooltip_summarises() {
        let mut s = TrayState::default();
        assert_eq!(s.tooltip(), "Intercourse\nNo devices yet");
        s.paired = vec![dev("Pixel", false), dev("Laptop", false)];
        assert_eq!(s.tooltip(), "Intercourse\nNo devices connected");
        s.paired[0].online = true;
        assert_eq!(s.tooltip(), "Intercourse\nConnected to Pixel");
        s.paired[1].online = true;
        assert_eq!(s.tooltip(), "Intercourse\n2 devices connected");
        s.activity = Some("Receiving from Pixel: 40%".into());
        assert_eq!(s.tooltip(), "Intercourse\nReceiving from Pixel: 40%");
        s.activity = None;
        s.sound_to = Some("pixel".into());
        s.camera_from = vec!["Pixel".into()];
        assert_eq!(s.tooltip(), "Intercourse\n2 devices connected\nSound plays on Pixel\nCamera from Pixel");
        assert_eq!(s.cameras().len(), 2, "both test devices are phones");
    }

    #[test]
    fn wide_copy_is_cut_safely() {
        let mut buf = [1u16; 4];
        copy_wide(&mut buf, "abcdef");
        assert_eq!(buf, [97, 98, 99, 0]);
        let mut buf = [1u16; 3];
        copy_wide(&mut buf, "a\u{1F600}"); // the emoji needs two units and doesn't fit
        assert_eq!(buf[..2], [97, 0]);
    }
}
