//! Devices that must never be touched.
//!
//! The list lives in `protect.json` in the settings folder ([`crate::paths::home`]), so a
//! copy given to someone else protects nothing until they add their own devices. Any write
//! path must call [`ensure_writable`] first. The check fails closed: an unidentified target
//! is refused, and a list file that exists but cannot be read protects every device.
//!
//! ```json
//! { "usb_pids": ["C363", "C098", "C547"], "unit_ids": ["0A1B2C3D"], "model_ids": ["409F"] }
//! ```
//!
//! The file is read on every check, so every process (the resident and an open settings
//! window alike) follows an edit at once.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// USB product IDs (4 hex digits). A protected receiver also protects everything behind it.
    #[serde(default)]
    pub usb_pids: Vec<String>,
    /// HID++ unit IDs (8 hex digits).
    #[serde(default)]
    pub unit_ids: Vec<String>,
    /// HID++ model IDs (4 hex digits).
    #[serde(default)]
    pub model_ids: Vec<String>,
    /// Free text for the reader (ignored).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Set when the file could not be read: everything counts as protected.
    #[serde(skip)]
    pub broken: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Target<'a> {
    pub usb_pid: u16,
    /// HID++ unit ID as read from DeviceInformation; None if it could not be read.
    pub unit_id: Option<&'a str>,
    pub model_ids: &'a [String],
}

pub fn file() -> PathBuf {
    crate::paths::home().join("protect.json")
}

impl List {
    /// Parse the file's text. Anything malformed is an error (the caller fails closed).
    pub fn parse(text: &str) -> Result<List, String> {
        // Windows editors often save UTF-8 with a byte order mark.
        let l: List = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
        for (what, list, len) in [("usb_pids", &l.usb_pids, 4), ("unit_ids", &l.unit_ids, 8), ("model_ids", &l.model_ids, 4)] {
            if let Some(bad) = list.iter().find(|u| u.len() != len || !u.chars().all(|c| c.is_ascii_hexdigit())) {
                return Err(format!("{} の「{}」は {} 桁の 16 進数ではありません", what, bad, len));
            }
        }
        Ok(l)
    }

    /// Missing file: nothing protected. Unreadable or malformed: everything protected.
    pub fn load_from(path: &std::path::Path) -> List {
        match std::fs::read(path) {
            Ok(b) => List::from_bytes(path, Some(&b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => List::from_bytes(path, None),
            Err(e) => List::broken(path, e),
        }
    }

    /// The list for the file's bytes (None = no file).
    fn from_bytes(path: &std::path::Path, bytes: Option<&[u8]>) -> List {
        match bytes {
            None => List::default(),
            Some(b) => std::str::from_utf8(b).map_err(|e| e.to_string()).and_then(List::parse).unwrap_or_else(|e| List::broken(path, e)),
        }
    }

    fn broken(path: &std::path::Path, why: impl std::fmt::Display) -> List {
        List { broken: Some(format!("{} を読めないため、すべての機器を保護中として扱います：{}", path.display(), why)), ..List::default() }
    }

    pub fn pid_protected(&self, pid: u16) -> bool {
        self.broken.is_some() || self.usb_pids.iter().any(|p| u16::from_str_radix(p, 16) == Ok(pid))
    }

    pub fn is_protected(&self, t: &Target) -> bool {
        self.pid_protected(t.usb_pid)
            || t.unit_id.is_some_and(|u| self.unit_ids.iter().any(|p| p.eq_ignore_ascii_case(u)))
            || t.model_ids.iter().any(|m| self.model_ids.iter().any(|p| p.eq_ignore_ascii_case(m)))
    }

    pub fn ensure_writable(&self, t: &Target) -> Result<(), String> {
        if let Some(why) = &self.broken {
            return Err(why.clone());
        }
        if self.is_protected(t) {
            return Err(format!("保護中の機器のため書き込みません。PID {:04X} が {} に書かれています", t.usb_pid, file().display()));
        }
        if t.unit_id.is_none() {
            return Err("機器を特定できないため書き込みません".into());
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.broken.is_none() && self.usb_pids.is_empty() && self.unit_ids.is_empty() && self.model_ids.is_empty()
    }
}

/// The current list, read from the file on every check (it is tiny). Parsing is reused only
/// while the bytes are identical; a read error protects everything for that check and is
/// retried on the next one.
pub fn list() -> Arc<List> {
    static L: Mutex<Option<(Option<Vec<u8>>, Arc<List>)>> = Mutex::new(None);
    let path = file();
    let bytes = match std::fs::read(&path) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Arc::new(List::broken(&path, e)),
    };
    let mut g = L.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((b, l)) = &*g {
        if *b == bytes {
            return l.clone();
        }
    }
    let l = Arc::new(List::from_bytes(&path, bytes.as_deref()));
    *g = Some((bytes, l.clone()));
    l
}

/// Whether nothing may be sent to this USB product at all (not even a query).
pub fn pid_protected(pid: u16) -> bool {
    list().pid_protected(pid)
}

pub fn is_protected(t: &Target) -> bool {
    list().is_protected(t)
}

/// Ok only for an identified, unprotected device.
pub fn ensure_writable(t: &Target) -> Result<(), String> {
    list().ensure_writable(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t<'a>(pid: u16, unit: Option<&'a str>, models: &'a [String]) -> Target<'a> {
        Target { usb_pid: pid, unit_id: unit, model_ids: models }
    }

    fn mine() -> List {
        List::parse(r#"{ "usb_pids": ["C363", "C098", "C547"], "unit_ids": ["0A1B2C3D", "3D4E5F60"], "model_ids": ["409F", "C098", "C363"] }"#).unwrap()
    }

    #[test]
    fn listed_devices_are_refused() {
        let l = mine();
        let none: Vec<String> = vec![];
        assert!(l.ensure_writable(&t(0xC363, Some("0A1B2C3D"), &["C363".into()])).is_err());
        assert!(l.ensure_writable(&t(0xC547, Some("3D4E5F60"), &["409F".into(), "C098".into()])).is_err());
        // Wired, receiver path, or an unknown unit behind the receiver: all refused.
        assert!(l.ensure_writable(&t(0xC098, Some("3D4E5F60"), &none)).is_err());
        assert!(l.ensure_writable(&t(0xC547, Some("12345678"), &none)).is_err());
        // Same unit seen under another PID is still refused.
        // (and in another case: unit ids compare without case)
        assert!(l.ensure_writable(&t(0xFFFF, Some("0a1b2c3d"), &none)).is_err());
        assert!(l.pid_protected(0xC547) && !l.pid_protected(0xC08B));
    }

    #[test]
    fn others_are_allowed_only_when_identified() {
        let none: Vec<String> = vec![];
        for l in [mine(), List::default()] {
            assert!(l.ensure_writable(&t(0xC08B, Some("2C3D4E5F"), &["C08B".into()])).is_ok());
            assert!(l.ensure_writable(&t(0xC08B, None, &none)).is_err());
        }
    }

    #[test]
    fn a_broken_file_protects_everything() {
        let dir = std::env::temp_dir().join(format!("ahub-protect-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("protect.json");
        assert!(List::load_from(&p).is_empty(), "no file: nothing protected");
        std::fs::write(&p, "\u{feff}{\"usb_pids\": [\"C363\"]}").unwrap();
        let l = List::load_from(&p);
        assert!(l.broken.is_none() && l.pid_protected(0xC363), "a byte order mark is fine");
        for bad in ["{", r#"{"usb_pids": ["+363"]}"#, r#"{"usb_pids": ["C3"]}"#, r#"{"unit_ids": ["XYZ"]}"#, r#"{"usb_pid": ["C363"]}"#] {
            std::fs::write(&p, bad).unwrap();
            let l = List::load_from(&p);
            assert!(l.broken.is_some(), "{}", bad);
            assert!(l.pid_protected(0xC08B));
            assert!(l.ensure_writable(&t(0xC08B, Some("2C3D4E5F"), &[])).is_err());
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
