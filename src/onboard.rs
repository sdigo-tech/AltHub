//! HID++ 2.0 OnboardProfiles (0x8100) data: parsing, button bindings, CRC.
//!
//! Pure data handling, no device access. The layout follows the publicly documented
//! reverse-engineering in libratbag (profile format 1–3, used by G502 HERO / G813 class
//! devices). Before anything is written, [`Profile::parse`] must succeed on the sector read
//! from the device, including a matching CRC: that is our proof the layout is understood.

use serde::{Deserialize, Serialize};

pub const OFF_REPORT_RATE: usize = 0;
pub const OFF_DEFAULT_DPI: usize = 1;
pub const OFF_SWITCHED_DPI: usize = 2;
pub const OFF_DPI: usize = 3; // 5 x u16 little endian
pub const OFF_BUTTONS: usize = 32; // 16 x 4 bytes
pub const OFF_ALT_BUTTONS: usize = 96; // 16 x 4 bytes (G-shift)
pub const OFF_NAME: usize = 160; // 24 x UTF-16LE
pub const BUTTON_SLOTS: usize = 16;

/// CRC-CCITT (poly 0x1021, init 0xFFFF), as used for onboard profile sectors.
/// Bytes from hex text ("0A1B..."); refuses anything but an even number of hex digits.
pub fn from_hex(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("16 進の文字列ではありません".into());
    }
    Ok((0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap_or(0)).collect())
}

pub fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02X}", x)).collect()
}

pub fn crc_ccitt(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

/// CRC stored in the last two bytes of a sector (big endian).
pub fn stored_crc(sector: &[u8]) -> u16 {
    let n = sector.len();
    u16::from_be_bytes([sector[n - 2], sector[n - 1]])
}

pub fn crc_ok(sector: &[u8]) -> bool {
    sector.len() > 2 && crc_ccitt(&sector[..sector.len() - 2]) == stored_crc(sector)
}

pub fn set_crc(sector: &mut [u8]) {
    let n = sector.len();
    let c = crc_ccitt(&sector[..n - 2]);
    sector[n - 2..].copy_from_slice(&c.to_be_bytes());
}

/// What a button does in onboard mode.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Binding {
    /// Mouse buttons bitmask (bit 0 = left).
    Mouse { buttons: u16 },
    /// Keyboard: HID modifier bitmask + HID usage of one key.
    Key { modifiers: u8, key: u8 },
    /// Consumer control usage (media keys).
    Consumer { usage: u16 },
    /// Logitech special function (DPI cycle, profile switch, G-shift...).
    Special { code: u8 },
    /// Macro stored in onboard memory.
    /// `offset` keeps both bytes after the page, so a binding we do not change is written back
    /// exactly as read.
    Macro { page: u8, offset: u16 },
    Disabled,
    Unknown { raw: [u8; 4] },
}

impl Binding {
    pub fn decode(b: [u8; 4]) -> Binding {
        match b[0] {
            0x80 => match b[1] {
                0x01 => Binding::Mouse { buttons: u16::from_be_bytes([b[2], b[3]]) },
                0x02 => Binding::Key { modifiers: b[2], key: b[3] },
                0x03 => Binding::Consumer { usage: u16::from_be_bytes([b[2], b[3]]) },
                _ => Binding::Unknown { raw: b },
            },
            0x90 => Binding::Special { code: b[1] },
            // Type 0x00 is a macro reference (all zero = macro at page 0, not "disabled").
            0x00 => Binding::Macro { page: b[1], offset: u16::from_be_bytes([b[2], b[3]]) },
            0xFF => Binding::Disabled,
            _ => Binding::Unknown { raw: b },
        }
    }

    /// Bytes for the profile sector. Macros are never encoded by us.
    pub fn encode(&self) -> Option<[u8; 4]> {
        Some(match *self {
            Binding::Mouse { buttons } => {
                let v = buttons.to_be_bytes();
                [0x80, 0x01, v[0], v[1]]
            }
            Binding::Key { modifiers, key } => [0x80, 0x02, modifiers, key],
            Binding::Consumer { usage } => {
                let v = usage.to_be_bytes();
                [0x80, 0x03, v[0], v[1]]
            }
            Binding::Special { code } => [0x90, code, 0x00, 0x00],
            Binding::Disabled => [0xFF, 0xFF, 0xFF, 0xFF],
            // A macro in onboard memory: [00, sector, offset (BE u16)].
            Binding::Macro { page, offset } => {
                let o = offset.to_be_bytes();
                [0x00, page, o[0], o[1]]
            }
            Binding::Unknown { .. } => return None,
        })
    }

    /// Parse with an explicit kind from the UI: "keys" always parses a key combination
    /// (so the arrow keys "Left"/"Right" never become mouse clicks); any other kind uses
    /// [`Binding::parse_spec`].
    pub fn parse_typed(kind: &str, value: &str) -> Result<Binding, String> {
        if kind == "keys" {
            let c = crate::keys::parse(value)?;
            return Ok(Binding::Key { modifiers: c.modifiers, key: c.key });
        }
        Binding::parse_spec(value)
    }

    /// Parse a user-facing spec: "left", "back", "dpi-up", "disabled", or a key combo "Ctrl+W".
    pub fn parse_spec(s: &str) -> Result<Binding, String> {
        let l = s.trim().to_lowercase();
        Ok(match l.as_str() {
            "left" | "左" => Binding::Mouse { buttons: 0x01 },
            "right" | "右" => Binding::Mouse { buttons: 0x02 },
            "middle" | "中" => Binding::Mouse { buttons: 0x04 },
            "back" | "戻る" => Binding::Mouse { buttons: 0x08 },
            "forward" | "進む" => Binding::Mouse { buttons: 0x10 },
            "disabled" | "無効" => Binding::Disabled,
            other => match special_by_id(other) {
                Some(code) => Binding::Special { code },
                None if MEDIA.iter().any(|m| m.1 == other) => Binding::Consumer { usage: MEDIA.iter().find(|m| m.1 == other).unwrap().0 },
                None => {
                    let c = crate::keys::parse(s)?;
                    Binding::Key { modifiers: c.modifiers, key: c.key }
                }
            },
        })
    }

    pub fn describe(&self) -> String {
        match self {
            Binding::Mouse { buttons } => {
                let names = ["左", "右", "中", "戻る", "進む"];
                let mut v = vec![];
                for (i, n) in names.iter().enumerate() {
                    if buttons & (1 << i) != 0 {
                        v.push(*n);
                    }
                }
                if v.is_empty() {
                    format!("マウス 0x{:04X}", buttons)
                } else {
                    format!("マウス {}", v.join("+"))
                }
            }
            Binding::Key { modifiers, key } => crate::keys::describe(*modifiers, *key),
            Binding::Consumer { usage } => match MEDIA.iter().find(|m| m.0 == *usage) {
                Some(m) => m.2.to_string(),
                None => format!("メディア 0x{:04X}", usage),
            },
            Binding::Special { code } => special_name(*code).map(String::from).unwrap_or(format!("特殊 0x{:02X}", code)),
            Binding::Macro { page, offset } => format!("マウスに保存したマクロ {}:{}", page, offset),
            Binding::Disabled => "無効".into(),
            Binding::Unknown { raw } => format!("不明 {:02X}{:02X}{:02X}{:02X}", raw[0], raw[1], raw[2], raw[3]),
        }
    }
}

/// Special function codes (checked against the G502 HERO factory layout:
/// G7 = DPI down 0x04, G8 = DPI up 0x03, G6 sniper = 0x07, G9 = profile cycle 0x0A).
pub const SPECIALS: &[(u8, &str, &str)] = &[
    (0x01, "wheel-left", "左チルト"),
    (0x02, "wheel-right", "右チルト"),
    (0x03, "dpi-up", "DPI 上げ"),
    (0x04, "dpi-down", "DPI 下げ"),
    (0x05, "dpi-cycle", "DPI 循環"),
    (0x06, "dpi-default", "DPI 既定"),
    (0x07, "dpi-shift", "DPI シフト"),
    (0x08, "profile-up", "プロファイル 次"),
    (0x09, "profile-down", "プロファイル 前"),
    (0x0A, "profile-cycle", "プロファイル 循環"),
    (0x0B, "g-shift", "G シフト"),
    (0x0C, "battery", "電池表示"),
];

/// Media keys a button can send (USB consumer usages): (usage, id, name).
pub const MEDIA: &[(u16, &str, &str)] = &[
    (0x00CD, "play-pause", "再生／一時停止"),
    (0x00B5, "next-track", "次の曲"),
    (0x00B6, "prev-track", "前の曲"),
    (0x00B7, "media-stop", "停止"),
    (0x00E2, "mute", "ミュート"),
    (0x00E9, "volume-up", "音量を上げる"),
    (0x00EA, "volume-down", "音量を下げる"),
];

pub fn special_name(code: u8) -> Option<&'static str> {
    SPECIALS.iter().find(|s| s.0 == code).map(|s| s.2)
}

pub fn special_by_id(id: &str) -> Option<u8> {
    SPECIALS.iter().find(|s| s.1.eq_ignore_ascii_case(id)).map(|s| s.0)
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Profile {
    pub report_rate_ms: u8,
    pub default_dpi_index: u8,
    pub switched_dpi_index: u8,
    pub dpi: Vec<u16>,
    pub buttons: Vec<Binding>,
    pub alt_buttons: Vec<Binding>,
    pub name: String,
}

impl Profile {
    /// Parse a profile sector. Fails if the CRC does not match.
    pub fn parse(sector: &[u8]) -> Result<Profile, String> {
        if sector.len() < 256 - 2 || sector.len() > 4096 {
            return Err(format!("セクターの大きさが想定外です（{} バイト）", sector.len()));
        }
        if !crc_ok(sector) {
            return Err(format!(
                "CRC が一致しません（計算 {:04X} / 保存 {:04X}）。データの並びの解釈が違う可能性があるため、書き込みません",
                crc_ccitt(&sector[..sector.len() - 2]),
                stored_crc(sector)
            ));
        }
        let dpi = (0..5)
            .map(|i| u16::from_le_bytes([sector[OFF_DPI + 2 * i], sector[OFF_DPI + 2 * i + 1]]))
            .collect();
        let bind = |off: usize| -> Vec<Binding> {
            (0..BUTTON_SLOTS)
                .map(|i| {
                    let o = off + 4 * i;
                    Binding::decode([sector[o], sector[o + 1], sector[o + 2], sector[o + 3]])
                })
                .collect()
        };
        let name_units: Vec<u16> = (0..24)
            .map(|i| u16::from_le_bytes([sector[OFF_NAME + 2 * i], sector[OFF_NAME + 2 * i + 1]]))
            .take_while(|&c| c != 0 && c != 0xFFFF)
            .collect();
        Ok(Profile {
            report_rate_ms: sector[OFF_REPORT_RATE],
            default_dpi_index: sector[OFF_DEFAULT_DPI],
            switched_dpi_index: sector[OFF_SWITCHED_DPI],
            dpi,
            buttons: bind(OFF_BUTTONS),
            alt_buttons: bind(OFF_ALT_BUTTONS),
            name: String::from_utf16_lossy(&name_units),
        })
    }
}

/// Change one button binding in a sector copy and fix the CRC.
/// One step of a macro the device plays by itself (onboard macro format 1, as libratbag,
/// cvuchener/hidpp and Deadband describe it; the last checked on a G502 X).
#[derive(Clone, Debug, PartialEq)]
pub enum MacroOp {
    /// Wait (ms).
    Delay(u16),
    /// A key: HID modifier bits and keyboard usage (0 = modifiers only).
    Key { down: bool, modifiers: u8, key: u8 },
    /// Mouse buttons (bit n-1 = button n).
    Mouse { down: bool, mask: u16 },
    /// A consumer-page usage (volume and such).
    Consumer { down: bool, usage: u16 },
}

/// The opcodes of a macro, ended by 0xFF. Long waits are split (at most 65535 ms each).
pub fn encode_macro(ops: &[MacroOp]) -> Vec<u8> {
    let mut out = vec![];
    for op in ops {
        match *op {
            MacroOp::Delay(ms) => {
                if ms > 0 {
                    out.push(0x40);
                    out.extend_from_slice(&ms.to_be_bytes());
                }
            }
            MacroOp::Key { down, modifiers, key } => out.extend_from_slice(&[if down { 0x43 } else { 0x44 }, modifiers, key]),
            MacroOp::Mouse { down, mask } => {
                out.push(if down { 0x41 } else { 0x42 });
                out.extend_from_slice(&mask.to_be_bytes());
            }
            MacroOp::Consumer { down, usage } => {
                out.push(if down { 0x45 } else { 0x46 });
                out.extend_from_slice(&usage.to_be_bytes());
            }
        }
    }
    out.push(0xFF);
    out
}

/// Read a macro back (to show it): None when it holds an opcode this does not know.
pub fn decode_macro(bytes: &[u8]) -> Option<Vec<MacroOp>> {
    let mut out = vec![];
    let mut i = 0;
    loop {
        let op = *bytes.get(i)?;
        let b = |k: usize| bytes.get(i + k).copied();
        let w = || Some(u16::from_be_bytes([b(1)?, b(2)?]));
        match op {
            0xFF => return Some(out),
            0x00 => {}
            0x40 => out.push(MacroOp::Delay(w()?)),
            0x41 | 0x42 => out.push(MacroOp::Mouse { down: op == 0x41, mask: w()? }),
            0x43 | 0x44 => out.push(MacroOp::Key { down: op == 0x43, modifiers: b(1)?, key: b(2)? }),
            0x45 | 0x46 => out.push(MacroOp::Consumer { down: op == 0x45, usage: w()? }),
            _ => return None,
        }
        // Operand length from the top bits: 0x00-family 1, 0x20 2, 0x40 3, 0x60 5 bytes.
        i += [1, 2, 3, 5][((op >> 5) & 3) as usize];
    }
}

/// A whole macro sector: the macro at the start, 0xFF everywhere else (no CRC: G HUB writes
/// macro sectors that way). None when it does not fit.
pub fn macro_sector_image(body: &[u8], size: usize) -> Option<Vec<u8>> {
    if body.len() > size {
        return None;
    }
    let mut s = vec![0xFF; size];
    s[..body.len()].copy_from_slice(body);
    Some(s)
}

pub fn patch_button(sector: &[u8], slot: usize, alt: bool, b: &Binding) -> Result<Vec<u8>, String> {
    Profile::parse(sector)?;
    if slot >= BUTTON_SLOTS {
        return Err(format!("ボタン番号 {} は範囲外です", slot));
    }
    let bytes = b.encode().ok_or("この割り当ては書き込めません")?;
    let mut out = sector.to_vec();
    let o = if alt { OFF_ALT_BUTTONS } else { OFF_BUTTONS } + 4 * slot;
    out[o..o + 4].copy_from_slice(&bytes);
    set_crc(&mut out);
    Ok(out)
}

/// Change the DPI list (up to 5 values, 0 = unused) and default index.
pub fn patch_dpi(sector: &[u8], dpi: &[u16], default_index: u8) -> Result<Vec<u8>, String> {
    Profile::parse(sector)?;
    if dpi.is_empty() || dpi.len() > 5 || default_index as usize >= dpi.len() {
        return Err("DPI は 1〜5 個、既定の番号はその範囲で指定してください".into());
    }
    if dpi.iter().any(|&d| !(50..=25600).contains(&d)) {
        return Err("DPI は 50〜25600 の範囲で指定してください".into());
    }
    let mut out = sector.to_vec();
    for i in 0..5 {
        let v = dpi.get(i).copied().unwrap_or(0).to_le_bytes();
        out[OFF_DPI + 2 * i..OFF_DPI + 2 * i + 2].copy_from_slice(&v);
    }
    out[OFF_DEFAULT_DPI] = default_index;
    // The DPI-shift (sniper) stage must point at a stage that still exists; if it no longer
    // does, use the lowest DPI.
    if out[OFF_SWITCHED_DPI] as usize >= dpi.len() {
        let lowest = dpi.iter().enumerate().min_by_key(|(_, d)| **d).map(|(i, _)| i).unwrap_or(0);
        out[OFF_SWITCHED_DPI] = lowest as u8;
    }
    set_crc(&mut out);
    Ok(out)
}

/// Offset of the two lighting blocks (11 bytes each) of a profile sector (libratbag format 1–3).
pub const OFF_LEDS: usize = 0xD0;
pub const LED_BLOCKS: usize = 2;

/// The light effect of one lighting block. Periods are in ms; intensity 1–100 (0 = default).
#[derive(Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Led {
    Off,
    Fixed { color: [u8; 3] },
    Breathing { color: [u8; 3], period: u16, intensity: u8 },
    Cycle { period: u16, intensity: u8 },
    /// An effect this tool does not edit (kept as is).
    Other { id: u8 },
}

impl Led {
    pub fn decode(b: &[u8]) -> Led {
        match b[0] {
            0x00 => Led::Off,
            0x01 => Led::Fixed { color: [b[1], b[2], b[3]] },
            0x0A => Led::Breathing { color: [b[1], b[2], b[3]], period: u16::from_be_bytes([b[4], b[5]]), intensity: b[7] },
            0x03 => Led::Cycle { period: u16::from_be_bytes([b[6], b[7]]), intensity: b[8] },
            id => Led::Other { id },
        }
    }

    pub fn encode(&self) -> Result<[u8; 11], String> {
        let mut b = [0u8; 11];
        let period = |p: u16| -> Result<[u8; 2], String> {
            if !(500..=20_000).contains(&p) {
                return Err("光り方の周期は 500〜20000 ms にしてください".into());
            }
            Ok(p.to_be_bytes())
        };
        let intensity = |i: u8| -> Result<u8, String> {
            if i > 100 {
                return Err("明るさは 0〜100 にしてください".into());
            }
            Ok(i)
        };
        match *self {
            Led::Off => {}
            Led::Fixed { color } => {
                b[0] = 0x01;
                b[1..4].copy_from_slice(&color);
            }
            Led::Breathing { color, period: p, intensity: i } => {
                b[0] = 0x0A;
                b[1..4].copy_from_slice(&color);
                b[4..6].copy_from_slice(&period(p)?);
                b[7] = intensity(i)?;
            }
            Led::Cycle { period: p, intensity: i } => {
                b[0] = 0x03;
                b[6..8].copy_from_slice(&period(p)?);
                b[8] = intensity(i)?;
            }
            Led::Other { .. } => return Err("この光り方は書き込めません".into()),
        }
        Ok(b)
    }
}

pub fn leds(sector: &[u8]) -> Vec<Led> {
    (0..LED_BLOCKS).map(|i| Led::decode(&sector[OFF_LEDS + 11 * i..OFF_LEDS + 11 * (i + 1)])).collect()
}

/// Change one lighting block in a sector copy and fix the CRC.
pub fn patch_led(sector: &[u8], block: usize, led: &Led) -> Result<Vec<u8>, String> {
    Profile::parse(sector)?;
    if block >= LED_BLOCKS {
        return Err(format!("ライト番号 {} は範囲外です", block));
    }
    let bytes = led.encode()?;
    let mut out = sector.to_vec();
    out[OFF_LEDS + 11 * block..OFF_LEDS + 11 * (block + 1)].copy_from_slice(&bytes);
    set_crc(&mut out);
    Ok(out)
}

/// One entry of the profile directory (sector 0).
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct DirEntry {
    pub sector: u16,
    pub enabled: bool,
}

/// Parse the profile directory: 4-byte entries until 0xFFFF.
/// Bindings of a factory (ROM) profile sector. ROM sectors carry no checksum, so this is only
/// for naming buttons by what they did out of the box, never for writing.
pub fn factory_bindings(sector: &[u8], count: usize) -> Vec<Binding> {
    (0..count.min(16))
        .map_while(|i| sector.get(OFF_BUTTONS + 4 * i..OFF_BUTTONS + 4 * i + 4))
        .map(|b| Binding::decode([b[0], b[1], b[2], b[3]]))
        .collect()
}

pub fn parse_directory(sector: &[u8]) -> Vec<DirEntry> {
    let mut out = vec![];
    for c in sector.chunks(4) {
        if c.len() < 4 {
            break;
        }
        let s = u16::from_be_bytes([c[0], c[1]]);
        if s == 0xFFFF || s == 0 {
            break;
        }
        out.push(DirEntry { sector: s, enabled: c[2] != 0 });
    }
    out
}

/// One button in a migration preview.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct MigrateRow {
    pub button: usize,
    /// false = the normal layer, true = while G-shift is held.
    pub shift: bool,
    /// What the button does now on the target.
    pub before: String,
    /// What it will do after the migration (same as before when skipped).
    pub after: String,
    /// Why the button is left as it is, if it is.
    pub skipped: Option<String>,
    /// Whether the stored binding changes (two bindings can share a label, e.g. left and
    /// right Alt).
    pub changed: bool,
}

/// Everything a migration would change, shown before anything is written.
#[derive(Serialize, Debug, Clone)]
pub struct MigratePlan {
    #[serde(skip)]
    pub sector: Vec<u8>,
    pub rows: Vec<MigrateRow>,
    /// DPI stages and the default / shift stage, before and after ("" when DPI is not copied).
    pub dpi_before: String,
    pub dpi_after: String,
    /// Fingerprints of the two sectors the plan was made from. Applying checks them again, so
    /// a profile changed after the preview is not written blindly.
    pub source_hash: String,
    pub target_hash: String,
}

/// A short fingerprint of a sector (FNV-1a 64).
pub fn fingerprint(b: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for x in b {
        h ^= *x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:016X}", h)
}

fn describe_dpi(p: &Profile) -> String {
    let used: Vec<String> = p.dpi.iter().filter(|d| **d != 0 && **d != 0xFFFF).map(|d| d.to_string()).collect();
    format!("{}・既定 {}・シフト {}", used.join(" / "), p.default_dpi_index as usize + 1, p.switched_dpi_index as usize + 1)
}

/// Copy button bindings (both layers) and optionally DPI from the profile sector `src` of the
/// old mouse onto the profile sector `dst` of the new one, by button number. `basic_only`
/// copies only the first five buttons (left, right, middle, back, forward: the same numbers on
/// Logitech mice). The caller checks that both sectors use a verified layout. Nothing is
/// written here.
pub fn migrate(src: &[u8], dst: &[u8], src_count: usize, dst_count: usize, basic_only: bool, dpi: bool) -> Result<MigratePlan, String> {
    let from = Profile::parse(src).map_err(|m| format!("元のプロファイル：{}", m))?;
    let to = Profile::parse(dst).map_err(|m| format!("移す先のプロファイル：{}", m))?;
    let mut out = dst.to_vec();
    let mut rows = vec![];
    for shift in [false, true] {
        let (src_b, dst_b) = if shift { (&from.alt_buttons, &to.alt_buttons) } else { (&from.buttons, &to.buttons) };
        for i in 0..dst_count.min(BUTTON_SLOTS) {
            let before = dst_b[i].describe();
            let skip = |why: &str| MigrateRow { button: i, shift, before: before.clone(), after: before.clone(), skipped: Some(why.into()), changed: false };
            if i >= src_count {
                rows.push(skip("元のマウスにないボタン"));
                continue;
            }
            if basic_only && i >= 5 {
                rows.push(skip("基本の 5 個だけを移す設定"));
                continue;
            }
            let b = &src_b[i];
            match b {
                // A macro points into the old mouse's memory; unknown data cannot be judged.
                Binding::Macro { .. } => rows.push(skip("マクロは移せません")),
                Binding::Unknown { .. } => rows.push(skip("内容を解釈できない割り当て")),
                // Same binding: keep the target's bytes (two encodings can decode alike).
                _ if b == &dst_b[i] => rows.push(MigrateRow { button: i, shift, before: before.clone(), after: before, skipped: None, changed: false }),
                _ => {
                    out = patch_button(&out, i, shift, b)?;
                    let changed = true;
                    let mut after = b.describe();
                    if changed && after == before {
                        after.push_str("・中身が違う");
                    }
                    rows.push(MigrateRow { button: i, shift, before, after, skipped: None, changed });
                }
            }
        }
    }
    let (mut dpi_before, mut dpi_after) = (String::new(), String::new());
    if dpi {
        let used: Vec<(usize, u16)> = from.dpi.iter().copied().enumerate().filter(|(_, d)| *d != 0 && *d != 0xFFFF).collect();
        if !used.is_empty() {
            // Stage numbers are positions in the compacted list.
            let pos = |idx: u8| used.iter().position(|(i, _)| *i == idx as usize);
            let def = pos(from.default_dpi_index).unwrap_or(0) as u8;
            let list: Vec<u16> = used.iter().map(|(_, d)| *d).collect();
            out = patch_dpi(&out, &list, def)?;
            if let Some(sh) = pos(from.switched_dpi_index) {
                out[OFF_SWITCHED_DPI] = sh as u8;
                set_crc(&mut out);
            }
            dpi_before = describe_dpi(&to);
            dpi_after = describe_dpi(&Profile::parse(&out)?);
        }
    }
    Ok(MigratePlan { sector: out, rows, dpi_before, dpi_after, source_hash: fingerprint(src), target_hash: fingerprint(dst) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn onboard_macros_encode_like_the_known_ones() {
        // libratbag #1862 (a G502 HERO's macro): 2, 300 ms, release, 1 s, 6, 300 ms, release.
        let k = |down, key| MacroOp::Key { down, modifiers: 0, key };
        let ops = vec![k(true, 0x1F), MacroOp::Delay(300), k(false, 0x1F), MacroOp::Delay(1000), k(true, 0x23), MacroOp::Delay(300), k(false, 0x23)];
        let b = encode_macro(&ops);
        let hex: String = b.iter().map(|x| format!("{:02X}", x)).collect();
        assert_eq!(hex, "43001F40012C44001F4003E843002340012C440023FF");
        assert_eq!(decode_macro(&b), Some(ops));
        // Modifiers alone, mouse buttons, media keys; a zero wait is not written.
        let more = vec![MacroOp::Key { down: true, modifiers: 0x02, key: 0 }, MacroOp::Delay(0), MacroOp::Mouse { down: true, mask: 1 }, MacroOp::Consumer { down: false, usage: 0xE9 }];
        let b = encode_macro(&more);
        assert_eq!(b, vec![0x43, 0x02, 0x00, 0x41, 0x00, 0x01, 0x46, 0x00, 0xE9, 0xFF]);
        let img = macro_sector_image(&b, 255).unwrap();
        assert_eq!(img.len(), 255);
        assert!(img[b.len()..].iter().all(|x| *x == 0xFF));
        assert!(macro_sector_image(&[0; 300], 255).is_none());
        assert_eq!(decode_macro(&[0x99]), None);
    }

    #[test]
    fn media_keys_are_consumer_bindings() {
        assert_eq!(Binding::parse_spec("play-pause").unwrap(), Binding::Consumer { usage: 0x00CD });
        assert_eq!(Binding::parse_spec("volume-down").unwrap().encode(), Some([0x80, 0x03, 0x00, 0xEA]));
        assert_eq!(Binding::Consumer { usage: 0x00E9 }.describe(), "音量を上げる");
    }

    #[test]
    fn light_effects_round_trip_with_the_layout_seen_on_a_g502_hero() {
        // Bytes read from a G502 HERO (breathing 00DCFF 8 s; cycle 8 s).
        let br = [0x0A, 0x00, 0xDC, 0xFF, 0x1F, 0x40, 0, 0, 0, 0, 0];
        let cy = [0x03, 0, 0, 0, 0, 0, 0x1F, 0x40, 0, 0, 0];
        assert_eq!(Led::decode(&br), Led::Breathing { color: [0, 0xDC, 0xFF], period: 8000, intensity: 0 });
        assert_eq!(Led::decode(&cy), Led::Cycle { period: 8000, intensity: 0 });
        assert_eq!(Led::decode(&br).encode().unwrap(), br);
        assert_eq!(Led::decode(&cy).encode().unwrap(), cy);
        assert!(Led::Cycle { period: 100, intensity: 0 }.encode().is_err());
        assert!(Led::Other { id: 4 }.encode().is_err());
    }

    #[test]
    fn migrate_copies_by_number_and_skips_macros() {
        let mut a = sample_sector();
        a = patch_button(&a, 3, false, &Binding::Key { modifiers: 1, key: 0x1A }).unwrap();
        a = patch_button(&a, 6, false, &Binding::Special { code: 3 }).unwrap();
        a = patch_dpi(&a, &[400, 1600], 1).unwrap();
        let b = sample_sector();
        let plan = migrate(&a, &b, 11, 9, false, true).unwrap();
        let (out, rows) = (plan.sector, plan.rows);
        let p = Profile::parse(&out).unwrap();
        assert_eq!(p.buttons[3], Binding::Key { modifiers: 1, key: 0x1A });
        assert_eq!(p.buttons[6], Binding::Special { code: 3 });
        assert_eq!((p.dpi[0], p.dpi[1], p.default_dpi_index), (400, 1600, 1));
        assert_eq!(rows.len(), 18, "both layers");
        assert!(!plan.dpi_after.is_empty());
        let plan2 = migrate(&a, &b, 11, 9, true, false).unwrap();
        assert_eq!(Profile::parse(&plan2.sector).unwrap().buttons[6], Profile::parse(&b).unwrap().buttons[6]);
        assert!(plan2.rows[6].skipped.is_some());
        assert!(plan2.dpi_after.is_empty());
        // The shift stage follows its DPI value into the compacted list.
        let mut c = patch_dpi(&sample_sector(), &[400, 800, 1600], 0).unwrap();
        c[3..5].copy_from_slice(&0u16.to_le_bytes()); // stage 1 unused
        c[OFF_SWITCHED_DPI] = 2;
        set_crc(&mut c);
        let p3 = Profile::parse(&migrate(&c, &b, 11, 9, false, true).unwrap().sector).unwrap();
        assert_eq!((p3.dpi[0], p3.dpi[1], p3.switched_dpi_index), (800, 1600, 1));
    }

    fn sample_sector() -> Vec<u8> {
        let mut s = vec![0xFFu8; 255];
        s[0] = 1;
        s[1] = 1;
        s[2] = 0;
        for (i, d) in [800u16, 1600, 3200, 0, 0].iter().enumerate() {
            s[3 + 2 * i..5 + 2 * i].copy_from_slice(&d.to_le_bytes());
        }
        for i in 0..16 {
            s[32 + 4 * i..36 + 4 * i].copy_from_slice(&[0x80, 0x01, 0x00, 1 << (i % 5)]);
        }
        set_crc(&mut s);
        s
    }

    #[test]
    fn crc_known_value() {
        // CRC-CCITT (FFFF) of "123456789" is 0x29B1.
        assert_eq!(crc_ccitt(b"123456789"), 0x29B1);
    }

    #[test]
    fn parse_and_patch() {
        let s = sample_sector();
        let p = Profile::parse(&s).unwrap();
        assert_eq!(p.dpi[1], 1600);
        let ctrl_w = Binding::Key { modifiers: 0x01, key: 0x1A };
        let s2 = patch_button(&s, 3, false, &ctrl_w).unwrap();
        assert!(crc_ok(&s2));
        assert_eq!(Profile::parse(&s2).unwrap().buttons[3], ctrl_w);
        // Everything except the 4 binding bytes and the CRC is unchanged.
        let diff: Vec<usize> = (0..s.len()).filter(|&i| s[i] != s2[i]).collect();
        assert!(diff.iter().all(|&i| (44..48).contains(&i) || i >= s.len() - 2), "{:?}", diff);
        let mut bad = s.clone();
        bad[10] ^= 1;
        assert!(Profile::parse(&bad).is_err());
        assert!(patch_button(&bad, 0, false, &ctrl_w).is_err());
    }

    #[test]
    fn binding_roundtrip() {
        for b in [
            Binding::Mouse { buttons: 0x0008 },
            Binding::Key { modifiers: 0x05, key: 0x04 },
            Binding::Consumer { usage: 0x00CD },
            Binding::Special { code: 0x03 },
            Binding::Disabled,
        ] {
            assert_eq!(Binding::decode(b.encode().unwrap()), b);
        }
    }

    #[test]
    fn disabled_is_ff_and_zero_is_macro() {
        assert_eq!(Binding::Disabled.encode().unwrap(), [0xFF; 4]);
        assert_eq!(Binding::decode([0, 0, 0, 0]), Binding::Macro { page: 0, offset: 0 });
        // A macro in sector 6 at its start, as G HUB and Deadband point at one.
        assert_eq!(Binding::Macro { page: 6, offset: 0 }.encode(), Some([0x00, 0x06, 0x00, 0x00]));
        // Both bytes after the page come back as they were.
        assert_eq!(Binding::decode([0x00, 0x06, 0x01, 0x20]), Binding::Macro { page: 6, offset: 0x0120 });
        assert_eq!(Binding::Macro { page: 6, offset: 0x0120 }.encode(), Some([0x00, 0x06, 0x01, 0x20]));
    }

    #[test]
    fn typed_keys_never_become_mouse_buttons() {
        assert_eq!(Binding::parse_typed("keys", "Left").unwrap(), Binding::Key { modifiers: 0, key: 0x50 });
        assert_eq!(Binding::parse_typed("spec", "left").unwrap(), Binding::Mouse { buttons: 1 });
    }

    #[test]
    fn dpi_shift_stage_stays_valid() {
        let mut s = sample_sector();
        s[OFF_SWITCHED_DPI] = 2; // points at 3200
        set_crc(&mut s);
        let out = patch_dpi(&s, &[1600, 400], 0).unwrap();
        assert_eq!(out[OFF_SWITCHED_DPI], 1); // moved to the lowest remaining stage (400)
        assert!(crc_ok(&out));
    }

    #[test]
    fn dpi_patch_validates() {
        let s = sample_sector();
        assert!(patch_dpi(&s, &[400, 800], 1).is_ok());
        assert!(patch_dpi(&s, &[400, 800], 2).is_err());
        assert!(patch_dpi(&s, &[30000], 0).is_err());
    }

    #[test]
    fn factory_bindings_name_buttons_without_a_checksum() {
        // G502 HERO ROM profile 1 (sector 0x0101): no CRC (FFFF), buttons from offset 32.
        let mut rom = vec![0xFFu8; 256];
        for (i, b) in [[0x80, 1, 0, 1], [0x80, 1, 0, 2], [0x90, 7, 0, 0], [0x90, 4, 0, 0]].iter().enumerate() {
            rom[OFF_BUTTONS + 4 * i..OFF_BUTTONS + 4 * i + 4].copy_from_slice(b);
        }
        assert!(Profile::parse(&rom).is_err(), "ROM sectors fail the checksum");
        let f = factory_bindings(&rom, 4);
        assert_eq!(f[0], Binding::Mouse { buttons: 1 });
        assert_eq!(f[1], Binding::Mouse { buttons: 2 });
        assert_eq!(f[2], Binding::Special { code: 7 });
        assert_eq!(f[3], Binding::Special { code: 4 });
        assert_eq!(factory_bindings(&rom[..40], 11).len(), 2, "a short sector stops at its end");
    }
}
