//! Where settings, status and logs live.
//!
//! Default is `%USERPROFILE%\.alt-hub`. It is outside AppData on purpose: files that a
//! packaged (MSIX) parent process creates under AppData can be redirected and become
//! invisible to the normal desktop session. Override with `AHUB_HOME`.

use std::path::PathBuf;

pub fn home() -> PathBuf {
    if let Some(p) = std::env::var_os("AHUB_HOME") {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(".alt-hub")
}

pub fn config_file() -> PathBuf {
    home().join("profiles.json")
}

pub fn status_file() -> PathBuf {
    home().join("status.json")
}

/// Where versions before the machine-wide device locks kept them (per user, under the
/// pre-rename folder name). Still locked
/// during an edit, so an old window left open during an upgrade is serialized too.
pub fn legacy_device_lock_dir() -> PathBuf {
    let base = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join(".my-g-hub").join("locks")
}

pub fn log_dir() -> PathBuf {
    home().join("logs")
}
