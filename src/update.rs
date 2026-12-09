//! Looking for a newer release (asked by the settings window, at most once a day).
//!
//! Only the latest release of the public repository is asked for; nothing is downloaded or
//! installed. The page opened for the download is always the fixed releases page, never a
//! link taken from the answer.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const RELEASES_PAGE: &str = "https://github.com/sdigo-tech/AltHub/releases/latest";
const API: &str = "https://api.github.com/repos/sdigo-tech/AltHub/releases/latest";
/// How long one answer is reused.
pub const CHECK_EVERY_MS: u128 = 24 * 60 * 60 * 1000;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Checked {
    /// When the answer came (unix ms).
    pub at_ms: u128,
    /// The latest release's version, without the leading "v".
    pub latest: String,
    /// When GitHub was last asked, answered or not (unix ms): the daily check counts failed
    /// tries too, so an unreachable GitHub is not asked at every opening.
    #[serde(default)]
    pub tried_ms: u128,
}

/// "v1.2.3" / "1.2.3" -> (1, 2, 3). Pre-release or build suffixes are cut off.
pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let s = s.trim().trim_start_matches(['v', 'V']);
    let core = s.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u32>().ok());
    let v = (it.next()??, it.next().unwrap_or(Some(0))?, it.next().unwrap_or(Some(0))?);
    if it.next().is_some() {
        return None;
    }
    Some(v)
}

/// Whether `latest` is newer than `current` (unreadable versions are never newer).
pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

fn cache_file() -> std::path::PathBuf {
    crate::paths::home().join("update-check.json")
}

/// The last answer, if any.
pub fn cached() -> Option<Checked> {
    serde_json::from_str(&std::fs::read_to_string(cache_file()).ok()?).ok()
}

/// The tag of the latest release, from the release JSON.
pub fn tag_of(json: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
    }
    let r: Release = serde_json::from_str(json).context("GitHub から届いたリリースの情報を読めません")?;
    let v = r.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
    parse_version(&v).context("リリースの版の番号を読めません")?;
    Ok(v)
}

fn save(c: &Checked) {
    let path = cache_file();
    if crate::paths::check_write(&path).is_ok() {
        if let Ok(t) = serde_json::to_string(c) {
            let _ = std::fs::write(&path, t + "
");
        }
    }
}

/// The daily check: the kept answer while GitHub was asked less than a day ago, else ask now.
/// Nothing known yet and asked recently without an answer: an error.
#[cfg(windows)]
pub fn check_daily() -> Result<Checked> {
    let now = crate::status::unix_ms();
    let kept = cached().unwrap_or_default();
    if now.saturating_sub(kept.tried_ms.max(kept.at_ms)) < CHECK_EVERY_MS {
        if kept.latest.is_empty() {
            anyhow::bail!("24 時間以内に確かめましたが、結果を取れませんでした。しばらくしてから「アップデートを確認」を押してください");
        }
        return Ok(kept);
    }
    check_now()
}

/// Ask GitHub now (Windows' own curl.exe, 15 s at most) and keep the answer.
#[cfg(windows)]
pub fn check_now() -> Result<Checked> {
    let mut kept = cached().unwrap_or_default();
    kept.tried_ms = crate::status::unix_ms();
    save(&kept);
    use std::os::windows::process::CommandExt;
    let windir = std::env::var_os("SystemRoot").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    let curl = windir.join("System32").join("curl.exe");
    let out = std::process::Command::new(&curl)
        // -q first: no user curl configuration (it could add transfers or outputs).
        .args(["-q", "-sSfL", "--max-time", "15", "-H", "Accept: application/vnd.github+json", "-A", "AltHub-update-check", API])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .with_context(|| format!("{} を起動できません", curl.display()))?;
    if !out.status.success() {
        anyhow::bail!("GitHub に問い合わせられませんでした：{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let latest = tag_of(&String::from_utf8_lossy(&out.stdout))?;
    let now = crate::status::unix_ms();
    let c = Checked { at_ms: now, latest, tried_ms: now };
    save(&c);
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v1.0.1"), Some((1, 0, 1)));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("1.2.3-beta"), Some((1, 2, 3)));
        assert_eq!(parse_version("x"), None);
        assert!(is_newer("v1.0.2", "1.0.1"));
        assert!(is_newer("1.10.0", "1.9.9"));
        assert!(!is_newer("1.0.1", "1.0.1"));
        assert!(!is_newer("1.0.0", "1.0.1"));
        assert!(!is_newer("garbage", "1.0.1"));
    }

    #[test]
    fn tag_from_release_json() {
        assert_eq!(tag_of(r#"{"tag_name":"v1.0.2","html_url":"x"}"#).unwrap(), "1.0.2");
        assert!(tag_of(r#"{"tag_name":"latest"}"#).is_err());
        assert!(tag_of("not json").is_err());
    }
}
