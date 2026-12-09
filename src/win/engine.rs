//! Device engine: one worker thread that owns every device handle and applies the desired
//! profile to devices, serialized and always converging to the latest request.
//!
//! - Onboard-profile devices (e.g. G502 HERO): select the pre-saved onboard slot. No flash
//!   writes on profile switches (spec: 揮発設定または事前保存済みスロットの切替を優先), except
//!   for profiles that keep their own copy of a slot shared with another profile: that copy is
//!   written once the profile has stayed in front for SHARED_SLOT_SETTLE.
//! - G-key devices (e.g. G813): G keys are diverted to the PC only while the active profile has
//!   PC-side actions for them; presses run the action after re-checking the foreground app.
//! - Protected daily devices are never contacted at all (protect.rs, hidpp.rs).
//! - On release (official tool, G HUB running, exit) diverted G keys are handed back. Units
//!   with diverted keys are recorded on disk, so a crash is repaired on the next start.

use super::hid::{self, UsbDevice};
use super::hidpp::{DeviceProbe, GKEY, ONBOARD_PROFILES};
use super::onboard_dev::{self, Opened};
use crate::config::{Action, Config, DeviceSettings};
use crate::onboard;
use crate::protect;
use crate::resolve;
use crate::status::{ApplyState, DeviceStatus};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Desired {
    pub generation: u64,
    pub config: Config,
    pub profile_id: String,
    pub pinned: Option<String>,
    /// Why writes are suspended (G HUB, official tool), if they are.
    pub suspended: Option<ApplyState>,
}

pub enum Cmd {
    Apply(Box<Desired>),
    Rescan,
    /// Hand everything back now and acknowledge (used before starting the official tool).
    Release(Sender<Result<(), String>>),
    Shutdown(Sender<()>),
    /// The settings window checks a keyboard's key numbers (true; sent again to keep the pause)
    /// or is done (false). Acknowledged once nothing more will be written meanwhile.
    KeyCheck(bool, Sender<()>),
}

#[derive(Default)]
pub struct Shared {
    /// The engine thread stopped on a panic (logged in crash.log); the resident restarts.
    pub crashed: bool,
    pub statuses: Vec<DeviceStatus>,
    pub log: Vec<String>,
    pub applied_generation: u64,
    pub apply_ms: Option<f64>,
    pub batteries: Vec<crate::status::Battery>,
}

struct Dev {
    usb: UsbDevice,
    probe: Option<DeviceProbe>,
    protected: bool,
    has_onboard: bool,
    has_gkey: bool,
    onboard_profiles: Option<u8>,
    gkey_count: Option<u8>,
    opened: Option<Opened>,
    gkey_enabled: bool,
    gkey_mask: u32,
    gkey_index: u8,
    /// While the PC has the G keys: what each one does in the keyboard's own (onboard)
    /// profile, run for the G keys this profile does not use (G1 = index 0).
    gkey_fallback: Vec<onboard::Binding>,
    /// Keys held down for a G key running its onboard binding (G index -> virtual keys).
    fallback_held: BTreeMap<u32, Vec<u16>>,
    /// The onboard slot `gkey_fallback` was read from.
    fallback_slot: Option<u16>,
    has_rgb: bool,
    /// A lighting request failed part-way: the device state is not known.
    light_unsure: bool,
    /// Contents last written to (or found in) each onboard slot by this resident, so a switch
    /// to a shared slot that already holds them is not delayed.
    slot_known: std::collections::HashMap<u16, Vec<u8>>,
    /// Effect indexes of the lighting clusters, read once.
    light_clusters: Option<Vec<super::lighting::Cluster>>,
    light_api: super::lighting::Api,
    /// ColorLedEffects: the keyboard's own effect, read before the PC first changed it.
    led_saved: Option<Vec<Vec<u8>>>,
    /// Keys the keyboard can color one by one (PerKeyLightingV2), read on first use.
    light_zones: Option<Vec<u8>>,
    has_perkey: bool,
    /// Keys the keyboard itself can turn off (DisableKeysByUsage 0x4522, G512).
    has_disable: bool,
    /// The USB usages it has turned off now, at our request.
    disable_shown: Vec<u8>,
    /// A request failed part-way, or a run before this one did not end cleanly.
    disable_unsure: bool,
    /// What the PC shows now: None = the keyboard's own effect.
    light_shown: Option<crate::config::KeyLight>,
    has_brightness: bool,
    /// The keyboard's brightness before the PC changed it (raw), and the percent set now.
    bright_orig: Option<u16>,
    bright_shown: Option<u8>,
    has_analog: bool,
    /// The keyboard's key list and stored files, read once.
    analog_stored: Option<super::analog::Stored>,
    /// Actuation and Rapid Trigger set live now (default = the keyboard's own).
    analog_shown: AnalogWant,
    /// A write failed part-way: the keyboard's state is not known, so everything is sent again.
    analog_unsure: bool,
    /// Key assignments kept by the keyboard (0x1B05).
    has_keymap: bool,
    /// The assignment file sent live now; None = the keyboard's own.
    keymap_shown: Option<Vec<u8>>,
    /// A send failed part-way: the keyboard's assignments are not known.
    keymap_unsure: bool,
    /// The keyboard refused assignments (keymap::Refused): its swaps stay with the hook.
    keymap_refused: bool,
    /// The keyboard is Japanese (layout code 0x0a) and its control list, read once.
    kb_jis: Option<bool>,
    kb_list: Vec<u16>,
    /// Key number of each key code, for this keyboard (see keymap::index_of).
    kb_index: BTreeMap<String, u8>,
    /// Battery feature: Some(true) = 0x1004 UnifiedBattery, Some(false) = 0x1000.
    battery: Option<bool>,
}

impl Dev {
    fn unit(&self) -> String {
        self.probe.as_ref().and_then(|p| p.unit_id.clone()).unwrap_or_default()
    }
    fn name(&self) -> String {
        let probed = self.probe.as_ref().and_then(|p| p.name.clone());
        // Behind a receiver, name the device itself (e.g. the mouse), not the receiver.
        if self.usb.is_receiver {
            if let Some(n) = probed {
                return n;
            }
        }
        self.usb.known_as.map(String::from).or(probed).unwrap_or_else(|| self.usb.product.clone())
    }
    fn ensure_open(&mut self) -> anyhow::Result<&Opened> {
        if self.opened.is_none() {
            let probe = self.probe.clone().ok_or_else(|| anyhow::anyhow!("HID++ の応答がない"))?;
            let o = onboard_dev::open_device(self.usb.clone(), probe)?;
            o.authorize()?;
            self.opened = Some(o);
        }
        Ok(self.opened.as_ref().unwrap())
    }
    /// Let go of the keys held for G keys running their onboard binding.
    fn drop_fallback(&mut self) {
        let held: Vec<u32> = self.fallback_held.keys().copied().collect();
        for bit in held {
            release_fallback(&mut self.fallback_held, bit);
        }
    }
    /// Forget the handle after an error; it is reopened (and re-authorized) on the next use.
    fn reset(&mut self) {
        self.drop_fallback();
        self.opened = None;
        self.gkey_enabled = false;
        self.gkey_mask = 0;
    }
}

/// A profile whose onboard slot it shares with another profile, with other contents, is
/// written into the slot only once it has stayed in front this long. Flipping between two
/// apps (Alt+Tab) then does not rewrite the device's flash on every flip.
const SHARED_SLOT_SETTLE: Duration = Duration::from_secs(2);

/// A shared-slot write waiting for [`SHARED_SLOT_SETTLE`].
#[derive(Debug)]
struct Deferred;
impl std::fmt::Display for Deferred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("このプロファイルが 2 秒続いたら書き込みます")
    }
}
impl std::error::Error for Deferred {}

/// Another profile keeps different contents for the same onboard slot of this unit.
fn slot_shared(cfg: &Config, unit: &str, slot: u16, data: &[u8]) -> bool {
    cfg.profiles.iter().filter_map(|p| p.devices.get(unit)).any(|d| {
        d.onboard_slot == Some(slot) && d.stored.as_deref().and_then(|h| onboard::from_hex(h).ok()).is_some_and(|x| x != data)
    })
}

/// Battery readings come from the device's own events; asking is the fallback this often.
const BATTERY_POLL: Duration = Duration::from_secs(300);

enum BatteryEvent {
    /// The device reported its battery: percent, charging.
    Level(u8, bool),
    /// The device has just connected (woke up, or came into range).
    Woke,
}

/// A device event about the battery or the wireless link. The feature numbers come from the
/// list the device gave when it was examined, so nothing is sent to match an event.
fn battery_event(probe: Option<&DeviceProbe>, battery: Option<bool>, devidx: u8, r: &[u8]) -> Option<BatteryEvent> {
    // An event: long report, this device, function 0 and software ID 0.
    if r.len() < 7 || r[0] != 0x11 || r[1] != devidx || r[3] != 0x00 {
        return None;
    }
    let p = probe?;
    let index_of = |id: u16| {
        let id = format!("0x{:04X}", id);
        p.features.iter().find(|f| f.id == id).map(|f| f.index)
    };
    let unified = battery?;
    let battery_feature = if unified { super::hidpp::UNIFIED_BATTERY } else { super::hidpp::BATTERY_STATUS };
    if index_of(battery_feature) == Some(r[2]) {
        // The same fields as the reply to a reading (see Channel::read_battery).
        let charging = if unified { matches!(r[6], 1..=3) } else { matches!(r[6], 1..=4) };
        return Some(BatteryEvent::Level(r[4].min(100), charging));
    }
    // WirelessDeviceStatus: status 1 means the device has just (re)connected.
    if index_of(super::hidpp::WIRELESS_DEVICE_STATUS) == Some(r[2]) && r[4] == 1 {
        return Some(BatteryEvent::Woke);
    }
    None
}

fn is_keyboard(p: &Option<DeviceProbe>) -> bool {
    p.as_ref().is_some_and(|p| p.device_type.as_deref() == Some("キーボード"))
}

fn has_feature(p: &Option<DeviceProbe>, id: u16) -> bool {
    let id = format!("0x{:04X}", id);
    p.as_ref().is_some_and(|p| p.features.iter().any(|f| f.id == id))
}

/// Effective settings of `unit` while `profile_id` is active: each field falls back to the
/// desktop default profile on its own (an empty slot follows the desktop slot even when the
/// game profile has G-key overrides; G keys merge key by key).
/// Per-key analog values for the active profile (key numbers in lower case, so "1D" and "1d"
/// are one key).
fn analog_keys(active: Option<(bool, &BTreeMap<String, u8>)>, default: Option<&BTreeMap<String, u8>>) -> BTreeMap<String, u8> {
    let own_global = active.is_some_and(|a| a.0);
    let base = if own_global { None } else { default };
    base.into_iter().chain(active.map(|a| a.1)).flatten().map(|(k, v)| (k.to_ascii_lowercase(), *v)).collect()
}

/// Close the device handle after a failed request (a timed-out channel refuses further calls).
/// G keys are handed back first, as the next apply diverts them again on the new handle.
fn drop_handle(d: &mut Dev) {
    if d.gkey_enabled {
        let _ = d.opened.as_ref().map(|o| o.ch.write_call(o.devidx, GKEY, 2, &[0]));
    }
    d.reset();
}

pub fn settings_for(cfg: &Config, profile_id: &str, unit: &str) -> DeviceSettings {
    let active = cfg.profile(profile_id).and_then(|p| p.devices.get(unit));
    let default = cfg.default_profile().and_then(|p| p.devices.get(unit));
    let mut gkeys: BTreeMap<String, Action> = default.map(|d| d.gkeys.clone()).unwrap_or_default();
    // A key's guard belongs to its action: take it from the same profile the action came from.
    let mut guards = BTreeMap::new();
    for (g, _) in gkeys.iter() {
        if let Some(x) = default.and_then(|d| d.guards.get(g)) {
            guards.insert(g.clone(), x.clone());
        }
    }
    if let Some(a) = active {
        for (g, act) in &a.gkeys {
            gkeys.insert(g.clone(), act.clone());
            match a.guards.get(g) {
                Some(x) => guards.insert(g.clone(), x.clone()),
                None => guards.remove(g),
            };
        }
    }
    // The slot and the profile kept for it on the PC come together, from the same profile.
    let slot_from = active.filter(|a| a.onboard_slot.is_some()).or(default);
    DeviceSettings {
        onboard_slot: slot_from.and_then(|d| d.onboard_slot),
        stored: slot_from.and_then(|d| d.stored.clone()),
        lighting: active.and_then(|a| a.lighting.clone()).or(default.and_then(|d| d.lighting.clone())),
        brightness: active.and_then(|a| a.brightness).or(default.and_then(|d| d.brightness)),
        actuation: active.and_then(|a| a.actuation).or(default.and_then(|d| d.actuation)),
        rapid_trigger: active.and_then(|a| a.rapid_trigger).or(default.and_then(|d| d.rapid_trigger)),
        // Per key: the desktop's keys, then this profile's on top; but when this profile sets the
        // value for all keys, the desktop's per-key values do not apply.
        actuation_keys: analog_keys(active.map(|a| (a.actuation.is_some(), &a.actuation_keys)), default.map(|d| &d.actuation_keys)),
        rapid_trigger_keys: analog_keys(active.map(|a| (a.rapid_trigger.is_some(), &a.rapid_trigger_keys)), default.map(|d| &d.rapid_trigger_keys)),
        // Key by key: the desktop's, then this profile's on top (key numbers in lower case).
        keymap: default
            .into_iter()
            .chain(active)
            .flat_map(|d| d.keymap.iter())
            .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
            .collect(),
        gkeys,
        guards,
    }
}

/// Keyboards that got assignments live (keymap.rs), kept on disk: after a crash the next run
/// puts their own assignments back.
fn keymap_file() -> std::path::PathBuf {
    crate::paths::home().join("keymap-live.json")
}

pub fn keymap_live_units() -> BTreeSet<String> {
    std::fs::read_to_string(keymap_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Record whether `unit` has assignments sent live. Errors are returned, so nothing is sent
/// without a record.
pub fn mark_keymap_live(unit: &str, live: bool) -> std::io::Result<()> {
    let mut set = keymap_live_units();
    let changed = if live { set.insert(unit.to_string()) } else { set.remove(unit) };
    if !changed {
        return Ok(());
    }
    crate::paths::create_dir(&crate::paths::home())?;
    if set.is_empty() {
        return match std::fs::remove_file(keymap_file()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let tmp = keymap_file().with_extension("tmp");
    crate::paths::check_write(&tmp)?;
    crate::paths::check_write(&keymap_file())?;
    std::fs::write(&tmp, serde_json::to_string(&set).unwrap_or_default())?;
    std::fs::rename(&tmp, keymap_file())
}

fn diverted_file() -> std::path::PathBuf {
    crate::paths::home().join("diverted-gkeys.json")
}

fn load_diverted() -> BTreeSet<String> {
    std::fs::read_to_string(diverted_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Persist the set of diverted units (temp file + rename). Errors are returned: without a
/// record a crash could leave keys diverted, so diverting must not proceed on failure.
fn save_diverted(set: &BTreeSet<String>) -> std::io::Result<()> {
    crate::paths::create_dir(&crate::paths::home())?;
    let path = diverted_file();
    if set.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let tmp = path.with_extension("json.tmp");
    crate::paths::check_write(&tmp)?;
    crate::paths::check_write(&path)?;
    std::fs::write(&tmp, serde_json::to_string(set).unwrap_or_default())?;
    std::fs::rename(&tmp, &path)
}

pub fn spawn(notify: impl Fn() + Send + 'static) -> (Sender<Cmd>, Arc<Mutex<Shared>>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let shared = Arc::new(Mutex::new(Shared::default()));
    let s2 = shared.clone();
    std::thread::Builder::new()
        .name("ahub-engine".into())
        .spawn(move || {
            super::com_init();
            let crash_flag = s2.clone();
            let worker = Worker {
                shared: s2,
                notify: Box::new(notify),
                devs: vec![],
                desired: None,
                own_pid: std::process::id(),
                diverted: load_diverted(),
                retry_at: None,
                kb_layout: None,
                key_check: None,
                retry_delay: Duration::from_secs(3),
                guards: Default::default(),
                guard_generation: None,
                macro_profile: None,
                guard_config_rev: String::new(),
                clock: Instant::now(),
                battery_at: Instant::now(),
                battery_read_at: Instant::now(),
                profile_since: None,
                stored_failures: Default::default(),
            };
            // A panic unwinds to here: the handles close, and the resident sees the flag and
            // starts again (its start repairs diverted G keys and live key assignments).
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || worker.run(rx))).is_err() {
                match crash_flag.lock() {
                    Ok(mut s) => s.crashed = true,
                    Err(p) => p.into_inner().crashed = true,
                }
            }
        })
        .expect("engine thread");
    (tx, shared)
}

struct Worker {
    shared: Arc<Mutex<Shared>>,
    notify: Box<dyn Fn() + Send>,
    devs: Vec<Dev>,
    desired: Option<Desired>,
    own_pid: u32,
    /// Units whose G keys are (or may still be, after a crash) diverted to the PC.
    diverted: BTreeSet<String>,
    /// When a failed apply should be retried.
    retry_at: Option<Instant>,
    /// The input layout swaps were given to a keyboard under (None = none were): a change
    /// moves them (they follow virtual keys).
    kb_layout: Option<isize>,
    /// While the settings window checks a keyboard (until this time): no swaps, no keyboard
    /// assignments.
    key_check: Option<Instant>,
    /// Back-off for repeated failures (reset by a new request).
    retry_delay: Duration,
    /// Mis-press guards for PC-side G-key actions (keyed "unit:G1").
    guards: crate::guard::Guards,
    guard_generation: Option<u64>,
    /// Profile in use when the last apply ran: a macro stops when it changes.
    macro_profile: Option<String>,
    guard_config_rev: String,
    clock: Instant,
    /// Next look at receivers without a device (once a minute).
    battery_at: Instant,
    /// Next battery reading asked for (events bring the rest).
    battery_read_at: Instant,
    /// The profile in front and since when (for shared onboard slots).
    profile_since: Option<(String, Instant)>,
    /// Failed flash writes per unit and copy. Kept across rescans (a USB change elsewhere must
    /// not start writing a failing copy again); a new copy or a restart starts over.
    stored_failures: std::collections::HashMap<(String, Vec<u8>), u32>,
}

impl Worker {
    fn log(&self, m: String) {
        if let Ok(mut s) = self.shared.lock() {
            s.log.push(m);
        }
    }

    fn suspended(&self) -> bool {
        self.desired.as_ref().is_some_and(|d| d.suspended.is_some())
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        loop {
            let any_gkey = self.devs.iter().any(|d| d.gkey_enabled);
            let mut wait = if any_gkey { Duration::from_millis(10) } else { Duration::from_secs(1) };
            if let Some(t) = self.retry_at {
                wait = wait.min(t.saturating_duration_since(Instant::now()).max(Duration::from_millis(10)));
            }
            match rx.recv_timeout(wait) {
                Ok(first) => {
                    // Collapse queued commands: only the newest Apply matters.
                    let mut cmds = vec![first];
                    while let Ok(c) = rx.try_recv() {
                        cmds.push(c);
                    }
                    let mut rescan = false;
                    let mut apply: Option<Desired> = None;
                    let was_suspended = self.suspended();
                    for c in cmds {
                        match c {
                            Cmd::Apply(d) => apply = Some(*d),
                            Cmd::Rescan => rescan = true,
                            Cmd::KeyCheck(on, ack) => {
                                // The check writes the keyboard: what it has is unknown after,
                                // even where nothing was sent before (put its own back then).
                                for d in self.devs.iter_mut().filter(|d| d.has_keymap) {
                                    d.keymap_unsure = true;
                                }
                                if on {
                                    // The window may listen to the G keys itself: hand them back.
                                    for d in self.devs.iter_mut().filter(|d| d.gkey_enabled) {
                                        if d.opened.as_ref().is_some_and(|o| o.ch.write_call(o.devidx, GKEY, 2, &[0]).is_ok()) {
                                            self.diverted.remove(&d.unit());
                                        }
                                        d.gkey_enabled = false;
                                        d.gkey_mask = 0;
                                        d.drop_fallback();
                                    }
                                    let _ = save_diverted(&self.diverted);
                                    // A window that never says it is done does not hold this forever.
                                    self.key_check = Some(Instant::now() + Duration::from_secs(90));
                                    super::macros::stop();
                                    let _ = super::remap::set(&[], &[]);
                                } else {
                                    self.key_check = None;
                                    self.end_pause();
                                    apply = apply.or_else(|| self.desired.clone());
                                }
                                // Commands run one at a time: no write of ours is under way now,
                                // and the apply below (if any) leaves the keyboard alone.
                                let _ = ack.send(());
                            }
                            Cmd::Release(ack) => {
                                // A barrier: older requests are dropped and the worker stays
                                // suspended until a newer Apply says otherwise, so nothing is
                                // re-applied while the official tool starts.
                                apply = None;
                                if let Some(d) = self.desired.as_mut() {
                                    d.suspended = Some(ApplyState::OfficialToolMode);
                                }
                                let r = self.release_all("公式ツール");
                                let _ = ack.send(r);
                            }
                            Cmd::Shutdown(done) => {
                                let _ = self.release_all("終了");
                                let _ = done.send(());
                                return;
                            }
                        }
                    }
                    if apply.is_some() || rescan {
                        self.retry_delay = Duration::from_secs(3);
                    }
                    if let Some(d) = apply {
                        // Devices were listed without HID++ queries while suspended; look at
                        // them properly once writing is allowed again.
                        if was_suspended && d.suspended.is_none() {
                            rescan = true;
                        }
                        // Changed settings may remove the key a macro waits to be released.
                        if self.desired.as_ref().is_some_and(|o| o.config != d.config) {
                            super::macros::stop();
                        }
                        self.desired = Some(d);
                    }
                    if rescan {
                        self.rescan();
                        self.battery_at = Instant::now();
                        self.battery_read_at = Instant::now();
                    }
                    if rescan || self.desired.is_some() {
                        self.apply();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if self.retry_at.is_some_and(|t| Instant::now() >= t) {
                        self.retry_at = None;
                        self.apply();
                    } else if self.key_check.is_some_and(|t| Instant::now() >= t) {
                        self.key_check = None;
                        self.end_pause();
                        self.apply();
                    } else if self.key_check.is_none() && self.kb_layout.is_some_and(|h| h != super::remap::front_layout().0 as isize) {
                        self.apply();
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let _ = self.release_all("終了");
                    return;
                }
            }
            if self.devs.iter().any(|d| d.gkey_enabled) {
                self.poll_gkeys();
            }
            self.watch_battery_events();
            if Instant::now() >= self.battery_at {
                self.battery_at = Instant::now() + Duration::from_secs(60);
                // A receiver that had no device at the last scan: the mouse may have woken up
                // or moved from its cable to the receiver, which brings no USB change.
                if !self.suspended()
                    && self.devs.iter().any(|d| d.probe.is_none() && !d.protected && super::hid::receiver_has_device(&d.usb))
                {
                    self.log("レシーバーの先の機器が応答したので、機器を調べ直します".into());
                    self.rescan();
                    self.apply();
                    self.battery_read_at = Instant::now();
                }
            }
            if Instant::now() >= self.battery_read_at {
                self.read_batteries();
            }
        }
    }

    fn rescan(&mut self) {
        // The G-key state is rebuilt from scratch: a held G key's release would be lost, so a
        // macro a G key started stops here.
        super::macros::stop_owned_by("g:");
        // Close handles first; they are reopened on demand.
        // While suspended, only close handles: no hand-back traffic next to G HUB.
        let pending = !self.suspended();
        let _ = self.release("再列挙", pending);
        // While suspended (official tool / G HUB) do not send any HID++ query at all.
        let probe = !self.suspended();
        let list = match hid::list(probe) {
            Ok(l) => l,
            Err(e) => {
                self.log(format!("機器を列挙できません：{:#}", e));
                return;
            }
        };
        let mut devs: Vec<Dev> = vec![];
        for u in list.into_iter().filter(|u| !u.is_virtual) {
            let probes: Vec<Option<DeviceProbe>> =
                if u.hidpp.is_empty() { vec![None] } else { u.hidpp.iter().cloned().map(Some).collect() };
            for p in probes {
                let protected = u.protected
                    || p.as_ref().is_some_and(|p| {
                        protect::is_protected(&protect::Target {
                            usb_pid: u.pid,
                            unit_id: p.unit_id.as_deref(),
                            model_ids: &p.model_ids,
                        })
                    });
                // Mice keep their lighting in the onboard profile; keyboards get it from the PC.
                // Keyboards with RgbEffects, or the older ColorLedEffects (G512).
                let light_api = if has_feature(&p, super::hidpp::RGB_EFFECTS) {
                    super::lighting::Api::Rgb
                } else {
                    super::lighting::Api::Led
                };
                let has_rgb = is_keyboard(&p) && (has_feature(&p, super::hidpp::RGB_EFFECTS) || has_feature(&p, super::hidpp::COLOR_LED_EFFECTS));
                let has_perkey = has_rgb
                    && (has_feature(&p, super::hidpp::PER_KEY_LIGHTING)
                        || (light_api == super::lighting::Api::Led && has_feature(&p, super::hidpp::PER_KEY_LIGHTING_V1)));
                let has_disable = is_keyboard(&p) && has_feature(&p, super::hidpp::DISABLE_KEYS_BY_USAGE);
                // Recorded apart from the assignments ("<unit>:off").
                let disable_left = has_disable && p.as_ref().and_then(|p| p.unit_id.clone()).is_some_and(|u| keymap_live_units().contains(&format!("{}:off", u)));
                let has_brightness = is_keyboard(&p) && has_feature(&p, super::hidpp::BRIGHTNESS);
                let has_analog = is_keyboard(&p) && has_feature(&p, super::hidpp::ANALOG_KEYS) && has_feature(&p, super::hidpp::PROFILE_MANAGEMENT);
                let has_keymap = is_keyboard(&p) && has_feature(&p, super::hidpp::FULL_KEY_CUSTOMIZATION) && has_feature(&p, super::hidpp::PROFILE_MANAGEMENT);
                // Assignments left live by a run (or a settings-window check) that did not end cleanly.
                let keymap_left = has_keymap
                    && p.as_ref().and_then(|p| p.unit_id.clone()).is_some_and(|u| {
                        let set = keymap_live_units();
                        set.contains(&u) || set.contains(&format!("{}:check", u))
                    });
                let battery = if has_feature(&p, super::hidpp::UNIFIED_BATTERY) {
                    Some(true)
                } else if has_feature(&p, super::hidpp::BATTERY_STATUS) {
                    Some(false)
                } else {
                    None
                };
                devs.push(Dev {
                    battery,
                    has_onboard: has_feature(&p, ONBOARD_PROFILES),
                    has_gkey: has_feature(&p, GKEY),
                    usb: u.clone(),
                    probe: p,
                    protected,
                    onboard_profiles: None,
                    gkey_count: None,
                    opened: None,
                    gkey_enabled: false,
                    gkey_mask: 0,
                    gkey_index: 0,
                    gkey_fallback: vec![],
                    fallback_held: BTreeMap::new(),
                    fallback_slot: None,
                    has_rgb,
                    light_api,
                    led_saved: None,
                    light_unsure: false,
                    slot_known: Default::default(),
                    light_clusters: None,
                    light_zones: None,
                    has_perkey,
                    has_disable,
                    disable_shown: vec![],
                    disable_unsure: disable_left,
                    light_shown: None,
                    has_brightness,
                    bright_orig: None,
                    bright_shown: None,
                    has_analog,
                    analog_stored: None,
                    analog_shown: AnalogWant::default(),
                    analog_unsure: false,
                    has_keymap,
                    keymap_shown: None,
                    // Left live by a run that did not end cleanly: put back on the first apply.
                    keymap_unsure: keymap_left,
                    keymap_refused: false,
                    kb_jis: None,
                    kb_list: vec![],
                    kb_index: BTreeMap::new(),
                });
            }
        }
        // The kinds of lighting each keyboard can show, for the settings window (read once).
        for d in devs.iter_mut().filter(|d| !d.protected && d.has_rgb) {
            let api = d.light_api;
            if let Ok(o) = d.ensure_open() {
                let cl = match api {
                    super::lighting::Api::Rgb => super::lighting::clusters(o),
                    super::lighting::Api::Led => super::lighting::led_zones(o),
                };
                d.light_clusters = cl.ok();
            }
        }
        // Read limits once (profile count, G-key count) for the settings window.
        for d in devs.iter_mut().filter(|d| !d.protected && (d.has_onboard || d.has_gkey)) {
            let (has_onboard, has_gkey) = (d.has_onboard, d.has_gkey);
            let (mut profiles, mut gkeys) = (None, None);
            if let Ok(o) = d.ensure_open() {
                if has_onboard {
                    profiles = onboard_dev::info(o).ok().map(|i| i.profile_count);
                }
                if has_gkey {
                    gkeys = o.ch.call(o.devidx, GKEY, 0, &[]).ok().map(|r| r[0]);
                }
            }
            d.onboard_profiles = profiles;
            d.gkey_count = gkeys;
        }
        // Repair a crash: keys still diverted from a previous run are handed back now; apply()
        // diverts them again if the active profile needs them.
        for d in devs.iter_mut().filter(|d| !d.protected && d.has_gkey) {
            let unit = d.unit();
            if self.diverted.contains(&unit) {
                if let Ok(o) = d.ensure_open() {
                    if o.ch.write_call(o.devidx, GKEY, 2, &[0]).is_ok() {
                        self.diverted.remove(&unit);
                    }
                }
            }
        }
        let _ = save_diverted(&self.diverted);
        self.devs = devs;
        let names: Vec<String> = self.devs.iter().map(|d| d.name()).collect();
        self.log(format!("機器：{}", names.join("、")));
    }

    /// Hand diverted G keys back and close every handle. Errs if a hand-back failed.
    fn release_all(&mut self, why: &str) -> Result<(), String> {
        // A macro still playing would keep typing (or keep a key down) after we let go.
        super::macros::stop_and_wait();
        if let Ok(true) = super::remap::set(&[], &[]) {
            self.log(format!("キーの入れ替えを解除しました。理由：{}", why));
        }
        self.release(why, true)
    }

    /// With `pending`, units recorded as diverted (an earlier hand-back failed) are retried too;
    /// while merely suspended this is skipped, so no HID++ traffic is generated then.
    fn release(&mut self, why: &str, pending: bool) -> Result<(), String> {
        // Handles are closed: releases can no longer be seen, so no press may complete later.
        self.guards.clear();
        let mut failures = vec![];
        let mut lines = vec![];
        for d in self.devs.iter_mut() {
            // Diverted now, or a hand-back that failed earlier (recorded in `diverted`).
            if d.gkey_enabled || (pending && !d.protected && d.has_gkey && self.diverted.contains(&d.unit())) {
                let unit = d.unit();
                let mut ok = d.opened.as_ref().is_some_and(|o| o.ch.write_call(o.devidx, GKEY, 2, &[0]).is_ok());
                if !ok {
                    // Retry once on a fresh channel.
                    d.opened = None;
                    ok = d.ensure_open().ok().is_some_and(|o| o.ch.write_call(o.devidx, GKEY, 2, &[0]).is_ok());
                }
                if ok {
                    self.diverted.remove(&unit);
                    lines.push(format!("{}：G キーを本体に戻しました。理由：{}", d.name(), why));
                } else {
                    failures.push(d.name());
                    lines.push(format!("{}：G キーを本体に戻せませんでした。USB を挿し直すと戻ります。理由：{}", d.name(), why));
                }
            }
            // Lighting taken over by the PC goes back to the keyboard's own effect.
            if d.light_shown.is_some() {
                let api = d.light_api;
                let saved = d.led_saved.clone().unwrap_or_default();
                let mut ok = d.opened.as_ref().is_some_and(|o| super::lighting::release(o, api, &saved).is_ok());
                if !ok {
                    d.opened = None;
                    ok = d.ensure_open().ok().is_some_and(|o| super::lighting::release(o, api, &saved).is_ok());
                }
                if ok {
                    d.light_shown = None;
                    d.light_unsure = false;
                    lines.push(format!("{}：ライトを本体の光り方に戻しました。理由：{}", d.name(), why));
                } else {
                    // Kept as shown: the next release or apply tries again.
                    failures.push(d.name());
                    lines.push(format!("{}：ライトを本体の光り方に戻せませんでした。USB を挿し直すと戻ります。理由：{}", d.name(), why));
                }
            }
            // A brightness the PC changed goes back to what the keyboard had.
            if d.bright_orig.is_some() {
                let mut r = set_bright(d, None);
                if r.is_err() {
                    d.opened = None;
                    r = set_bright(d, None);
                }
                match r {
                    Ok(()) => {
                        d.bright_shown = None;
                        lines.push(format!("{}：明るさを元に戻しました。理由：{}", d.name(), why));
                    }
                    Err(_) => {
                        failures.push(d.name());
                        lines.push(format!("{}：明るさを元に戻せませんでした。理由：{}", d.name(), why));
                    }
                }
            }
            // Live actuation and Rapid Trigger go back to the keyboard's stored values.
            if d.analog_shown != AnalogWant::default() || d.analog_unsure {
                let mut r = set_analog(d, &AnalogWant::default());
                if r.is_err() {
                    d.opened = None; // once more on a fresh channel
                    r = set_analog(d, &AnalogWant::default());
                }
                match r {
                    Ok(()) => lines.push(format!("{}：作動点とラピッドトリガーを本体の設定に戻しました。理由：{}", d.name(), why)),
                    Err(_) => {
                        failures.push(d.name());
                        lines.push(format!("{}：作動点とラピッドトリガーを戻せませんでした。USB を挿し直すと戻ります。理由：{}", d.name(), why));
                    }
                }
            }
            // Keys the keyboard turned off at our request work again.
            if !d.disable_shown.is_empty() || d.disable_unsure {
                let mut r = set_disabled(d, &[]);
                if r.is_err() {
                    d.opened = None;
                    r = set_disabled(d, &[]);
                }
                match r {
                    Ok(()) => lines.push(format!("{}：無効にしたキーを戻しました。理由：{}", d.name(), why)),
                    Err(_) => {
                        failures.push(d.name());
                        lines.push(format!("{}：無効にしたキーを戻せませんでした。USB を挿し直すと戻ります。理由：{}", d.name(), why));
                    }
                }
            }
            // Assignments sent live go back to the keyboard's own.
            if d.keymap_shown.is_some() || d.keymap_unsure {
                let mut r = set_keymap(d, None);
                if r.is_err() {
                    d.opened = None;
                    r = set_keymap(d, None);
                }
                match r {
                    Ok(()) => lines.push(format!("{}：キーの割り当てを本体の設定に戻しました。理由：{}", d.name(), why)),
                    Err(_) => {
                        failures.push(d.name());
                        lines.push(format!("{}：キーの割り当てを戻せませんでした。USB を挿し直すと戻ります。理由：{}", d.name(), why));
                    }
                }
            }
            d.reset();
        }
        let _ = save_diverted(&self.diverted);
        if let Ok(mut s) = self.shared.lock() {
            s.log.extend(lines);
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(format!("{} の G キーかライトを本体に戻せませんでした", failures.join("、")))
        }
    }

    fn apply(&mut self) {
        let Some(desired) = self.desired.clone() else { return };
        let t0 = Instant::now();
        // A half-finished long or double press must not carry over into another profile (but a
        // retry of the same profile keeps it).
        // ...nor into edited settings for the same profile.
        let rev = crate::config::revision(&desired.config);
        if self.guard_config_rev != rev {
            // The settings window may have sent the keyboard a check (確かめる) meanwhile:
            // send the assignments again.
            for d in self.devs.iter_mut().filter(|d| d.keymap_shown.is_some()) {
                d.keymap_unsure = true;
            }
        }
        if self.guard_generation != Some(desired.generation) || self.guard_config_rev != rev {
            self.guards.clear();
            self.guard_generation = Some(desired.generation);
            self.guard_config_rev = rev;
        }
        // A macro belongs to its profile: the rest of it must not go to another app.
        let profile_now = Some(desired.profile_id.clone()).filter(|_| desired.suspended.is_none());
        if self.macro_profile != profile_now {
            super::macros::stop_and_wait();
            self.macro_profile = profile_now;
        }
        if self.profile_since.as_ref().map(|p| &p.0) != Some(&desired.profile_id) {
            self.profile_since = Some((desired.profile_id.clone(), Instant::now()));
        }
        let settle_at = self.profile_since.as_ref().map(|p| p.1 + SHARED_SLOT_SETTLE).unwrap_or_else(Instant::now);
        let mut deferred = false;
        if desired.suspended.is_some() {
            let _ = self.release("書込み停止", false);
        }
        let mut statuses = vec![];
        let mut logs = vec![];
        let mut any_failed = false;
        // Key swaps follow the profile on every keyboard; none while writes are suspended
        // (G HUB would swap them a second time).
        let profile = desired.config.profile(&desired.profile_id).filter(|_| desired.suspended.is_none());
        // Swaps a keyboard can make itself also go to it (so they beat what G HUB stored in it);
        // the hook keeps every swap, for the other keyboards (see remap::keyboard_side).
        // While the settings window checks a keyboard: no swaps (see Cmd::KeyCheck).
        let checking = self.key_check.is_some();
        let profile = profile.filter(|_| !checking);
        let swaps = profile.map(|p| p.remap_vks()).unwrap_or_default();
        let actions = profile.map(|p| p.key_action_vks()).unwrap_or_default();
        // Keyboards that take swaps: checked models (or checked here), not refusing.
        let mut jis = None;
        let mut known: Option<std::collections::BTreeSet<String>> = None;
        if profile.is_some() && !swaps.is_empty() {
            let checked = &desired.config.verified_keyboards;
            for d in self.devs.iter_mut() {
                d.kb_index.clear();
                let ok = d.has_keymap && !d.protected && !d.keymap_refused && d.probe.as_ref().is_some_and(|p| crate::keymap::verified(&p.model_ids, checked));
                if !ok {
                    continue;
                }
                if d.kb_jis.is_none() {
                    if let Ok(o) = d.ensure_open() {
                        // Kept only when both were read (a failed read is tried again next time).
                        if let (Ok(list), Ok(j)) = (super::keymap::control_list(o), super::keymap::is_jis(o)) {
                            d.kb_list = list;
                            d.kb_jis = Some(j);
                        }
                    }
                }
                let Some(j) = d.kb_jis else { continue };
                let models = d.probe.as_ref().map(|p| p.model_ids.clone()).unwrap_or_default();
                d.kb_index = super::keymap::index_of(&d.kb_list, j, &models, &desired.config.keyboard_keys);
                jis = Some(jis.unwrap_or(false) || j);
                // A swap goes to the keyboards only when every one of them has the key.
                let codes: std::collections::BTreeSet<String> = d.kb_index.keys().cloned().collect();
                known = Some(match known.take() {
                    Some(k) => k.intersection(&codes).cloned().collect(),
                    None => codes,
                });
            }
        }
        let hkl = super::remap::front_layout();
        let (hook_swaps, kb_swaps) = match (jis, known) {
            (Some(jis), Some(known)) => super::remap::keyboard_side(&swaps, &actions.iter().map(|a| a.0).collect::<Vec<_>>(), hkl, jis, &|c: &str| known.contains(c)),
            _ => (swaps.clone(), BTreeMap::new()),
        };
        // Keys the profile turns off, by USB usage: keyboards that can turn keys off themselves
        // do it too (then it also holds in apps run as administrator).
        // Number-pad digits follow Num Lock (Num1 or End): those stay with the hook alone.
        let mut off_codes: Vec<String> = swaps
            .iter()
            // (and CapsLock, which on a Japanese layout is Shift+英数, not a key of its own)
            .filter(|s| s.1.is_empty() && !matches!(s.0, 0x60..=0x69 | 0x6E | 0x14))
            .filter_map(|s| super::remap::code_of_vk(s.0, hkl))
            .collect();
        off_codes.sort();
        off_codes.dedup();
        self.kb_layout = if kb_swaps.is_empty() && off_codes.is_empty() { None } else { Some(hkl.0 as isize) };
        match super::remap::set(&hook_swaps, &actions) {
            Ok(false) => {}
            Ok(true) => logs.push(match profile.filter(|p| p.has_key_changes()) {
                Some(p) => format!(
                    "キーの割り当て：{}",
                    p.remap
                        .iter()
                        .map(|(a, b)| format!("{}→{}", a, b))
                        .chain(p.key_actions.iter().map(|(k, a)| format!("{}→{}", k, a.describe())))
                        .collect::<Vec<_>>()
                        .join("、")
                ),
                None => "キーの割り当てを解除しました".into(),
            }),
            Err(e) => {
                // Retried with the devices' failures.
                any_failed = true;
                logs.push(e)
            }
        }
        let mut diverted = self.diverted.clone();
        for d in self.devs.iter_mut() {
            let mut st = DeviceStatus {
                key: d.usb.key.clone(),
                name: d.name(),
                connection: if d.usb.is_receiver { "レシーバー".into() } else { "USB".into() },
                apply: ApplyState::NotConfigured,
                detail: None,
                protected: d.protected,
                unit_id: if d.protected { None } else { d.probe.as_ref().and_then(|p| p.unit_id.clone()) },
                capabilities: if d.protected {
                    vec![]
                } else {
                    [(d.has_onboard, "onboard"), (d.has_gkey, "gkey"), (d.has_rgb, "lighting"), (d.has_perkey, "perkey"), (d.has_brightness, "brightness"), (has_feature(&d.probe, super::hidpp::ANALOG_KEYS), "analog"), (d.has_analog, "analog_set"), (d.has_keymap, "keymap"), (d.has_disable, "disable_keys"), (is_keyboard(&d.probe) && has_feature(&d.probe, super::hidpp::NEW_FN_INVERSION), "fn_keys"), (d.has_keymap && d.probe.as_ref().is_some_and(|p| crate::keymap::verified(&p.model_ids, &desired.config.verified_keyboards)), "keymap_ok")].iter().filter(|c| c.0).map(|c| c.1.to_string())
                        // "fx:<kind>" for each kind of lighting it can show (all when unknown).
                        .chain(d.light_clusters.as_ref().map(|c| super::lighting::kinds(c, d.has_perkey)).unwrap_or_default().into_iter().map(|k| format!("fx:{}", k)))
                        .collect()
                },
                onboard_profiles: d.onboard_profiles,
                gkey_count: d.gkey_count,
            };
            if d.protected {
                st.apply = ApplyState::Protected;
                statuses.push(st);
                continue;
            }
            if let Some(s) = &desired.suspended {
                st.apply = s.clone();
                statuses.push(st);
                continue;
            }
            let unit = d.unit();
            let mut settings = settings_for(&desired.config, &desired.profile_id, &unit);
            if !d.kb_index.is_empty() {
                // The profile's swaps (what the settings window shows), by this keyboard's key
                // numbers, win over assignments written for the device in the settings file.
                for (code, t) in &kb_swaps {
                    if let Some(n) = d.kb_index.get(code) {
                        settings.keymap.insert(format!("{:02x}", n), t.clone());
                    }
                }
            }
            let mut parts: Vec<String> = vec![];
            let mut failed: Option<String> = None;

            if d.has_onboard {
                if let Some(slot) = settings.onboard_slot {
                    let limit = d.onboard_profiles.unwrap_or(16) as u16;
                    if slot > limit {
                        // A settings problem, not a device problem: keep the handle, no retry.
                        failed = Some(format!("この機器の本体プロファイルは {} 個までです。設定は {} です", limit, slot));
                    } else {
                    let stored = settings.stored.as_deref().map(|h| onboard::from_hex(h)).transpose();
                    let kept = kept_sectors(&desired.config, &unit);
                    let put = match stored {
                        // Three failed writes of the same copy: stop writing flash until it changes.
                        Ok(Some(data)) if self.stored_failures.get(&(unit.clone(), data.clone())).is_some_and(|n| *n >= 3) => {
                            Err(onboard_dev::Settled("PC に保存した中身の書き込みに 3 回失敗したため止めています。中身を保存し直すか、Alt Hub を終了して起動し直してください".into()).into())
                        }
                        Ok(Some(data)) if Instant::now() < settle_at && slot_shared(&desired.config, &unit, slot, &data) && !slot_holds(d, slot, &data) => {
                            deferred = true;
                            Err(Deferred.into())
                        }
                        Ok(Some(data)) => {
                            let r = put_stored(d, slot, &data, &kept);
                            match &r {
                                Err(e) if e.downcast_ref::<onboard_dev::WriteFailed>().is_some() => *self.stored_failures.entry((unit.clone(), data)).or_default() += 1,
                                Ok(_) => {
                                    self.stored_failures.remove(&(unit.clone(), data.clone()));
                                    d.slot_known.insert(slot, data);
                                }
                                Err(_) => {}
                            }
                            r
                        }
                        Ok(None) => Ok(false),
                        Err(m) => Err(onboard_dev::Settled(m).into()),
                    };
                    match put.and_then(|wrote| apply_slot(d, slot).map(|c| (wrote, c))) {
                        Ok((wrote, changed)) if wrote => {
                            if changed && d.has_keymap {
                                // The keyboard reloaded its own assignments.
                                d.keymap_unsure = true;
                            }
                            if d.gkey_enabled {
                                // The slot's contents changed: its G keys stand in from now on.
                                refresh_fallback(d, Some(slot));
                            }
                            logs.push(format!("{}：PC に保存した本体プロファイルを {} に書き込んで切り替え、読み戻して確かめました", d.name(), slot));
                            parts.push(format!("本体プロファイル {}・PC の保存分", slot));
                        }
                        Ok((_, changed)) => {
                            if changed && d.gkey_enabled {
                                // Another onboard profile: its G keys stand in from now on.
                                refresh_fallback(d, Some(slot));
                            }
                            if changed && d.has_keymap {
                                // The keyboard reloaded its own assignments.
                                d.keymap_unsure = true;
                            }
                            if changed {
                                logs.push(format!("{}：本体プロファイル {} に切り替え、読み戻して確かめました", d.name(), slot));
                            }
                            parts.push(format!("本体プロファイル {}", slot));
                        }
                        Err(e) if e.downcast_ref::<Deferred>().is_some() => {
                            parts.push(format!("本体プロファイル {}：{}", slot, e));
                        }
                        Err(e) if e.downcast_ref::<onboard_dev::Settled>().is_some() => {
                            // A settings problem: shown, not retried.
                            failed = Some(format!("本体プロファイル {}：{:#}", slot, e));
                        }
                        Err(e) => {
                            // Hand diverted keys back before dropping the handle.
                            if d.gkey_enabled {
                                let _ = d.opened.as_ref().map(|o| o.ch.write_call(o.devidx, GKEY, 2, &[0]));
                            }
                            d.reset();
                            any_failed = true; // a device problem: retry
                            failed = Some(format!("本体プロファイル {}：{:#}", slot, e));
                        }
                    }
                    }
                }
            }
            // G keys are handled even when the slot failed, so they are never left diverted
            // without a listener.
            if d.has_gkey && !checking {
                // Only actions that can actually run justify taking the G keys away from the
                // keyboard's own assignments (imported launches stay disabled until confirmed).
                let pc_actions = settings.gkeys.values().any(|a| match a {
                    Action::Keys { .. } => true,
                    Action::Run { enabled, .. } | Action::Macro { enabled, .. } => *enabled,
                });
                let pending_handback = diverted.contains(&unit) && !d.gkey_enabled;
                // G-key problems are device problems: always retried, independent of the slot.
                let mut gkey_failed: Option<String> = None;
                if pc_actions && !d.gkey_enabled {
                    // Journal before the command, so a crash right after it is repaired on start.
                    let newly_added = diverted.insert(unit.clone());
                    match save_diverted(&diverted) {
                        Err(e) => {
                            // Only undo our own insertion; an earlier pending record must stay.
                            if newly_added {
                                diverted.remove(&unit);
                            }
                            gkey_failed = Some(format!("G キーの記録を保存できないため、PC には回しません：{}", e));
                        }
                        Ok(()) => match enable_gkeys(d, settings.onboard_slot) {
                            Ok(()) => {
                                // Fresh start for this keyboard: nothing pending from before.
                                self.guards.clear_prefix(&format!("{}:", unit));
                                logs.push(format!("{}：G キーを PC で受け取ります", d.name()))
                            }
                            Err(e) => {
                                d.reset();
                                gkey_failed = Some(format!("G キー：{:#}", e));
                            }
                        },
                    }
                } else if !pc_actions && (d.gkey_enabled || pending_handback) {
                    // Nothing to run on the PC here: let the keyboard's own G-key assignments work.
                    let ok = d.ensure_open().ok().is_some_and(|o| o.ch.write_call(o.devidx, GKEY, 2, &[0]).is_ok());
                    if ok {
                        diverted.remove(&unit);
                        d.gkey_enabled = false;
                        d.drop_fallback();
                        logs.push(format!("{}：このプロファイルには PC の割り当てがないため、G キーを本体に戻しました", d.name()));
                    } else {
                        // Stays in `diverted`, so the next attempt retries the hand-back.
                        d.reset();
                        gkey_failed = Some("G キーを本体に戻せませんでした".into());
                    }
                }
                if let Some(g) = gkey_failed {
                    any_failed = true;
                    failed = Some(match failed.take() {
                        Some(f) => format!("{}・{}", f, g),
                        None => g,
                    });
                }
                if d.gkey_enabled {
                    let runnable = settings
                        .gkeys
                        .values()
                        .filter(|a| !matches!(a, Action::Run { enabled: false, .. } | Action::Macro { enabled: false, .. }))
                        .count();
                    parts.push(format!("G キー {} 個を PC で実行", runnable));
                }
            }
            if d.has_rgb {
                let want = settings.lighting.clone();
                if want != d.light_shown || d.light_unsure {
                    match set_light(d, want.as_ref()) {
                        Ok(()) => {
                            d.light_shown = want;
                            d.light_unsure = false;
                            logs.push(format!("{}：{}", d.name(), light_text(d.light_shown.as_ref())));
                        }
                        Err(e) => {
                            // A device problem is retried on a fresh handle; "not supported" is not.
                            if e.downcast_ref::<onboard_dev::Settled>().is_none() {
                                // Unknown who owns the lighting now: assume the PC, so it is
                                // handed back later, and send again on the next apply.
                                d.light_shown = d.light_shown.take().or(Some(crate::config::KeyLight::Off));
                                d.light_unsure = true;
                                any_failed = true;
                                if d.gkey_enabled {
                                    let _ = d.opened.as_ref().map(|o| o.ch.write_call(o.devidx, GKEY, 2, &[0]));
                                }
                                d.reset();
                            }
                            let m = format!("ライト：{:#}", e);
                            failed = Some(match failed.take() {
                                Some(f) => format!("{}・{}", f, m),
                                None => m,
                            });
                        }
                    }
                }
                if d.light_shown.is_some() {
                    parts.push(light_text(d.light_shown.as_ref()));
                }
            }
            if d.has_brightness && settings.brightness != d.bright_shown {
                match set_bright(d, settings.brightness) {
                    Ok(()) => {
                        d.bright_shown = settings.brightness;
                        logs.push(format!("{}：{}", d.name(), bright_text(d.bright_shown)));
                    }
                    Err(e) => {
                        any_failed = true;
                        // A timeout leaves the channel unusable: retry on a fresh one.
                        drop_handle(d);
                        let m = format!("明るさ：{:#}", e);
                        failed = Some(match failed.take() {
                            Some(f) => format!("{}・{}", f, m),
                            None => m,
                        });
                    }
                }
            }
            if let Some(b) = d.bright_shown {
                parts.push(format!("明るさ {} %", b));
            }
            let want = AnalogWant::of(&settings);
            if d.has_analog && (want != d.analog_shown || d.analog_unsure) {
                match set_analog(d, &want) {
                    Ok(()) => logs.push(format!("{}：{}", d.name(), analog_text(&want))),
                    Err(e) => {
                        any_failed = true;
                        drop_handle(d);
                        let m = format!("作動点：{:#}", e);
                        failed = Some(match failed.take() {
                            Some(f) => format!("{}・{}", f, m),
                            None => m,
                        });
                    }
                }
            }
            if d.analog_shown != AnalogWant::default() {
                parts.push(analog_text(&d.analog_shown));
            }
            // By this keyboard's own layout: on a Japanese one, the key next to Enter is 0x32.
            if d.has_disable && d.kb_jis.is_none() && !off_codes.is_empty() {
                if let Ok(o) = d.ensure_open() {
                    d.kb_jis = super::keymap::is_jis(o).ok();
                }
            }
            let jis = d.kb_jis.unwrap_or(false);
            let mut off_usages: Vec<u8> = off_codes
                .iter()
                .filter_map(|c| if c == "Backslash" && jis { Some(0x32) } else { crate::keymap::usage_of_code(c) })
                .collect();
            off_usages.sort();
            off_usages.dedup();
            if d.has_disable && !checking && (off_usages != d.disable_shown || d.disable_unsure) {
                match set_disabled(d, &off_usages) {
                    Ok(()) => logs.push(format!("{}：キーボードで無効にしたキー {} 個", d.name(), off_usages.len())),
                    Err(e) => {
                        // A settings problem (too many keys) is shown, not retried.
                        if e.downcast_ref::<onboard_dev::Settled>().is_none() {
                            any_failed = true;
                            drop_handle(d);
                        }
                        let m = format!("キーの無効化：{:#}", e);
                        failed = Some(match failed.take() {
                            Some(f) => format!("{}・{}", f, m),
                            None => m,
                        });
                    }
                }
            }
            if !d.disable_shown.is_empty() {
                parts.push(format!("無効にしたキー {} 個", d.disable_shown.len()));
            }
            if d.has_keymap && !checking {
                match crate::keymap::file_bytes(&settings.keymap) {
                    Ok(f) => {
                        let want = if settings.keymap.is_empty() { None } else { Some(f) };
                        if want != d.keymap_shown || d.keymap_unsure {
                            match set_keymap(d, want) {
                                Ok(()) => logs.push(format!("{}：キーボードの割り当て {}", d.name(), if settings.keymap.is_empty() { "本体の設定".to_string() } else { format!("{} キー", settings.keymap.len()) })),
                                Err(e) => {
                                    any_failed = true;
                                    if e.downcast_ref::<super::keymap::Refused>().is_some() {
                                        // For good: the next try leaves the swaps to the hook.
                                        d.keymap_refused = true;
                                    }
                                    drop_handle(d);
                                    let m = format!("キーの割り当て：{:#}", e);
                                    failed = Some(match failed.take() {
                                        Some(f) => format!("{}・{}", f, m),
                                        None => m,
                                    });
                                }
                            }
                        }
                    }
                    // A setting the check would have refused: nothing is sent.
                    Err(e) => {
                        let m = format!("キーの割り当て：{:#}", e);
                        failed = Some(match failed.take() {
                            Some(f) => format!("{}・{}", f, m),
                            None => m,
                        });
                    }
                }
                if d.keymap_shown.is_some() {
                    parts.push(format!("キーの割り当て {} キー", settings.keymap.len()));
                }
            }
            st.apply = match (&failed, parts.is_empty()) {
                (Some(_), _) => ApplyState::Failed,
                (None, true) => ApplyState::NotConfigured,
                (None, false) => ApplyState::Confirmed,
            };
            st.detail = failed.or(if parts.is_empty() { None } else { Some(parts.join("・")) });
            statuses.push(st);
        }
        self.diverted = diverted;
        let _ = save_diverted(&self.diverted);
        // A failure (device busy, unplugged mid-way) is retried shortly instead of waiting for
        // the next foreground change.
        self.retry_at = if any_failed {
            let at = Instant::now() + self.retry_delay;
            self.retry_delay = (self.retry_delay * 2).min(Duration::from_secs(120));
            Some(at)
        } else {
            self.retry_delay = Duration::from_secs(3);
            None
        };
        // A shared slot waits for the profile to settle, then this apply runs again.
        if deferred {
            self.retry_at = Some(self.retry_at.map_or(settle_at, |t| t.min(settle_at)));
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        if let Ok(mut s) = self.shared.lock() {
            s.statuses = statuses;
            s.applied_generation = desired.generation;
            s.apply_ms = Some(ms);
            s.log.extend(logs);
        }
        (self.notify)();
    }

    /// Take the battery and wake-up events of devices whose G keys are not being watched (those
    /// are taken in poll_gkeys). Only reports already arrived are read; nothing is sent.
    fn watch_battery_events(&mut self) {
        if self.suspended() {
            return;
        }
        let mut events = vec![];
        for d in self.devs.iter().filter(|d| !d.protected && !d.gkey_enabled && d.battery.is_some()) {
            let Some(o) = &d.opened else { continue };
            for _ in 0..16 {
                let Ok(Some(r)) = o.ch.next_notification(0) else { break };
                if let Some(ev) = battery_event(d.probe.as_ref(), d.battery, o.devidx, &r) {
                    events.push((d.unit(), d.name(), d.usb.is_receiver.then(|| d.usb.key.clone()), ev));
                }
            }
        }
        for (unit, name, via, ev) in events {
            self.on_battery_event(unit, name, via, ev);
        }
    }

    fn on_battery_event(&mut self, unit: String, name: String, via: Option<String>, ev: BatteryEvent) {
        match ev {
            // Give the device a moment after waking before asking.
            BatteryEvent::Woke => {
                self.log(format!("{}：起きたので電池を読みます", name));
                // An apply that failed while it slept is tried again now, not after the back-off.
                if self.retry_at.is_some() {
                    self.retry_at = Some(Instant::now() + Duration::from_millis(500));
                }
                self.battery_read_at = self.battery_read_at.min(Instant::now() + Duration::from_millis(500));
            }
            BatteryEvent::Level(percent, charging) => {
                let unit_name = name.clone();
                let b = crate::status::Battery { unit_id: unit.clone(), name, percent, charging, stale: false, via };
                let changed = match self.shared.lock() {
                    Ok(mut s) => match s.batteries.iter_mut().find(|x| x.unit_id == unit) {
                        Some(x) if *x == b => false,
                        Some(x) => {
                            *x = b;
                            true
                        }
                        None => {
                            s.batteries.push(b);
                            true
                        }
                    },
                    Err(_) => false,
                };
                if changed {
                    self.log(format!("{}：電池 {} %{}（機器からの知らせ）", unit_name, percent, if charging { "・充電中" } else { "" }));
                    (self.notify)();
                }
            }
        }
    }

    /// Read the battery of wireless devices (read-only; skipped for protected devices and
    /// while writes are suspended for G HUB). A failed read keeps the last value, marked stale.
    fn read_batteries(&mut self) {
        self.battery_read_at = Instant::now() + BATTERY_POLL;
        if self.suspended() {
            return;
        }
        let old = self.shared.lock().map(|s| s.batteries.clone()).unwrap_or_default();
        let mut out = vec![];
        for d in self.devs.iter_mut().filter(|d| !d.protected && d.battery.is_some()) {
            let unified = d.battery == Some(true);
            let unit = d.unit();
            let name = d.name();
            let read = match d.ensure_open() {
                // A time-out at the last reading (the device slept) is long over by now.
                Ok(o) => {
                    o.ch.resync(o.devidx);
                    o.ch.read_battery(o.devidx, unified).map_err(|e| e.to_string())
                }
                Err(e) => Err(e.to_string()),
            };
            match read {
                Ok((percent, charging)) => out.push(crate::status::Battery {
                    unit_id: unit,
                    name,
                    percent,
                    charging,
                    stale: false,
                    via: d.usb.is_receiver.then(|| d.usb.key.clone()),
                }),
                // Keep the handle: a sleeping mouse is not a broken device, and the handle is
                // where its wake-up event arrives.
                Err(_) => {
                    if let Some(prev) = old.iter().find(|b| b.unit_id == unit) {
                        out.push(crate::status::Battery { stale: true, ..prev.clone() });
                    }
                }
            }
        }
        // A rescan while the mouse sleeps finds only its receiver: keep the mouse's last value
        // (as asleep) for as long as that receiver is there without an answering device.
        let empty: Vec<&str> =
            self.devs.iter().filter(|d| d.usb.is_receiver && d.probe.is_none() && !d.protected).map(|d| d.usb.key.as_str()).collect();
        let gone: Vec<_> = old
            .iter()
            .filter(|b| b.via.as_deref().is_some_and(|v| empty.contains(&v)) && !out.iter().any(|x| x.unit_id == b.unit_id))
            .cloned()
            .collect();
        out.extend(gone.into_iter().map(|b| crate::status::Battery { stale: true, ..b }));
        let changed = match self.shared.lock() {
            Ok(mut s) if s.batteries != out => {
                s.batteries = out;
                true
            }
            _ => false,
        };
        if changed {
            (self.notify)();
        }
    }

    /// After the settings window's pause: G keys it may have taken (a pick) go back to the
    /// keyboard, and presses it saw meanwhile are dropped (they were not meant to run actions).
    /// The apply that follows takes the G keys again where the profile needs them.
    fn end_pause(&mut self) {
        for d in self.devs.iter_mut().filter(|d| d.has_gkey && !d.protected) {
            if let Some(o) = &d.opened {
                let _ = o.ch.write_call(o.devidx, GKEY, 2, &[0]);
                while let Ok(Some(_)) = o.ch.next_notification(0) {}
            }
            d.gkey_enabled = false;
            d.gkey_mask = 0;
            d.drop_fallback();
        }
    }

    fn poll_gkeys(&mut self) {
        let Some(desired) = self.desired.clone() else { return };
        let mut fire: Vec<(String, String, Action, String)> = vec![];
        let mut broken = vec![];
        let mut battery_events = vec![];
        for (i, d) in self.devs.iter_mut().enumerate().filter(|(_, d)| d.gkey_enabled) {
            let Some(o) = &d.opened else { continue };
            for _ in 0..8 {
                let r = match o.ch.next_notification(0) {
                    Ok(Some(r)) => r,
                    Ok(None) => break,
                    Err(_) => {
                        broken.push(i);
                        break;
                    }
                };
                // A device event: our device index, the GKEY feature, function 0 and software
                // ID 0. Replies to other software (non-zero software ID) are ignored.
                if r.len() < 8 || r[0] != 0x11 || r[1] != o.devidx || r[2] != d.gkey_index || r[3] != 0x00 {
                    if let Some(ev) = battery_event(d.probe.as_ref(), d.battery, o.devidx, &r) {
                        battery_events.push((d.unit(), d.name(), d.usb.is_receiver.then(|| d.usb.key.clone()), ev));
                    }
                    continue;
                }
                let mask = u32::from_le_bytes([r[4], r[5], r[6], r[7]]);
                let pressed = mask & !d.gkey_mask;
                let released = d.gkey_mask & !mask;
                d.gkey_mask = mask;
                let unit = d.unit();
                let settings = settings_for(&desired.config, &desired.profile_id, &unit);
                let now = self.clock.elapsed().as_millis() as u64;
                for bit in 0..32 {
                    let g = format!("G{}", bit + 1);
                    let key = format!("{}:{}", unit, g);
                    if released & (1 << bit) != 0 {
                        self.guards.release(&key);
                        // A macro that repeats while its G key is held stops when it is let go.
                        if let Some(Action::Macro { mode, .. }) = settings.gkeys.get(&g) {
                            super::macros::release(*mode, &format!("g:{}", key));
                            // Pressed and let go within this poll: the press queued below has
                            // not started yet, so a macro held only while the key is down must not.
                            if *mode == crate::config::MacroMode::WhileHeld {
                                fire.retain(|f| f.3 != key);
                            }
                        }
                    }
                    if released & (1 << bit) != 0 {
                        release_fallback(&mut d.fallback_held, bit);
                    }
                    if pressed & (1 << bit) != 0 {
                        if let Some(a) = settings.gkeys.get(&g) {
                            let guard = settings.guards.get(&g).cloned().unwrap_or_default();
                            if self.guards.press(&key, &guard, now) {
                                fire.push((d.name(), g.clone(), a.clone(), key.clone()));
                            }
                        } else {
                            // The keyboard's own profile may have been switched on the keyboard:
                            // follow the slot in use (when this profile does not set one).
                            if d.has_onboard && settings.onboard_slot.is_none() {
                                let cur = fallback_slot_of(o, None);
                                if d.fallback_slot != Some(cur) {
                                    let held: Vec<u32> = d.fallback_held.keys().copied().collect();
                                    for b in held {
                                        release_fallback(&mut d.fallback_held, b);
                                    }
                                    d.gkey_fallback = slot_gkeys(o, cur);
                                    d.fallback_slot = Some(cur);
                                }
                            }
                            // Not used by this profile: what the keyboard's own profile does,
                            // held for as long as the G key is.
                            let vks = d.gkey_fallback.get(bit as usize).map(fallback_vks).unwrap_or_default();
                            for vk in &vks {
                                super::remap::send(*vk, false);
                            }
                            if !vks.is_empty() {
                                d.fallback_held.insert(bit, vks);
                            }
                        }
                    }
                }
            }
        }
        // A keyboard that stopped answering is reset first, so none of its held keys can
        // complete below.
        for (unit, name, via, ev) in battery_events {
            self.on_battery_event(unit, name, via, ev);
        }
        broken.dedup();
        for i in broken {
            let name = self.devs[i].name();
            let unit = self.devs[i].unit();
            self.guards.clear_prefix(&format!("{}:", unit));
            // Its G keys cannot report a release any more: drop their queued presses and stop
            // a macro one of them started.
            fire.retain(|f| !f.3.starts_with(&format!("{}:", unit)));
            super::macros::stop_owned_by(&format!("g:{}:", unit));
            self.devs[i].reset();
            self.log(format!("{}：通信が切れました。もう一度適用します", name));
            self.retry_at = Some(Instant::now() + Duration::from_secs(1));
        }
        // Long presses complete while the key is still down, without a new report.
        let now = self.clock.elapsed().as_millis() as u64;
        for key in self.guards.held() {
            let Some((unit, g)) = key.split_once(':') else { continue };
            // Only keys of a keyboard we are still listening to can complete a press.
            if !self.devs.iter().any(|d| d.gkey_enabled && d.unit() == unit) {
                self.guards.release(&key);
                continue;
            }
            let settings = settings_for(&desired.config, &desired.profile_id, unit);
            let guard = settings.guards.get(g).cloned().unwrap_or_default();
            if self.guards.tick(&key, &guard, now) {
                if let (Some(a), Some(d)) = (settings.gkeys.get(g), self.devs.iter().find(|d| d.unit() == unit)) {
                    fire.push((d.name(), g.to_string(), a.clone(), key.clone()));
                }
            }
        }
        for (dev, g, a, key) in fire {
            // Spec: re-check the foreground right before running a PC-side action and drop
            // actions that belong to a profile that is no longer the right one.
            let now = super::foreground::current(self.own_pid);
            // The profile in use is the "previous" one: apps that never switch keep it.
            let prev = resolve::Decision { profile_id: desired.profile_id.clone(), reason: resolve::Reason::Unregistered };
            let d = resolve::resolve(&desired.config, &now, Some(&prev), desired.pinned.as_deref());
            let keep = now.kind != resolve::ForegroundKind::App || d.profile_id == desired.profile_id;
            if !keep {
                self.log(format!("{} {}：プロファイルの切り替え中のため破棄しました：{}", dev, g, a.describe()));
                continue;
            }
            match super::actions::execute(&a, &format!("g:{}", key)) {
                Ok(()) => self.log(format!("{} {} → {}", dev, g, a.describe())),
                Err(e) => self.log(format!("{} {} → {} 失敗：{:#}", dev, g, a.describe(), e)),
            }
        }
    }
}

fn light_text(w: Option<&crate::config::KeyLight>) -> String {
    match w {
        None => "ライトを本体の光り方に戻しました".into(),
        Some(crate::config::KeyLight::Off) => "ライト消灯".into(),
        Some(l) => format!("ライト {}", l.describe()),
    }
}

fn bright_text(b: Option<u8>) -> String {
    match b {
        None => "明るさを元に戻しました".into(),
        Some(b) => format!("明るさ {} %", b),
    }
}

fn set_light(d: &mut Dev, want: Option<&crate::config::KeyLight>) -> anyhow::Result<()> {
    let api = d.light_api;
    // What the keyboard shows by itself, before the PC first changes it (to put back).
    if api == super::lighting::Api::Led && want.is_some() && d.led_saved.is_none() {
        let clusters = d.light_clusters.clone();
        let o = d.ensure_open()?;
        let clusters = match clusters {
            Some(c) => c,
            None => super::lighting::led_zones(o)?,
        };
        d.led_saved = Some(super::lighting::led_saved(o, &clusters)?);
    }
    if d.light_clusters.is_none() && want.is_some() {
        let o = d.ensure_open()?;
        d.light_clusters = Some(match api {
            super::lighting::Api::Rgb => super::lighting::clusters(o)?,
            super::lighting::Api::Led => super::lighting::led_zones(o)?,
        });
    }
    if let (Some(crate::config::KeyLight::Keys { color, keys }), true, super::lighting::Api::Led) = (want, d.has_perkey, api) {
        // The older per-key lighting (G512): every key the settings name, by usage.
        let keys: Vec<(u8, [u8; 3])> = keys.iter().filter_map(|(k, c)| Some((k.parse::<u8>().ok()?, *c))).collect();
        let clusters = d.light_clusters.clone().unwrap_or_default();
        let o = d.ensure_open()?;
        return super::lighting::show_keys_v1(o, &clusters, *color, &keys);
    }
    if let (Some(crate::config::KeyLight::Keys { color, keys }), true) = (want, d.has_perkey) {
        if d.light_zones.is_none() {
            let o = d.ensure_open()?;
            d.light_zones = Some(super::lighting::key_zones(o)?);
        }
        let zones = d.light_zones.clone().unwrap_or_default();
        // Keys this keyboard does not have (another layout's) are left out.
        let keys: Vec<(u8, [u8; 3])> =
            keys.iter().filter_map(|(k, c)| Some((k.parse::<u8>().ok().filter(|z| zones.contains(z))?, *c))).collect();
        let o = d.ensure_open()?;
        return super::lighting::show_keys(o, &zones, *color, &keys);
    }
    let clusters = d.light_clusters.clone().unwrap_or_default();
    let saved = d.led_saved.clone().unwrap_or_default();
    let o = d.ensure_open()?;
    match want {
        Some(light) => super::lighting::show(o, &clusters, light),
        None => super::lighting::release(o, api, &saved),
    }
}

/// Actuation and Rapid Trigger as the settings ask for them (key numbers parsed).
#[derive(Clone, Debug, Default, PartialEq)]
struct AnalogWant {
    actuation: Option<u8>,
    rapid_trigger: Option<u8>,
    actuation_keys: BTreeMap<u8, u8>,
    rt_keys: BTreeMap<u8, u8>,
}

impl AnalogWant {
    fn of(s: &DeviceSettings) -> Self {
        let parse = |m: &BTreeMap<String, u8>| m.iter().filter_map(|(k, v)| Some((crate::config::analog_key(k)?, *v))).collect();
        AnalogWant {
            actuation: s.actuation,
            rapid_trigger: s.rapid_trigger,
            actuation_keys: parse(&s.actuation_keys),
            rt_keys: parse(&s.rapid_trigger_keys),
        }
    }
}

fn analog_text(w: &AnalogWant) -> String {
    let mut p = vec![];
    if let Some(a) = w.actuation {
        p.push(format!("作動点 {}", crate::config::depth_text(Some(a))));
    }
    if !w.actuation_keys.is_empty() {
        p.push(format!("作動点をキーごとに {} 個", w.actuation_keys.len()));
    }
    if let Some(r) = w.rapid_trigger {
        p.push(format!("ラピッドトリガー {}", crate::config::rapid_trigger_text(Some(r))));
    }
    if !w.rt_keys.is_empty() {
        p.push(format!("ラピッドトリガーをキーごとに {} 個", w.rt_keys.len()));
    }
    if p.is_empty() {
        "作動点とラピッドトリガーを本体の設定に戻しました".into()
    } else {
        p.join("・")
    }
}

/// Send actuation and Rapid Trigger live; parts not asked for go back to the keyboard's
/// stored files. A failure part-way marks the state unsure, so the next try sends everything.
fn set_analog(d: &mut Dev, want: &AnalogWant) -> anyhow::Result<()> {
    if d.analog_stored.is_none() {
        let o = d.ensure_open()?;
        d.analog_stored = Some(super::analog::stored(o)?);
    }
    let st = d.analog_stored.clone().unwrap();
    let t = |w: &AnalogWant| super::analog::targets(&st, w.actuation, &w.actuation_keys, w.rapid_trigger, &w.rt_keys);
    let to = t(want);
    // Unsure: anything may be set live, so go back to the stored files and send everything again.
    let force = d.analog_unsure;
    let from = t(&d.analog_shown);
    let r = (|| -> anyhow::Result<()> {
        let o = d.ensure_open()?;
        let mut now = from;
        if force || (now.0.is_some() && to.0.is_none()) || (now.1.is_some() && to.1.is_none()) {
            super::analog::restore(o, &st)?;
            now = (None, None);
        }
        if let Some(a) = &to.0 {
            if now.0.as_ref() != Some(a) {
                super::analog::send_actuation(o, &st, a)?;
            }
        }
        if let Some(r) = &to.1 {
            if now.1.as_ref() != Some(r) {
                super::analog::send_rapid_trigger(o, &st, r)?;
            }
        }
        Ok(())
    })();
    match &r {
        Ok(()) => {
            d.analog_shown = want.clone();
            d.analog_unsure = false;
        }
        Err(_) => d.analog_unsure = true,
    }
    r
}

/// Have the keyboard turn off exactly `usages` (DisableKeysByUsage 0x4522: enable all, then
/// disable up to 15 per request, the list ended by 0). Recorded on disk first, so a crash is
/// undone on the next start.
fn set_disabled(d: &mut Dev, usages: &[u8]) -> anyhow::Result<()> {
    use super::hidpp::DISABLE_KEYS_BY_USAGE;
    let unit = format!("{}:off", d.unit());
    let e = |e: super::hidpp::CallError| anyhow::anyhow!("{:?}", e);
    // How many keys it can hold: checked before anything is changed.
    if !usages.is_empty() {
        let o = d.ensure_open()?;
        let max = o.ch.call(o.devidx, DISABLE_KEYS_BY_USAGE, 0, &[]).map_err(e)?.first().copied().unwrap_or(0);
        if usages.len() > max as usize {
            // The previous profile's keys must not stay off: none in the keyboard, the hook
            // keeps them all.
            if !d.disable_shown.is_empty() || d.disable_unsure {
                set_disabled(d, &[])?;
            }
            return Err(onboard_dev::Settled(format!("このキーボードが止められるのは {} 個までです。いまは {} 個あります", max, usages.len())).into());
        }
        mark_keymap_live(&unit, true)?;
    }
    let r = (|| -> anyhow::Result<()> {
        let o = d.ensure_open()?;
        o.ch.write_call(o.devidx, DISABLE_KEYS_BY_USAGE, 3, &[]).map_err(e)?;
        for chunk in usages.chunks(15) {
            let mut p = chunk.to_vec();
            p.push(0);
            o.ch.write_call(o.devidx, DISABLE_KEYS_BY_USAGE, 1, &p).map_err(e)?;
        }
        Ok(())
    })();
    match &r {
        Ok(()) => {
            d.disable_shown = usages.to_vec();
            d.disable_unsure = false;
            if usages.is_empty() {
                let _ = mark_keymap_live(&unit, false);
            }
        }
        Err(_) => d.disable_unsure = true,
    }
    r
}

/// Send the keyboard's key assignments live, or (None) put its own back.
fn set_keymap(d: &mut Dev, want: Option<Vec<u8>>) -> anyhow::Result<()> {
    let unit = d.unit();
    let was_recorded = keymap_live_units().contains(&unit);
    if want.is_some() {
        mark_keymap_live(&unit, true)?;
    }
    let o = d.ensure_open()?;
    let r = match &want {
        Some(f) => super::keymap::send(o, f),
        None => super::keymap::restore(o),
    };
    match &r {
        Ok(()) => {
            if want.is_none() {
                let _ = mark_keymap_live(&unit, false);
            }
            // Whatever a settings-window check left is replaced now.
            let _ = mark_keymap_live(&format!("{}:check", unit), false);
            d.keymap_shown = want;
            d.keymap_unsure = false;
        }
        // Refused before anything was written: nothing changed on the keyboard.
        Err(e) if e.downcast_ref::<super::keymap::Refused>().is_some() => {
            if want.is_some() && !was_recorded && d.keymap_shown.is_none() {
                let _ = mark_keymap_live(&unit, false);
            }
            if d.keymap_shown.is_none() {
                d.keymap_unsure = false;
            }
        }
        Err(_) => d.keymap_unsure = d.keymap_shown.is_some() || d.keymap_unsure || want.is_some(),
    }
    r
}

/// Set the brightness in percent, remembering the keyboard's own value the first time;
/// None puts that value back.
fn set_bright(d: &mut Dev, want: Option<u8>) -> anyhow::Result<()> {
    let orig = d.bright_orig;
    let o = d.ensure_open()?;
    match want {
        Some(pct) => {
            let range = super::lighting::brightness_range(o)?;
            let before = match orig {
                Some(v) => v,
                None => super::lighting::brightness(o)?,
            };
            // Kept before the write: an unanswered write may still have changed it.
            d.bright_orig = Some(before);
            let o = d.ensure_open()?;
            super::lighting::set_brightness(o, super::lighting::percent_of(range, pct))?;
        }
        None => {
            if let Some(v) = orig {
                super::lighting::set_brightness(o, v)?;
            }
            d.bright_orig = None;
        }
    }
    Ok(())
}

/// Every onboard profile some profile keeps on the PC for this device.
fn kept_sectors(cfg: &Config, unit: &str) -> Vec<Vec<u8>> {
    cfg.profiles.iter().filter_map(|p| p.devices.get(unit)?.stored.as_deref()).filter_map(|h| onboard::from_hex(h).ok()).collect()
}

/// Whether `slot` already holds `data`: only asked when this resident last saw it there (the
/// settings window may have changed it since, so the device is read to be sure).
fn slot_holds(d: &mut Dev, slot: u16, data: &[u8]) -> bool {
    if d.slot_known.get(&slot).map(Vec::as_slice) != Some(data) {
        return false;
    }
    let same = d.ensure_open().ok().and_then(|o| onboard_dev::slot_contents(o, slot).ok()).is_some_and(|c| c == data);
    if !same {
        d.slot_known.remove(&slot);
    }
    same
}

fn put_stored(d: &mut Dev, slot: u16, data: &[u8], kept: &[Vec<u8>]) -> anyhow::Result<bool> {
    let o = d.ensure_open()?;
    onboard_dev::put_stored_profile(o, slot, data, |cur| kept.iter().any(|k| k == cur))
}

/// Select `slot` in onboard mode. Reads the device every time, so a slot changed with the
/// device's own button is corrected. Returns whether anything was changed.
fn apply_slot(d: &mut Dev, slot: u16) -> anyhow::Result<bool> {
    if let Some(n) = d.onboard_profiles {
        if slot > n as u16 {
            anyhow::bail!("この機器の本体プロファイルは {} 個までです", n);
        }
    }
    let o = d.ensure_open()?;
    let mut changed = false;
    if onboard_dev::mode(o)? != 1 {
        onboard_dev::set_mode(o, 1)?;
        changed = true;
    }
    if onboard_dev::current_profile(o)? != slot {
        onboard_dev::set_current_profile(o, slot)?;
        changed = true;
    }
    Ok(changed)
}

/// The onboard slot whose G keys stand in: the one this profile selects, else the one in use,
/// else the first.
fn fallback_slot_of(o: &Opened, slot: Option<u16>) -> u16 {
    slot.or_else(|| onboard_dev::current_profile(o).ok().filter(|n| (1..=16).contains(n))).unwrap_or(1)
}

/// What the G keys do in onboard slot `slot`. Empty when it cannot be read (then they do
/// nothing, as before).
fn slot_gkeys(o: &Opened, slot: u16) -> Vec<onboard::Binding> {
    onboard_dev::read_slot(o, slot).ok().and_then(|data| onboard::Profile::parse(&data).ok()).map(|p| p.buttons).unwrap_or_default()
}

/// Read the stand-ins again (another slot, or its contents rewritten): keys held for the old
/// ones are let go first.
fn refresh_fallback(d: &mut Dev, slot: Option<u16>) {
    d.drop_fallback();
    if !d.has_onboard {
        d.gkey_fallback = vec![];
        return;
    }
    let Ok(o) = d.ensure_open() else { return };
    let s = fallback_slot_of(o, slot);
    d.gkey_fallback = slot_gkeys(o, s);
    d.fallback_slot = Some(s);
}

/// Let go of the keys G index `bit` holds, except those another G key still holds.
fn release_fallback(held: &mut BTreeMap<u32, Vec<u16>>, bit: u32) {
    if let Some(vks) = held.remove(&bit) {
        for vk in vks.iter().rev() {
            if !held.values().any(|v| v.contains(vk)) {
                super::remap::send(*vk, true);
            }
        }
    }
}

/// The keys an onboard binding presses on the PC (held while its G key is): a key with its
/// modifiers, or a media key. Others (mouse buttons, onboard macros, special functions) none.
fn fallback_vks(b: &onboard::Binding) -> Vec<u16> {
    match b {
        onboard::Binding::Key { modifiers, key } => {
            // Each modifier bit by side (left Ctrl, Shift, Alt, Win, then the right ones).
            const SIDED: [u16; 8] = [0xA2, 0xA0, 0xA4, 0x5B, 0xA3, 0xA1, 0xA5, 0x5C];
            let mut v: Vec<u16> = (0..8).filter(|i| modifiers & (1 << i) != 0).map(|i| SIDED[i]).collect();
            if *key != 0 {
                // A key we cannot send: nothing at all (not its modifiers alone).
                let Some(vk) = crate::keys::vk_of(*key) else { return vec![] };
                v.push(vk);
            }
            v
        }
        onboard::Binding::Consumer { usage } => match usage {
            0xE9 => vec![0xAF],
            0xEA => vec![0xAE],
            0xE2 => vec![0xAD],
            0xCD => vec![0xB3],
            0xB5 => vec![0xB0],
            0xB6 => vec![0xB1],
            0xB7 => vec![0xB2],
            _ => vec![],
        },
        _ => vec![],
    }
}

fn enable_gkeys(d: &mut Dev, slot: Option<u16>) -> anyhow::Result<()> {
    refresh_fallback(d, slot);
    let o = d.ensure_open()?;
    let ix = o.ch.feature_index(o.devidx, GKEY).map_err(|e| anyhow::anyhow!("{}", e))?;
    o.ch.write_call(o.devidx, GKEY, 2, &[1]).map_err(|e| anyhow::anyhow!("{}", e))?;
    d.gkey_index = ix;
    d.gkey_enabled = true;
    d.gkey_mask = 0;
    Ok(())
}

#[cfg(test)]
mod battery_event_tests {
    use super::*;
    use crate::win::hidpp::FeatureEntry;

    fn probe() -> DeviceProbe {
        let f = |index: u8, id: &str| FeatureEntry { index, id: id.into(), name: "", version: 0, flags: vec![] };
        DeviceProbe { features: vec![f(4, "0x1D4B"), f(6, "0x1004")], ..Default::default() }
    }

    #[test]
    fn reads_level_and_wake_events() {
        let p = probe();
        let level = [0x11, 1, 6, 0x00, 85, 4, 1, 0];
        assert!(matches!(battery_event(Some(&p), Some(true), 1, &level), Some(BatteryEvent::Level(85, true))));
        let woke = [0x11, 1, 4, 0x00, 1, 0, 0, 0];
        assert!(matches!(battery_event(Some(&p), Some(true), 1, &woke), Some(BatteryEvent::Woke)));
    }

    #[test]
    fn ignores_other_reports() {
        let p = probe();
        // Another device index, a reply (software ID set), another function, a status other than reconnect.
        for r in [[0x11, 2, 6, 0x00, 85, 4, 0, 0], [0x11, 1, 6, 0x01, 85, 4, 0, 0], [0x11, 1, 6, 0x10, 85, 4, 0, 0], [0x11, 1, 4, 0x00, 0, 0, 0, 0]] {
            assert!(battery_event(Some(&p), Some(true), 1, &r).is_none());
        }
        // A short report, and a device without a battery feature.
        assert!(battery_event(Some(&p), Some(true), 1, &[0x10, 1, 0x41, 0, 0, 0, 0]).is_none());
        assert!(battery_event(Some(&p), None, 1, &[0x11, 1, 6, 0x00, 85, 4, 0, 0]).is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{starter, Profile};

    #[test]
    fn per_key_values_follow_the_profile_that_sets_all_keys() {
        let desk: BTreeMap<String, u8> = [("1d".to_string(), 5)].into_iter().collect();
        let game: BTreeMap<String, u8> = [("1D".to_string(), 9), ("23".to_string(), 7)].into_iter().collect();
        // The game sets nothing for all keys: desktop keys, the game's on top (case-insensitive).
        assert_eq!(analog_keys(Some((false, &game)), Some(&desk)), [("1d".to_string(), 9), ("23".to_string(), 7)].into_iter().collect());
        // The game sets all keys: the desktop's per-key values no longer apply.
        assert_eq!(analog_keys(Some((true, &BTreeMap::new())), Some(&desk)), BTreeMap::new());
        assert_eq!(analog_keys(None, Some(&desk)), desk);
    }

    #[test]
    fn onboard_g_keys_stand_in_as_keys() {
        use crate::onboard::Binding;
        assert_eq!(fallback_vks(&Binding::Key { modifiers: 0x02, key: 0x3A }), vec![0xA0, 0x70]); // left Shift+F1
        assert_eq!(fallback_vks(&Binding::Key { modifiers: 0x40, key: 0x14 }), vec![0xA5, 0x51]); // right Alt+Q
        assert!(fallback_vks(&Binding::Key { modifiers: 0x04, key: 0x58 }).is_empty()); // Alt + an unsendable key
        assert_eq!(fallback_vks(&Binding::Consumer { usage: 0xE9 }), vec![0xAF]); // volume up
        assert!(fallback_vks(&Binding::Special { code: 0x0D }).is_empty());
        assert!(fallback_vks(&Binding::Macro { page: 0, offset: 0 }).is_empty());
    }

    #[test]
    fn shared_slot_needs_other_contents() {
        let dev = |slot: u16, hex: &str| DeviceSettings {
            onboard_slot: Some(slot),
            stored: Some(hex.into()),
            lighting: None,
            brightness: None,
            actuation: None,
            rapid_trigger: None,
            actuation_keys: Default::default(),
            rapid_trigger_keys: Default::default(),
            keymap: Default::default(),
            gkeys: Default::default(),
            guards: Default::default(),
        };
        let mut c = starter();
        c.profiles[0].devices.insert("U1".into(), dev(2, "AB"));
        let mut game = c.profiles[0].clone();
        game.id = "game".into();
        game.default = false;
        game.devices.insert("U1".into(), dev(2, "CD"));
        c.profiles.push(game);
        assert!(slot_shared(&c, "U1", 2, &[0xAB]));
        assert!(!slot_shared(&c, "U1", 3, &[0xAB]));
        // The same contents in both: nothing to rewrite.
        c.profiles[1].devices.insert("U1".into(), dev(2, "AB"));
        assert!(!slot_shared(&c, "U1", 2, &[0xAB]));
    }

    #[test]
    fn settings_inherit_per_field() {
        let mut c = starter();
        c.profiles[0].devices.insert(
            "U1".into(),
            DeviceSettings {
                onboard_slot: Some(1),
                stored: Some("AB".into()),
                lighting: Some(crate::config::KeyLight::Off),
                brightness: Some(40),
                actuation: Some(15),
                rapid_trigger: None,
                actuation_keys: [("1d".to_string(), 5), ("23".to_string(), 6)].into_iter().collect(),
                rapid_trigger_keys: Default::default(),
                keymap: Default::default(),
                gkeys: [
                    ("G1".to_string(), Action::Keys { keys: "Ctrl+C".into() }),
                    ("G2".to_string(), Action::Keys { keys: "Ctrl+V".into() }),
                ]
                .into_iter()
                .collect(),
                // Desktop G2 is guarded; the game overrides G2 without a guard.
                guards: [("G2".to_string(), crate::guard::Guard::Hold { ms: 600 })].into_iter().collect(),
            },
        );
        c.profiles.push(Profile {
            id: "game".into(),
            name: "game".into(),
            default: false,
            apps: vec![],
            devices: [(
                "U1".to_string(),
                DeviceSettings {
                    onboard_slot: None,
                    stored: None,
                    lighting: None,
                    brightness: None,
                    actuation: None,
                    rapid_trigger: Some(0),
                    actuation_keys: [("1d".to_string(), 9)].into_iter().collect(),
                    rapid_trigger_keys: Default::default(),
                    keymap: Default::default(),
                    gkeys: [("G2".to_string(), Action::Keys { keys: "Ctrl+W".into() })].into_iter().collect(),
                    guards: Default::default(),
                },
            )]
            .into_iter()
            .collect(),
            remap: Default::default(),
            key_actions: Default::default(),
        });
        let s = settings_for(&c, "game", "U1");
        assert_eq!(s.onboard_slot, Some(1)); // inherited although the game has a device entry
        assert_eq!(s.stored.as_deref(), Some("AB")); // the kept profile comes with its slot
        assert_eq!(s.lighting, Some(crate::config::KeyLight::Off)); // lighting falls back to the desktop
        assert_eq!(s.brightness, Some(40));
        assert_eq!((s.actuation, s.rapid_trigger), (Some(15), Some(0)));
        assert_eq!(s.actuation_keys, [("1d".to_string(), 9), ("23".to_string(), 6)].into_iter().collect()); // key by key
        assert_eq!(s.gkeys.len(), 2); // merged key by key
        assert_eq!(s.gkeys["G2"], Action::Keys { keys: "Ctrl+W".into() });
        assert!(s.guards.get("G2").is_none()); // the guard follows the action's profile
        assert!(settings_for(&c, "game", "OTHER").gkeys.is_empty());
        assert_eq!(settings_for(&c, "desktop", "U1").guards.len(), 1);
    }
}
