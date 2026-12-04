//! Key assignments kept by the keyboard itself (feature 0x1B05), as G HUB sets them.
//!
//! Found on a G515 RAPID TKL (JIS), checked key by key on the real keyboard:
//! the assignments are a ProfileManagement 0x8101 file of feature 0x1B05:
//! `count u16` + `count × [key, 01, 00, 80 00 F M, 80 P U U]`, sorted by key number.
//! - key: the keyboard's key number, the same as for actuation (0x1B08).
//! - `80 00 F M`: modifiers. M is the USB modifier byte (bit 0 = left Ctrl ... bit 7 = right
//!   Win); F = 0x40 when the key becomes these modifiers only.
//! - `80 P U U`: what the key sends: P = 02 keyboard (U = USB usage), 03 consumer (volume and
//!   such), 00 nothing.
//! Entries out of order are not found (the keyboard searches them as sorted).
//!
//! Like actuation, the PC sends the file live (live file 1, not stored): it lasts until the
//! keyboard is replugged, and the stored file (G HUB's) is applied again to undo it.

use anyhow::{bail, Result};
use std::collections::BTreeMap;

pub const FEATURE: u16 = 0x1B05;

/// Models whose key numbers were checked key by key (G515 RAPID TKL, Japanese, wired).
pub const VERIFIED_MODELS: &[&str] = &["C363"];

/// Keys pressed to check a keyboard's key numbers (settings window: 確かめる): each is sent as
/// the number-pad key next to it, which nothing else is expected to send. Spread over the
/// keyboard: a letter, a modifier, Enter, an F key, PrintScreen.
pub const CHECK_KEYS: &[(&str, &str)] =
    &[("KeyA", "Numpad1"), ("ShiftLeft", "Numpad2"), ("Enter", "Numpad3"), ("F1", "Numpad4"), ("PrintScreen", "Numpad5")];

/// Logitech control ids (CIDs) of keyboard keys. A keyboard lists its keys by CID (HID++
/// 0x1B10), and a key's place in that list is its key number; the CIDs are the same on every
/// model (they match Solaar's table: F1 0x00F6, Tab 0x010C, Standard_Key_A 0x0122 ...), the
/// order is not. Read from a G515 RAPID TKL (Japanese). Not here: 0x017D (listed for both
/// ScrollLock and かな there), 0x011E / 0x0169 (Backslash, see `code_index`), and keys that
/// keyboard does not have (number pad, ISO keys): those are learned per model by pressing them.
const CID_CODES: &[(u16, &str)] = &[
    (0x004C, "PrintScreen"), (0x004D, "Pause"), (0x004F, "ContextMenu"), (0x00EB, "ArrowRight"), (0x00EC, "ArrowLeft"),
    (0x00EF, "F2"), (0x00F0, "F3"), (0x00F1, "F4"), (0x00F2, "F5"), (0x00F3, "F6"), (0x00F4, "F7"), (0x00F5, "F8"),
    (0x00F6, "F1"), (0x010B, "Backquote"), (0x010C, "Tab"), (0x010D, "CapsLock"), (0x010E, "ShiftLeft"),
    (0x010F, "ControlLeft"), (0x0114, "ControlRight"), (0x0115, "ShiftRight"), (0x0116, "Insert"), (0x0117, "Delete"),
    (0x0118, "Home"), (0x0119, "End"), (0x011A, "PageUp"), (0x011B, "PageDown"), (0x0122, "KeyA"), (0x0123, "KeyB"),
    (0x0124, "KeyC"), (0x0125, "KeyD"), (0x0126, "KeyE"), (0x0127, "KeyF"), (0x0128, "KeyG"), (0x0129, "KeyH"),
    (0x012A, "KeyI"), (0x012B, "KeyJ"), (0x012C, "KeyK"), (0x012D, "KeyL"), (0x012E, "KeyM"), (0x012F, "KeyN"),
    (0x0130, "KeyO"), (0x0131, "KeyP"), (0x0132, "KeyQ"), (0x0133, "KeyR"), (0x0134, "KeyS"), (0x0135, "KeyT"),
    (0x0136, "KeyU"), (0x0137, "KeyV"), (0x0138, "KeyW"), (0x0139, "KeyX"), (0x013A, "KeyY"), (0x013B, "KeyZ"),
    (0x0142, "Digit0"), (0x0143, "Digit1"), (0x0144, "Digit2"), (0x0145, "Digit3"), (0x0146, "Digit4"),
    (0x0147, "Digit5"), (0x0148, "Digit6"), (0x0149, "Digit7"), (0x014A, "Digit8"), (0x014B, "Digit9"),
    (0x014C, "Escape"), (0x014D, "F9"), (0x014E, "F10"), (0x014F, "F11"), (0x0150, "F12"), (0x0151, "ArrowUp"),
    (0x0152, "ArrowDown"), (0x0153, "Equal"), (0x0155, "Enter"), (0x0156, "Backspace"), (0x0158, "Minus"),
    (0x015A, "BracketLeft"), (0x015B, "BracketRight"), (0x015C, "Semicolon"), (0x015D, "Quote"), (0x015E, "Slash"),
    (0x015F, "Period"), (0x0160, "Comma"), (0x0161, "Space"), (0x017C, "IntlRo"), (0x017E, "IntlYen"),
    (0x017F, "Convert"), (0x0180, "NonConvert"), (0x018B, "AltLeft"), (0x018C, "MetaLeft"), (0x018D, "AltRight"),
];

/// What each key code is on a keyboard: its key number, from its control list (`list[n]` =
/// CID of key number n). `jis`: a Japanese keyboard, where the key Windows calls Backslash (next
/// to Enter) is the one listed as 0x0169; elsewhere it is 0x011E.
pub fn code_index(list: &[u16], jis: bool) -> BTreeMap<String, u8> {
    let mut m = BTreeMap::new();
    for (n, cid) in list.iter().enumerate().take(256) {
        if let Some(c) = CID_CODES.iter().find(|c| c.0 == *cid) {
            m.entry(c.1.to_string()).or_insert(n as u8);
        }
    }
    let backslash = if jis { 0x0169 } else { 0x011E };
    if let Some(n) = list.iter().position(|c| *c == backslash) {
        m.insert("Backslash".to_string(), n as u8);
    }
    m
}

/// The key numbers of the checked models' own table (KEY_ZONES), by key code.
pub fn static_index(jis: bool) -> BTreeMap<String, u8> {
    let codes = (b'A'..=b'Z').map(|c| format!("Key{}", c as char))
        .chain("1234567890".chars().map(|d| format!("Digit{}", d)))
        .chain((1..=12).map(|n| format!("F{}", n)))
        .chain(CODES.iter().map(|c| c.0.to_string()))
        .chain(MODS.iter().map(|m| m.0.to_string()));
    codes.filter_map(|c| key_number_of_code(&c, jis).map(|n| (c, n))).collect()
}

/// Keys asked for when learning a keyboard's unknown key numbers, in the order of the keyboard.
pub const LEARN_CODES: &[&str] = &[
    "ScrollLock", "MetaRight", "ContextMenu", "IntlBackslash", "IntlRo", "IntlYen", "Convert", "NonConvert", "KanaMode",
    "NumLock", "NumpadDivide", "NumpadMultiply", "NumpadSubtract", "Numpad7", "Numpad8", "Numpad9", "NumpadAdd",
    "Numpad4", "Numpad5", "Numpad6", "Numpad1", "Numpad2", "Numpad3", "NumpadEnter", "Numpad0", "NumpadDecimal",
];

/// Key numbers in `list` that no key code is known for.
pub fn unknown_numbers(list: &[u16], known: &BTreeMap<String, u8>) -> Vec<u8> {
    let have: std::collections::BTreeSet<u8> = known.values().copied().collect();
    list.iter().enumerate().take(256).filter(|(n, c)| **c != 0 && !have.contains(&(*n as u8))).map(|(n, _)| n as u8).collect()
}

/// While learning: each unknown key number sends its own letter or digit, so the key pressed
/// tells its number. Returns the file and (code sent -> key number); at most 36 numbers.
pub fn learn_file(unknown: &[u8]) -> (Vec<u8>, BTreeMap<String, u8>) {
    let targets: Vec<String> = (b'A'..=b'Z').map(|c| format!("Key{}", c as char)).chain("1234567890".chars().map(|d| format!("Digit{}", d))).collect();
    let pairs: BTreeMap<String, u8> = targets.into_iter().zip(unknown.iter().copied()).collect();
    let m: BTreeMap<String, String> = pairs.iter().map(|(t, n)| (format!("{:02x}", n), t.clone())).collect();
    (file_bytes(&m).unwrap_or_default(), pairs)
}

/// The assignment file for the check, with this keyboard's key numbers (None: a check key
/// has no known number).
pub fn check_file(index: &BTreeMap<String, u8>) -> Option<Vec<u8>> {
    let mut m = BTreeMap::new();
    for (k, t) in CHECK_KEYS {
        m.insert(format!("{:02x}", index.get(*k)?), t.to_string());
    }
    file_bytes(&m).ok()
}

/// Whether swaps may go into a keyboard of these model ids.
pub fn verified(model_ids: &[String], checked_here: &[String]) -> bool {
    model_ids.iter().any(|m| VERIFIED_MODELS.iter().any(|v| v.eq_ignore_ascii_case(m)) || checked_here.iter().any(|v| v.eq_ignore_ascii_case(m)))
}

/// Turns a key off.
pub const DISABLED: &str = "Disabled";

/// Physical keys by their `KeyboardEvent.code`, with their USB usage (keyboard page).
const CODES: &[(&str, u8)] = &[
    ("Enter", 0x28), ("Escape", 0x29), ("Backspace", 0x2A), ("Tab", 0x2B), ("Space", 0x2C), ("Minus", 0x2D), ("Equal", 0x2E),
    ("BracketLeft", 0x2F), ("BracketRight", 0x30), ("Backslash", 0x31), ("Semicolon", 0x33), ("Quote", 0x34), ("Backquote", 0x35),
    ("Comma", 0x36), ("Period", 0x37), ("Slash", 0x38), ("CapsLock", 0x39), ("PrintScreen", 0x46), ("ScrollLock", 0x47),
    ("Pause", 0x48), ("Insert", 0x49), ("Home", 0x4A), ("PageUp", 0x4B), ("Delete", 0x4C), ("End", 0x4D), ("PageDown", 0x4E),
    ("ArrowRight", 0x4F), ("ArrowLeft", 0x50), ("ArrowDown", 0x51), ("ArrowUp", 0x52), ("NumLock", 0x53), ("NumpadDivide", 0x54),
    ("NumpadMultiply", 0x55), ("NumpadSubtract", 0x56), ("NumpadAdd", 0x57), ("NumpadEnter", 0x58), ("NumpadDecimal", 0x63),
    ("IntlBackslash", 0x64), ("ContextMenu", 0x65), ("IntlRo", 0x87), ("KanaMode", 0x88), ("IntlYen", 0x89), ("Convert", 0x8A),
    ("NonConvert", 0x8B),
];

/// Modifier keys and their bit in the USB modifier byte.
const MODS: &[(&str, u8)] = &[
    ("ControlLeft", 0x01), ("ShiftLeft", 0x02), ("AltLeft", 0x04), ("MetaLeft", 0x08),
    ("ControlRight", 0x10), ("ShiftRight", 0x20), ("AltRight", 0x40), ("MetaRight", 0x80),
];

/// Media keys (consumer page usages).
const MEDIA: &[(&str, u16)] = &[
    ("AudioVolumeUp", 0xE9), ("AudioVolumeDown", 0xEA), ("AudioVolumeMute", 0xE2), ("MediaPlayPause", 0xCD),
    ("MediaTrackNext", 0xB5), ("MediaTrackPrevious", 0xB6), ("MediaStop", 0xB7),
];

/// The USB usage of a key code (letters, digits, F keys and the table above).
fn usage(code: &str) -> Option<u8> {
    if let Some(c) = code.strip_prefix("Key").filter(|c| c.len() == 1).and_then(|c| c.chars().next()).filter(|c| c.is_ascii_uppercase()) {
        return Some(0x04 + (c as u8 - b'A'));
    }
    if let Some(d) = code.strip_prefix("Digit").filter(|c| c.len() == 1).and_then(|c| c.chars().next()).filter(|c| c.is_ascii_digit()) {
        return Some(if d == '0' { 0x27 } else { 0x1E + (d as u8 - b'1') });
    }
    if let Some(d) = code.strip_prefix("Numpad").filter(|c| c.len() == 1).and_then(|c| c.chars().next()).filter(|c| c.is_ascii_digit()) {
        return Some(if d == '0' { 0x62 } else { 0x59 + (d as u8 - b'1') });
    }
    if let Some(n) = code.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
        return match n {
            1..=12 => Some(0x3A + n - 1),
            13..=24 => Some(0x68 + n - 13),
            _ => None,
        };
    }
    CODES.iter().find(|c| c.0 == code).map(|c| c.1)
}

/// The USB usage of a physical key (`KeyboardEvent.code`), modifiers included (0xE0..).
pub fn usage_of_code(code: &str) -> Option<u8> {
    match MODS.iter().position(|m| m.0 == code) {
        Some(i) => Some(0xE0 + i as u8),
        None => usage(code),
    }
}

/// The key code of a USB usage (the reverse of `usage_of_code`).
pub fn code_of_usage(u: u8) -> Option<String> {
    target_codes().into_iter().find(|c| usage_of_code(c) == Some(u))
}

/// Every key code a key can be turned into, for the settings window: keys, then modifiers,
/// then media keys.
pub fn target_codes() -> Vec<String> {
    let mut out: Vec<String> = (b'A'..=b'Z').map(|c| format!("Key{}", c as char)).collect();
    out.extend("1234567890".chars().map(|d| format!("Digit{}", d)));
    out.extend((1..=24).map(|n| format!("F{}", n)));
    out.extend(CODES.iter().map(|c| c.0.to_string()));
    out.extend("1234567890".chars().map(|d| format!("Numpad{}", d)));
    out.extend(MODS.iter().map(|m| m.0.to_string()));
    out.extend(MEDIA.iter().map(|m| m.0.to_string()));
    out
}

/// The 8 bytes after `[key, 01, 00]` for a target: "Disabled", a key ("KeyZ"), modifiers only
/// ("ShiftLeft"), a combination ("ControlLeft+KeyC") or a media key ("AudioVolumeUp").
pub fn target_bytes(spec: &str) -> Result<[u8; 8]> {
    if spec == DISABLED {
        return Ok([0x80, 0, 0, 0, 0x80, 0, 0, 0]);
    }
    let parts: Vec<&str> = spec.split('+').map(str::trim).collect();
    let (last, mods) = parts.split_last().ok_or_else(|| anyhow::anyhow!("空の割り当て"))?;
    let mut bits = 0u8;
    for m in mods {
        let Some(b) = MODS.iter().find(|x| x.0 == *m) else { bail!("{} は修飾キーではありません（{}）", m, spec) };
        if bits & b.1 != 0 {
            bail!("{} が重なっています（{}）", m, spec);
        }
        bits |= b.1;
    }
    if let Some(b) = MODS.iter().find(|x| x.0 == *last) {
        if bits & b.1 != 0 {
            bail!("{} が重なっています（{}）", last, spec);
        }
        return Ok([0x80, 0, 0x40, bits | b.1, 0x80, 0, 0, 0]);
    }
    if let Some(m) = MEDIA.iter().find(|x| x.0 == *last) {
        if bits != 0 {
            bail!("メディアキーは修飾キーと組み合わせられません（{}）", spec);
        }
        let u = m.1.to_be_bytes();
        return Ok([0x80, 0, 0, 0, 0x80, 0x03, u[0], u[1]]);
    }
    let Some(u) = usage(last) else { bail!("知らないキーです：{}", last) };
    Ok([0x80, 0, 0, bits, 0x80, 0x02, 0, u])
}

/// Key numbers of the keyboard (as for actuation) and their lighting zone (USB usage - 3;
/// modifiers 104-111; the Japanese keys 99-103). Checked on a G515 (settings window: AN_ZONE).
const KEY_ZONES: &[(u8, u8)] = &[
    (0x00, 38), (0x0d, 50), (0x18, 42), (0x19, 43), (0x1a, 39), (0x1b, 40), (0x24, 54), (0x25, 105), (0x39, 44), (0x3a, 45),
    (0x3b, 46), (0x3c, 37), (0x3d, 49), (0x3e, 48), (0x37, 51), (0x3f, 52), (0x40, 53), (0x41, 109), (0x42, 104), (0x43, 107),
    (0x44, 106), (0x45, 41), (0x46, 110), (0x48, 98), (0x49, 108), (0x4a, 67), (0x4b, 68), (0x4c, 69), (0x4f, 70), (0x4e, 71),
    (0x4d, 72), (0x50, 73), (0x51, 74), (0x52, 75), (0x53, 79), (0x54, 76), (0x55, 78), (0x56, 77), (0x64, 101), (0x65, 47),
    (0x67, 99), (0x68, 103), (0x69, 102), (0x6a, 100),
    // F1-F12
    (0x01, 55), (0x02, 56), (0x03, 57), (0x04, 58), (0x05, 59), (0x06, 60), (0x07, 61), (0x08, 62), (0x09, 63), (0x0a, 64), (0x0b, 65), (0x0c, 66),
    // 1-9, 0
    (0x0e, 27), (0x0f, 28), (0x10, 29), (0x11, 30), (0x12, 31), (0x13, 32), (0x14, 33), (0x15, 34), (0x16, 35), (0x17, 36),
    // A-Z
    (0x23, 1), (0x34, 2), (0x28, 3), (0x21, 4), (0x1e, 5), (0x20, 6), (0x32, 7), (0x31, 8), (0x2c, 9), (0x30, 10), (0x2f, 11), (0x2e, 12),
    (0x36, 13), (0x35, 14), (0x2d, 15), (0x38, 16), (0x1c, 17), (0x1f, 18), (0x22, 19), (0x29, 20), (0x2b, 21), (0x33, 22), (0x1d, 23),
    (0x27, 24), (0x2a, 25), (0x26, 26),
];

/// The keyboard's key number for a physical key (`KeyboardEvent.code`). `jis`: the keyboard is
/// Japanese, where the key at the US backslash position is the one next to Enter (USB 0x32).
pub fn key_number_of_code(code: &str, jis: bool) -> Option<u8> {
    let zone = if let Some(i) = MODS.iter().position(|m| m.0 == code) {
        104 + i as u8
    } else {
        match (code, usage(code)?) {
            ("Backslash", _) if jis => 47,
            (_, u @ 0x04..=0x65) => u - 3,
            (_, u @ 0x87..=0x8B) => 99 + (u - 0x87),
            _ => return None,
        }
    };
    KEY_ZONES.iter().find(|k| k.1 == zone).map(|k| k.0)
}

/// The key number of a "1d"-style key.
pub fn key_number(k: &str) -> Result<u8> {
    u8::from_str_radix(k, 16).map_err(|_| anyhow::anyhow!("キーの番号が 16 進ではありません：{}", k))
}

/// The entries of an assignment file: (key number, the 10 bytes after it).
pub fn parse_file(f: &[u8]) -> Result<Vec<(u8, [u8; 10])>> {
    let n = u16::from_be_bytes([*f.first().unwrap_or(&0), *f.get(1).unwrap_or(&0)]) as usize;
    if f.len() != 2 + 11 * n {
        bail!("キーボードの割り当ての長さが想定と違います（{} 件・{} バイト）", n, f.len());
    }
    Ok(f[2..].chunks(11).map(|c| (c[0], c[1..11].try_into().unwrap())).collect())
}

/// `ours` laid over the keyboard's own file `base`: its other keys are kept.
pub fn overlay(base: &[u8], ours: &[u8]) -> Result<Vec<u8>> {
    let mut m: BTreeMap<u8, [u8; 10]> = parse_file(base)?.into_iter().collect();
    m.extend(parse_file(ours)?);
    let mut f = (m.len() as u16).to_be_bytes().to_vec();
    for (k, rest) in m {
        f.push(k);
        f.extend_from_slice(&rest);
    }
    Ok(f)
}

/// The file for a set of assignments (key number in hex -> target), sorted by key number.
pub fn file_bytes(map: &BTreeMap<String, String>) -> Result<Vec<u8>> {
    let mut ents: Vec<(u8, [u8; 8])> = vec![];
    for (k, t) in map {
        ents.push((key_number(k)?, target_bytes(t)?));
    }
    ents.sort_by_key(|e| e.0);
    if ents.windows(2).any(|w| w[0].0 == w[1].0) {
        bail!("同じキーが 2 回あります");
    }
    let mut f = (ents.len() as u16).to_be_bytes().to_vec();
    for (k, t) in ents {
        f.extend_from_slice(&[k, 0x01, 0x00]);
        f.extend_from_slice(&t);
    }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{:02X}", x)).collect()
    }

    /// The bytes checked on a G515 (and the file G HUB had stored on it).
    #[test]
    fn targets_match_the_keyboard() {
        assert_eq!(hex(&target_bytes("KeyY").unwrap()), "800000008002001C");
        assert_eq!(hex(&target_bytes("ShiftLeft").unwrap()), "8000400280000000");
        assert_eq!(hex(&target_bytes("AltLeft").unwrap()), "8000400480000000");
        assert_eq!(hex(&target_bytes("AudioVolumeDown").unwrap()), "80000000800300EA");
        assert_eq!(hex(&target_bytes("ControlLeft+KeyC").unwrap()), "8000000180020006");
        assert_eq!(hex(&target_bytes(DISABLED).unwrap()), "8000000080000000");
        assert_eq!(hex(&target_bytes("Convert").unwrap()), "800000008002008A");
        assert_eq!(hex(&target_bytes("Digit0").unwrap()), "8000000080020027");
        assert_eq!(hex(&target_bytes("F13").unwrap()), "8000000080020068");
        assert!(target_bytes("ShiftLeft+AudioVolumeUp").is_err());
        assert!(target_bytes("KeyA+KeyB").is_err());
        assert!(target_bytes("Nope").is_err());
    }

    #[test]
    fn key_numbers_match_the_g515() {
        for (code, n) in [("PrintScreen", 0x4a), ("Pause", 0x4c), ("KeyA", 0x23), ("Digit3", 0x10), ("Digit4", 0x11), ("Convert", 0x69),
            ("CapsLock", 0x24), ("ShiftLeft", 0x25), ("AltLeft", 0x44), ("ControlRight", 0x49), ("F1", 0x01), ("Backquote", 0x0d), ("IntlYen", 0x64)] {
            assert_eq!(key_number_of_code(code, true), Some(n), "{}", code);
        }
        assert_eq!(key_number_of_code("Backslash", true), Some(0x65));
        assert_eq!(key_number_of_code("Backslash", false), Some(0x3b));
        assert_eq!(key_number_of_code("Numpad1", true), None); // a TKL has none
        // Every number appears once.
        let mut ids: Vec<u8> = KEY_ZONES.iter().map(|k| k.0).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), KEY_ZONES.len());
    }

    /// The control list read from the G515 RAPID TKL (Japanese).
    fn g515_list() -> Vec<u16> {
        vec![
            0x014C, 0x00F6, 0x00EF, 0x00F0, 0x00F1, 0x00F2, 0x00F3, 0x00F4, 0x00F5, 0x014D, 0x014E, 0x014F, 0x0150, 0x010B, 0x0143, 0x0144,
            0x0145, 0x0146, 0x0147, 0x0148, 0x0149, 0x014A, 0x014B, 0x0142, 0x0158, 0x0153, 0x0156, 0x010C, 0x0132, 0x0138, 0x0126, 0x0133,
            0x0127, 0x0125, 0x0134, 0x0122, 0x010D, 0x010E, 0x013B, 0x0139, 0x0124, 0x0135, 0x013A, 0x0136, 0x012A, 0x0130, 0x012D, 0x012C,
            0x012B, 0x0129, 0x0128, 0x0137, 0x0123, 0x012F, 0x012E, 0x0160, 0x0131, 0x015A, 0x015B, 0x011E, 0x0155, 0x015D, 0x015C, 0x015F,
            0x015E, 0x0115, 0x010F, 0x018C, 0x018B, 0x0161, 0x018D, 0x0034, 0x004F, 0x0114, 0x004C, 0x017D, 0x004D, 0x011A, 0x0118, 0x0116,
            0x0117, 0x0119, 0x011B, 0x0151, 0x00EB, 0x0152, 0x00EC, 0x0185, 0x0184, 0x00E4, 0x00E5, 0x00E6, 0x00E7, 0x0000, 0x0000, 0x0000,
            0x0000, 0x0000, 0x0000, 0x0000, 0x017E, 0x0169, 0x016A, 0x017C, 0x0180, 0x017F, 0x017D, 0x0000, 0x0000, 0x0000, 0x0186, 0x0187,
        ]
    }

    #[test]
    fn the_control_list_gives_the_checked_key_numbers() {
        let list = g515_list();
        assert_eq!(list.len(), 0x70);
        let from_list = code_index(&list, true);
        let table = static_index(true);
        // Every key the list knows has the number the keyboard was checked with.
        for (code, n) in &from_list {
            assert_eq!(table.get(code), Some(n), "{}", code);
        }
        assert!(from_list.len() >= 85, "{}", from_list.len());
        assert_eq!(from_list.get("Backslash"), Some(&0x65));
        assert_eq!(code_index(&list, false).get("Backslash"), Some(&0x3b));
        // What is left to learn on it: ScrollLock and かな (one CID for both), Fn, media keys.
        let unknown = unknown_numbers(&list, &from_list);
        assert!(unknown.contains(&0x4b) && unknown.contains(&0x6a) && unknown.contains(&0x47), "{:?}", unknown);
        let (f, pairs) = learn_file(&unknown);
        assert_eq!(pairs.len(), unknown.len());
        assert_eq!(parse_file(&f).unwrap().len(), unknown.len());
    }

    #[test]
    fn check_file_covers_every_check_key() {
        let f = check_file(&static_index(true)).unwrap();
        assert_eq!(f.len(), 2 + 11 * CHECK_KEYS.len());
        assert_eq!(hex(&f[..2]), "0005");
        assert!(check_file(&BTreeMap::new()).is_none());
        assert!(verified(&["c363".into()], &[]));
        assert!(!verified(&["C999".into()], &[]));
        assert!(verified(&["C999".into()], &["c999".into()]));
    }

    #[test]
    fn file_is_sorted_like_g_hubs() {
        let m: BTreeMap<String, String> = [("4c", "AudioVolumeUp"), ("24", "KeyY"), ("4a", "AudioVolumeDown"), ("25", "ShiftLeft")]
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(
            hex(&file_bytes(&m).unwrap()),
            "0004240100800000008002001C25010080004002800000004A010080000000800300EA4C010080000000800300E9"
        );
        assert!(file_bytes(&[("zz".to_string(), "KeyA".to_string())].into_iter().collect()).is_err());
        assert_eq!(file_bytes(&BTreeMap::new()).unwrap(), vec![0, 0]);
        // Laid over G HUB's file: its volume keys stay, the key set here wins.
        let ours = file_bytes(&[("4a".to_string(), "KeyB".to_string()), ("23".to_string(), "KeyZ".to_string())].into_iter().collect()).unwrap();
        let g = file_bytes(&m).unwrap();
        assert_eq!(
            hex(&overlay(&g, &ours).unwrap()),
            "0005230100800000008002001D240100800000008002001C25010080004002800000004A010080000000800200054C010080000000800300E9"
        );
        assert!(overlay(&[0, 1, 2], &ours).is_err());
    }
}
