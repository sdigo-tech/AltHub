//! Profile configuration (schema-versioned, atomically replaced, previous version kept).

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Config {
    pub schema_version: u32,
    pub profiles: Vec<Profile>,
    /// Apps that never switch the profile (overlays, streaming tools): while one of them is in
    /// front, the previous profile stays.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keep_apps: Vec<AppMatch>,
    /// Show a small on-screen note when the profile changes.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub osd: bool,
    /// Where the battery (and optionally the profile name) is shown.
    #[serde(default, skip_serializing_if = "StatusDisplay::is_default")]
    pub status: StatusDisplay,
    /// Keyboard models (HID++ model ids, e.g. "C363") whose key numbers were checked on this PC
    /// (settings window: 確かめる): key swaps go into these keyboards themselves. Models
    /// checked when the program was written are in crate::keymap::VERIFIED_MODELS.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verified_keyboards: Vec<String>,
    /// Key numbers learned by pressing keys (number pad, ISO keys ...), per keyboard model:
    /// model id -> key code ("Numpad7") -> key number in hex.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keyboard_keys: BTreeMap<String, BTreeMap<String, String>>,
}

/// Where the resident shows the battery of wireless devices. Each place can be turned off.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct StatusDisplay {
    /// A tray icon of its own with the level as a number.
    pub battery_icon: bool,
    /// In the hover text and menu of the main tray icon.
    pub tooltip: bool,
    /// A small always-on-top note on the desktop (hidden while a full-screen app is in front).
    pub desktop: bool,
    /// A notification once when the level drops to 15% or below.
    pub low_alert: bool,
    /// Also show the current profile name (battery icon hover text and the desktop note).
    pub show_profile: bool,
}

impl Default for StatusDisplay {
    fn default() -> Self {
        StatusDisplay { battery_icon: true, tooltip: true, desktop: false, low_alert: true, show_profile: false }
    }
}

impl StatusDisplay {
    fn is_default(&self) -> bool {
        *self == StatusDisplay::default()
    }
}

fn is_true(b: &bool) -> bool {
    *b
}

impl AppMatch {
    /// Whether this rule matches an executable (full path preferred, else file name).
    pub fn matches(&self, exe_path: Option<&str>, exe_name: Option<&str>) -> bool {
        match (&self.path, &self.exe_name) {
            (Some(p), _) => match exe_path {
                Some(x) => normalize_path(x) == normalize_path(p),
                // The full path could not be read: fall back to the file name, as profile
                // rules do.
                None => exe_name.is_some_and(|n| n.to_lowercase() == file_name_lower(p)),
            },
            (None, Some(n)) => {
                let name = exe_name.map(|x| x.to_lowercase()).or_else(|| exe_path.map(file_name_lower));
                name.as_deref() == Some(n.to_lowercase().as_str())
            }
            _ => false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    /// Exactly one profile must be the desktop default.
    #[serde(default, skip_serializing_if = "is_false")]
    pub default: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<AppMatch>,
    /// Per-device settings, keyed by the device's HID++ unit ID (logical device ID).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub devices: BTreeMap<String, DeviceSettings>,
    /// Keys replaced while this profile is active, on every keyboard ("LShift" -> "LAlt").
    /// Only this profile's own entries apply; nothing is inherited from the desktop default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    /// The value is one key or a combination ("Ctrl+C"), held for as long as the key is.
    pub remap: BTreeMap<String, String>,
    /// Keys that run an action instead while this profile is active (a macro, a program, or a
    /// combination sent once). Like `remap`, nothing is inherited from the desktop default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub key_actions: BTreeMap<String, Action>,
}

impl Profile {
    /// The swaps as virtual keys (entries with unknown names are left out; validate() reports them).
    pub fn remap_vks(&self) -> Vec<(u16, Vec<u16>)> {
        self.remap
            .iter()
            .filter_map(|(a, b)| Some((crate::keys::remap_vk(a)?, crate::keys::remap_combo(b)?)))
            .filter(|(a, b)| b.as_slice() != [*a])
            .collect()
    }

    /// Keys that run an action, as virtual keys (a key also in `remap` is left to `remap`;
    /// disabled actions are left out).
    pub fn key_action_vks(&self) -> Vec<(u16, Action)> {
        let swapped: Vec<u16> = self.remap.keys().filter_map(|k| crate::keys::remap_vk(k)).collect();
        self.key_actions
            .iter()
            .filter_map(|(k, a)| Some((crate::keys::remap_vk(k)?, a.clone())))
            .filter(|(k, _)| !swapped.contains(k))
            // A disabled action (imported, not yet confirmed) leaves its key as it is.
            .filter(|(_, a)| !matches!(a, Action::Run { enabled: false, .. } | Action::Macro { enabled: false, .. }))
            .collect()
    }

    /// Whether this profile changes what keys do (swaps or actions).
    pub fn has_key_changes(&self) -> bool {
        !self.remap.is_empty() || !self.key_actions.is_empty()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct DeviceSettings {
    /// Onboard profile number (1-based) to select while this profile is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onboard_slot: Option<u16>,
    /// An onboard profile kept on the PC (hex of the whole sector), written into `onboard_slot`
    /// when this profile becomes active. Lets more profiles exist than the device has slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<String>,
    /// Keyboard lighting set by the PC while this profile is active (falls back to the desktop
    /// default; missing in both = the keyboard's own effect).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lighting: Option<KeyLight>,
    /// Keyboard brightness in percent set by the PC while this profile is active (falls back to
    /// the desktop default; missing in both = the brightness the keyboard had).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brightness: Option<u8>,
    /// Analog keyboards: the depth where every key actuates, in 0.1 mm, set live by the PC while
    /// this profile is active (falls back to the desktop default; missing in both = the
    /// keyboard's own values).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actuation: Option<u8>,
    /// Rapid Trigger on every key: the sensitivity in 0.1 mm, or 0 for off. Falls back like
    /// `actuation`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rapid_trigger: Option<u8>,
    /// Per key, on top of `actuation`: the keyboard's key number in hex ("1d" = W) -> 0.1 mm.
    /// Merged key by key with the desktop default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actuation_keys: BTreeMap<String, u8>,
    /// Per key, on top of `rapid_trigger`: key number -> sensitivity in 0.1 mm, 0 = off.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rapid_trigger_keys: BTreeMap<String, u8>,
    /// Key assignments the keyboard itself makes while this profile is active (feature 0x1B05,
    /// sent live): key number in hex ("4a" = PrintScreen on a G515) -> what it sends
    /// ("KeyA", "ControlLeft+KeyC", "ShiftLeft", "AudioVolumeUp", "Disabled"; see keymap.rs).
    /// Merged key by key with the desktop default; none in both = the keyboard's own.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keymap: BTreeMap<String, String>,
    /// G-key actions handled on the PC ("G1" -> action).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub gkeys: BTreeMap<String, Action>,
    /// Mis-press guard per G key ("G1" -> long press / double press). Missing = run on press.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub guards: BTreeMap<String, crate::guard::Guard>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum KeyLight {
    Fixed { color: [u8; 3] },
    Off,
    /// Fades in and out. `period_ms` is one full breath.
    Breathing { color: [u8; 3], #[serde(default = "breath_ms")] period_ms: u16 },
    /// The whole keyboard goes through the colors together.
    Cycle { #[serde(default = "cycle_ms")] period_ms: u16 },
    /// Colors sweep across the keys. Direction as the keyboard numbers it (1 = left to right).
    Wave { #[serde(default = "wave_ms")] period_ms: u16, #[serde(default = "wave_dir")] direction: u8 },
    /// A ripple of `color` from each key pressed.
    Ripple { color: [u8; 3] },
    /// Every key `color`, except the keys listed: lighting zone number (decimal, as the
    /// keyboard numbers its keys: 1 = A) -> their own color.
    Keys {
        color: [u8; 3],
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        keys: BTreeMap<String, [u8; 3]>,
    },
}

fn breath_ms() -> u16 {
    5000
}
fn cycle_ms() -> u16 {
    8000
}
fn wave_ms() -> u16 {
    4000
}
fn wave_dir() -> u8 {
    1
}

/// The deepest setting in 0.1 mm accepted in a file; the engine checks the real key travel.
pub const MAX_DEPTH: u8 = 40;

/// A key number as written in the settings ("1d").
pub fn analog_key(k: &str) -> Option<u8> {
    (k.len() == 2).then(|| u8::from_str_radix(k, 16).ok()).flatten()
}

pub fn depth_text(t: Option<u8>) -> String {
    t.map(|t| format!("{:.1} mm", t as f32 / 10.0)).unwrap_or("なし".into())
}

pub fn rapid_trigger_text(t: Option<u8>) -> String {
    match t {
        Some(0) => "オフ".into(),
        t => depth_text(t),
    }
}

pub fn wave_direction(d: u8) -> String {
    match d {
        1 => "左から右".into(),
        6 => "右から左".into(),
        2 => "上から下".into(),
        7 => "下から上".into(),
        3 => "中央から外へ".into(),
        8 => "外から中央へ".into(),
        d => format!("向き {}", d),
    }
}

impl KeyLight {
    pub fn describe(&self) -> String {
        let hex = |c: &[u8; 3]| format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
        let secs = |ms: &u16| format!("{:.1} 秒", *ms as f32 / 1000.0);
        match self {
            KeyLight::Fixed { color } => hex(color),
            KeyLight::Off => "消灯".into(),
            KeyLight::Breathing { color, period_ms } => format!("呼吸 {}・{}", hex(color), secs(period_ms)),
            KeyLight::Cycle { period_ms } => format!("虹色に変わる・{}", secs(period_ms)),
            KeyLight::Wave { period_ms, direction } => format!("虹の波・{}・{}", secs(period_ms), wave_direction(*direction)),
            KeyLight::Ripple { color } => format!("押したキーから波紋 {}", hex(color)),
            KeyLight::Keys { color, keys } => format!("キーごとの色・下地 {}・{} キーは別の色", hex(color), keys.len()),
        }
    }
}

/// Something the PC does when a diverted key is pressed.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// A key combination such as "Ctrl+W".
    Keys { keys: String },
    /// Start a program with normal user rights. Disabled when it came from an imported file
    /// until the user confirms the target (spec: friend configs).
    Run {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<String>,
        #[serde(default = "yes")]
        enabled: bool,
    },
    /// A recorded sequence of key presses and releases, replayed with its timing.
    /// Disabled like `Run` when it came from an imported file, until the user confirms it.
    Macro {
        steps: Vec<MacroStep>,
        #[serde(default = "yes")]
        enabled: bool,
        /// How a press plays it (once, repeat while held, start/stop repeating).
        #[serde(default, skip_serializing_if = "MacroMode::is_once")]
        mode: MacroMode,
    },
}

/// How a macro key plays its macro.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MacroMode {
    /// Once per press (a press while it plays stops it).
    #[default]
    Once,
    /// Again and again for as long as the key is held.
    WhileHeld,
    /// A press starts repeating it, the next press stops it.
    Toggle,
}

impl MacroMode {
    pub fn is_once(&self) -> bool {
        *self == MacroMode::Once
    }
    pub fn text(&self) -> &'static str {
        match self {
            MacroMode::Once => "",
            MacroMode::WhileHeld => "押しているあいだくり返す・",
            MacroMode::Toggle => "押すたびにオン・オフ・",
        }
    }
}

/// A macro step that only waits (`wait` ms; nothing is sent). Lets a macro end with a pause,
/// which matters when it repeats.
pub const MACRO_WAIT: &str = "Wait";

pub fn is_wait(key: &str) -> bool {
    key.eq_ignore_ascii_case(MACRO_WAIT)
}

/// One key event of a macro (keys, media keys, mouse buttons). `wait` is the pause before it,
/// in milliseconds.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MacroStep {
    pub key: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub up: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub wait: u32,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

pub const MACRO_MAX_STEPS: usize = 500;
pub const MACRO_MAX_WAIT_MS: u32 = 10_000;

/// Why a macro cannot be played, or None.
pub fn macro_problem(steps: &[MacroStep]) -> Option<String> {
    if steps.is_empty() {
        return Some("マクロが空です。記録してください".into());
    }
    if steps.len() > MACRO_MAX_STEPS {
        return Some(format!("マクロの操作は {} 個までです。いまは {} 個あります", MACRO_MAX_STEPS, steps.len()));
    }
    for s in steps {
        if !is_wait(&s.key) && crate::keys::remap_vk(&s.key).is_none() {
            return Some(format!("マクロの「{}」というキーは分かりません", s.key));
        }
        if s.wait > MACRO_MAX_WAIT_MS {
            return Some(format!("マクロの待ち時間は 1 回 {} ms までです。{} ms の待ち時間があります", MACRO_MAX_WAIT_MS, s.wait));
        }
    }
    None
}

fn yes() -> bool {
    true
}

impl Action {
    /// Why this action cannot run, or None.
    pub fn problem(&self) -> Option<String> {
        match self {
            Action::Keys { keys } => crate::keys::parse(keys).err(),
            Action::Run { path, .. } => path.trim().is_empty().then(|| "起動するファイルが空です".to_string()),
            Action::Macro { steps, .. } => macro_problem(steps),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Action::Keys { keys } => keys.clone(),
            Action::Run { path, enabled, .. } => {
                let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
                if *enabled {
                    format!("起動：{}", name)
                } else {
                    format!("起動：{}・確かめるまで止めてあります", name)
                }
            }
            Action::Macro { steps, enabled, mode } => {
                let ms: u64 = steps.iter().map(|s| s.wait as u64).sum();
                let keys: Vec<&str> = steps.iter().filter(|s| !s.up && !is_wait(&s.key)).map(|s| s.key.as_str()).take(8).collect();
                format!(
                    "マクロ：{}{} 操作・{:.1} 秒・{}{}{}",
                    mode.text(),
                    steps.len(),
                    ms as f64 / 1000.0,
                    keys.join(" "),
                    if steps.iter().filter(|s| !s.up).count() > 8 { " …" } else { "" },
                    if *enabled { "" } else { "・確かめるまで止めてあります" }
                )
            }
        }
    }
}

/// One executable that selects a profile. `path` (full path) is preferred because the
/// same file name can exist in several installs (e.g. a live and a test build of a game).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct AppMatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Used only when `path` is not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

pub fn normalize_path(p: &str) -> String {
    p.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

pub fn file_name_lower(p: &str) -> String {
    let n = normalize_path(p);
    n.rsplit('\\').next().unwrap_or(&n).to_string()
}

impl AppMatch {
    /// The file name this rule refers to, lower-cased.
    pub fn file_name(&self) -> Option<String> {
        match (&self.path, &self.exe_name) {
            (Some(p), _) => Some(file_name_lower(p)),
            (None, Some(n)) => Some(n.to_lowercase()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Issue {
    pub message: String,
}

impl Config {
    pub fn default_profile(&self) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.default)
    }

    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    /// Problems that must be shown before saving (spec: conflicts are reported before save).
    pub fn validate(&self) -> Vec<Issue> {
        let mut issues = Vec::new();
        let mut push = |m: String| issues.push(Issue { message: m });
        if self.schema_version != SCHEMA_VERSION {
            push(format!(
                "schema_version が {} です（このビルドは {} を読みます）",
                self.schema_version, SCHEMA_VERSION
            ));
        }
        for (model, keys) in &self.keyboard_keys {
            for (code, n) in keys {
                if !crate::keymap::LEARN_CODES.contains(&code.as_str()) || analog_key(n).is_none() {
                    push(format!("機種 {} で覚えたキーの番号：「{}」→「{}」は使えません", model, code, n));
                }
            }
        }
        let defaults = self.profiles.iter().filter(|p| p.default).count();
        if defaults != 1 {
            push(format!("デスクトップ既定（default: true）のプロファイルが {} 個あります。1個にしてください", defaults));
        }
        let mut ids: HashMap<&str, usize> = HashMap::new();
        for p in &self.profiles {
            *ids.entry(p.id.as_str()).or_default() += 1;
            if p.id.trim().is_empty() {
                push(format!("名前「{}」のプロファイルに id がありません", p.name));
            }
        }
        for (id, n) in ids {
            if n > 1 {
                push(format!("id「{}」が {} 回使われています", id, n));
            }
        }
        let mut owners: HashMap<String, Vec<&str>> = HashMap::new();
        for p in &self.profiles {
            for a in &p.apps {
                let key = match (&a.path, &a.exe_name) {
                    (Some(path), _) => format!("path:{}", normalize_path(path)),
                    (None, Some(n)) => format!("name:{}", n.to_lowercase()),
                    (None, None) => {
                        push(format!("プロファイル「{}」に path も exe_name もないアプリ指定があります", p.name));
                        continue;
                    }
                };
                owners.entry(key).or_default().push(&p.name);
            }
        }
        // An app cannot be both "never switch" and the trigger of a profile. A name-only rule
        // matches every path with that file name, so compare by file name in that case.
        let mut seen = std::collections::HashSet::new();
        for k in &self.keep_apps {
            if k.path.is_none() && k.exe_name.is_none() {
                push("切り替えないアプリに path も exe_name もない指定があります".into());
                continue;
            }
            let key = match (&k.path, &k.exe_name) {
                (Some(p), _) => format!("path:{}", normalize_path(p)),
                (None, Some(n)) => format!("name:{}", n.to_lowercase()),
                _ => unreachable!(),
            };
            if !seen.insert(key) {
                push(format!("切り替えないアプリに「{}」が 2 回入っています", k.label_or_name()));
            }
            for p in &self.profiles {
                if p.apps.iter().any(|a| rules_overlap(k, a)) {
                    push(format!("「{}」は切り替えないアプリと、プロファイル「{}」の両方に入っています", k.label_or_name(), p.name));
                }
            }
        }
        for p in &self.profiles {
            for (unit, d) in &p.devices {
                if let Some(slot) = d.onboard_slot {
                    if !(1..=16).contains(&slot) {
                        push(format!("プロファイル「{}」の機器 {} の本体プロファイル番号 {} は範囲外です", p.name, unit, slot));
                    }
                }
                if let Some(hex) = &d.stored {
                    if d.onboard_slot.is_none() {
                        push(format!("プロファイル「{}」の機器 {}：PC に保存した本体プロファイルを入れる番号がありません", p.name, unit));
                    }
                    match crate::onboard::from_hex(hex) {
                        Ok(b) => {
                            if let Err(m) = crate::onboard::Profile::parse(&b) {
                                push(format!("プロファイル「{}」の機器 {}：PC に保存した本体プロファイルを読めません：{}", p.name, unit, m));
                            }
                        }
                        Err(m) => push(format!("プロファイル「{}」の機器 {}：PC に保存した本体プロファイルを読めません：{}", p.name, unit, m)),
                    }
                }
                if d.brightness.is_some_and(|b| b > 100) {
                    push(format!("プロファイル「{}」の機器 {} の明るさは 0〜100 で指定してください", p.name, unit));
                }
                if d.actuation.is_some_and(|a| !(1..=MAX_DEPTH).contains(&a)) {
                    push(format!("プロファイル「{}」の機器 {} の作動点は 0.1〜{:.1} mm で指定してください", p.name, unit, MAX_DEPTH as f32 / 10.0));
                }
                if d.rapid_trigger.is_some_and(|a| a > MAX_DEPTH) {
                    push(format!("プロファイル「{}」の機器 {} のラピッドトリガーは 0.1〜{:.1} mm で指定してください", p.name, unit, MAX_DEPTH as f32 / 10.0));
                }
                for (what, m, min) in [("作動点", &d.actuation_keys, 1), ("ラピッドトリガー", &d.rapid_trigger_keys, 0)] {
                    for (k, v) in m {
                        if analog_key(k).is_none() {
                            push(format!("プロファイル「{}」の機器 {} の{}：キー番号「{}」は 16 進の 2 桁で書いてください", p.name, unit, what, k));
                        } else if !(min..=MAX_DEPTH).contains(v) {
                            push(format!("プロファイル「{}」の機器 {} の{}：キー {} の値 {} は範囲外です", p.name, unit, what, k, v));
                        }
                    }
                }
                for (k, t) in &d.keymap {
                    if analog_key(k).is_none() {
                        push(format!("プロファイル「{}」の機器 {} のキーボードの割り当て：キー番号「{}」は 16 進の 2 桁で書いてください", p.name, unit, k));
                    } else if let Err(e) = crate::keymap::target_bytes(t) {
                        push(format!("プロファイル「{}」の機器 {} のキーボードの割り当て：キー {}：{:#}", p.name, unit, k, e));
                    }
                }
                let lower: std::collections::BTreeSet<String> = d.keymap.keys().map(|k| k.to_ascii_lowercase()).collect();
                if lower.len() != d.keymap.len() {
                    push(format!("プロファイル「{}」の機器 {} のキーボードの割り当て：同じキーが 2 回あります", p.name, unit));
                }
                if let Some(KeyLight::Keys { keys, .. }) = &d.lighting {
                    for k in keys.keys() {
                        if !k.parse::<u8>().is_ok_and(|z| z >= 1) {
                            push(format!("プロファイル「{}」の機器 {} のキーごとの色：「{}」はキーの番号ではありません。1〜255 で指定します", p.name, unit, k));
                        }
                    }
                }
                if let Some(KeyLight::Breathing { period_ms, .. } | KeyLight::Cycle { period_ms } | KeyLight::Wave { period_ms, .. }) = &d.lighting {
                    if !(500..=60000).contains(period_ms) {
                        push(format!("プロファイル「{}」の機器 {} のライトの速さ {} ms は範囲外です。500〜60000 で指定します", p.name, unit, period_ms));
                    }
                }
                for (g, guard) in &d.guards {
                    if let Err(m) = guard.validate() {
                        push(format!("プロファイル「{}」の {} の押し方：{}", p.name, g, m));
                    }
                }
                for (g, a) in &d.gkeys {
                    // Exactly "G1".."G32" (the engine looks keys up by this exact name).
                    let n = g.strip_prefix('G').filter(|n| !n.starts_with('0')).and_then(|n| n.parse::<u8>().ok());
                    if !n.is_some_and(|n| (1..=32).contains(&n)) {
                        push(format!("プロファイル「{}」の「{}」は G キーの名前ではありません。G1〜G32 で指定します", p.name, g));
                    }
                    if let Some(m) = a.problem() {
                        push(format!("プロファイル「{}」の {}：{}", p.name, g, m));
                    }
                }
            }
        }
        for p in &self.profiles {
            // "LShift" and "lshift" are the same key: only one of them could take effect.
            let mut sources = std::collections::BTreeSet::new();
            for from in p.remap.keys() {
                if let Some(vk) = crate::keys::remap_vk(from) {
                    if !sources.insert(vk) {
                        push(format!("プロファイル「{}」のキーの入れ替え：{} が 2 回指定されています", p.name, from));
                    }
                }
            }
            for (from, to) in &p.remap {
                match crate::keys::remap_vk(from) {
                    None => push(format!("プロファイル「{}」のキーの入れ替え：「{}」というキーは分かりません", p.name, from)),
                    // Only keyboard keys are seen by the keyboard hook.
                    Some(vk) if crate::keys::is_mouse_vk(vk) => {
                        push(format!("プロファイル「{}」のキーの入れ替え：マウスのボタン {} は押すキーにできません", p.name, from))
                    }
                    _ => {}
                }
                if crate::keys::remap_combo(to).is_none() {
                    push(format!("プロファイル「{}」のキーの入れ替え：「{}」というキーや組み合わせは分かりません", p.name, to));
                }
                if from.eq_ignore_ascii_case(to) {
                    push(format!("プロファイル「{}」のキーの入れ替え：{} を同じキーに置き換えています", p.name, from));
                }
            }
        }
        for p in &self.profiles {
            for (k, a) in &p.key_actions {
                match crate::keys::remap_vk(k) {
                    None => push(format!("プロファイル「{}」のキーの割り当て：「{}」というキーは分かりません", p.name, k)),
                    Some(vk) if crate::keys::is_mouse_vk(vk) => {
                        push(format!("プロファイル「{}」のキーの割り当て：マウスのボタン {} は押すキーにできません", p.name, k))
                    }
                    _ => {}
                }
                if let Some(m) = a.problem() {
                    push(format!("プロファイル「{}」のキー {}：{}", p.name, k, m));
                }
            }
        }
        let mut conflicts: Vec<_> = owners.into_iter().filter(|(_, v)| v.len() > 1).collect();
        conflicts.sort();
        for (key, names) in conflicts {
            push(format!("同じアプリ {} が複数のプロファイルに登録されています：{}", key, names.join("、")));
        }
        issues
    }
}

/// A starter config: only the desktop default. Apps are added from the active window.
pub fn starter() -> Config {
    Config {
        schema_version: SCHEMA_VERSION,
        profiles: vec![Profile {
            id: "desktop".into(),
            name: "デスクトップ".into(),
            default: true,
            apps: vec![],
            devices: BTreeMap::new(),
            remap: BTreeMap::new(),
            key_actions: BTreeMap::new(),
        }],
        keep_apps: vec![],
        osd: true,
        status: StatusDisplay::default(),
        verified_keyboards: vec![],
        keyboard_keys: BTreeMap::new(),
    }
}

/// Register `app` to the profile `id` (created with `name` if missing).
/// The same app is removed from any other profile first, so one app maps to one profile.
pub fn register_app(cfg: &mut Config, id: &str, name: Option<&str>, app: AppMatch) -> Result<()> {
    if cfg.profile(id).map(|p| p.default).unwrap_or(false) {
        bail!("デスクトップ既定のプロファイルにはアプリを登録できません");
    }
    let same = |a: &AppMatch| match (&a.path, &app.path, &a.exe_name, &app.exe_name) {
        (Some(x), Some(y), _, _) => normalize_path(x) == normalize_path(y),
        (None, None, Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
        _ => false,
    };
    for p in cfg.profiles.iter_mut() {
        p.apps.retain(|a| !same(a));
    }
    match cfg.profiles.iter_mut().find(|p| p.id == id) {
        Some(p) => p.apps.push(app),
        None => cfg.profiles.push(Profile {
            id: id.to_string(),
            name: name.unwrap_or(id).to_string(),
            default: false,
            apps: vec![app],
            devices: BTreeMap::new(),
            remap: BTreeMap::new(),
            key_actions: BTreeMap::new(),
        }),
    }
    Ok(())
}

pub fn rename_profile(cfg: &mut Config, id: &str, name: &str) -> Result<()> {
    match cfg.profiles.iter_mut().find(|p| p.id == id) {
        Some(p) => {
            p.name = name.to_string();
            Ok(())
        }
        None => bail!("プロファイル「{}」がありません", id),
    }
}

/// Move every profile's settings for device `old` (unit ID) to device `new`, e.g. after
/// replacing a mouse. Refuses if `new` already has settings, so nothing is overwritten.
/// Returns how many profiles changed.
pub fn move_device(cfg: &mut Config, old: &str, new: &str) -> Result<usize> {
    let (old, new) = (old.to_uppercase(), new.to_uppercase());
    // Unit IDs are 8 hex digits; a typo must not create settings for a device that does not exist.
    if new.len() != 8 || !new.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("新しい機器のユニット ID「{}」は 8 桁の 16 進数ではありません。`ahub devices` で確かめられます", new);
    }
    if old == new {
        bail!("同じ機器です");
    }
    if let Some(p) = cfg.profiles.iter().find(|p| p.devices.contains_key(&new)) {
        bail!("プロファイル「{}」に {} の設定がすでにあります。先にそちらを外してください", p.name, new);
    }
    let mut n = 0;
    for p in &mut cfg.profiles {
        if let Some(mut d) = p.devices.remove(&old) {
            // The kept sector belongs to the old device (its model and layout): not moved.
            d.stored = None;
            p.devices.insert(new.clone(), d);
            n += 1;
        }
    }
    if n == 0 {
        bail!("{} の設定はどのプロファイルにもありません", old);
    }
    Ok(n)
}

/// Remove a profile. The desktop default cannot be removed.
pub fn remove_profile(cfg: &mut Config, id: &str) -> Result<Profile> {
    let i = cfg
        .profiles
        .iter()
        .position(|p| p.id == id)
        .ok_or_else(|| anyhow::anyhow!("プロファイル「{}」がありません", id))?;
    if cfg.profiles[i].default {
        bail!("デスクトップ既定のプロファイルは削除できません");
    }
    Ok(cfg.profiles.remove(i))
}

/// Copy a profile (apps are not copied, because one app may belong to only one profile).
pub fn duplicate_profile(cfg: &mut Config, from: &str, new_id: &str, new_name: &str) -> Result<()> {
    if cfg.profile(new_id).is_some() {
        bail!("id「{}」はすでにあります", new_id);
    }
    let src = cfg.profile(from).ok_or_else(|| anyhow::anyhow!("プロファイル「{}」がありません", from))?;
    let mut p = src.clone();
    p.id = new_id.to_string();
    p.name = new_name.to_string();
    p.default = false;
    p.apps.clear();
    cfg.profiles.push(p);
    Ok(())
}

/// Human-readable differences between the current config and one about to replace it.
/// Whether two app rules can match the same process.
fn rules_overlap(a: &AppMatch, b: &AppMatch) -> bool {
    let base = |r: &AppMatch| -> Option<String> {
        // A path rule matches by its path, so its file name comes from the path.
        r.path.as_deref().map(file_name_lower).or_else(|| r.exe_name.as_ref().map(|n| n.to_lowercase()))
    };
    match (&a.path, &b.path) {
        (Some(x), Some(y)) => normalize_path(x) == normalize_path(y),
        _ => base(a).is_some() && base(a) == base(b),
    }
}

impl AppMatch {
    fn label_or_name(&self) -> String {
        self.path.clone().or(self.exe_name.clone()).unwrap_or_default()
    }
}

pub fn diff(old: &Config, new: &Config) -> Vec<String> {
    let mut out = Vec::new();
    if old.osd != new.osd {
        out.push(format!("切り替えの表示：{} → {}", if old.osd { "表示" } else { "なし" }, if new.osd { "表示" } else { "なし" }));
    }
    if old.status != new.status {
        let on = |b: bool| if b { "する" } else { "しない" };
        let (o, n) = (&old.status, &new.status);
        for (label, a, b) in [
            ("電池のアイコン", o.battery_icon, n.battery_icon),
            ("アイコンの説明に電池", o.tooltip, n.tooltip),
            ("デスクトップに電池", o.desktop, n.desktop),
            ("電池が少ないときの通知", o.low_alert, n.low_alert),
            ("電池と一緒にプロファイル名", o.show_profile, n.show_profile),
        ] {
            if a != b {
                out.push(format!("{}：{} → {}", label, on(a), on(b)));
            }
        }
    }
    for a in new.keep_apps.iter().filter(|a| !old.keep_apps.contains(a)) {
        out.push(format!("切り替えないアプリに追加 {}", a.label_or_name()));
    }
    for a in old.keep_apps.iter().filter(|a| !new.keep_apps.contains(a)) {
        out.push(format!("切り替えないアプリから削除 {}", a.label_or_name()));
    }
    for p in &new.profiles {
        match old.profile(&p.id) {
            None => out.push(format!("追加：{}（{}）アプリ {} 個", p.name, p.id, p.apps.len())),
            Some(o) if o != p => {
                out.push(format!("変更：{}（{}）", p.name, p.id));
                if o.name != p.name {
                    out.push(format!("    名前「{}」→「{}」", o.name, p.name));
                }
                if o.default != p.default {
                    out.push(format!("    デスクトップ既定 {} → {}", o.default, p.default));
                }
                let label = |a: &AppMatch| a.path.clone().or(a.exe_name.clone()).unwrap_or_default();
                for a in p.apps.iter().filter(|a| !o.apps.contains(a)) {
                    out.push(format!("    アプリ追加 {}", label(a)));
                }
                for a in o.apps.iter().filter(|a| !p.apps.contains(a)) {
                    out.push(format!("    アプリ削除 {}", label(a)));
                }
                for k in o.remap.keys().chain(p.remap.keys()).collect::<std::collections::BTreeSet<_>>() {
                    if o.remap.get(k) != p.remap.get(k) {
                        let show = |v: Option<&String>| v.cloned().unwrap_or("なし".into());
                        out.push(format!("    キーの入れ替え {}：{} → {}", k, show(o.remap.get(k)), show(p.remap.get(k))));
                    }
                }
                for k in o.key_actions.keys().chain(p.key_actions.keys()).collect::<std::collections::BTreeSet<_>>() {
                    if o.key_actions.get(k) != p.key_actions.get(k) {
                        let show = |v: Option<&Action>| v.map(|a| a.describe()).unwrap_or("なし".into());
                        out.push(format!("    キーの動作 {}：{} → {}", k, show(o.key_actions.get(k)), show(p.key_actions.get(k))));
                    }
                }
                let units: std::collections::BTreeSet<&String> = o.devices.keys().chain(p.devices.keys()).collect();
                for u in units {
                    let (before, after) = (o.devices.get(u), p.devices.get(u));
                    if before == after {
                        continue;
                    }
                    let slot = |d: Option<&DeviceSettings>| d.and_then(|d| d.onboard_slot).map(|s| s.to_string()).unwrap_or("なし".into());
                    if slot(before) != slot(after) {
                        out.push(format!("    機器 {} の本体プロファイル {} → {}", u, slot(before), slot(after)));
                    }
                    let kept = |d: Option<&DeviceSettings>| d.and_then(|d| d.stored.clone());
                    if kept(before) != kept(after) {
                        let what = match (kept(before), kept(after)) {
                            (None, Some(_)) => "追加",
                            (Some(_), None) => "削除",
                            _ => "変更",
                        };
                        out.push(format!("    機器 {} の PC に保存した本体プロファイル。切り替えで {} 番に書き込みます：{}", u, slot(after), what));
                    }
                    let light = |d: Option<&DeviceSettings>| d.and_then(|d| d.lighting.as_ref()).map(|l| l.describe()).unwrap_or("なし".into());
                    if before.and_then(|d| d.lighting.as_ref()) != after.and_then(|d| d.lighting.as_ref()) {
                        out.push(format!("    機器 {} のライト {} → {}", u, light(before), light(after)));
                    }
                    let bright = |d: Option<&DeviceSettings>| d.and_then(|d| d.brightness).map(|b| format!("{} %", b)).unwrap_or("なし".into());
                    if bright(before) != bright(after) {
                        out.push(format!("    機器 {} の明るさ {} → {}", u, bright(before), bright(after)));
                    }
                    let act = |d: Option<&DeviceSettings>| depth_text(d.and_then(|d| d.actuation));
                    if act(before) != act(after) {
                        out.push(format!("    機器 {} の作動点 {} → {}", u, act(before), act(after)));
                    }
                    let rt = |d: Option<&DeviceSettings>| rapid_trigger_text(d.and_then(|d| d.rapid_trigger));
                    if rt(before) != rt(after) {
                        out.push(format!("    機器 {} のラピッドトリガー {} → {}", u, rt(before), rt(after)));
                    }
                    let n = |d: Option<&DeviceSettings>, rt: bool| d.map(|d| if rt { d.rapid_trigger_keys.clone() } else { d.actuation_keys.clone() }).unwrap_or_default();
                    for (rt, what) in [(false, "キーごとの作動点"), (true, "キーごとのラピッドトリガー")] {
                        let (b, a) = (n(before, rt), n(after, rt));
                        if b != a {
                            out.push(format!("    機器 {} の{}：{} キー → {} キー", u, what, b.len(), a.len()));
                        }
                    }
                    let km = |d: Option<&DeviceSettings>| d.map(|d| d.keymap.clone()).unwrap_or_default();
                    if km(before) != km(after) {
                        out.push(format!("    機器 {} のキーボードの割り当て：{} キー → {} キー", u, km(before).len(), km(after).len()));
                    }
                    let empty = BTreeMap::new();
                    let gb = before.map(|d| &d.gkeys).unwrap_or(&empty);
                    let ga = after.map(|d| &d.gkeys).unwrap_or(&empty);
                    for g in gb.keys().chain(ga.keys()).collect::<std::collections::BTreeSet<_>>() {
                        if gb.get(g) != ga.get(g) {
                            let show = |a: Option<&Action>| a.map(|a| a.describe()).unwrap_or("なし".into());
                            out.push(format!("    機器 {} の {}：{} → {}", u, g, show(gb.get(g)), show(ga.get(g))));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    for o in &old.profiles {
        if new.profile(&o.id).is_none() {
            out.push(format!("削除：{}（{}）", o.name, o.id));
        }
    }
    out
}

/// Registered app paths that do not exist on this PC (e.g. a config from another PC).
pub fn missing_paths(cfg: &Config) -> Vec<(String, String)> {
    cfg.profiles
        .iter()
        .flat_map(|p| p.apps.iter().filter_map(move |a| a.path.as_ref().map(|path| (p.name.clone(), path.clone()))))
        .filter(|(_, path)| !Path::new(path).exists())
        .collect()
}

/// Every "start a program" action, as (profile name, G key, path, args, enabled).
pub fn run_actions(cfg: &Config) -> Vec<(String, String, String, Option<String>, bool)> {
    let mut out = vec![];
    for p in &cfg.profiles {
        for d in p.devices.values() {
            for (g, a) in &d.gkeys {
                if let Action::Run { path, args, enabled } = a {
                    out.push((p.name.clone(), g.clone(), path.clone(), args.clone(), *enabled));
                }
            }
        }
        for (k, a) in &p.key_actions {
            if let Action::Run { path, args, enabled } = a {
                out.push((p.name.clone(), k.clone(), path.clone(), args.clone(), *enabled));
            }
        }
    }
    out
}

/// Read a config file for import without touching the current one. Program launches in it are
/// disabled until the user confirms them on this PC (spec: configs received from friends).
pub fn read_for_import(path: &Path) -> Result<Config> {
    let mut cfg = read(path)?;
    for p in cfg.profiles.iter_mut() {
        for a in p.key_actions.values_mut() {
            if let Action::Run { enabled, .. } | Action::Macro { enabled, .. } = a {
                *enabled = false;
            }
        }
        for d in p.devices.values_mut() {
            for a in d.gkeys.values_mut() {
                if let Action::Run { enabled, .. } | Action::Macro { enabled, .. } = a {
                    *enabled = false;
                }
            }
            // A sector copied from someone else's device must never be written to this one.
            d.stored = None;
        }
    }
    let issues = cfg.validate();
    if !issues.is_empty() {
        bail!("読み込めません：{}", issues.into_iter().map(|i| i.message).collect::<Vec<_>>().join(" / "));
    }
    Ok(cfg)
}

pub fn backup_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".bak");
    PathBuf::from(s)
}

#[derive(Debug)]
pub struct Loaded {
    pub config: Config,
    /// True when the main file was unreadable and the backup was used instead.
    pub from_backup: bool,
    pub warning: Option<String>,
}

/// Load the config. Never writes. If the main file is broken or invalid, falls back to the
/// backup. A config that fails validation is never returned.
pub fn load(path: &Path) -> Result<Loaded> {
    match read_valid(path) {
        Ok(config) => Ok(Loaded { config, from_backup: false, warning: None }),
        Err(main_err) => {
            let bak = backup_path(path);
            match read_valid(&bak) {
                Ok(config) => Ok(Loaded {
                    config,
                    from_backup: true,
                    warning: Some(format!("{} を読めないため直前版を使いました：{:#}", path.display(), main_err)),
                }),
                Err(_) => Err(main_err),
            }
        }
    }
}

fn read(path: &Path) -> Result<Config> {
    let text = std::fs::read_to_string(path).with_context(|| format!("{} を読めません", path.display()))?;
    // Editors such as Notepad may save a UTF-8 BOM.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let cfg: Config = serde_json::from_str(text).with_context(|| format!("{} の形式が正しくありません", path.display()))?;
    Ok(cfg)
}

fn read_valid(path: &Path) -> Result<Config> {
    let cfg = read(path)?;
    let issues = cfg.validate();
    if !issues.is_empty() {
        bail!(
            "{} に問題があります：{}",
            path.display(),
            issues.into_iter().map(|i| i.message).collect::<Vec<_>>().join(" / ")
        );
    }
    Ok(cfg)
}

/// Not re-entrant: never acquire the same lock twice on one thread (it would wait 10 s).
/// Exclusive lock across processes and Windows sessions: `<path>.lock` opened with no sharing.
/// The OS refuses a second open while the handle lives and closes it if the owner dies, so
/// there is no stale-lock guessing. The lock file itself stays on disk.
#[cfg(windows)]
pub struct FileLock(#[allow(dead_code)] std::fs::File);

#[cfg(windows)]
impl FileLock {
    pub fn acquire(path: &Path) -> Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        if let Some(dir) = path.parent() {
            crate::paths::create_dir(dir)?;
        }
        // Resolve the real location so different spellings of one file share one lock.
        let dir = path.parent().map(|d| d.canonicalize().unwrap_or_else(|_| d.to_path_buf())).unwrap_or_default();
        let name = path.file_name().map(|n| n.to_owned()).unwrap_or_default();
        let mut lock_name = name;
        lock_name.push(".lock");
        let lock = dir.join(lock_name);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            // Another Windows user may have created the lock file (shared lock folder); then we
            // may only be allowed to read it, which is enough: no sharing = exclusive either way.
            let opened = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .share_mode(0)
                .open(&lock)
                .or_else(|e| match e.raw_os_error() {
                    // Keep the original "access denied" if the read-only fallback cannot even
                    // find the file (folder not writable and no lock file yet).
                    Some(5) => std::fs::OpenOptions::new().read(true).share_mode(0).open(&lock).map_err(|e2| {
                        if e2.kind() == std::io::ErrorKind::NotFound { e } else { e2 }
                    }),
                    _ => Err(e),
                });
            match opened {
                Ok(f) => return Ok(FileLock(f)),
                // Only "someone else has it open" is worth waiting for (sharing / lock violation).
                Err(e) if !matches!(e.raw_os_error(), Some(32) | Some(33)) => {
                    bail!("ロックのファイルを開けません（{}）：{}", lock.display(), e);
                }
                Err(e) => {
                    if std::time::Instant::now() > deadline {
                        bail!("ほかの操作が使用中です。少し待ってから試してください：{} {}", lock.display(), e);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    }
}

type EditLock = FileLock;

/// Elsewhere: a `.lock` file next to the target (stale after 30 s if its owner crashed).
#[cfg(not(windows))]
pub struct FileLock(PathBuf);

#[cfg(not(windows))]
impl FileLock {
    pub fn acquire(path: &Path) -> Result<Self> {
        let mut s = path.as_os_str().to_owned();
        s.push(".lock");
        let lock = PathBuf::from(s);
        if let Some(dir) = path.parent() {
            crate::paths::create_dir(dir)?;
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
                Ok(_) => return Ok(FileLock(lock)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // A lock left by a crashed process is considered stale after 30 s.
                    let stale = std::fs::metadata(&lock)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > std::time::Duration::from_secs(30));
                    if stale {
                        let _ = std::fs::remove_file(&lock);
                        continue;
                    }
                    if std::time::Instant::now() > deadline {
                        bail!("ほかの操作が設定を編集中です。少し待ってから試してください：{}", lock.display());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}

#[cfg(not(windows))]
impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A revision string of a config (stable JSON), used to detect concurrent edits.
pub fn revision(cfg: &Config) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(cfg).unwrap_or_default().hash(&mut h);
    format!("{:016x}", h.finish())
}

/// Load, modify and save under an exclusive lock so concurrent edits are not lost.
/// If no config exists yet, starts from [`starter`]. An unreadable config is never replaced.
pub fn edit<R>(path: &Path, f: impl FnOnce(&mut Config) -> Result<R>) -> Result<R> {
    let _lock = EditLock::acquire(path)?;
    let existed = path.exists();
    let mut repaired = false;
    let mut cfg = if path.exists() || backup_path(path).exists() {
        let l = load(path)?;
        repaired = l.warning.is_some();
        if let Some(w) = &l.warning {
            // The broken file is kept as profiles.json.broken-* by save().
            eprintln!("注意: {}。直前版をもとに変更し、壊れたファイルは .broken- を付けて残します", w);
        }
        l.config
    } else {
        starter()
    };
    let before = cfg.clone();
    let r = f(&mut cfg)?;
    // Nothing changed: no save, so the backup of the previous version is kept.
    if !existed || repaired || cfg != before {
        save(path, &cfg)?;
    }
    Ok(r)
}

/// Save atomically: write a temp file, keep the current file as `.bak`, then replace.
/// Refuses to save a config that has validation issues or no profiles.
/// The backup is only rotated when the current file is itself valid, so a broken file
/// never replaces the last good backup.
pub fn save(path: &Path, cfg: &Config) -> Result<()> {
    let issues = cfg.validate();
    if !issues.is_empty() {
        bail!(
            "保存しませんでした：{}",
            issues.iter().map(|i| i.message.as_str()).collect::<Vec<_>>().join(" / ")
        );
    }
    if let Some(dir) = path.parent() {
        crate::paths::create_dir(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    for p in [&tmp, &path.to_path_buf(), &backup_path(path)] {
        crate::paths::check_write(p)?;
    }
    let text = serde_json::to_string_pretty(cfg)? + "\n";
    std::fs::write(&tmp, text)?;
    // Round-trip check before replacing anything.
    if let Err(e) = read_valid(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if read_valid(path).is_ok() {
        // Through a temporary copy, so a crash part-way never leaves a half-written backup.
        let mut bak_tmp = backup_path(path).into_os_string();
        bak_tmp.push(format!(".{}.tmp", std::process::id()));
        let bak_tmp = PathBuf::from(bak_tmp);
        crate::paths::check_write(&bak_tmp)?;
        std::fs::copy(path, &bak_tmp)?;
        if let Err(e) = std::fs::rename(&bak_tmp, backup_path(path)) {
            let _ = std::fs::remove_file(&bak_tmp);
            return Err(e.into());
        }
    } else if path.exists() {
        // Keep a broken (e.g. hand-edited) file instead of silently replacing it.
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut keep = path.as_os_str().to_owned();
        keep.push(format!(".broken-{}", secs));
        crate::paths::check_write(&PathBuf::from(&keep))?;
        std::fs::copy(path, PathBuf::from(keep))?;
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn sample() -> Config {
    let mut c = starter();
    let game = |p: &str| AppMatch { path: Some(p.into()), ..Default::default() };
    register_app(&mut c, "game-a", Some("ゲームA"), game("C:/Games/A/a.exe")).unwrap();
    register_app(&mut c, "game-b", Some("ゲームB"), game("C:/Games/B/Game/b.exe")).unwrap();
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_device_moves_all_profiles() {
        let mut c = sample();
        c.profiles[0].devices.insert("AAAA0001".into(), DeviceSettings { onboard_slot: Some(2), ..Default::default() });
        c.profiles[1].devices.insert("AAAA0001".into(), DeviceSettings { onboard_slot: Some(3), stored: Some("00".into()), ..Default::default() });
        assert_eq!(move_device(&mut c, "aaaa0001", "BBBB0002").unwrap(), 2);
        assert_eq!(c.profiles[1].devices["BBBB0002"].onboard_slot, Some(3));
        assert!(c.profiles[1].devices["BBBB0002"].stored.is_none()); // never another device's sector
        assert!(!c.profiles.iter().any(|p| p.devices.contains_key("AAAA0001")));
        // Never overwrites settings the new device already has.
        c.profiles[0].devices.insert("CCCC0003".into(), DeviceSettings::default());
        assert!(move_device(&mut c, "BBBB0002", "CCCC0003").is_err());
    }

    #[test]
    fn key_assignments_take_keyboard_keys_only() {
        let mut c = sample();
        c.profiles[0].remap.insert("F13".into(), "MouseLeft".into()); // a key may click
        c.profiles[0].remap.insert("CapsLock".into(), "Disabled".into());
        assert!(c.validate().is_empty());
        c.profiles[0].remap.insert("MouseLeft".into(), "F13".into()); // a click is not a key
        assert!(c.validate().iter().any(|m| m.message.contains("マウスのボタン")));
        c.profiles[0].remap.remove("MouseLeft");
        c.profiles[0].key_actions.insert(
            "MouseRight".into(),
            Action::Macro { steps: vec![MacroStep { key: "A".into(), up: false, wait: 0 }], enabled: true, mode: MacroMode::Toggle },
        );
        assert!(c.validate().iter().any(|m| m.message.contains("マウスのボタン")));
    }

    #[test]
    fn keep_apps_conflicts_and_diff() {
        let mut c = sample();
        // A name-only never-switch rule overlaps a profile's full-path rule with that file name.
        c.keep_apps.push(AppMatch { exe_name: Some("A.EXE".into()), ..Default::default() });
        assert!(c.validate().iter().any(|m| m.message.contains("切り替えないアプリ")));
        c.keep_apps[0] = AppMatch { path: Some("C:/Other/a.exe".into()), ..Default::default() };
        c.keep_apps.push(AppMatch { path: Some("C:\\Other\\A.EXE".into()), ..Default::default() });
        assert!(c.validate().iter().any(|m| m.message.contains("2 回")));
        c.keep_apps.pop();
        assert!(c.validate().is_empty(), "different full paths do not overlap");
        // Global-only changes show in the import diff.
        let old = sample();
        let mut new = sample();
        new.osd = false;
        new.keep_apps.push(AppMatch { exe_name: Some("Discord.exe".into()), ..Default::default() });
        assert_eq!(diff(&old, &new).len(), 2);
        // A path rule still matches by file name when only the name could be read.
        let k = AppMatch { path: Some("C:/Tools/obs64.exe".into()), ..Default::default() };
        assert!(k.matches(None, Some("OBS64.exe")));
        assert!(!k.matches(Some("D:/obs64.exe"), Some("obs64.exe")));
    }

    #[test]
    fn starter_and_sample_are_valid() {
        assert!(starter().validate().is_empty());
        assert!(sample().validate().is_empty());
    }

    #[test]
    fn register_moves_app_between_profiles() {
        let mut c = sample();
        let a = AppMatch { path: Some("c:/games/a/A.EXE".into()), ..Default::default() };
        register_app(&mut c, "game-b", None, a).unwrap();
        assert!(c.profile("game-a").unwrap().apps.is_empty());
        assert_eq!(c.profile("game-b").unwrap().apps.len(), 2);
        assert!(c.validate().is_empty());
        assert!(register_app(&mut c, "desktop", None, AppMatch::default()).is_err());
    }

    #[test]
    fn broken_main_never_replaces_good_backup() {
        let dir = std::env::temp_dir().join(format!("ahub-test-bak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("profiles.json");
        save(&path, &starter()).unwrap();
        save(&path, &sample()).unwrap(); // backup = starter
        std::fs::write(&path, "{ broken").unwrap();
        // Edit recovers from the backup and saves; the good backup must survive.
        edit(&path, |c| rename_profile(c, "desktop", "既定")).unwrap();
        assert_eq!(read(&backup_path(&path)).unwrap(), starter());
        assert_eq!(read(&path).unwrap().profile("desktop").unwrap().name, "既定");
        // Parseable but invalid main (no profiles) is rejected in favour of the backup.
        std::fs::write(&path, r#"{"schema_version":1,"profiles":[]}"#).unwrap();
        let l = load(&path).unwrap();
        assert!(l.from_backup);
        assert!(l.config.validate().is_empty());
        // The lock is released after use and can be taken again.
        let lock = EditLock::acquire(&path).unwrap();
        drop(lock);
        let again = EditLock::acquire(&path).unwrap();
        drop(again);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn diff_shows_app_and_default_changes() {
        let old = sample();
        let mut new = sample();
        new.profiles[1].apps[0].path = Some("C:/Games/A2/a.exe".into());
        let d = diff(&old, &new).join("\n");
        assert!(d.contains("アプリ追加 C:/Games/A2/a.exe"));
        assert!(d.contains("アプリ削除 C:/Games/A/a.exe"));
    }

    #[test]
    fn profile_management() {
        let mut c = sample();
        rename_profile(&mut c, "game-a", "新しい名前").unwrap();
        assert_eq!(c.profile("game-a").unwrap().name, "新しい名前");
        duplicate_profile(&mut c, "game-a", "game-c", "コピー").unwrap();
        assert!(c.profile("game-c").unwrap().apps.is_empty());
        assert!(duplicate_profile(&mut c, "game-a", "game-c", "x").is_err());
        assert!(c.validate().is_empty());
        let before = c.clone();
        remove_profile(&mut c, "game-b").unwrap();
        assert!(remove_profile(&mut c, "desktop").is_err());
        let d = diff(&before, &c);
        assert!(d.iter().any(|l| l.starts_with("削除")));
        assert_eq!(missing_paths(&sample()).len(), 2);
    }

    #[test]
    fn detects_conflicts_and_defaults() {
        let mut c = sample();
        c.profiles[2].apps.push(AppMatch { path: Some("c:/games/a/a.exe".into()), ..Default::default() });
        c.profiles[0].default = false;
        let msgs: Vec<_> = c.validate().into_iter().map(|i| i.message).collect();
        assert!(msgs.iter().any(|m| m.contains("既定")));
        assert!(msgs.iter().any(|m| m.contains("複数のプロファイル")));
    }

    #[test]
    fn save_keeps_backup_and_refuses_invalid() {
        let dir = std::env::temp_dir().join(format!("ahub-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("profiles.json");
        let a = starter();
        save(&path, &a).unwrap();
        let b = sample();
        save(&path, &b).unwrap();
        assert_eq!(read(&backup_path(&path)).unwrap(), a);
        assert_eq!(read(&path).unwrap(), b);
        let mut bad = b.clone();
        bad.profiles.clear();
        assert!(save(&path, &bad).is_err());
        assert_eq!(read(&path).unwrap(), b);
        std::fs::write(&path, "{").unwrap();
        let l = load(&path).unwrap();
        assert!(l.from_backup);
        assert_eq!(l.config, a);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
