//! A tiny on-screen note shown for a moment when the profile changes. It never takes focus
//! and lets clicks through (WS_EX_NOACTIVATE | WS_EX_TRANSPARENT), so it cannot disturb a
//! game or whatever is in front.

use super::wide;
use std::cell::RefCell;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

const TIMER_HIDE: usize = 1;
const SHOW_MS: u32 = 1200;

thread_local! {
    static OSD: RefCell<Option<(HWND, Vec<u16>)>> = const { RefCell::new(None) };
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let s = |v: i32| v * dpi / 96;
            // Graphite plate, signal-orange edge, light text (matches the settings window).
            let bg = CreateSolidBrush(COLORREF(0x002C2420));
            FillRect(hdc, &rc, bg);
            let _ = DeleteObject(bg);
            let accent = CreateSolidBrush(COLORREF(0x000C41C2));
            let bar = RECT { left: 0, top: 0, right: s(4), bottom: rc.bottom };
            FillRect(hdc, &bar, accent);
            let _ = DeleteObject(accent);
            let font = CreateFontW(-s(18), 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET.0 as u32, 0, 0, CLEARTYPE_QUALITY.0 as u32, 0, w!("Bahnschrift"));
            let old = SelectObject(hdc, font);
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00EEE8E4));
            OSD.with(|o| {
                if let Some((_, text)) = o.borrow().as_ref() {
                    let mut t = text.clone();
                    let len = t.len().saturating_sub(1);
                    let mut r = RECT { left: s(16), top: 0, right: rc.right - s(12), bottom: rc.bottom };
                    DrawTextW(hdc, &mut t[..len], &mut r, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                }
            });
            SelectObject(hdc, old);
            let _ = DeleteObject(font);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_HIDE => {
            let _ = KillTimer(hwnd, TIMER_HIDE);
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn window() -> Option<HWND> {
    if let Some(h) = OSD.with(|o| o.borrow().as_ref().map(|x| x.0)) {
        return Some(h);
    }
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let class = w!("AltHubOsd");
        let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            class,
            w!("Alt Hub"),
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
        let _ = SetLayeredWindowAttributes(h, COLORREF(0), 235, LWA_ALPHA);
        OSD.with(|o| *o.borrow_mut() = Some((h, vec![0])));
        Some(h)
    }
}

/// Show `text` near the bottom-right corner of the monitor the user is looking at.
pub fn show(text: &str) {
    let Some(h) = window() else { return };
    let t = wide(text);
    OSD.with(|o| {
        if let Some(x) = o.borrow_mut().as_mut() {
            x.1 = t.clone();
        }
    });
    unsafe {
        // The monitor of the foreground window (where the user is looking).
        let fg = GetForegroundWindow();
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return;
        }
        let wa = mi.rcWork;
        // Place first so the DPI of that monitor applies, then size from the text.
        let _ = SetWindowPos(h, HWND_TOPMOST, wa.right - 40, wa.bottom - 40, 10, 10, SWP_NOACTIVATE);
        let dpi = GetDpiForWindow(h).max(96) as i32;
        let s = |v: i32| v * dpi / 96;
        let hdc = GetDC(h);
        let font = CreateFontW(-s(18), 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET.0 as u32, 0, 0, CLEARTYPE_QUALITY.0 as u32, 0, w!("Bahnschrift"));
        let old = SelectObject(hdc, font);
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &t[..t.len() - 1], &mut size);
        SelectObject(hdc, old);
        let _ = DeleteObject(font);
        ReleaseDC(h, hdc);
        let width = (size.cx + s(28)).min(s(420));
        let height = s(40);
        let x = wa.right - width - s(24);
        let y = wa.bottom - height - s(24);
        let _ = SetWindowPos(h, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE);
        let rgn = CreateRoundRectRgn(0, 0, width + 1, height + 1, s(12), s(12));
        let _ = SetWindowRgn(h, rgn, true);
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        let _ = InvalidateRect(h, None, true);
        let _ = SetTimer(h, TIMER_HIDE, SHOW_MS, None);
    }
}

