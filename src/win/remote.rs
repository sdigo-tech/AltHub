//! Commands to the running resident (WM_COPYDATA to its tray window, tag MGH_COPYDATA).

use anyhow::{bail, Result};

/// Send `cmd` ("pin <id>", "auto", "reload", "keycheck on|off"); the resident's reply:
/// 0 = refused, 1 = done, 2 = done with a note.
pub fn send(cmd: &str) -> Result<usize> {
    send_with_timeout(cmd, 3000)
}

/// `send`, waiting up to `ms` for the reply.
pub fn send_with_timeout(cmd: &str, ms: u32) -> Result<usize> {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, WPARAM};
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_COPYDATA};
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<HWND>);
        let mut buf = [0u16; 64];
        let n = GetClassNameW(h, &mut buf);
        if String::from_utf16_lossy(&buf[..n.max(0) as usize]) == "AltHubTray" {
            v.push(h);
        }
        BOOL(1)
    }
    let mut found: Vec<HWND> = vec![];
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut found as *mut _ as isize));
    }
    let Some(h) = found.first() else { bail!("常駐が動いていません") };
    let bytes = cmd.as_bytes();
    let cds = COPYDATASTRUCT { dwData: crate::MGH_COPYDATA, cbData: bytes.len() as u32, lpData: bytes.as_ptr() as *mut _ };
    let mut result = 0usize;
    let ok = unsafe {
        SendMessageTimeoutW(
            *h,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&cds as *const _ as isize),
            SMTO_ABORTIFHUNG,
            ms,
            Some(&mut result),
        )
    };
    if ok.0 == 0 {
        bail!("常駐が応答しません");
    }
    Ok(result)
}
