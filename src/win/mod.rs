//! Windows-specific parts. Device writes go only through hidpp::Channel::write_call
//! (an allowed list of calls, after authorize_writes).

pub mod actions;
pub mod analog;
pub mod autostart;
pub mod camera;
pub mod engine;
pub mod foreground;
pub mod ghub;
pub mod hid;
pub mod hidpp;
pub mod lamparray;
pub mod onboard_dev;
pub mod osd;
pub mod lighting;
pub mod macros;
pub mod keymap;
pub mod remap;
pub mod remote;
pub mod status_ui;

use windows::core::PWSTR;

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Read a CoTaskMem-allocated string and free it.
pub(crate) unsafe fn take_pwstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = p.to_string().unwrap_or_default();
    windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
    s
}

/// Initialise COM for this thread (multi-threaded apartment). Safe to call repeatedly.
pub fn com_init() {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
}
