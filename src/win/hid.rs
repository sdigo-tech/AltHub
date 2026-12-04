//! Enumerate Logitech HID interfaces and probe HID++ collections (read-only).

use super::hidpp::{self, DeviceProbe};
use anyhow::Result;
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::Duration;

pub const LOGITECH_VID: u16 = 0x046D;

#[derive(Serialize, Debug, Clone)]
pub struct Interface {
    pub path: String,
    pub interface: i32,
    pub usage_page: u16,
    pub usage: u16,
    pub role: &'static str,
}

#[derive(Serialize, Debug, Clone)]
pub struct UsbDevice {
    pub key: String,
    pub vid: u16,
    pub pid: u16,
    pub product: String,
    pub known_as: Option<&'static str>,
    pub is_receiver: bool,
    pub is_virtual: bool,
    pub interfaces: Vec<Interface>,
    pub hidpp: Vec<DeviceProbe>,
    pub probe_note: Option<String>,
    /// Daily device the user asked us never to change (see protect.rs).
    pub protected: bool,
}

/// Models we have seen on the reference PC. Anything else is still listed.
pub fn known_model(pid: u16) -> Option<&'static str> {
    match pid {
        0xC363 => Some("G515 RAPID TKL"),
        0xC098 => Some("G502 X LIGHTSPEED（有線）"),
        0xC08B => Some("G502 HERO"),
        0xC33F => Some("G813"),
        0xC33C => Some("G512 Carbon"),
        0xC547 => Some("LIGHTSPEED レシーバー"),
        0xC232 => Some("G HUB の仮想キーボード"),
        _ => None,
    }
}

fn is_receiver(pid: u16, product: &str) -> bool {
    matches!(pid, 0xC52B | 0xC532 | 0xC534 | 0xC539 | 0xC53A | 0xC53F | 0xC541 | 0xC545 | 0xC547 | 0xC548)
        || product.to_lowercase().contains("receiver")
}

fn role(usage_page: u16, usage: u16) -> &'static str {
    match (usage_page, usage) {
        (0x0001, 0x0002) => "マウス",
        (0x0001, 0x0006) => "キーボード",
        (0x0001, 0x0080) => "システム制御",
        (0x000C, 0x0001) => "コンシューマー制御",
        (0xFF00, 0x0001) | (0xFF43, 0x0601) => "HID++ short",
        (0xFF00, 0x0002) | (0xFF43, 0x0602) => "HID++ long",
        (0xFF00, 0x0004) | (0xFF43, 0x0604) => "HID++ very long",
        (0x0059, _) => "LampArray（照明）",
        (p, _) if p >= 0xFF00 => "ベンダー定義",
        _ => "その他",
    }
}

/// Whether a device behind the receiver `dev` answers now (read-only pings to slots 1–6).
/// A mouse waking up or switching from its cable to the receiver brings no USB change, so
/// the resident uses this to notice it.
pub fn receiver_has_device(dev: &UsbDevice) -> bool {
    if !dev.is_receiver || dev.is_virtual || crate::protect::pid_protected(dev.pid) {
        return false;
    }
    let Some(i) = dev.interfaces.iter().find(|i| i.role == "HID++ long") else { return false };
    let Ok(path) = std::ffi::CString::new(i.path.clone()) else { return false };
    let Ok(api) = hidapi::HidApi::new() else { return false };
    let Ok(ch) = hidpp::open(&api, &path, dev.pid, Duration::from_millis(250)) else { return false };
    (1..=6).any(|ix| hidpp::ping(&ch, ix))
}

/// List Logitech HID devices. With `probe`, send read-only HID++ queries to each one.
pub fn list(probe: bool) -> Result<Vec<UsbDevice>> {
    let api = hidapi::HidApi::new()?;
    // Group collections per physical unit: VID/PID plus the USB serial when the device reports one.
    // Two units of the same model without a serial still collapse into one entry.
    let mut map: BTreeMap<(u16, u16, String), UsbDevice> = BTreeMap::new();
    let mut long_paths: BTreeMap<(u16, u16, String), std::ffi::CString> = BTreeMap::new();
    let mut has_short: std::collections::BTreeSet<(u16, u16, String)> = Default::default();
    // LampArray collections report their own "serial" (e.g. "1.0"), so they are attached to the
    // unit of the same model afterwards instead of being grouped by serial.
    let mut infos: Vec<&hidapi::DeviceInfo> = api.device_list().filter(|i| i.vendor_id() == LOGITECH_VID).collect();
    infos.sort_by_key(|i| i.usage_page() == 0x0059);
    for info in infos {
        let mut serial = info.serial_number().unwrap_or("").trim().to_string();
        if info.usage_page() == 0x0059 {
            if let Some(k) = map.keys().find(|k| k.0 == info.vendor_id() && k.1 == info.product_id()) {
                serial = k.2.clone();
            }
        }
        let key = (info.vendor_id(), info.product_id(), serial.clone());
        let product = info.product_string().unwrap_or("").to_string();
        let path = info.path().to_string_lossy().into_owned();
        let is_virtual = path.to_uppercase().contains("LGHUBDEVICE") || info.product_id() == 0xC232;
        let dev = map.entry(key.clone()).or_insert_with(|| UsbDevice {
            key: if serial.is_empty() {
                format!("{:04X}:{:04X}", key.0, key.1)
            } else {
                format!("{:04X}:{:04X}:{}", key.0, key.1, serial)
            },
            vid: key.0,
            pid: key.1,
            product: product.clone(),
            known_as: known_model(key.1),
            is_receiver: is_receiver(key.1, &product),
            is_virtual,
            interfaces: vec![],
            hidpp: vec![],
            probe_note: None,
            protected: false,
        });
        let r = role(info.usage_page(), info.usage());
        if r == "HID++ long" {
            long_paths.entry(key.clone()).or_insert_with(|| info.path().to_owned());
        }
        if r == "HID++ short" {
            has_short.insert(key.clone());
        }
        dev.interfaces.push(Interface {
            path,
            interface: info.interface_number(),
            usage_page: info.usage_page(),
            usage: info.usage(),
            role: r,
        });
    }
    if probe {
        for (key, dev) in map.iter_mut() {
            if dev.is_virtual {
                dev.probe_note = Some("仮想機器のため問い合わせない".into());
                continue;
            }
            if crate::protect::pid_protected(dev.pid) {
                dev.probe_note = Some("保護中の機器のため問い合わせない".into());
                continue;
            }
            let Some(path) = long_paths.get(key) else {
                dev.probe_note = Some("HID++ long のコレクションがない".into());
                continue;
            };
            // Only talk to collections that look like HID++ (short + long pair) or known models,
            // so a device using the vendor page for another protocol never receives our report.
            if !has_short.contains(key) && dev.known_as.is_none() {
                dev.probe_note = Some("HID++ と確認できないため問い合わせない".into());
                continue;
            }
            let ch = match hidpp::open(&api, path, dev.pid, Duration::from_millis(250)) {
                Ok(c) => c,
                Err(e) => {
                    dev.probe_note = Some(format!("{:#}", e));
                    continue;
                }
            };
            let indexes: Vec<u8> = if dev.is_receiver { (1..=6).collect() } else { vec![0xFF] };
            for ix in indexes {
                if let Some(p) = hidpp::probe(&ch, ix) {
                    dev.hidpp.push(p);
                }
            }
            if dev.hidpp.is_empty() {
                dev.probe_note = Some(if dev.is_receiver {
                    "応答する機器がありません。マウスがスリープ中か、電源が切れている可能性があります".into()
                } else {
                    "HID++ の応答なし".into()
                });
            }
        }
    }
    let mut out: Vec<UsbDevice> = map.into_values().collect();
    for d in out.iter_mut() {
        let none: Vec<String> = vec![];
        d.protected = crate::protect::is_protected(&crate::protect::Target { usb_pid: d.pid, unit_id: None, model_ids: &none })
            || d.hidpp.iter().any(|p| {
                crate::protect::is_protected(&crate::protect::Target {
                    usb_pid: d.pid,
                    unit_id: p.unit_id.as_deref(),
                    model_ids: &p.model_ids,
                })
            });
    }
    Ok(out)
}
