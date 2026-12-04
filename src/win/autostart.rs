//! Per-user logon start via a shortcut in the Startup folder (no admin rights needed).
//!
//! The Startup folder already exists, so it is not affected by AppData redirection of
//! packaged parent processes, unlike a newly created folder or an HKCU value.

use super::{take_pwstr, wide};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use windows::core::{Interface, PCWSTR};
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{FOLDERID_Programs, FOLDERID_Startup, IShellLinkW, SHGetKnownFolderPath, ShellLink, KF_FLAG_DEFAULT};

pub const SHORTCUT_NAME: &str = "Alt Hub.lnk";

pub fn startup_dir() -> Result<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Startup, KF_FLAG_DEFAULT, None)?;
        Ok(PathBuf::from(take_pwstr(p)))
    }
}

pub fn shortcut_path() -> Result<PathBuf> {
    Ok(startup_dir()?.join(SHORTCUT_NAME))
}

pub fn is_enabled() -> Result<bool> {
    Ok(shortcut_path()?.exists())
}

pub fn enable(target: &Path) -> Result<PathBuf> {
    let lnk = shortcut_path()?;
    write_shortcut(&lnk, target, "Alt Hub（常駐）")?;
    Ok(lnk)
}

/// Start menu entry for the settings window.
pub fn start_menu_path() -> Result<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None)?;
        Ok(PathBuf::from(take_pwstr(p)).join("Alt Hub.lnk"))
    }
}

pub fn add_start_menu(target: &Path) -> Result<PathBuf> {
    let lnk = start_menu_path()?;
    write_shortcut(&lnk, target, "Alt Hub の設定")?;
    Ok(lnk)
}

pub fn remove_start_menu() -> Result<bool> {
    let lnk = start_menu_path()?;
    if lnk.exists() {
        std::fs::remove_file(&lnk)?;
        return Ok(true);
    }
    Ok(false)
}

fn write_shortcut(lnk: &Path, target: &Path, description: &str) -> Result<()> {
    super::com_init();
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let t = wide(&target.to_string_lossy());
        link.SetPath(PCWSTR(t.as_ptr()))?;
        if let Some(dir) = target.parent() {
            let d = wide(&dir.to_string_lossy());
            link.SetWorkingDirectory(PCWSTR(d.as_ptr()))?;
        }
        let desc = wide(description);
        link.SetDescription(PCWSTR(desc.as_ptr()))?;
        let pf: IPersistFile = link.cast()?;
        let l = wide(&lnk.to_string_lossy());
        pf.Save(PCWSTR(l.as_ptr()), true).context("ショートカットを保存できません")?;
    }
    Ok(())
}

pub fn disable() -> Result<bool> {
    let lnk = shortcut_path()?;
    if lnk.exists() {
        std::fs::remove_file(&lnk)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

// ---- start as administrator (Task Scheduler) ------------------------------------------------
// A shortcut in the Startup folder cannot start a program as administrator without a prompt
// at every logon. A task with "highest privileges" can. Its program is a copy in Program
// Files, which only administrators can change: a task pointing into the user's folders would
// let any program of the user swap the file and get administrator rights without a prompt.
// Registering, updating and removing go through one administrator prompt (UAC) each.

/// This Windows account's SID ("S-1-5-21-..."), which names its task and its folder.
fn user_sid() -> Result<String> {
    use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut buf = vec![0u8; 256];
        let mut len = 0u32;
        let r = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr() as *mut core::ffi::c_void), buf.len() as u32, &mut len);
        let _ = CloseHandle(token);
        r?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = windows::core::PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut s)?;
        let out = s.to_string().unwrap_or_default();
        let _ = LocalFree(HLOCAL(s.0 as *mut _));
        Ok(out)
    }
}

/// The task's name, per Windows account (task names are machine-wide).
pub fn admin_task_name() -> String {
    format!("AltHub-Admin-{}", user_sid().unwrap_or_else(|_| "unknown".into()))
}

/// Where this account's task copy of the resident lives: Program Files (asked from Windows,
/// not from environment variables), administrators only.
pub fn admin_dir() -> Result<PathBuf> {
    use windows::Win32::UI::Shell::FOLDERID_ProgramFiles;
    let pf = unsafe { PathBuf::from(take_pwstr(SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)?)) };
    Ok(pf.join("Alt Hub").join(user_sid()?))
}

/// The one program the task runs. The settings window and `ahub` stay in the user's folder
/// (they run with normal rights and can be updated without a prompt).
pub const ADMIN_PROGRAM: &str = "ahubd.exe";

fn task_folder() -> Result<windows::Win32::System::TaskScheduler::ITaskFolder> {
    use windows::core::{BSTR, VARIANT};
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::System::TaskScheduler::{ITaskService, TaskScheduler};
    super::com_init();
    unsafe {
        let svc: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).context("タスク スケジューラを開けません")?;
        let none = VARIANT::default();
        svc.Connect(&none, &none, &none, &none).context("タスク スケジューラにつながりません")?;
        Ok(svc.GetFolder(&BSTR::from(r"\"))?)
    }
}

/// Whether the administrator task exists. An error (scheduler unavailable, access refused)
/// is not taken as "no task".
pub fn admin_enabled() -> Result<bool> {
    use windows::core::BSTR;
    let folder = task_folder()?;
    match unsafe { folder.GetTask(&BSTR::from(admin_task_name())) } {
        Ok(_) => Ok(true),
        // ERROR_FILE_NOT_FOUND / ERROR_PATH_NOT_FOUND as HRESULTs
        Err(e) if matches!(e.code().0 as u32, 0x8007_0002 | 0x8007_0003) => Ok(false),
        Err(e) => Err(anyhow::anyhow!("管理者として起動するタスクを確かめられません：{}", e)),
    }
}

/// Whether this Windows account can run programs as administrator at all (an administrator
/// account, whether elevated now or not; with UAC off, one that already is). A standard
/// user's task would run with normal rights.
pub fn can_be_admin() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TokenElevationType, TokenElevationTypeFull, TokenElevationTypeLimited, TOKEN_ELEVATION_TYPE, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut t = TOKEN_ELEVATION_TYPE::default();
        let mut len = 0u32;
        let r = GetTokenInformation(token, TokenElevationType, Some(&mut t as *mut _ as *mut core::ffi::c_void), std::mem::size_of::<TOKEN_ELEVATION_TYPE>() as u32, &mut len);
        let _ = CloseHandle(token);
        (r.is_ok() && (t == TokenElevationTypeLimited || t == TokenElevationTypeFull)) || super::actions::elevated()
    }
}

/// The task: at this user's logon, start `ahubd` with the highest rights, on battery too and
/// without the default 3-day limit.
pub fn admin_task_xml(ahubd: &Path, user: &str) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let dir = ahubd.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Alt Hub（常駐）を管理者として起動します</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{cmd}</Command><WorkingDirectory>{dir}</WorkingDirectory></Exec></Actions>
</Task>
"#,
        user = esc(user),
        cmd = esc(&ahubd.to_string_lossy()),
        dir = esc(&dir)
    )
}

fn current_user() -> String {
    let d = std::env::var("USERDOMAIN").unwrap_or_default();
    let u = std::env::var("USERNAME").unwrap_or_default();
    if d.is_empty() { u } else { format!(r"{}\{}", d, u) }
}

/// Copy the resident from `src` into Program Files and register the task there. Must run as
/// administrator (the `ahub admin-apply on` step behind the prompt). The definition is built
/// here, in the elevated process, not read from a file others could change.
pub fn install_admin(src: &Path) -> Result<()> {
    use windows::core::{BSTR, VARIANT};
    use windows::Win32::System::TaskScheduler::{TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN};
    let dir = admin_dir()?;
    std::fs::create_dir_all(&dir).with_context(|| format!("{} を作れません", dir.display()))?;
    std::fs::copy(src.join(ADMIN_PROGRAM), dir.join(ADMIN_PROGRAM)).with_context(|| format!("{} を {} に置けません", ADMIN_PROGRAM, dir.display()))?;
    let xml = admin_task_xml(&dir.join(ADMIN_PROGRAM), &current_user());
    let folder = task_folder()?;
    let none = VARIANT::default();
    unsafe {
        folder
            .RegisterTask(&BSTR::from(admin_task_name()), &BSTR::from(xml), TASK_CREATE_OR_UPDATE.0, &none, &none, TASK_LOGON_INTERACTIVE_TOKEN, &none)
            .context("タスクを登録できません")?;
    }
    Ok(())
}

/// Apps run as administrator that may still get macros and one-shot actions, kept next to the
/// administrator copy of the resident (only an administrator can change it).
pub const ALLOWED_APPS: &str = "allowed-apps.json";

/// The apps the user allowed (full paths, lower case). Empty without administrator mode.
pub fn admin_allowed_apps() -> Vec<String> {
    admin_dir()
        .ok()
        .and_then(|d| std::fs::read_to_string(d.join(ALLOWED_APPS)).ok())
        .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.to_lowercase())
        .collect()
}

/// Check a list of allowed apps: full paths of .exe files, at most 50.
pub fn check_allowed_apps(paths: &[String]) -> Result<Vec<String>> {
    if paths.len() > 50 {
        anyhow::bail!("登録できるのは 50 個までです");
    }
    let mut out: Vec<String> = vec![];
    for p in paths {
        let path = Path::new(p);
        if !path.is_absolute() || !p.to_lowercase().ends_with(".exe") || p.contains(['"', '|', '*', '?']) {
            anyhow::bail!("「{}」は実行ファイルのフルパスではありません", p);
        }
        if !out.iter().any(|q| q.eq_ignore_ascii_case(p)) {
            out.push(p.clone());
        }
    }
    Ok(out)
}

/// Write the allowed apps. Must run as administrator (the folder is in Program Files).
pub fn set_admin_allowed_apps(paths: &[String]) -> Result<()> {
    let list = check_allowed_apps(paths)?;
    let dir = admin_dir()?;
    if !dir.join(ADMIN_PROGRAM).exists() {
        anyhow::bail!("管理者として動かす設定がオフです");
    }
    let tmp = dir.join(format!("{}.tmp", ALLOWED_APPS));
    std::fs::write(&tmp, serde_json::to_string_pretty(&list)?).with_context(|| format!("{} に書けません", dir.display()))?;
    std::fs::rename(&tmp, dir.join(ALLOWED_APPS))?;
    Ok(())
}

/// Remove the task and this account's Program Files copy. Must run as administrator.
pub fn uninstall_admin() -> Result<()> {
    use windows::core::BSTR;
    if admin_enabled()? {
        let folder = task_folder()?;
        unsafe { folder.DeleteTask(&BSTR::from(admin_task_name()), 0) }.context("タスクを削除できません")?;
    }
    let dir = admin_dir()?;
    let _ = std::fs::remove_file(dir.join(ALLOWED_APPS));
    let f = dir.join(ADMIN_PROGRAM);
    if f.exists() {
        std::fs::remove_file(&f).with_context(|| format!("{} を消せません。動いていないか確かめてください", f.display()))?;
    }
    // Only when empty: this account's folder, then the shared one.
    let _ = std::fs::remove_dir(&dir);
    if let Some(parent) = dir.parent() {
        let _ = std::fs::remove_dir(parent);
    }
    Ok(())
}

/// Run `exe args` as administrator (one prompt) and wait. Err if the prompt was declined or
/// the program failed.
pub fn run_elevated(exe: &Path, args: &str) -> Result<()> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let file = wide(&exe.to_string_lossy());
    let params = wide(args);
    let verb = wide("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info).map_err(|_| anyhow::anyhow!("管理者の確認が取り消されたため、変えていません"))?;
        let mut code = 1u32;
        if !info.hProcess.is_invalid() {
            WaitForSingleObject(info.hProcess, INFINITE);
            let _ = GetExitCodeProcess(info.hProcess, &mut code);
            let _ = CloseHandle(info.hProcess);
        }
        if code != 0 {
            anyhow::bail!("管理者としての処理に失敗しました。終了コード {}。設定フォルダーの logs\\admin.log に理由があります", code);
        }
    }
    Ok(())
}

/// Start the resident: through the administrator task when there is one (no prompt; an
/// error if it cannot start, rather than silently running with normal rights), else as this
/// user from `ahubd`.
pub fn start_resident(ahubd: &Path) -> Result<()> {
    use windows::core::{BSTR, VARIANT};
    if admin_enabled()? {
        let folder = task_folder()?;
        unsafe {
            let task = folder.GetTask(&BSTR::from(admin_task_name()))?;
            task.Run(&VARIANT::default()).context("管理者として起動するタスクを動かせません")?;
        }
        return Ok(());
    }
    super::actions::run(&ahubd.to_string_lossy(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_admin_task_starts_the_resident_at_logon_with_highest_rights() {
        let x = admin_task_xml(Path::new(r"C:\Program Files\Alt Hub\a&b\ahubd.exe"), r"PC\a&b");
        assert!(x.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(x.contains(r"<Command>C:\Program Files\Alt Hub\a&amp;b\ahubd.exe</Command>"));
        assert!(x.contains(r"<UserId>PC\a&amp;b</UserId>"));
        assert!(x.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(x.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
    }

    #[test]
    fn the_task_name_is_per_user() {
        assert!(admin_task_name().starts_with("AltHub-Admin-S-1-"));
        assert!(admin_dir().unwrap().ends_with(user_sid().unwrap()));
    }
}
