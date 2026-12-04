//! Foreground window -> desired profile. Pure logic, no OS calls.

use crate::config::{file_name_lower, normalize_path, Config};
use serde::Serialize;

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ForegroundKind {
    /// A normal application window.
    App,
    /// Shell UI that briefly takes the foreground (Alt+Tab, Start, taskbar...).
    Transient,
    /// Our own window (tray menu, settings).
    Own,
    /// No foreground window or no owning process could be read.
    Unreadable,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PathSource {
    /// Full path via QueryFullProcessImageNameW.
    ImageName,
    /// Only the file name, from a process snapshot (OpenProcess failed).
    Snapshot,
    None,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Foreground {
    pub kind: ForegroundKind,
    pub pid: u32,
    pub exe_path: Option<String>,
    pub exe_name: Option<String>,
    pub window_class: Option<String>,
    pub path_source: PathSource,
    pub note: Option<String>,
}

impl Foreground {
    pub fn unreadable(note: impl Into<String>) -> Self {
        Foreground {
            kind: ForegroundKind::Unreadable,
            pid: 0,
            exe_path: None,
            exe_name: None,
            window_class: None,
            path_source: PathSource::None,
            note: Some(note.into()),
        }
    }

    /// Identity used to tell whether the foreground app changed.
    pub fn app_key(&self) -> String {
        match (&self.exe_path, &self.exe_name) {
            (Some(p), _) => normalize_path(p),
            (None, Some(n)) => n.to_lowercase(),
            _ => String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reason {
    Pinned,
    MatchedPath { path: String },
    MatchedName { name: String },
    /// Only the file name was readable and exactly one path rule has that file name.
    MatchedNameOnly { name: String },
    Unregistered,
    KeptPrevious { why: String },
    NoPrevious { why: String },
}

impl Reason {
    pub fn describe(&self) -> String {
        match self {
            Reason::Pinned => "手動で固定中".into(),
            Reason::MatchedPath { path } => format!("登録パスに一致：{}", path),
            Reason::MatchedName { name } => format!("登録した実行ファイル名に一致：{}", name),
            Reason::MatchedNameOnly { name } => format!("パスを読めず、ファイル名だけで一致：{}", name),
            Reason::Unregistered => "どのプロファイルにも登録していないアプリ".into(),
            Reason::KeptPrevious { why } => format!("直前のプロファイルのまま：{}", why),
            Reason::NoPrevious { why } => format!("デスクトップの既定：{}。直前のプロファイルがありません", why),
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Decision {
    pub profile_id: String,
    pub reason: Reason,
}

/// Pick the profile for the current foreground.
pub fn resolve(cfg: &Config, fg: &Foreground, prev: Option<&Decision>, pinned: Option<&str>) -> Decision {
    let default_id = cfg.default_profile().map(|p| p.id.clone()).unwrap_or_default();

    if let Some(pin) = pinned {
        if cfg.profile(pin).is_some() {
            return Decision { profile_id: pin.to_string(), reason: Reason::Pinned };
        }
    }

    let keep = |why: String| match prev {
        Some(p) if cfg.profile(&p.profile_id).is_some() => Decision {
            profile_id: p.profile_id.clone(),
            reason: Reason::KeptPrevious { why },
        },
        _ => Decision { profile_id: default_id.clone(), reason: Reason::NoPrevious { why } },
    };

    match fg.kind {
        ForegroundKind::Transient => return keep("一時的なシェルの画面".into()),
        ForegroundKind::Own => return keep("このアプリ自身の画面".into()),
        ForegroundKind::Unreadable => {
            return keep(fg.note.clone().unwrap_or_else(|| "前面を読み取れない".into()))
        }
        ForegroundKind::App => {}
    }

    // Apps the user marked as "never switch" (overlays, streaming tools).
    // Without a readable path, a path rule only matches by file name. Then a profile's path
    // rule with that file name is an equally good match, and the profile rules decide.
    let name_only_ambiguous = |k: &crate::config::AppMatch| {
        fg.exe_path.is_none()
            && k.path.as_deref().is_some_and(|kp| {
                cfg.profiles.iter().flat_map(|p| &p.apps).any(|a| a.path.as_deref().is_some_and(|ap| file_name_lower(ap) == file_name_lower(kp)))
            })
    };
    if cfg.keep_apps.iter().any(|a| a.matches(fg.exe_path.as_deref(), fg.exe_name.as_deref()) && !name_only_ambiguous(a)) {
        let name = fg.exe_name.clone().or_else(|| fg.exe_path.as_deref().map(file_name_lower)).unwrap_or_default();
        return keep(format!("切り替えないアプリ：{}", name));
    }

    if let Some(path) = &fg.exe_path {
        let np = normalize_path(path);
        for p in &cfg.profiles {
            for a in &p.apps {
                if let Some(ap) = &a.path {
                    if normalize_path(ap) == np {
                        return Decision { profile_id: p.id.clone(), reason: Reason::MatchedPath { path: path.clone() } };
                    }
                }
            }
        }
    }

    let name = fg
        .exe_name
        .as_ref()
        .map(|n| n.to_lowercase())
        .or_else(|| fg.exe_path.as_deref().map(file_name_lower));
    if let Some(name) = name {
        for p in &cfg.profiles {
            for a in &p.apps {
                if a.path.is_none() && a.exe_name.as_ref().map(|n| n.to_lowercase()) == Some(name.clone()) {
                    return Decision { profile_id: p.id.clone(), reason: Reason::MatchedName { name } };
                }
            }
        }
        if fg.exe_path.is_none() {
            // Path unreadable: do not jump to "unregistered" if a path rule could match.
            let mut candidates: Vec<&str> = cfg
                .profiles
                .iter()
                .filter(|p| p.apps.iter().any(|a| a.path.is_some() && a.file_name().as_deref() == Some(name.as_str())))
                .map(|p| p.id.as_str())
                .collect();
            candidates.dedup();
            match candidates.len() {
                0 => {}
                1 => {
                    return Decision {
                        profile_id: candidates[0].to_string(),
                        reason: Reason::MatchedNameOnly { name },
                    }
                }
                _ => return keep(format!("パスを読めず、{} が複数のプロファイルに当てはまる", name)),
            }
        }
    }

    Decision { profile_id: default_id, reason: Reason::Unregistered }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{sample, AppMatch};

    fn app(path: Option<&str>, name: Option<&str>) -> Foreground {
        Foreground {
            kind: ForegroundKind::App,
            pid: 1,
            exe_path: path.map(String::from),
            exe_name: name.map(String::from),
            window_class: None,
            path_source: if path.is_some() { PathSource::ImageName } else { PathSource::Snapshot },
            note: None,
        }
    }

    #[test]
    fn matches_full_path_not_other_install() {
        let c = sample();
        let d = resolve(&c, &app(Some("C:/Games/B/Game/B.exe"), None), None, None);
        assert_eq!(d.profile_id, "game-b");
        let other = resolve(&c, &app(Some("C:/Games/B (Test)/Game/b.exe"), None), None, None);
        assert_eq!(other.profile_id, "desktop");
        assert_eq!(other.reason, Reason::Unregistered);
    }

    #[test]
    fn transient_and_unreadable_keep_previous() {
        let c = sample();
        let prev = Decision { profile_id: "game-b".into(), reason: Reason::Unregistered };
        let mut t = app(Some("C:/Windows/explorer.exe"), None);
        t.kind = ForegroundKind::Transient;
        assert_eq!(resolve(&c, &t, Some(&prev), None).profile_id, "game-b");
        let u = Foreground::unreadable("x");
        assert_eq!(resolve(&c, &u, Some(&prev), None).profile_id, "game-b");
        assert_eq!(resolve(&c, &u, None, None).profile_id, "desktop");
    }

    #[test]
    fn snapshot_name_only() {
        let c = sample();
        let d = resolve(&c, &app(None, Some("b.exe")), None, None);
        assert_eq!(d.profile_id, "game-b");
        assert!(matches!(d.reason, Reason::MatchedNameOnly { .. }));
        let mut c2 = c.clone();
        c2.profiles[1].apps.push(AppMatch { path: Some("D:/Other/b.exe".into()), ..Default::default() });
        let prev = Decision { profile_id: "desktop".into(), reason: Reason::Unregistered };
        let d2 = resolve(&c2, &app(None, Some("b.exe")), Some(&prev), None);
        assert!(matches!(d2.reason, Reason::KeptPrevious { .. }));
    }

    #[test]
    fn keep_apps_never_switch() {
        let mut c = sample();
        c.keep_apps.push(AppMatch { exe_name: Some("Discord.exe".into()), ..Default::default() });
        let prev = Decision { profile_id: "game-a".into(), reason: Reason::Unregistered };
        let d = resolve(&c, &app(Some("C:/Users/x/Discord/discord.exe"), None), Some(&prev), None);
        assert_eq!(d.profile_id, "game-a");
        assert!(matches!(d.reason, Reason::KeptPrevious { .. }));
        // Without a previous profile: the desktop default.
        assert_eq!(resolve(&c, &app(None, Some("discord.exe")), None, None).profile_id, "desktop");
    }

    #[test]
    fn keep_path_rule_by_name_yields_to_profile_path_rule() {
        let mut c = sample();
        // sample(): profile game-a has C:/Games/A/a.exe. A keep rule for another a.exe.
        c.keep_apps.push(AppMatch { path: Some("D:/Tools/a.exe".into()), ..Default::default() });
        let prev = Decision { profile_id: "desktop".into(), reason: Reason::Unregistered };
        let d = resolve(&c, &app(None, Some("a.exe")), Some(&prev), None);
        assert_eq!(d.profile_id, "game-a");
        assert!(matches!(d.reason, Reason::MatchedNameOnly { .. }), "{:?}", d.reason);
        // With the full path readable, the keep rule applies.
        let d = resolve(&c, &app(Some("D:/Tools/a.exe"), None), Some(&prev), None);
        assert!(matches!(d.reason, Reason::KeptPrevious { .. }));
    }

    #[test]
    fn pinned_wins() {
        let c = sample();
        let d = resolve(&c, &app(Some("C:/x.exe"), None), None, Some("game-a"));
        assert_eq!(d.profile_id, "game-a");
        assert_eq!(d.reason, Reason::Pinned);
    }

    #[test]
    fn exe_name_rule() {
        let mut c = sample();
        c.profiles[1].apps.push(AppMatch { exe_name: Some("notepad.exe".into()), ..Default::default() });
        let d = resolve(&c, &app(Some("C:/Windows/System32/Notepad.exe"), None), None, None);
        assert_eq!(d.profile_id, "game-a");
    }
}
