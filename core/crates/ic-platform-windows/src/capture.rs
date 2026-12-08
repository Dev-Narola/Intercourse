//! Screen capture for screen sharing (PRD F7), with GDI: it works on every
//! Windows 10 and 11 PC, needs no GPU interop, and scales down on the way
//! (`HALFTONE` stretching), so a 4K monitor costs no more than 1080p after it.
//! The pointer is drawn in, as the viewer would see it on the PC itself.

use anyhow::{bail, Result};
use windows_sys::Win32::Foundation::{LPARAM, RECT, TRUE};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors, GdiFlush,
    GetDC, GetMonitorInfoW, ReleaseDC, SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HALFTONE, HBITMAP, HDC, HGDIOBJ, HMONITOR,
    MONITORINFO, SRCCOPY,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetIconInfo, GetSystemMetrics, CURSORINFO, CURSOR_SHOWING, DI_NORMAL,
    ICONINFO, MONITORINFOF_PRIMARY, SM_CXCURSOR, SM_CYCURSOR,
};

/// A monitor, in physical pixels on the virtual desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
}

/// Physical pixels everywhere (call before anything reads sizes).
pub fn dpi_aware() {
    // SAFETY: plain call; fails harmlessly if already set (e.g. by a manifest).
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// The monitors, left to right (then top to bottom), as the viewer numbers them.
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(
        m: HMONITOR,
        _dc: HDC,
        _r: *mut RECT,
        out: LPARAM,
    ) -> windows_sys::core::BOOL {
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(m, &mut info) != 0 {
            let r = info.rcMonitor;
            // SAFETY: `out` is the Vec passed below, alive for the whole enumeration.
            let list = &mut *(out as *mut Vec<Monitor>);
            list.push(Monitor {
                left: r.left,
                top: r.top,
                width: r.right - r.left,
                height: r.bottom - r.top,
                primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
        TRUE
    }
    let mut list: Vec<Monitor> = Vec::new();
    // SAFETY: the callback only writes into `list`, which outlives the call.
    unsafe {
        EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(each), &mut list as *mut _ as LPARAM)
    };
    list.sort_by_key(|m| (m.left, m.top));
    list
}

/// Monitor `n`: 0 = the main one; 1, 2, ... = from the left. Falls back to
/// the main one when there is no such monitor.
pub fn pick(list: &[Monitor], n: u8) -> Option<Monitor> {
    let main = list.iter().find(|m| m.primary).or(list.first()).copied();
    match n {
        0 => main,
        n => list.get(n as usize - 1).copied().or(main),
    }
}

/// The size to send: at most `max_height` lines, same shape, even sides (H.264).
pub fn out_size(width: i32, height: i32, max_height: u32) -> (usize, usize) {
    let (w, h) = (width.max(2) as f64, height.max(2) as f64);
    let scale = (max_height.max(2) as f64 / h).min(1.0);
    let even = |v: f64| ((v.round() as usize) & !1).max(2);
    (even(w * scale), even(h * scale))
}

/// Captures one monitor, again and again, into the same buffer.
pub struct Capturer {
    screen: HDC,
    mem: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    src: Monitor,
    pub width: usize,
    pub height: usize,
}

// SAFETY: the handles belong to this value alone and GDI allows using them
// from any one thread at a time.
unsafe impl Send for Capturer {}

impl Capturer {
    pub fn new(src: Monitor, max_height: u32) -> Result<Capturer> {
        let (width, height) = out_size(src.width, src.height, max_height);
        // SAFETY: plain GDI calls; every handle is checked and freed in Drop.
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            if screen.is_null() {
                bail!("can't read the screen");
            }
            let mem = CreateCompatibleDC(screen);
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // top-down rows
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if mem.is_null() || bitmap.is_null() || bits.is_null() {
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                if !mem.is_null() {
                    DeleteDC(mem);
                }
                ReleaseDC(std::ptr::null_mut(), screen);
                bail!("not enough memory to capture the screen");
            }
            let old = SelectObject(mem, bitmap);
            SetStretchBltMode(mem, HALFTONE);
            SetBrushOrgEx(mem, 0, 0, std::ptr::null_mut());
            Ok(Capturer { screen, mem, bitmap, old, bits: bits as *mut u8, src, width, height })
        }
    }

    /// The monitor now, pointer included: BGRA, top-down, `width * 4` bytes a row.
    pub fn grab(&mut self) -> Result<&[u8]> {
        let (w, h, s) = (self.width as i32, self.height as i32, self.src);
        // SAFETY: the DCs and the bitmap are valid until Drop; `bits` points
        // at `width * height * 4` bytes owned by the bitmap.
        unsafe {
            let ok = if w == s.width && h == s.height {
                BitBlt(self.mem, 0, 0, w, h, self.screen, s.left, s.top, SRCCOPY)
            } else {
                StretchBlt(self.mem, 0, 0, w, h, self.screen, s.left, s.top, s.width, s.height, SRCCOPY)
            };
            if ok == 0 {
                // The secure desktop (UAC, lock screen) can't be read.
                bail!("the screen can't be captured right now");
            }
            self.draw_pointer();
            GdiFlush();
            Ok(std::slice::from_raw_parts(self.bits, self.width * self.height * 4))
        }
    }

    unsafe fn draw_pointer(&self) {
        let mut ci: CURSORINFO = std::mem::zeroed();
        ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) == 0 || ci.flags & CURSOR_SHOWING == 0 || ci.hCursor.is_null() {
            return;
        }
        let mut ii: ICONINFO = std::mem::zeroed();
        if GetIconInfo(ci.hCursor, &mut ii) == 0 {
            return;
        }
        let sx = self.width as f64 / self.src.width.max(1) as f64;
        let sy = self.height as f64 / self.src.height.max(1) as f64;
        let x = ((ci.ptScreenPos.x - self.src.left - ii.xHotspot as i32) as f64 * sx).round() as i32;
        let y = ((ci.ptScreenPos.y - self.src.top - ii.yHotspot as i32) as f64 * sy).round() as i32;
        let cw = (GetSystemMetrics(SM_CXCURSOR) as f64 * sx).round().max(8.0) as i32;
        let ch = (GetSystemMetrics(SM_CYCURSOR) as f64 * sy).round().max(8.0) as i32;
        DrawIconEx(self.mem, x, y, ci.hCursor, cw, ch, 0, std::ptr::null_mut(), DI_NORMAL);
        if !ii.hbmMask.is_null() {
            DeleteObject(ii.hbmMask);
        }
        if !ii.hbmColor.is_null() {
            DeleteObject(ii.hbmColor);
        }
    }
}

impl Drop for Capturer {
    fn drop(&mut self) {
        // SAFETY: handles created in `new`, freed once.
        unsafe {
            SelectObject(self.mem, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.mem);
            ReleaseDC(std::ptr::null_mut(), self.screen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_fit_and_stay_even() {
        assert_eq!(out_size(1920, 1080, 1080), (1920, 1080));
        assert_eq!(out_size(3840, 2160, 1080), (1920, 1080));
        assert_eq!(out_size(1920, 1080, 720), (1280, 720));
        assert_eq!(out_size(1366, 768, 1080), (1366, 768), "small screens go as they are");
        assert_eq!(out_size(1366, 768, 720), (1280, 720));
        assert_eq!(out_size(1281, 721, 2000), (1280, 720), "odd sides become even");
    }

    #[test]
    fn monitors_are_numbered_from_the_left() {
        let m = |left, primary| Monitor { left, top: 0, width: 100, height: 100, primary };
        let list = [m(-100, false), m(0, true), m(100, false)];
        assert_eq!(pick(&list, 0), Some(list[1]), "0 = the main monitor");
        assert_eq!(pick(&list, 1), Some(list[0]));
        assert_eq!(pick(&list, 3), Some(list[2]));
        assert_eq!(pick(&list, 9), Some(list[1]), "no such monitor: the main one");
        assert_eq!(pick(&[], 0), None);
    }

    #[test]
    fn captures_the_main_monitor() {
        dpi_aware();
        let list = monitors();
        assert!(!list.is_empty(), "at least one monitor");
        let main = pick(&list, 0).unwrap();
        let mut c = Capturer::new(main, 360).unwrap();
        let (w, h) = (c.width, c.height);
        assert!(h <= 360 && w > 0 && w % 2 == 0);
        // A session without a desktop (some CI) can't be read; that's an error, not a crash.
        if let Ok(px) = c.grab() {
            assert_eq!(px.len(), w * h * 4);
        }
    }
}
