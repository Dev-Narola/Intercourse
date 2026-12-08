//! Small native dialogs: questions, notices, the file picker, opening
//! folders. Each one blocks its thread, so run them on a short-lived thread.
//!
//! Questions use the modern task dialog (large heading, named buttons, the
//! app icon) when the visual-styles manifest is present, else a message box.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows_sys::core::{BOOL, HRESULT};
use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::{
    TASKDIALOGCONFIG, TASKDIALOG_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION, TDF_SIZE_TO_CONTENT,
    TDF_USE_HICON_MAIN, TDN_CREATED,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, FindWindowW, GetWindowThreadProcessId, MessageBoxW, PostMessageW, SetForegroundWindow,
    SetWindowPos, HWND_TOPMOST, IDNO, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_SETFOREGROUND,
    MB_TOPMOST, MB_YESNO, SM_CXICON, SWP_NOMOVE, SWP_NOSIZE, SW_SHOWNORMAL, WM_CLOSE, WM_COMMAND,
};

use crate::icon;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

type TaskDialogIndirectFn =
    unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut BOOL) -> HRESULT;

/// `TaskDialogIndirect` exists only in Common Controls 6, which needs the
/// app manifest; look it up at run time so a build without one still works.
fn task_dialog_fn() -> Option<TaskDialogIndirectFn> {
    static FN: OnceLock<Option<usize>> = OnceLock::new();
    let addr = *FN.get_or_init(|| {
        let lib = wide("comctl32.dll");
        // SAFETY: plain library lookups with NUL-terminated names.
        unsafe {
            let module = LoadLibraryW(lib.as_ptr());
            if module.is_null() {
                return None;
            }
            GetProcAddress(module, c"TaskDialogIndirect".as_ptr() as *const u8).map(|f| f as usize)
        }
    });
    // SAFETY: the address is TaskDialogIndirect, which has this signature.
    addr.map(|a| unsafe { std::mem::transmute::<usize, TaskDialogIndirectFn>(a) })
}

unsafe extern "system" fn bring_forward(hwnd: HWND, msg: u32, _: WPARAM, _: LPARAM, _: isize) -> HRESULT {
    if msg == TDN_CREATED as u32 {
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        SetForegroundWindow(hwnd);
    }
    0
}

const ANSWER_YES: i32 = 100;
const ANSWER_NO: i32 = 101;

/// Shows a task dialog; `None` if task dialogs are unavailable.
fn task_dialog(title: &str, heading: &str, body: &str, buttons: &[(i32, &str)], default: i32) -> Option<i32> {
    let show = task_dialog_fn()?;
    let (t, h, b) = (wide(title), wide(heading), wide(body));
    let labels: Vec<Vec<u16>> = buttons.iter().map(|(_, l)| wide(l)).collect();
    let btns: Vec<TASKDIALOG_BUTTON> = buttons
        .iter()
        .zip(&labels)
        .map(|((id, _), l)| TASKDIALOG_BUTTON { nButtonID: *id, pszButtonText: l.as_ptr() })
        .collect();
    let size = icon::metric(SM_CXICON, 32);
    let main_icon = icon::make_icon(size, true);
    // SAFETY: every string and array outlives the call; the struct is zeroed first.
    unsafe {
        let mut cfg: TASKDIALOGCONFIG = std::mem::zeroed();
        cfg.cbSize = std::mem::size_of::<TASKDIALOGCONFIG>() as u32;
        cfg.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
        if !main_icon.is_null() {
            cfg.dwFlags |= TDF_USE_HICON_MAIN;
            cfg.Anonymous1.hMainIcon = main_icon;
        }
        cfg.pszWindowTitle = t.as_ptr();
        cfg.pszMainInstruction = h.as_ptr();
        if !body.is_empty() {
            cfg.pszContent = b.as_ptr();
        }
        cfg.cButtons = btns.len() as u32;
        cfg.pButtons = btns.as_ptr();
        cfg.nDefaultButton = default;
        cfg.pfCallback = Some(bring_forward);
        let mut pressed = 0i32;
        let hr = show(&cfg, &mut pressed, std::ptr::null_mut(), std::ptr::null_mut());
        if !main_icon.is_null() {
            DestroyIcon(main_icon);
        }
        (hr >= 0).then_some(pressed)
    }
}

/// A question with two named buttons. True for `yes`; closing the dialog
/// (or [`dismiss`]) counts as `no`.
pub fn ask(title: &str, heading: &str, body: &str, yes: &str, no: &str) -> bool {
    if let Some(answer) = task_dialog(title, heading, body, &[(ANSWER_YES, yes), (ANSWER_NO, no)], ANSWER_YES)
    {
        return answer == ANSWER_YES;
    }
    let text = if body.is_empty() { heading.to_string() } else { format!("{heading}\n\n{body}") };
    let (t, m) = (wide(title), wide(&text));
    // SAFETY: valid NUL-terminated strings.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            m.as_ptr(),
            t.as_ptr(),
            MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND | MB_TOPMOST,
        ) == IDYES
    }
}

/// An "OK" notice.
pub fn notice(title: &str, heading: &str, body: &str) {
    if task_dialog(title, heading, body, &[(ANSWER_YES, "OK")], ANSWER_YES).is_some() {
        return;
    }
    let text = if body.is_empty() { heading.to_string() } else { format!("{heading}\n\n{body}") };
    let (t, m) = (wide(title), wide(&text));
    // SAFETY: valid NUL-terminated strings.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            m.as_ptr(),
            t.as_ptr(),
            MB_ICONINFORMATION | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

/// Closes an open [`ask`] dialog of this process by its title, as if
/// answered "no". Does nothing if there is none.
pub fn dismiss(title: &str) {
    let t = wide(title);
    // SAFETY: plain window lookups and posted messages.
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), t.as_ptr());
        if hwnd.is_null() {
            return;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != GetCurrentProcessId() {
            return;
        }
        PostMessageW(hwnd, WM_CLOSE, 0, 0); // task dialog
        PostMessageW(hwnd, WM_COMMAND, IDNO as usize, 0); // message box fallback
    }
}

/// Opens a file or folder with its default app (folders in Explorer).
pub fn open_path(path: &Path) {
    let (op, file) = (wide("open"), wide(&path.display().to_string()));
    // SAFETY: valid strings; the returned handle needs no cleanup.
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Shows a file selected in its folder, or opens a folder.
pub fn reveal(path: &Path) {
    if path.is_dir() {
        return open_path(path);
    }
    let (op, exe, args) =
        (wide("open"), wide("explorer.exe"), wide(&format!("/select,\"{}\"", path.display())));
    // SAFETY: valid strings; the returned handle needs no cleanup.
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            exe.as_ptr(),
            args.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Multi-select "Open" dialog. Empty if cancelled.
pub fn pick_files(title: &str) -> Vec<PathBuf> {
    let title = wide(title);
    let mut buf = vec![0u16; 64 * 1024];
    // SAFETY: the buffer and title outlive the call; COM is set up for this thread.
    unsafe {
        CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.Flags = OFN_ALLOWMULTISELECT | OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;
        if GetOpenFileNameW(&mut ofn) == 0 {
            return Vec::new();
        }
    }
    parse_multi(&buf)
}

/// One file: `C:\dir\a.txt\0\0`. Several: `C:\dir\0a.txt\0b.txt\0\0`.
fn parse_multi(buf: &[u16]) -> Vec<PathBuf> {
    let parts: Vec<String> =
        buf.split(|&c| c == 0).take_while(|s| !s.is_empty()).map(String::from_utf16_lossy).collect();
    match parts.as_slice() {
        [] => Vec::new(),
        [one] => vec![PathBuf::from(one)],
        [dir, names @ ..] => names.iter().map(|n| Path::new(dir).join(n)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn picker_results_are_parsed() {
        assert_eq!(parse_multi(&w("C:\\d\\a.txt\0\0")), [PathBuf::from("C:\\d\\a.txt")]);
        assert_eq!(
            parse_multi(&w("C:\\d\0a.txt\0b.txt\0\0")),
            [PathBuf::from("C:\\d\\a.txt"), PathBuf::from("C:\\d\\b.txt")]
        );
        assert!(parse_multi(&w("\0\0")).is_empty());
    }
}
