//! Status the resident process publishes for the CLI / future settings UI.

use crate::resolve::{Decision, Foreground};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ApplyState {
    /// Device not connected yet.
    WaitingForDevice,
    /// Sent but could not be read back.
    Sent,
    /// Read back and confirmed.
    Confirmed,
    /// Phase 1: writes are disabled, nothing is applied.
    WriteDisabled,
    /// Writes suspended because official G HUB components are running.
    SuspendedForGHub,
    /// The user chose "use the official tool"; we stay off the devices until "resume".
    OfficialToolMode,
    /// Daily device the user asked us never to change.
    Protected,
    /// Nothing configured for this device in the active profile.
    NotConfigured,
    /// Applying failed (see detail).
    Failed,
}

impl ApplyState {
    pub fn label(&self) -> &'static str {
        match self {
            ApplyState::WaitingForDevice => "接続待ち",
            ApplyState::Sent => "送信済み",
            ApplyState::Confirmed => "適用確認済み",
            ApplyState::WriteDisabled => "書込み無効（読取専用の段階）",
            ApplyState::SuspendedForGHub => "G HUB 動作中のため書込み停止",
            ApplyState::OfficialToolMode => "公式ツール使用中のため停止",
            ApplyState::Protected => "保護中（変更しない）",
            ApplyState::NotConfigured => "設定なし",
            ApplyState::Failed => "適用に失敗",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct DeviceStatus {
    pub key: String,
    pub name: String,
    pub connection: String,
    pub apply: ApplyState,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub protected: bool,
    /// HID++ unit ID (logical device ID used in profiles).
    #[serde(default)]
    pub unit_id: Option<String>,
    /// What can be configured: "onboard" (onboard profile slots), "gkey" (G keys on the PC).
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Number of onboard profiles (for the settings window's choices).
    #[serde(default)]
    pub onboard_profiles: Option<u8>,
    /// Number of G keys.
    #[serde(default)]
    pub gkey_count: Option<u8>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LatencyStats {
    pub samples: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Status {
    pub pid: u32,
    pub version: String,
    pub started_unix_ms: u128,
    pub updated_unix_ms: u128,
    pub generation: u64,
    pub pinned: Option<String>,
    pub profile_id: String,
    pub profile_name: String,
    pub reason: String,
    #[serde(skip_deserializing)]
    pub decision: Option<Decision>,
    #[serde(skip_deserializing)]
    pub foreground: Option<Foreground>,
    pub ghub_running: Vec<String>,
    pub devices: Vec<DeviceStatus>,
    pub config_warning: Option<String>,
    /// Foreground event -> profile decided, measured inside the resident process.
    pub latency: Option<LatencyStats>,
    pub device_write_enabled: bool,
    #[serde(default)]
    pub official_tool_mode: bool,
    /// Battery of wireless devices, as last read.
    #[serde(default)]
    pub batteries: Vec<Battery>,
    /// Why the key assignments of the active profile cannot work right now (e.g. the app in
    /// front runs as administrator).
    #[serde(default)]
    pub key_note: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Battery {
    pub unit_id: String,
    pub name: String,
    pub percent: u8,
    pub charging: bool,
    /// Last read failed (asleep, out of range): `percent` is the previous value.
    #[serde(default)]
    pub stale: bool,
    /// The receiver the device was read through (its USB key), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

pub fn unix_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

pub fn latency_stats(samples: &[f64]) -> Option<LatencyStats> {
    if samples.is_empty() {
        return None;
    }
    let mut v = samples.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let pick = |q: f64| v[((v.len() as f64 - 1.0) * q).round() as usize];
    Some(LatencyStats { samples: v.len(), p50_ms: pick(0.5), p95_ms: pick(0.95), max_ms: *v.last().unwrap() })
}
