//! HID++ 2.0 requests.
//!
//! Reads go through [`Channel::call`], which refuses any (feature, function) pair that is
//! not in [`READ_ONLY_CALLS`]. Writes go through [`Channel::write_call`], which only sends
//! pairs in [`WRITE_CALLS`] and only after [`Channel::authorize_writes`] accepted the
//! device (protected daily devices and unidentified devices are always refused).

use anyhow::{anyhow, Result};
use hidapi::HidDevice;
use serde::Serialize;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const REPORT_SHORT: u8 = 0x10;
const REPORT_LONG: u8 = 0x11;
const LONG_LEN: usize = 20;
/// Software ID in our requests, so replies to other software (G HUB, our other process) are
/// ignored. The resident uses 0x0E; the CLI and settings window pick a different one.
static SWID_CELL: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0x0E);

pub fn set_software_id(id: u8) {
    SWID_CELL.store(id & 0x0F, std::sync::atomic::Ordering::Relaxed);
}

fn swid() -> u8 {
    SWID_CELL.load(std::sync::atomic::Ordering::Relaxed)
}

pub const ROOT: u16 = 0x0000;
pub const FEATURE_SET: u16 = 0x0001;
pub const DEVICE_INFO: u16 = 0x0003;
pub const DEVICE_NAME: u16 = 0x0005;
pub const BATTERY_STATUS: u16 = 0x1000;
pub const UNIFIED_BATTERY: u16 = 0x1004;
pub const WIRELESS_DEVICE_STATUS: u16 = 0x1D4B;
pub const ADJUSTABLE_DPI: u16 = 0x2201;
pub const REPORT_RATE: u16 = 0x8060;
pub const ONBOARD_PROFILES: u16 = 0x8100;
pub const GKEY: u16 = 0x8010;
pub const COLOR_LED_EFFECTS: u16 = 0x8070;
pub const RGB_EFFECTS: u16 = 0x8071;
pub const PER_KEY_LIGHTING: u16 = 0x8081;
/// The older per-key lighting (G512): keys by USB usage.
pub const PER_KEY_LIGHTING_V1: u16 = 0x8080;
/// Keys turned off by the keyboard itself (G512), by USB usage.
pub const DISABLE_KEYS_BY_USAGE: u16 = 0x4522;
/// F1-F12 or their media functions without Fn (G512).
pub const NEW_FN_INVERSION: u16 = 0x40A2;
pub const BRIGHTNESS: u16 = 0x8040;
pub const PROFILE_MANAGEMENT: u16 = 0x8101;
pub const ANALOG_KEYS: u16 = 0x1B08;
pub const KEYBOARD_LAYOUT: u16 = 0x4540;
/// Key assignments kept by the keyboard (keymap.rs).
pub const FULL_KEY_CUSTOMIZATION: u16 = 0x1B05;
/// The keyboard's keys (control ids); a key's place in this list is its key number.
pub const CONTROL_LIST: u16 = 0x1B10;

/// (feature id, function index) pairs that only read. Nothing else can be sent.
pub const READ_ONLY_CALLS: &[(u16, u8)] = &[
    (ROOT, 0),            // getFeature
    (ROOT, 1),            // getProtocolVersion (ping)
    (FEATURE_SET, 0),     // getCount
    (FEATURE_SET, 1),     // getFeatureId
    (DEVICE_INFO, 0),     // getDeviceInfo
    (DEVICE_INFO, 1),     // getFwInfo
    (DEVICE_INFO, 2),     // getDeviceSerialNumber
    (DEVICE_NAME, 0),     // getDeviceNameCount
    (DEVICE_NAME, 1),     // getDeviceName
    (DEVICE_NAME, 2),     // getDeviceType
    (BATTERY_STATUS, 0),  // getBatteryLevelStatus
    (UNIFIED_BATTERY, 0), // getCapabilities
    (UNIFIED_BATTERY, 1), // getStatus
    (ADJUSTABLE_DPI, 0),  // getSensorCount
    (ADJUSTABLE_DPI, 1),  // getSensorDpiList
    (ADJUSTABLE_DPI, 2),  // getSensorDpi
    (REPORT_RATE, 0),     // getReportRateList
    (REPORT_RATE, 1),     // getReportRate
    (ONBOARD_PROFILES, 0),    // getProfilesDescr
    (ONBOARD_PROFILES, 2),    // getOnboardMode
    (ONBOARD_PROFILES, 4),    // getCurrentProfile
    (ONBOARD_PROFILES, 5),    // memoryRead
    (ONBOARD_PROFILES, 0xB),  // getCurrentDpiIndex
    (GKEY, 0),                // getCount
    (COLOR_LED_EFFECTS, 0),   // getInfo
    (COLOR_LED_EFFECTS, 1),   // getZoneInfo
    (COLOR_LED_EFFECTS, 2),   // getZoneEffectInfo
    (COLOR_LED_EFFECTS, 0xE), // getZoneEffect
    (RGB_EFFECTS, 0),         // getInfo
    (PER_KEY_LIGHTING, 0),    // getInfo (zone presence)
    (BRIGHTNESS, 0),          // getInfo
    (BRIGHTNESS, 1),          // getBrightness
    (PROFILE_MANAGEMENT, 0),  // getInfo
    (PROFILE_MANAGEMENT, 8),  // open a stored file for reading (bank, sector, length)
    (PROFILE_MANAGEMENT, 0xC),// read 16 bytes of the opened file
    (ANALOG_KEYS, 0),         // getInfo (travel)
    (ANALOG_KEYS, 1),         // getRapidTrigger (global)
    (KEYBOARD_LAYOUT, 0),     // getKeyboardLayout
    (CONTROL_LIST, 0),        // getCount
    (CONTROL_LIST, 1),        // getControlList (offset): up to 8 control ids
    (DISABLE_KEYS_BY_USAGE, 0), // getCapabilities (how many keys at most)
    (NEW_FN_INVERSION, 0),    // get Fn inversion (now, default)
];

/// (feature id, function index) pairs that change the device. Only for authorized devices.
pub const WRITE_CALLS: &[(u16, u8)] = &[
    (ONBOARD_PROFILES, 1),    // setOnboardMode
    (ONBOARD_PROFILES, 3),    // setCurrentProfile
    (ONBOARD_PROFILES, 6),    // memoryAddrWrite
    (ONBOARD_PROFILES, 7),    // memoryWrite
    (ONBOARD_PROFILES, 8),    // memoryWriteEnd
    (ONBOARD_PROFILES, 0xC),  // setCurrentDpiIndex
    (GKEY, 2),                // enableSoftwareControl
    (COLOR_LED_EFFECTS, 3),   // setZoneEffect
    (COLOR_LED_EFFECTS, 8),   // software control on/off (keyboards: G512)
    (PER_KEY_LIGHTING_V1, 3), // set key colors (key type, count, (usage, r, g, b)...)
    (PER_KEY_LIGHTING_V1, 5), // frame end: show them
    (DISABLE_KEYS_BY_USAGE, 1), // disable keys (usages)
    (DISABLE_KEYS_BY_USAGE, 3), // enable all keys
    (NEW_FN_INVERSION, 1),    // set Fn inversion
    (RGB_EFFECTS, 1),         // setRgbClusterEffect
    (RGB_EFFECTS, 5),         // manageSwControl
    (ANALOG_KEYS, 3),         // key-depth stream on/off (to pick a key by pressing it)
    (PER_KEY_LIGHTING, 1),    // setIndividualRgbZones
    (PER_KEY_LIGHTING, 5),    // setRangeRgbZones
    (PER_KEY_LIGHTING, 6),    // setRgbZonesSingleValue
    (PER_KEY_LIGHTING, 7),    // frameEnd
    (BRIGHTNESS, 2),          // setBrightness
    (PROFILE_MANAGEMENT, 2),  // start a file in the device buffer (length)
    (PROFILE_MANAGEMENT, 3),  // append 16 bytes to the buffer
    (PROFILE_MANAGEMENT, 9),  // apply the buffer (live, not stored) or a stored file; analog.rs sends 0x1B08 only
    (ANALOG_KEYS, 2),         // setRapidTrigger (global switch)
];

pub fn feature_name(id: u16) -> &'static str {
    match id {
        0x0000 => "Root",
        0x0001 => "FeatureSet",
        0x0002 => "FeatureInfo",
        0x0003 => "DeviceInformation",
        0x0005 => "DeviceName",
        0x0007 => "DeviceFriendlyName",
        0x0020 => "ConfigChange",
        0x0021 => "UniqueIdentifier",
        0x00c0 => "DfuControl",
        0x00c2 => "DfuControlSigned",
        0x00c3 => "DfuControlSecure",
        0x00d0 => "Dfu",
        0x1000 => "BatteryStatus",
        0x1001 => "BatteryVoltage",
        0x1004 => "UnifiedBattery",
        0x1300 => "LedControl",
        0x1802 => "DeviceReset",
        0x1803 => "GpioAccess",
        0x1806 => "ConfigurableDeviceProperties",
        0x1814 => "ChangeHost",
        0x1815 => "HostsInfo",
        0x1981 => "BacklightV1",
        0x1982 => "BacklightV2",
        0x1983 => "BacklightV3",
        0x1b00 => "ReprogControls",
        0x1b04 => "ReprogControlsV4",
        0x1b05 => "FullKeyCustomization",
        0x1bc0 => "ReportHidUsage",
        0x1d4b => "WirelessDeviceStatus",
        0x1df3 => "EquadDjDebugInfo",
        0x1e00 => "EnableHiddenFeatures",
        0x1eb0 => "TdeAccessToNvm",
        0x1f20 => "AdcMeasurement",
        0x2100 => "VerticalScrolling",
        0x2110 => "SmartShift",
        0x2111 => "SmartShiftEnhanced",
        0x2121 => "HiResWheel",
        0x2201 => "AdjustableDpi",
        0x2202 => "ExtendedAdjustableDpi",
        0x2205 => "PointerMotionScaling",
        0x2250 => "AnalysisMode",
        0x40a0 => "FnInversion",
        0x40a2 => "NewFnInversion",
        0x40a3 => "FnInversionHotKey",
        0x4100 => "Encryption",
        0x4220 => "LockKeyState",
        0x4521 => "DisableKeys",
        0x4522 => "DisableKeysByUsage",
        0x4530 => "DualPlatform",
        0x4540 => "KeyboardInternationalLayouts",
        0x8010 => "GKey",
        0x8020 => "MKeys",
        0x8030 => "MR",
        0x8040 => "BrightnessControl",
        0x8060 => "ReportRate",
        0x8061 => "ExtendedReportRate",
        0x8070 => "ColorLedEffects",
        0x8071 => "RgbEffects",
        0x8080 => "PerKeyLighting",
        0x8081 => "PerKeyLightingV2",
        0x8090 => "ModeStatus",
        0x8100 => "OnboardProfiles",
        0x8110 => "MouseButtonSpy",
        0x8111 => "LatencyMonitoring",
        0x8120 => "GamingAttachments",
        0x8123 => "ForceFeedback",
        0x8300 => "Sidetone",
        0x8310 => "Equalizer",
        _ => "(未知)",
    }
}

#[derive(Debug)]
pub enum CallError {
    /// HID++ 2.0 error code from the device.
    Device(u8),
    /// HID++ 1.0 error (e.g. receiver says "unknown device").
    Hidpp10(u8),
    Timeout,
    Io(String),
    Refused(String),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Device(c) => write!(f, "HID++ エラー 0x{:02x}", c),
            CallError::Hidpp10(c) => write!(f, "HID++1.0 エラー 0x{:02x}", c),
            CallError::Timeout => write!(f, "応答なし"),
            CallError::Io(e) => write!(f, "入出力エラー：{}", e),
            CallError::Refused(e) => write!(f, "送信を拒否：{}", e),
        }
    }
}

/// A HID++ channel that can only send allow-listed read requests.
///
/// Callers name a feature by its *ID*; the channel itself resolves the index through
/// Root.getFeature, so a caller can never aim a function at a different feature. Pending
/// input is drained before every request, and after a timeout the device index is marked
/// out of sync and no further requests are sent to it (a late reply could otherwise be
/// matched to the next request and shift the feature table).
pub struct Channel {
    dev: HidDevice,
    timeout: Duration,
    index_cache: std::cell::RefCell<HashMap<(u8, u16), u8>>,
    out_of_sync: std::cell::RefCell<std::collections::HashSet<u8>>,
    /// Reports that were not replies to our requests (device notifications), kept for listeners.
    notifications: std::cell::RefCell<std::collections::VecDeque<Vec<u8>>>,
    /// Device this channel may write to, after [`Channel::authorize_writes`].
    authorized: std::cell::RefCell<Option<(u16, u8, String, Vec<String>)>>,
    /// USB PID of the device this channel talks to (set by `open`).
    usb_pid: std::cell::Cell<u16>,
}

impl Channel {
    pub fn new(dev: HidDevice, timeout: Duration) -> Self {
        Channel {
            dev,
            timeout,
            index_cache: Default::default(),
            out_of_sync: Default::default(),
            notifications: Default::default(),
            authorized: Default::default(),
            usb_pid: Default::default(),
        }
    }

    pub fn set_usb_pid(&self, pid: u16) {
        self.usb_pid.set(pid);
    }

    /// Allow writes to the device identified by USB PID + HID++ unit/model IDs (read from the
    /// device itself). Protected daily devices and unidentified devices are refused.
    pub fn authorize_writes(&self, devidx: u8, usb_pid: u16, unit_id: Option<String>, model_ids: Vec<String>) -> Result<(), String> {
        if usb_pid != self.usb_pid.get() {
            return Err("機器の取り違えを防ぐため書き込みません。PID が一致しません".into());
        }
        crate::protect::ensure_writable(&crate::protect::Target {
            usb_pid,
            unit_id: unit_id.as_deref(),
            model_ids: &model_ids,
        })?;
        *self.authorized.borrow_mut() = Some((usb_pid, devidx, unit_id.unwrap_or_default(), model_ids));
        Ok(())
    }

    /// Send a write request. Only [`WRITE_CALLS`], only after [`Channel::authorize_writes`].
    pub fn write_call(&self, devidx: u8, feature: u16, func: u8, params: &[u8]) -> Result<Vec<u8>, CallError> {
        if !WRITE_CALLS.contains(&(feature, func)) {
            return Err(CallError::Refused(format!("feature 0x{:04x} の関数 {} は書き込みの許可リストにない", feature, func)));
        }
        let auth = self.authorized.borrow().clone();
        let Some((pid, auth_idx, unit, models)) = auth else {
            return Err(CallError::Refused("書き込みが許可されていない機器".into()));
        };
        if auth_idx != devidx {
            return Err(CallError::Refused("許可した機器と別の番号の機器には書き込みません".into()));
        }
        // Re-check every time: the protection list always wins.
        crate::protect::ensure_writable(&crate::protect::Target { usb_pid: pid, unit_id: Some(&unit), model_ids: &models })
            .map_err(CallError::Refused)?;
        if params.len() > LONG_LEN - 4 {
            return Err(CallError::Refused("引数が長すぎる".into()));
        }
        let index = self.resolve_index(devidx, feature)?;
        // Ask again right before writing: a stale or mismatched cache must never aim a setter
        // at another feature.
        let fresh = self.raw(devidx, 0, 0, &[(feature >> 8) as u8, feature as u8])?;
        if fresh[0] != index {
            self.index_cache.borrow_mut().clear();
            return Err(CallError::Refused(format!("feature 0x{:04x} の番号が変わったため中止", feature)));
        }
        self.raw(devidx, index, func, params)
    }

    /// Index of a feature on the device (resolved through Root.getFeature).
    pub fn feature_index(&self, devidx: u8, feature: u16) -> Result<u8, CallError> {
        if feature == ROOT {
            return Ok(0);
        }
        self.resolve_index(devidx, feature)
    }

    /// Next device notification (a report that was not a reply to us), waiting up to `timeout_ms`.
    pub fn next_notification(&self, timeout_ms: i32) -> Result<Option<Vec<u8>>, CallError> {
        if let Some(n) = self.notifications.borrow_mut().pop_front() {
            return Ok(Some(n));
        }
        let mut buf = [0u8; 64];
        let n = self.dev.read_timeout(&mut buf, timeout_ms).map_err(|e| CallError::Io(e.to_string()))?;
        Ok(if n >= 4 { Some(buf[..n].to_vec()) } else { None })
    }

    /// Allow requests to `devidx` again after a time-out. Call it only once a late reply can no
    /// longer come (the device was asleep, or a minute has passed): what is queued is read
    /// first, keeping device events, so no old reply is taken for a later request.
    pub fn resync(&self, devidx: u8) {
        if !self.out_of_sync.borrow().contains(&devidx) {
            return;
        }
        let Ok(_guard) = TransactionLock::acquire() else { return };
        let mut junk = [0u8; 64];
        while let Ok(n) = self.dev.read_timeout(&mut junk, 0) {
            if n == 0 {
                break;
            }
            if n >= 4 && junk[3] & 0x0F != swid() {
                self.stash(&junk[..n]);
            }
        }
        self.out_of_sync.borrow_mut().remove(&devidx);
    }

    fn stash(&self, report: &[u8]) {
        let mut q = self.notifications.borrow_mut();
        if q.len() >= 64 {
            q.pop_front();
        }
        q.push_back(report.to_vec());
    }

    /// Send a read-only request: function `func` of feature `feature` (ID) on device `devidx`.
    pub fn call(&self, devidx: u8, feature: u16, func: u8, params: &[u8]) -> Result<Vec<u8>, CallError> {
        if !READ_ONLY_CALLS.contains(&(feature, func)) {
            return Err(CallError::Refused(format!(
                "feature 0x{:04x} の関数 {} は読み取り専用の許可リストにない",
                feature, func
            )));
        }
        if params.len() > LONG_LEN - 4 {
            return Err(CallError::Refused("引数が長すぎる".into()));
        }
        // Opening a stored file is a read only in the observed form: bank 0, sector, length.
        if (feature, func) == (PROFILE_MANAGEMENT, 8) && !(params.len() == 4 && params[0] == 0) {
            return Err(CallError::Refused("ファイルを開く要求は bank 0・セクター・長さの形だけ送ります".into()));
        }
        let index = if feature == ROOT { 0 } else { self.resolve_index(devidx, feature)? };
        self.raw(devidx, index, func, params)
    }

    /// Function 0 with no arguments of any feature (by HID++ convention getInfo / getCount, a
    /// read). For exploring features we have no spec for; the developer command uses it.
    pub fn call_info(&self, devidx: u8, feature: u16) -> Result<Vec<u8>, CallError> {
        // Features whose function 0 is known to act (reset, firmware update, raw memory, hidden
        // engineering switches): never, whatever the convention says.
        const NEVER: &[u16] = &[0x00C2, 0x00C3, 0x00D0, 0x1802, 0x1805, 0x1806, 0x1E00, 0x1E02, 0x1EB0, 0x18A1, 0x18B0, 0x18B1, 0x1801, 0x1803, 0x1807, 0x1817, 0x1E22, 0xF008, 0x920B];
        if NEVER.contains(&feature) || feature >= 0x1800 && feature < 0x1900 {
            return Err(CallError::Refused(format!("feature 0x{:04x} は調べません（リセット・更新・技術者向けの機能）", feature)));
        }
        let index = self.resolve_index(devidx, feature)?;
        self.raw(devidx, index, 0, &[])
    }

    fn resolve_index(&self, devidx: u8, feature: u16) -> Result<u8, CallError> {
        if let Some(&ix) = self.index_cache.borrow().get(&(devidx, feature)) {
            return Ok(ix);
        }
        // Before trusting any index: make sure replies line up with our requests (a ping whose
        // echo byte must come back), ask twice, and cross-check with the feature table. A late
        // reply meant for someone else must never aim later requests at a different feature.
        let fail = |why: &str| {
            self.out_of_sync.borrow_mut().insert(devidx);
            Err(CallError::Refused(format!("feature 0x{:04x}：{}", feature, why)))
        };
        let echo = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0x5A)
            & 0xFF) as u8;
        let ping = self.raw(devidx, 0, 1, &[0, 0, echo])?;
        if ping[2] != echo {
            return fail("応答の対応を確かめられないため中止");
        }
        let get = |id: u16| self.raw(devidx, 0, 0, &[(id >> 8) as u8, id as u8]).map(|r| r[0]);
        let (a, b) = (get(feature)?, get(feature)?);
        if a == 0 && b == 0 {
            return Err(CallError::Refused(format!("機器に feature 0x{:04x} がない", feature)));
        }
        if a != b {
            return fail("番号が一致しないため中止");
        }
        if feature != FEATURE_SET {
            let (f1, f2) = (get(FEATURE_SET)?, get(FEATURE_SET)?);
            if f1 == 0 || f1 != f2 {
                return fail("機能の一覧を確かめられないため中止");
            }
            let id = self.raw(devidx, f1, 1, &[a])?;
            if u16::from_be_bytes([id[0], id[1]]) != feature {
                return fail("番号を確かめられないため中止");
            }
        }
        self.index_cache.borrow_mut().insert((devidx, feature), a);
        Ok(a)
    }

    /// Hold the cross-process HID++ lock for a multi-request sequence (e.g. a flash write),
    /// so no other program's request lands between its steps. The lock is recursive per
    /// thread, so the requests inside still work.
    /// Battery level and whether it is charging (0x1004 UnifiedBattery, else 0x1000).
    pub fn read_battery(&self, devidx: u8, unified: bool) -> Result<(u8, bool), CallError> {
        if unified {
            let r = self.call(devidx, UNIFIED_BATTERY, 1, &[])?;
            // r[2]: 0 discharging, 1 charging, 2 slow charging, 3 full.
            Ok((r[0].min(100), matches!(r[2], 1..=3)))
        } else {
            let r = self.call(devidx, BATTERY_STATUS, 0, &[])?;
            // r[2]: 0 discharging, 1 recharging, 2 almost full, 3 full, 4 slow recharge.
            Ok((r[0].min(100), matches!(r[2], 1..=4)))
        }
    }

    pub fn exclusive(&self) -> Result<impl Drop, CallError> {
        TransactionLock::acquire()
    }

    fn raw(&self, devidx: u8, index: u8, func: u8, params: &[u8]) -> Result<Vec<u8>, CallError> {
        if crate::protect::pid_protected(self.usb_pid.get()) {
            return Err(CallError::Refused("保護中の機器には問い合わせも送りません".into()));
        }
        // One HID++ transaction at a time across all of our processes and threads, so replies
        // cannot be mixed up between them.
        let _guard = TransactionLock::acquire()?;
        if self.out_of_sync.borrow().contains(&devidx) {
            return Err(CallError::Refused("前の問い合わせが時間切れになったため中止".into()));
        }
        // Drop anything still queued (late replies, notifications).
        let mut junk = [0u8; 64];
        while let Ok(n) = self.dev.read_timeout(&mut junk, 0) {
            if n == 0 {
                break;
            }
            // Keep notifications (not replies to our software ID) for listeners.
            if n >= 4 && junk[3] & 0x0F != swid() {
                self.stash(&junk[..n]);
            }
        }
        let r = self.raw_inner(devidx, index, func, params);
        if matches!(r, Err(CallError::Timeout)) {
            self.out_of_sync.borrow_mut().insert(devidx);
        }
        r
    }

    fn raw_inner(&self, devidx: u8, index: u8, func: u8, params: &[u8]) -> Result<Vec<u8>, CallError> {
        let fn_sw = (func << 4) | swid();
        let mut req = [0u8; LONG_LEN];
        req[0] = REPORT_LONG;
        req[1] = devidx;
        req[2] = index;
        req[3] = fn_sw;
        req[4..4 + params.len()].copy_from_slice(params);
        self.dev.write(&req).map_err(|e| CallError::Io(e.to_string()))?;

        let deadline = Instant::now() + self.timeout;
        let mut buf = [0u8; 64];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(CallError::Timeout);
            }
            let n = self
                .dev
                .read_timeout(&mut buf, left.as_millis().max(1) as i32)
                .map_err(|e| CallError::Io(e.to_string()))?;
            if n < 7 || buf[1] != devidx {
                if n >= 4 && buf[3] & 0x0F != swid() {
                    self.stash(&buf[..n]);
                }
                continue;
            }
            if buf[3] & 0x0F == 0 && buf[2] != 0xFF && buf[0] == REPORT_LONG && !(buf[2] == index && buf[3] == fn_sw) {
                // Software ID 0 = event from the device itself.
                self.stash(&buf[..n]);
                continue;
            }
            let r = &buf[..n];
            if r[0] == REPORT_LONG && r[2] == 0xFF && r[3] == index && r[4] == fn_sw {
                return Err(CallError::Device(r[5]));
            }
            if r[0] == REPORT_SHORT && r[2] == 0x8F && r[3] == index && r[4] == fn_sw {
                return Err(CallError::Hidpp10(r[5]));
            }
            if r[0] == REPORT_LONG && r[2] == index && r[3] == fn_sw {
                if n < LONG_LEN {
                    return Err(CallError::Io(format!("応答が短すぎる（{} バイト）", n)));
                }
                return Ok(r[4..LONG_LEN].to_vec());
            }
        }
    }
}

/// Named mutex shared by ahub, ahubd and ahub-ui for the duration of one request/reply.
struct TransactionLock(windows::Win32::Foundation::HANDLE);

/// Who may use the transaction lock: the resident may run as administrator while the settings
/// window and the command line do not. With the default rights an administrator's lock could
/// not be opened by them (a request would fail while the resident holds it), so the lock is
/// open to signed-in users at medium integrity. None if the rights cannot be built (the
/// defaults are used then).
fn shared_mutex_attributes() -> Option<windows::Win32::Security::SECURITY_ATTRIBUTES> {
    use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    // Built once and kept for the life of the process.
    static SD: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let sd = *SD.get_or_init(|| unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // Authenticated users: synchronize + modify state (0x00100001); label: medium, no write up.
        match ConvertStringSecurityDescriptorToSecurityDescriptorW(windows::core::w!("D:(A;;0x00100001;;;AU)(A;;GA;;;BA)(A;;GA;;;SY)S:(ML;;NW;;;ME)"), SDDL_REVISION_1, &mut sd, None) {
            Ok(()) => sd.0 as usize,
            Err(_) => 0,
        }
    });
    (sd != 0).then(|| SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd as *mut _,
        bInheritHandle: false.into(),
    })
}

impl TransactionLock {
    fn acquire() -> Result<Self, CallError> {
        use windows::Win32::System::Threading::{CreateMutexExW, WaitForSingleObject};
        unsafe {
            let sa = shared_mutex_attributes();
            // Ask only for the rights the lock grants (synchronize + modify state): opening an
            // existing mutex with CreateMutexW asks for all rights, which the lock refuses to
            // ordinary users.
            let h = CreateMutexExW(sa.as_ref().map(|s| s as *const _), windows::core::w!("Local\\AltHub.hidpp"), 0, 0x0010_0001)
                .map_err(|e| CallError::Io(e.message().to_string()))?;
            let r = WaitForSingleObject(h, 3000);
            // WAIT_OBJECT_0 (0) or WAIT_ABANDONED (0x80): we own it.
            if r.0 != 0 && r.0 != 0x80 {
                let _ = windows::Win32::Foundation::CloseHandle(h);
                return Err(CallError::Io("ほかの問い合わせが終わらないため中止".into()));
            }
            Ok(TransactionLock(h))
        }
    }
}

impl Drop for TransactionLock {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::System::Threading::ReleaseMutex(self.0);
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[derive(Serialize, Debug, Clone)]
pub struct FeatureEntry {
    pub index: u8,
    pub id: String,
    pub name: &'static str,
    pub version: u8,
    pub flags: Vec<&'static str>,
}

#[derive(Serialize, Debug, Clone, Default)]
pub struct DeviceProbe {
    pub device_index: u8,
    pub protocol: Option<String>,
    pub name: Option<String>,
    pub device_type: Option<String>,
    pub unit_id: Option<String>,
    pub model_ids: Vec<String>,
    pub transport: Option<String>,
    pub serial: Option<String>,
    pub firmware: Vec<String>,
    pub battery: Option<String>,
    pub dpi: Option<String>,
    pub report_rate: Option<String>,
    pub features: Vec<FeatureEntry>,
    pub errors: Vec<String>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02X}", x)).collect()
}

/// Query everything we can read about the device at `devidx`. Returns None if it does not answer.
/// Whether a device answers at `devidx` (Root getProtocolVersion; read-only).
pub fn ping(ch: &Channel, devidx: u8) -> bool {
    ch.call(devidx, ROOT, 1, &[0, 0, 0x5A]).is_ok()
}

pub fn probe(ch: &Channel, devidx: u8) -> Option<DeviceProbe> {
    let ping = 0x5A;
    let proto = match ch.call(devidx, ROOT, 1, &[0, 0, ping]) {
        Ok(r) => r,
        Err(_) => return None,
    };
    let mut d = DeviceProbe { device_index: devidx, protocol: Some(format!("{}.{}", proto[0], proto[1])), ..Default::default() };
    if proto[0] < 2 {
        return Some(d);
    }

    // Feature table.
    let mut index_of: HashMap<u16, u8> = HashMap::new();
    let get_index = |id: u16| -> Option<(u8, u8)> {
        match ch.call(devidx, ROOT, 0, &[(id >> 8) as u8, id as u8]) {
            Ok(r) if r[0] != 0 => Some((r[0], r[2])),
            _ => None,
        }
    };
    if get_index(FEATURE_SET).is_some() {
        match ch.call(devidx, FEATURE_SET, 0, &[]) {
            Ok(r) => {
                let count = r[0];
                for i in 0..=count {
                    match ch.call(devidx, FEATURE_SET, 1, &[i]) {
                        Ok(r) => {
                            let id = u16::from_be_bytes([r[0], r[1]]);
                            let t = r[2];
                            let mut flags = vec![];
                            if t & 0x80 != 0 {
                                flags.push("obsolete");
                            }
                            if t & 0x40 != 0 {
                                flags.push("hidden");
                            }
                            if t & 0x20 != 0 {
                                flags.push("engineering");
                            }
                            index_of.insert(id, i);
                            d.features.push(FeatureEntry {
                                index: i,
                                id: format!("0x{:04X}", id),
                                name: feature_name(id),
                                version: r[3],
                                flags,
                            });
                        }
                        Err(e) => d.errors.push(format!("機能 {} の読取：{}", i, e)),
                    }
                }
            }
            Err(e) => d.errors.push(format!("機能数の読取：{}", e)),
        }
    }
    let device_info_version =
        d.features.iter().find(|f| f.id == format!("0x{:04X}", DEVICE_INFO)).map(|f| f.version).unwrap_or(0);

    if index_of.contains_key(&DEVICE_NAME) {
        if let Ok(r) = ch.call(devidx, DEVICE_NAME, 0, &[]) {
            let len = r[0] as usize;
            let mut name = Vec::new();
            while name.len() < len {
                match ch.call(devidx, DEVICE_NAME, 1, &[name.len() as u8]) {
                    Ok(r) => {
                        let take = (len - name.len()).min(r.len());
                        if take == 0 {
                            break;
                        }
                        name.extend_from_slice(&r[..take]);
                    }
                    Err(e) => {
                        d.errors.push(format!("名前の読取：{}", e));
                        break;
                    }
                }
            }
            d.name = Some(String::from_utf8_lossy(&name).trim_end_matches('\0').to_string());
        }
        if let Ok(r) = ch.call(devidx, DEVICE_NAME, 2, &[]) {
            d.device_type = Some(
                match r[0] {
                    0 => "キーボード",
                    1 => "リモコン",
                    2 => "テンキー",
                    3 => "マウス",
                    4 => "トラックパッド",
                    5 => "トラックボール",
                    6 => "プレゼンター",
                    7 => "レシーバー",
                    8 => "ヘッドセット",
                    9 => "ウェブカメラ",
                    10 => "ステアリング",
                    11 => "ジョイスティック",
                    12 => "ゲームパッド",
                    13 => "ドック",
                    14 => "スピーカー",
                    15 => "マイク",
                    _ => "その他",
                }
                .to_string(),
            );
        }
    }

    if index_of.contains_key(&DEVICE_INFO) {
        match ch.call(devidx, DEVICE_INFO, 0, &[]) {
            Ok(r) => {
                let entities = r[0];
                d.unit_id = Some(hex(&r[1..5]));
                d.transport = Some(hex(&r[5..7]));
                d.model_ids = r[7..13].chunks(2).map(hex).filter(|s| s != "0000").collect();
                for e in 0..entities {
                    if let Ok(f) = ch.call(devidx, DEVICE_INFO, 1, &[e]) {
                        let kind = match f[0] & 0x0F {
                            0 => "本体FW",
                            1 => "ブートローダー",
                            2 => "ハードウェア",
                            3 => "タッチパッド",
                            4 => "光学センサー",
                            5 => "SoftDevice",
                            6 => "RF",
                            _ => "その他",
                        };
                        let prefix = String::from_utf8_lossy(&f[1..4]).trim_end_matches('\0').to_string();
                        d.firmware.push(format!("{} {}{:02X}.{:02X} build {:02X}{:02X}", kind, prefix, f[4], f[5], f[6], f[7]));
                    }
                }
                if device_info_version >= 4 {
                    if let Ok(s) = ch.call(devidx, DEVICE_INFO, 2, &[]) {
                        let s = String::from_utf8_lossy(&s[..12.min(s.len())]).trim_end_matches('\0').to_string();
                        if !s.is_empty() {
                            d.serial = Some(s);
                        }
                    }
                }
            }
            Err(e) => d.errors.push(format!("機器情報の読取：{}", e)),
        }
    }

    if index_of.contains_key(&UNIFIED_BATTERY) {
        if let Ok(r) = ch.call(devidx, UNIFIED_BATTERY, 1, &[]) {
            // Same reading as read_battery, with the detailed state for `ahub devices`.
            let charging = match r[2] {
                0 => "放電中",
                1 | 2 => "充電中",
                3 => "満充電",
                _ => "不明",
            };
            d.battery = Some(format!("{}%・{}", r[0], charging));
        }
    } else if index_of.contains_key(&BATTERY_STATUS) {
        if let Ok(r) = ch.call(devidx, BATTERY_STATUS, 0, &[]) {
            d.battery = Some(format!("{}%", r[0]));
        }
    }

    if index_of.contains_key(&ADJUSTABLE_DPI) {
        if let Ok(r) = ch.call(devidx, ADJUSTABLE_DPI, 2, &[0]) {
            d.dpi = Some(format!("{}", u16::from_be_bytes([r[1], r[2]])));
        }
    }
    if index_of.contains_key(&REPORT_RATE) {
        if let Ok(r) = ch.call(devidx, REPORT_RATE, 1, &[]) {
            d.report_rate = Some(format!("{} ms 間隔", r[0]));
        }
    }
    Some(d)
}

/// Open a HID++ long-report collection by its OS path.
pub fn open(api: &hidapi::HidApi, path: &std::ffi::CStr, usb_pid: u16, timeout: Duration) -> Result<Channel> {
    if crate::protect::pid_protected(usb_pid) {
        return Err(anyhow!("保護中の機器 PID {:04X} は開きません", usb_pid));
    }
    let dev = api.open_path(path).map_err(|e| anyhow!("開けません：{}", e))?;
    let ch = Channel::new(dev, timeout);
    ch.set_usb_pid(usb_pid);
    Ok(ch)
}


#[cfg(test)]
mod tests {

    #[test]
    fn transaction_lock_opens_again_while_held() {
        // The second open finds the mutex existing: it must ask only for the rights it grants.
        let a = TransactionLock::acquire().expect("first");
        let b = TransactionLock::acquire().expect("second (same thread, nested)");
        drop(b);
        drop(a);
    }

    use super::*;

    #[test]
    fn allowlist_has_only_getters() {
        // Known setter / dangerous functions must never be allow-listed.
        for bad in [(0x1802u16, 0u8), (0x00d0, 0), (0x00c2, 0), (0x8100, 1), (0x8100, 3), (0x8100, 7), (0x2201, 3), (0x8060, 2), (0x1b04, 3), (0x8071, 1)] {
            assert!(!READ_ONLY_CALLS.contains(&bad), "{:?}", bad);
        }
        // A write function must never be reachable through the read path.
        for w in WRITE_CALLS {
            assert!(!READ_ONLY_CALLS.contains(w), "{:?}", w);
        }
        // Reset / DFU / NVM access are never writable.
        for f in [0x1802u16, 0x00d0, 0x00c2, 0x00c3, 0x1eb0, 0x1e00] {
            assert!(WRITE_CALLS.iter().all(|w| w.0 != f));
        }
    }
}
