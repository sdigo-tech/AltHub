//! Execute PC-side actions with normal user rights (no injection into other processes).

use crate::config::Action;
use crate::keys;
use anyhow::{anyhow, bail, Context, Result};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, HWND};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    VIRTUAL_KEY,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

fn key_input(vk: u16, up: bool) -> INPUT {
    // Navigation keys need the extended flag to be told apart from the numeric keypad.
    let extended = matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x5B | 0x5C | 0x5D | 0x6F | 0x90);
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

/// Press and release a key combination ("Ctrl+W").
pub fn send_keys(spec: &str) -> Result<()> {
    let combo = keys::parse(spec).map_err(|m| anyhow!(m))?;
    let vk = keys::vk_of(combo.key).ok_or_else(|| anyhow!("{} は送れないキーです", spec))?;
    let mods = keys::modifier_vks(combo.modifiers);
    let mut inputs: Vec<INPUT> = mods.iter().map(|&m| key_input(m, false)).collect();
    inputs.push(key_input(vk, false));
    inputs.push(key_input(vk, true));
    inputs.extend(mods.iter().rev().map(|&m| key_input(m, true)));
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        // Spec: the failure code alone does not tell the cause (UIPI, secure desktop...).
        let err = unsafe { GetLastError() };
        bail!(
            "キーを送れませんでした。送り先が管理者権限のアプリか、ロック画面の可能性があります。送れた数 {} / {}、コード {}",
            sent,
            inputs.len(),
            err.0
        );
    }
    Ok(())
}

/// Whether this process runs as administrator.
/// Unknown counts as yes (the safe side for the input checks); only a real answer is kept.
pub fn elevated() -> bool {
    static E: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if let Some(e) = E.get() {
        return *e;
    }
    match super::foreground::is_elevated(std::process::id()) {
        Some(e) => *E.get_or_init(|| e),
        None => true,
    }
}

/// Start a program through Explorer, so it gets the user's normal rights even when this
/// process runs as administrator (the desktop's IShellDispatch2::ShellExecute).
pub fn run_via_explorer(path: &str, args: Option<&str>) -> Result<()> {
    use windows::core::{Interface, BSTR, VARIANT};
    use windows::Win32::System::Com::{CoCreateInstance, IDispatch, IServiceProvider, CLSCTX_LOCAL_SERVER};
    use windows::Win32::UI::Shell::{
        IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellView, IShellWindows, ShellWindows, SID_STopLevelBrowser,
        SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, CSIDL_DESKTOP,
    };
    super::com_init();
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).context("1 ShellWindows")?;
        let mut hwnd = 0i32;
        let disp: IDispatch = windows.FindWindowSW(
            &VARIANT::from(CSIDL_DESKTOP as i32),
            &VARIANT::default(),
            SWC_DESKTOP,
            &mut hwnd,
            SWFO_NEEDDISPATCH,
        ).context("2 FindWindowSW")?;
        let sp: IServiceProvider = disp.cast().context("3 IServiceProvider")?;
        let browser: IShellBrowser = sp.QueryService(&SID_STopLevelBrowser).context("4 QueryService")?;
        let view: IShellView = browser.QueryActiveShellView().context("5 view")?;
        // The view hands out IDispatch; IShellFolderViewDual is asked from that.
        let item: IDispatch = view.GetItemObject(SVGIO_BACKGROUND).context("6 GetItemObject")?;
        let folder: IShellFolderViewDual = item.cast().context("6b IShellFolderViewDual")?;
        let app: IShellDispatch2 = folder.Application().context("7 Application")?.cast().context("8 IShellDispatch2")?;
        let dir = std::path::Path::new(path).parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
        app.ShellExecute(
            &BSTR::from(path),
            &VARIANT::from(BSTR::from(args.unwrap_or(""))),
            &VARIANT::from(BSTR::from(dir)),
            &VARIANT::from(BSTR::from("open")),
            &VARIANT::from(1i32),
        )?;
    }
    Ok(())
}

/// Start a program the user chose, with normal rights (also when this process runs as
/// administrator: then through Explorer).
pub fn run(path: &str, args: Option<&str>) -> Result<()> {
    if elevated() {
        return run_via_explorer(path, args).map_err(|e| anyhow!("{} を起動できませんでした：{}", path, e));
    }
    let p: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let a: Option<Vec<u16>> = args.map(|a| a.encode_utf16().chain(Some(0)).collect());
    let r = unsafe {
        ShellExecuteW(
            HWND::default(),
            windows::core::w!("open"),
            PCWSTR(p.as_ptr()),
            a.as_ref().map(|a| PCWSTR(a.as_ptr())).unwrap_or(PCWSTR::null()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (r.0 as isize) <= 32 {
        bail!("{} を起動できませんでした。コード {}", path, r.0 as isize);
    }
    Ok(())
}

pub fn execute(a: &Action, owner: &str) -> Result<()> {
    // Same rule as key actions (remap.rs): as administrator, keys from the user-writable
    // settings are not typed into another administrator window (stopping a macro is fine).
    let only_stops = matches!(a, Action::Macro { mode, .. } if super::macros::press_stops(*mode));
    if !matches!(a, Action::Run { .. }) && !only_stops && elevated() && super::foreground::input_refused_in_front() {
        bail!("前面が管理者のアプリのため、送りませんでした");
    }
    match a {
        Action::Keys { keys } => send_keys(keys),
        Action::Run { path, args, enabled } => {
            if !*enabled {
                bail!("この起動の割り当ては、読み込んだ設定のため無効のままです。設定画面で確かめると有効になります");
            }
            run(path, args.as_deref())
        }
        Action::Macro { enabled: false, .. } => {
            bail!("このマクロは、読み込んだ設定のため無効のままです。設定画面で確かめると有効になります")
        }
        Action::Macro { steps, mode, .. } => match super::macros::press(steps, *mode, owner).map_err(|m| anyhow!(m))? {
            super::macros::Started::Playing => Ok(()),
            // Stopping is what a second press of an on/off macro is for.
            super::macros::Started::StoppedPrevious if *mode == crate::config::MacroMode::Toggle => Ok(()),
            super::macros::Started::StoppedPrevious => bail!("再生中のマクロを止めました"),
        },
    }
}
