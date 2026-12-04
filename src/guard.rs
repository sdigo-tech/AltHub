//! Mis-press guard for PC-side G-key actions: run only after a long press, or only on a
//! second press within a short time. Pure state machine (times in milliseconds), so it can be
//! tested without devices.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Guard {
    /// Run on press (no guard).
    #[default]
    None,
    /// Run once the key has been held for `ms`.
    Hold { ms: u32 },
    /// Run on the second press within `ms` of the first.
    Double { ms: u32 },
}

impl Guard {
    pub fn describe(&self) -> String {
        match self {
            Guard::None => "押したらすぐ".into(),
            Guard::Hold { ms } => format!("{} ms 長押しで実行", ms),
            Guard::Double { ms } => format!("{} ms 以内に 2 回押しで実行", ms),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            Guard::None => Ok(()),
            Guard::Hold { ms } | Guard::Double { ms } if (100..=5000).contains(ms) => Ok(()),
            _ => Err("時間は 100〜5000 ms で指定してください".into()),
        }
    }
}

#[derive(Default, Debug)]
struct KeyState {
    down_since: Option<u64>,
    fired_this_press: bool,
    last_press: Option<u64>,
}

/// Tracks every key; feed it presses, releases and clock ticks, it says when to run.
#[derive(Default, Debug)]
pub struct Guards {
    keys: HashMap<String, KeyState>,
}

impl Guards {
    /// A key went down at `now`. Returns true if the action should run now.
    pub fn press(&mut self, key: &str, guard: &Guard, now: u64) -> bool {
        let s = self.keys.entry(key.to_string()).or_default();
        s.down_since = Some(now);
        s.fired_this_press = false;
        match guard {
            Guard::None => true,
            Guard::Hold { .. } => false,
            Guard::Double { ms } => match s.last_press {
                Some(t) if now.saturating_sub(t) <= *ms as u64 => {
                    s.last_press = None;
                    true
                }
                _ => {
                    s.last_press = Some(now);
                    false
                }
            },
        }
    }

    /// A key went up.
    pub fn release(&mut self, key: &str) {
        if let Some(s) = self.keys.get_mut(key) {
            s.down_since = None;
            s.fired_this_press = false;
        }
    }

    /// Called regularly. Returns true if a held key reached its hold time (once per press).
    pub fn tick(&mut self, key: &str, guard: &Guard, now: u64) -> bool {
        let Guard::Hold { ms } = guard else { return false };
        let Some(s) = self.keys.get_mut(key) else { return false };
        match s.down_since {
            Some(t) if !s.fired_this_press && now.saturating_sub(t) >= *ms as u64 => {
                s.fired_this_press = true;
                true
            }
            _ => false,
        }
    }

    /// Keys currently held (for ticking).
    pub fn held(&self) -> Vec<String> {
        self.keys.iter().filter(|(_, s)| s.down_since.is_some()).map(|(k, _)| k.clone()).collect()
    }

    /// Forget everything (profile switch, device released).
    pub fn clear(&mut self) {
        self.keys.clear();
    }

    /// Forget the keys of one device (`"<unit>:"` prefix) after its handle was reset: a
    /// release may have been missed, so a pending press must never complete later.
    pub fn clear_prefix(&mut self, prefix: &str) {
        self.keys.retain(|k, _| !k.starts_with(prefix));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_guard_runs_on_press() {
        let mut g = Guards::default();
        assert!(g.press("G1", &Guard::None, 0));
    }

    #[test]
    fn hold_runs_once_after_the_time() {
        let mut g = Guards::default();
        let h = Guard::Hold { ms: 600 };
        assert!(!g.press("G1", &h, 1000));
        assert!(!g.tick("G1", &h, 1500));
        assert!(g.tick("G1", &h, 1600));
        assert!(!g.tick("G1", &h, 2000)); // only once per press
        g.release("G1");
        assert!(!g.tick("G1", &h, 3000));
        // A short tap never runs.
        assert!(!g.press("G1", &h, 4000));
        g.release("G1");
        assert!(!g.tick("G1", &h, 4700));
    }

    #[test]
    fn double_needs_two_presses_in_time() {
        let mut g = Guards::default();
        let d = Guard::Double { ms: 400 };
        assert!(!g.press("G2", &d, 0));
        g.release("G2");
        assert!(g.press("G2", &d, 300));
        g.release("G2");
        // The second press consumed the pair: the next one starts over.
        assert!(!g.press("G2", &d, 500));
        g.release("G2");
        // Too slow.
        assert!(!g.press("G2", &d, 1200));
        g.release("G2");
        assert!(!g.press("G2", &d, 1700));
    }

    #[test]
    fn clearing_a_device_drops_its_pending_presses() {
        let mut g = Guards::default();
        let h = Guard::Hold { ms: 600 };
        g.press("U1:G1", &h, 0);
        g.press("U2:G1", &h, 0);
        g.clear_prefix("U1:");
        assert!(!g.tick("U1:G1", &h, 1000));
        assert!(g.tick("U2:G1", &h, 1000));
    }

    #[test]
    fn validation() {
        assert!(Guard::Hold { ms: 50 }.validate().is_err());
        assert!(Guard::Double { ms: 400 }.validate().is_ok());
    }
}
