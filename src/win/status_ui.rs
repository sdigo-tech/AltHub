//! Battery display of the resident: a tray icon of its own with the level as a number, a
//! notification when it runs low, and a small note on the desktop that can be dragged
//! anywhere. All of it only shows what the resident already knows; nothing here talks to
//! devices.

use std::cell::RefCell;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Tray icon id of the battery icon (the main icon is 1).
pub const BATTERY_ICON_ID: u32 = 2;

/// How full the battery is, for the icon colour.
#[derive(Clone, Copy, PartialEq)]
pub enum Level {
    Charging,
    Normal,
    Low,
    Critical,
}

impl Level {
    pub fn of(percent: u8, charging: bool) -> Level {
        if charging {
            Level::Charging
        } else if percent <= 15 {
            Level::Critical
        } else if percent <= 30 {
            Level::Low
        } else {
            Level::Normal
        }
    }
    /// Text colour on the taskbar (RGB).
    fn rgb(self) -> (u8, u8, u8) {
        match self {
            Level::Charging => (0x6F, 0xD0, 0x8C),
            Level::Normal => (0xF2, 0xF2, 0xF2),
            Level::Low => (0xF2, 0xB8, 0x4B),
            Level::Critical => (0xF0, 0x5A, 0x4F),
        }
    }
}

thread_local! {
    /// The icon currently shown (destroyed when replaced) and whether it was added.
    static BATTERY: RefCell<(Option<HICON>, bool)> = const { RefCell::new((None, false)) };
    static WIDGET: RefCell<Option<(HWND, Vec<u16>)>> = const { RefCell::new(None) };
}

/// Draw `text` (the level, "100" at most) as a small-icon sized, transparent icon.
fn number_icon(text: &str, level: Level) -> Option<HICON> {
    unsafe {
        let size = GetSystemMetrics(SM_CXSMICON).max(16);
        let screen = GetDC(HWND::default());
        let hdc = CreateCompatibleDC(screen);
        ReleaseDC(HWND::default(), screen);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(color) = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(hdc);
            return None;
        };
        let old_bmp = SelectObject(hdc, color);
        // White on black, then turn the brightness into alpha (GDI text has no alpha of its own).
        let rc = RECT { left: 0, top: 0, right: size, bottom: size };
        let black = CreateSolidBrush(COLORREF(0));
        FillRect(hdc, &rc, black);
        let _ = DeleteObject(black);
        let height = if text.len() >= 3 { size * 62 / 100 } else { size * 88 / 100 };
        let font = CreateFontW(
            -height,
            0,
            0,
            0,
            700,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            0,
            0,
            ANTIALIASED_QUALITY.0 as u32,
            0,
            w!("Bahnschrift"),
        );
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(0x00FFFFFF));
        let mut t: Vec<u16> = text.encode_utf16().collect();
        let mut r = rc;
        DrawTextW(hdc, &mut t, &mut r, DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_NOCLIP);
        SelectObject(hdc, old_font);
        let _ = DeleteObject(font);
        let _ = GdiFlush();
        let (cr, cg, cb) = level.rgb();
        let px = std::slice::from_raw_parts_mut(bits as *mut u8, (size * size * 4) as usize);
        for p in px.chunks_exact_mut(4) {
            let a = p[0].max(p[1]).max(p[2]) as u32;
            // Premultiplied BGRA.
            p[0] = (cb as u32 * a / 255) as u8;
            p[1] = (cg as u32 * a / 255) as u8;
            p[2] = (cr as u32 * a / 255) as u8;
            p[3] = a as u8;
        }
        SelectObject(hdc, old_bmp);
        let _ = DeleteDC(hdc);
        let mask = CreateBitmap(size, size, 1, 1, None);
        let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(color);
        let _ = DeleteObject(mask);
        icon
    }
}

fn copy_into(dst: &mut [u16], text: &str) {
    let t: Vec<u16> = text.encode_utf16().take(dst.len() - 1).collect();
    dst[..t.len()].copy_from_slice(&t);
}

/// Show (or update) the battery tray icon. `None` removes it.
pub fn set_battery_icon(hwnd: HWND, callback: u32, shown: Option<(u8, Level, &str)>) {
    unsafe {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: BATTERY_ICON_ID,
            ..Default::default()
        };
        let Some((percent, level, tip)) = shown else {
            BATTERY.with(|b| {
                let mut b = b.borrow_mut();
                if b.1 {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                }
                if let Some(old) = b.0.take() {
                    let _ = DestroyIcon(old);
                }
                b.1 = false;
            });
            return;
        };
        let Some(icon) = number_icon(&percent.to_string(), level) else { return };
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = callback;
        nid.hIcon = icon;
        copy_into(&mut nid.szTip, tip);
        BATTERY.with(|b| {
            let mut b = b.borrow_mut();
            let ok = if b.1 {
                Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() || Shell_NotifyIconW(NIM_ADD, &nid).as_bool()
            } else {
                Shell_NotifyIconW(NIM_ADD, &nid).as_bool()
            };
            if let Some(old) = b.0.replace(icon) {
                let _ = DestroyIcon(old);
            }
            b.1 = ok;
        });
    }
}

/// The taskbar was recreated (Explorer restarted): the battery icon must be added again.
pub fn battery_icon_lost() {
    BATTERY.with(|b| b.borrow_mut().1 = false);
}

/// A one-off notification from the main tray icon (id 1).
pub fn notify(hwnd: HWND, title: &str, text: &str) {
    unsafe {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_WARNING,
            ..Default::default()
        };
        copy_into(&mut nid.szInfoTitle, title);
        copy_into(&mut nid.szInfo, text);
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

// ---- Desktop note ----------------------------------------------------------------------

fn widget_pos_file() -> std::path::PathBuf {
    crate::paths::home().join("widget.json")
}

fn saved_pos() -> Option<(i32, i32)> {
    let text = std::fs::read_to_string(widget_pos_file()).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some((v["x"].as_i64()? as i32, v["y"].as_i64()? as i32))
}

fn save_pos(hwnd: HWND) {
    let mut rc = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rc) }.is_ok() {
        let _ = std::fs::write(widget_pos_file(), serde_json::json!({ "x": rc.left, "y": rc.top }).to_string());
    }
}

fn font_for(dpi: i32) -> HFONT {
    unsafe {
        CreateFontW(-(15 * dpi / 96), 0, 0, 0, 500, 0, 0, 0, DEFAULT_CHARSET.0 as u32, 0, 0, CLEARTYPE_QUALITY.0 as u32, 0, w!("Bahnschrift"))
    }
}

unsafe extern "system" fn widget_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            // Same graphite plate as the profile note.
            let bg = CreateSolidBrush(COLORREF(0x002C2420));
            FillRect(hdc, &rc, bg);
            let _ = DeleteObject(bg);
            let font = font_for(dpi);
            let old = SelectObject(hdc, font);
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00EEE8E4));
            WIDGET.with(|w| {
                if let Some((_, text)) = w.borrow().as_ref() {
                    let mut t = text.clone();
                    let mut r = RECT { left: 12 * dpi / 96, top: 0, right: rc.right - 12 * dpi / 96, bottom: rc.bottom };
                    DrawTextW(hdc, &mut t, &mut r, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                }
            });
            SelectObject(hdc, old);
            let _ = DeleteObject(font);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        // Drag anywhere on the note to move it.
        WM_NCHITTEST => LRESULT(HTCAPTION as isize),
        WM_EXITSIZEMOVE => {
            save_pos(hwnd);
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn widget_window() -> Option<HWND> {
    if let Some(h) = WIDGET.with(|w| w.borrow().as_ref().map(|x| x.0)) {
        return Some(h);
    }
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let class = w!("AltHubStatus");
        let wc = WNDCLASSW { lpfnWndProc: Some(widget_proc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            class,
            w!("Alt Hub の電池"),
            WS_POPUP,
            0,
            0,
            10,
            10,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .ok()?;
        let _ = SetLayeredWindowAttributes(h, COLORREF(0), 230, LWA_ALPHA);
        // Where it was left last time, else the bottom-left of the primary work area.
        let (x, y) = saved_pos().unwrap_or_else(|| {
            let mut wa = RECT::default();
            let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut wa as *mut RECT as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
            (wa.left + 24, wa.bottom - 80)
        });
        let _ = SetWindowPos(h, HWND_TOPMOST, x, y, 10, 10, SWP_NOACTIVATE);
        WIDGET.with(|w| *w.borrow_mut() = Some((h, vec![])));
        Some(h)
    }
}

/// Keep the note on a visible monitor (a monitor may have been unplugged since).
fn keep_on_screen(h: HWND) {
    unsafe {
        let mut rc = RECT::default();
        if GetWindowRect(h, &mut rc).is_err() {
            return;
        }
        let pt = POINT { x: rc.left + 8, y: rc.top + 8 };
        if MonitorFromPoint(pt, MONITOR_DEFAULTTONULL).is_invalid() {
            let mut wa = RECT::default();
            let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut wa as *mut RECT as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
            let _ = SetWindowPos(h, HWND_TOPMOST, wa.left + 24, wa.bottom - 80, 0, 0, SWP_NOACTIVATE | SWP_NOSIZE);
        }
    }
}

/// Show the desktop note with `text`, or hide it (`None`). `hidden_for_fullscreen` hides it
/// for now without forgetting the text.
pub fn set_widget(text: Option<&str>, hidden_for_fullscreen: bool) {
    let Some(text) = text else {
        if let Some(h) = WIDGET.with(|w| w.borrow().as_ref().map(|x| x.0)) {
            unsafe {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
        return;
    };
    let Some(h) = widget_window() else { return };
    let t: Vec<u16> = text.encode_utf16().collect();
    let changed = WIDGET.with(|w| {
        let mut w = w.borrow_mut();
        let x = w.as_mut().unwrap();
        let changed = x.1 != t;
        x.1 = t.clone();
        changed
    });
    unsafe {
        if hidden_for_fullscreen {
            let _ = ShowWindow(h, SW_HIDE);
            return;
        }
        if changed || !IsWindowVisible(h).as_bool() {
            let dpi = GetDpiForWindow(h).max(96) as i32;
            let hdc = GetDC(h);
            let font = font_for(dpi);
            let old = SelectObject(hdc, font);
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(hdc, &t, &mut size);
            SelectObject(hdc, old);
            let _ = DeleteObject(font);
            ReleaseDC(h, hdc);
            let width = (size.cx + 24 * dpi / 96).min(480 * dpi / 96);
            let height = 30 * dpi / 96;
            let _ = SetWindowPos(h, HWND_TOPMOST, 0, 0, width, height, SWP_NOACTIVATE | SWP_NOMOVE);
            let rgn = CreateRoundRectRgn(0, 0, width + 1, height + 1, 10 * dpi / 96, 10 * dpi / 96);
            let _ = SetWindowRgn(h, rgn, true);
            keep_on_screen(h);
            let _ = InvalidateRect(h, None, true);
        }
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        // Stay above windows that became topmost later (but below full-screen apps, see above).
        let _ = SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
    }
}

/// Whether the window in front covers its whole monitor (a game or video in full screen).
pub fn fullscreen_in_front() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || fg == GetShellWindow() || fg == GetDesktopWindow() {
            return false;
        }
        // The desktop itself ("Progman"/"WorkerW") also covers the monitor.
        let mut class = [0u16; 32];
        let n = GetClassNameW(fg, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..n]);
        if class == "Progman" || class == "WorkerW" {
            return false;
        }
        let mut rc = RECT::default();
        if GetWindowRect(fg, &mut rc).is_err() {
            return false;
        }
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        rc.left <= m.left && rc.top <= m.top && rc.right >= m.right && rc.bottom >= m.bottom
    }
}
