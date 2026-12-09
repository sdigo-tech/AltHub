//! Read the current foreground window and its owning executable.

use super::from_wide;
use crate::resolve::{Foreground, ForegroundKind, PathSource};
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId};

/// Window classes of shell UI that only briefly hold the foreground.
const TRANSIENT_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "MultitaskingViewFrame",
    "XamlExplorerHostIslandWindow",
    "ForegroundStaging",
    "TaskSwitcherWnd",
    "TopLevelWindowForOverflowXamlIsland",
    "NotifyIconOverflowWindow",
];

/// Shell processes whose windows are transient (Start menu, search, notification center).
const TRANSIENT_EXES: &[&str] = &[
    "startmenuexperiencehost.exe",
    "searchhost.exe",
    "shellexperiencehost.exe",
    // Touch keyboard / emoji panel / IME UI.
    "textinputhost.exe",
];

pub fn current(own_pid: u32) -> Foreground {
    let hwnd = unsafe { GetForegroundWindow() };
    describe(hwnd, own_pid)
}

pub fn describe(hwnd: HWND, own_pid: u32) -> Foreground {
    if hwnd.0.is_null() {
        return Foreground::unreadable("前面ウィンドウがありません。ロック画面や UAC の画面、切り替えの途中などです");
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return Foreground::unreadable("前面ウィンドウのプロセスIDを取得できない");
    }
    let mut class_buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut class_buf) };
    let window_class = if n > 0 { Some(from_wide(&class_buf[..n as usize])) } else { None };

    let (mut exe_path, mut note) = match image_path(pid) {
        Ok(p) => (Some(p), None),
        Err(e) => (None, Some(format!("パスを取得できない：{}", e))),
    };
    // Store (UWP) apps: the frame belongs to ApplicationFrameHost; the app is a child window's process.
    if exe_path.as_deref().is_some_and(|p| p.to_lowercase().ends_with("\\applicationframehost.exe")) {
        match uwp_child_pid(hwnd, pid) {
            Some(child) => {
                pid = child;
                match image_path(child) {
                    Ok(p) => exe_path = Some(p),
                    Err(e) => {
                        exe_path = None;
                        note = Some(format!("ストアアプリのパスを取得できない：{}", e));
                    }
                }
            }
            None => {
                return Foreground {
                    kind: ForegroundKind::Unreadable,
                    pid,
                    exe_path: None,
                    exe_name: None,
                    window_class,
                    path_source: PathSource::None,
                    note: Some("ストアアプリの本体が見つかりません。起動中か中断中の可能性があります".into()),
                }
            }
        }
    }
    let (exe_name, path_source) = match &exe_path {
        Some(p) => (p.rsplit('\\').next().map(String::from), PathSource::ImageName),
        None => match snapshot_name(pid) {
            Some(n) => (Some(n), PathSource::Snapshot),
            None => {
                note = Some(format!("{}／スナップショットにもない", note.unwrap_or_default()));
                (None, PathSource::None)
            }
        },
    };

    let own_window = exe_name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case("ahub-ui.exe"));
    let kind = if pid == own_pid || own_window {
        ForegroundKind::Own
    } else if window_class.as_deref().is_some_and(|c| TRANSIENT_CLASSES.contains(&c))
        || exe_name.as_deref().is_some_and(|n| TRANSIENT_EXES.contains(&n.to_lowercase().as_str()))
    {
        ForegroundKind::Transient
    } else if exe_name.is_none() {
        ForegroundKind::Unreadable
    } else {
        ForegroundKind::App
    };

    Foreground { kind, pid, exe_path, exe_name, window_class, path_source, note }
}

/// The process of the first child window that is not owned by the frame host.
fn uwp_child_pid(frame: HWND, frame_pid: u32) -> Option<u32> {
    use windows::Win32::Foundation::{BOOL, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::EnumChildWindows;
    struct Search {
        frame_pid: u32,
        found: Option<u32>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let s = &mut *(lp.0 as *mut Search);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != 0 && pid != s.frame_pid {
            s.found = Some(pid);
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut s = Search { frame_pid, found: None };
    unsafe {
        let _ = EnumChildWindows(frame, Some(cb), LPARAM(&mut s as *mut _ as isize));
    }
    s.found
}

/// Whether the foreground window covers its whole monitor (a game or a full-screen video).
pub fn foreground_is_fullscreen() -> bool {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, GetShellWindow, GetDesktopWindow};
    unsafe {
        let h = GetForegroundWindow();
        if h.0.is_null() || h == GetShellWindow() || h == GetDesktopWindow() {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() {
            return false;
        }
        let m = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(m, &mut mi).as_bool() {
            return false;
        }
        let mr = mi.rcMonitor;
        r.left <= mr.left && r.top <= mr.top && r.right >= mr.right && r.bottom >= mr.bottom
    }
}

/// Visible top-level windows, one entry per process (what the user can switch to).
pub fn visible_apps(own_pid: u32) -> Vec<Foreground> {
    use windows::Win32::Foundation::{BOOL, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextLengthW, IsWindowVisible};
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<HWND>);
        if IsWindowVisible(hwnd).as_bool() && GetWindowTextLengthW(hwnd) > 0 {
            v.push(hwnd);
        }
        BOOL(1)
    }
    let mut hwnds: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut hwnds as *mut _ as isize));
    }
    let mut seen = std::collections::HashSet::new();
    hwnds
        .into_iter()
        .map(|h| describe(h, own_pid))
        .filter(|f| f.pid != 0 && seen.insert(f.pid))
        .collect()
}

type Handler = Box<dyn FnMut(HWND, u32)>;

thread_local! {
    static HANDLER: std::cell::RefCell<Option<Handler>> = std::cell::RefCell::new(None);
}

unsafe extern "system" fn hook_proc(
    _hook: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    time_ms: u32,
) {
    HANDLER.with(|h| {
        let Ok(mut h) = h.try_borrow_mut() else {
            // Re-entered while the handler runs (e.g. during a cross-process call inside it).
            // Remember it and run once more when the current call returns.
            PENDING.with(|p| p.set(Some(time_ms)));
            return;
        };
        if let Some(f) = h.as_mut() {
            f(hwnd, time_ms);
            while let Some(t) = PENDING.with(|p| p.take()) {
                f(GetForegroundWindow(), t);
            }
        }
    });
}

thread_local! {
    static PENDING: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// Watch foreground changes on this thread. The thread must run a message loop.
/// `handler(hwnd, event_tick_ms)` is called for each change.
pub fn install_hook(handler: Handler) -> windows::core::Result<()> {
    use windows::Win32::UI::Accessibility::SetWinEventHook;
    use windows::Win32::UI::WindowsAndMessaging::{EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT};
    HANDLER.with(|h| *h.borrow_mut() = Some(handler));
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(hook_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    if hook.0.is_null() {
        return Err(windows::core::Error::from_win32());
    }
    Ok(())
}

/// Whether the window in front belongs to a program running as administrator.
/// Whether input sent now would go to an app run as administrator that the user did not allow
/// for macros (autostart::admin_allowed_apps; read again when the file changes).
pub fn input_refused_in_front() -> bool {
    use std::sync::Mutex;
    use std::time::SystemTime;
    static ALLOWED: Mutex<(Option<SystemTime>, Vec<String>)> = Mutex::new((None, Vec::new()));
    let pid = unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        pid
    };
    // Nothing in front (mid-switch): where the input lands is not known, so it is refused.
    if pid == 0 {
        return true;
    }
    if !is_elevated(pid).unwrap_or(true) {
        return false;
    }
    let Ok(path) = image_path(pid) else { return true };
    let file = super::autostart::admin_dir().ok().map(|d| d.join(super::autostart::ALLOWED_APPS));
    let mtime = file.as_ref().and_then(|f| std::fs::metadata(f).and_then(|m| m.modified()).ok());
    let mut a = ALLOWED.lock().unwrap_or_else(|e| e.into_inner());
    if a.0 != mtime {
        *a = (mtime, super::autostart::admin_allowed_apps());
    }
    !a.1.contains(&path.to_lowercase())
}

pub fn front_is_elevated() -> bool {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        pid != 0 && is_elevated(pid).unwrap_or(true)
    }
}

/// Whether `pid` runs with administrator rights (None if it cannot be told).
pub fn is_elevated(pid: u32) -> Option<bool> {
    use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows::Win32::System::Threading::OpenProcessToken;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut token = windows::Win32::Foundation::HANDLE::default();
        let opened = OpenProcessToken(h, TOKEN_QUERY, &mut token);
        let _ = CloseHandle(h);
        if let Err(e) = opened {
            // A normal program may not read an administrator program's token: the process
            // could be opened but its token is refused, which is how elevation shows from here.
            return (e.code() == windows::Win32::Foundation::E_ACCESSDENIED).then_some(true);
        }
        let mut e = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let r = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut e as *mut _ as *mut core::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        r.ok()?;
        Some(e.TokenIsElevated != 0)
    }
}

/// Full image path with the least privilege that works for other users' / protected processes.
pub fn image_path(pid: u32) -> windows::core::Result<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r?;
        Ok(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Executable file name of `pid` from a process snapshot (no process handle needed).
pub fn snapshot_name(pid: u32) -> Option<String> {
    processes().into_iter().find(|(p, _)| *p == pid).map(|(_, n)| n)
}

/// (pid, exe file name) of all processes.
pub fn processes() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                out.push((e.th32ProcessID, from_wide(&e.szExeFile)));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}
