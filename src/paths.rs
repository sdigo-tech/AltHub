//! Where settings, status and logs live.
//!
//! Default is `%USERPROFILE%\.alt-hub`. It is outside AppData on purpose: files that a
//! packaged (MSIX) parent process creates under AppData can be redirected and become
//! invisible to the normal desktop session. Override with `AHUB_HOME`.

use std::path::PathBuf;

/// Set by a resident running as administrator: its writes into the user's folder are checked.
static ADMIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Called once at start by a program running as administrator. From then on `AHUB_HOME` is
/// ignored (the user can set it) and [`check_write`] refuses folders that are links.
pub fn set_admin(on: bool) {
    ADMIN.store(on, std::sync::atomic::Ordering::SeqCst);
}

/// Before a program running as administrator writes `path` inside the settings folder: every
/// folder from the settings folder down, and the file itself if it is there, must be a real
/// one, not a link or junction. A program with the user's rights could otherwise turn a folder
/// into a junction and have the administrator write somewhere the user may not.
pub fn check_write(path: &std::path::Path) -> std::io::Result<()> {
    check_below(&home(), path)
}

/// `create_dir_all` for a folder of the settings: as administrator, checked for links first, so
/// no folder is made through a link. Folders elsewhere (an export target) are made as asked.
pub fn create_dir(dir: &std::path::Path) -> std::io::Result<()> {
    if dir.starts_with(home()) {
        check_write(dir)?;
    }
    std::fs::create_dir_all(dir)?;
    if dir.starts_with(home()) {
        check_write(dir)?;
    }
    Ok(())
}

/// Like [`check_write`], for a path inside another folder `base` (e.g. ProgramData).
pub fn check_below(base: &std::path::Path, path: &std::path::Path) -> std::io::Result<()> {
    if !ADMIN.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(());
    }
    let home = base.to_path_buf();
    let refuse = |p: &std::path::Path| std::io::Error::new(std::io::ErrorKind::PermissionDenied, format!("{} はリンクなので、管理者として書き込みません", p.display()));
    let rel = path.strip_prefix(&home).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, format!("{} は {} の外なので、管理者として書き込みません", path.display(), home.display()))
    })?;
    let mut cur = home.clone();
    let check = |p: &std::path::Path| -> std::io::Result<()> {
        match std::fs::symlink_metadata(p) {
            Ok(m) if is_link(&m) => Err(refuse(p)),
            Ok(_) => Ok(()),
            // Not there yet (made later, or never): nothing to follow.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    };
    check(&cur)?;
    for c in rel.components() {
        cur.push(c);
        check(&cur)?;
    }
    Ok(())
}

#[cfg(windows)]
fn is_link(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_type().is_symlink() || m.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
}

#[cfg(not(windows))]
fn is_link(m: &std::fs::Metadata) -> bool {
    m.file_type().is_symlink()
}

pub fn home() -> PathBuf {
    if let Some(p) = std::env::var_os("AHUB_HOME").filter(|_| !ADMIN.load(std::sync::atomic::Ordering::SeqCst)) {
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

pub fn log_dir() -> PathBuf {
    home().join("logs")
}
