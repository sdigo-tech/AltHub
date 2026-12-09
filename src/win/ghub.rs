//! Detect official G HUB components (spec: "公式G HUBとの共存").

use super::{from_wide, wide};
use serde::Serialize;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows::Win32::System::Registry::{RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ};
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceConfigW, QueryServiceStatus, QUERY_SERVICE_CONFIGW,
    SC_MANAGER_CONNECT, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_STATUS,
};

/// Processes that can write device settings. While any runs, our writes must stay suspended.
pub const WRITER_PROCESSES: &[&str] = &["lghub.exe", "lghub_agent.exe"];
pub const SERVICE_NAME: &str = "LGHUBUpdaterService";

#[derive(Serialize, Debug, Clone)]
pub struct GHubReport {
    pub processes: Vec<(u32, String)>,
    pub service: Option<ServiceInfo>,
    pub run_entries: Vec<(String, String)>,
}

#[derive(Serialize, Debug, Clone)]
pub struct ServiceInfo {
    pub name: String,
    pub state: String,
    pub start_type: String,
}

impl GHubReport {
    /// G HUB processes that may write to devices.
    pub fn writers(&self) -> Vec<String> {
        self.processes
            .iter()
            .filter(|(_, n)| WRITER_PROCESSES.contains(&n.to_lowercase().as_str()))
            .map(|(_, n)| n.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

/// G HUB processes that may write, for the check right before a write. The process list can
/// never be empty (Windows itself runs), so an empty one means it could not be read: then
/// nobody can tell whether G HUB runs, and the answer is an error.
pub fn writers_checked() -> Result<Vec<String>, String> {
    let list = super::foreground::processes();
    if list.is_empty() {
        return Err("動いているプログラムの一覧を読めないため、G HUB が動いていないか確かめられません。書き込みません".into());
    }
    let mut w: Vec<String> = list.into_iter().map(|(_, n)| n).filter(|n| WRITER_PROCESSES.contains(&n.to_lowercase().as_str())).collect();
    w.sort();
    w.dedup();
    Ok(w)
}

pub fn running_processes() -> Vec<(u32, String)> {
    let mut v: Vec<_> = super::foreground::processes()
        .into_iter()
        .filter(|(_, n)| n.to_lowercase().starts_with("lghub"))
        .collect();
    v.sort_by(|a, b| a.1.cmp(&b.1));
    v
}

pub fn report() -> GHubReport {
    GHubReport { processes: running_processes(), service: service_info(SERVICE_NAME), run_entries: run_entries() }
}

fn service_info(name: &str) -> Option<ServiceInfo> {
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).ok()?;
        let wname = wide(name);
        let svc = match OpenServiceW(scm, PCWSTR(wname.as_ptr()), SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG) {
            Ok(s) => s,
            Err(_) => {
                let _ = CloseServiceHandle(scm);
                return None;
            }
        };
        let mut st = SERVICE_STATUS::default();
        let state = if QueryServiceStatus(svc, &mut st).is_ok() {
            match st.dwCurrentState.0 {
                1 => "停止",
                2 => "開始中",
                3 => "停止中",
                4 => "実行中",
                _ => "その他",
            }
            .to_string()
        } else {
            "不明".into()
        };
        let mut needed = 0u32;
        let _ = QueryServiceConfigW(svc, None, 0, &mut needed);
        let mut start_type = "不明".to_string();
        if needed > 0 {
            // u64 storage keeps the struct pointer-aligned.
            let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
            let cfg = buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
            if QueryServiceConfigW(svc, Some(cfg), needed, &mut needed).is_ok() {
                start_type = match (*cfg).dwStartType.0 {
                    2 => "自動",
                    3 => "手動",
                    4 => "無効",
                    _ => "その他",
                }
                .to_string();
            }
        }
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        Some(ServiceInfo { name: name.to_string(), state, start_type })
    }
}

/// HKCU Run entries that start G HUB at logon.
fn run_entries() -> Vec<(String, String)> {
    let mut out = Vec::new();
    unsafe {
        let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
            return out;
        }
        let mut i = 0u32;
        let mut data_cap = 4096usize;
        // Value names are at most 16383 characters.
        while i < 10_000 {
            let mut name = vec![0u16; 16384];
            let mut name_len = name.len() as u32;
            let mut data = vec![0u8; data_cap];
            let mut data_len = data.len() as u32;
            let r = RegEnumValueW(
                hkey,
                i,
                PWSTR(name.as_mut_ptr()),
                &mut name_len,
                None,
                None,
                Some(data.as_mut_ptr()),
                Some(&mut data_len),
            );
            if r == ERROR_MORE_DATA && data_cap < 1 << 20 {
                // Retry the same index with a larger buffer.
                data_cap = (data_len as usize).max(data_cap * 2);
                continue;
            }
            if r == ERROR_NO_MORE_ITEMS {
                break;
            }
            i += 1;
            if r != ERROR_SUCCESS {
                continue;
            }
            let n = String::from_utf16_lossy(&name[..name_len as usize]);
            let words: Vec<u16> =
                data[..data_len as usize].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let v = from_wide(&words);
            if n.eq_ignore_ascii_case("LGHUB") || v.to_lowercase().contains("lghub") {
                out.push((n, v));
            }
        }
        let _ = RegCloseKey(hkey);
    }
    out
}
