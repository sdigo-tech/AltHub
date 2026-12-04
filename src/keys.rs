//! Key names <-> HID usages (onboard bindings) and Windows virtual-key codes (SendInput).

/// HID modifier bits.
pub const MOD_LCTRL: u8 = 0x01;
pub const MOD_LSHIFT: u8 = 0x02;
pub const MOD_LALT: u8 = 0x04;
pub const MOD_LWIN: u8 = 0x08;

/// (name, HID usage, Windows VK)
const KEYS: &[(&str, u8, u16)] = &[
    ("A", 0x04, 0x41), ("B", 0x05, 0x42), ("C", 0x06, 0x43), ("D", 0x07, 0x44), ("E", 0x08, 0x45),
    ("F", 0x09, 0x46), ("G", 0x0A, 0x47), ("H", 0x0B, 0x48), ("I", 0x0C, 0x49), ("J", 0x0D, 0x4A),
    ("K", 0x0E, 0x4B), ("L", 0x0F, 0x4C), ("M", 0x10, 0x4D), ("N", 0x11, 0x4E), ("O", 0x12, 0x4F),
    ("P", 0x13, 0x50), ("Q", 0x14, 0x51), ("R", 0x15, 0x52), ("S", 0x16, 0x53), ("T", 0x17, 0x54),
    ("U", 0x18, 0x55), ("V", 0x19, 0x56), ("W", 0x1A, 0x57), ("X", 0x1B, 0x58), ("Y", 0x1C, 0x59),
    ("Z", 0x1D, 0x5A),
    ("1", 0x1E, 0x31), ("2", 0x1F, 0x32), ("3", 0x20, 0x33), ("4", 0x21, 0x34), ("5", 0x22, 0x35),
    ("6", 0x23, 0x36), ("7", 0x24, 0x37), ("8", 0x25, 0x38), ("9", 0x26, 0x39), ("0", 0x27, 0x30),
    ("Enter", 0x28, 0x0D), ("Esc", 0x29, 0x1B), ("Backspace", 0x2A, 0x08), ("Tab", 0x2B, 0x09),
    ("Space", 0x2C, 0x20), ("-", 0x2D, 0xBD), ("=", 0x2E, 0xBB), ("[", 0x2F, 0xDB), ("]", 0x30, 0xDD),
    ("\\", 0x31, 0xDC), (";", 0x33, 0xBA), ("'", 0x34, 0xDE), ("`", 0x35, 0xC0), (",", 0x36, 0xBC),
    (".", 0x37, 0xBE), ("/", 0x38, 0xBF), ("CapsLock", 0x39, 0x14),
    ("F1", 0x3A, 0x70), ("F2", 0x3B, 0x71), ("F3", 0x3C, 0x72), ("F4", 0x3D, 0x73), ("F5", 0x3E, 0x74),
    ("F6", 0x3F, 0x75), ("F7", 0x40, 0x76), ("F8", 0x41, 0x77), ("F9", 0x42, 0x78), ("F10", 0x43, 0x79),
    ("F11", 0x44, 0x7A), ("F12", 0x45, 0x7B),
    ("PrintScreen", 0x46, 0x2C), ("ScrollLock", 0x47, 0x91), ("Pause", 0x48, 0x13), ("Insert", 0x49, 0x2D),
    ("Home", 0x4A, 0x24), ("PageUp", 0x4B, 0x21), ("Delete", 0x4C, 0x2E), ("End", 0x4D, 0x23),
    ("PageDown", 0x4E, 0x22), ("Right", 0x4F, 0x27), ("Left", 0x50, 0x25), ("Down", 0x51, 0x28), ("Up", 0x52, 0x26),
    ("F13", 0x68, 0x7C), ("F14", 0x69, 0x7D), ("F15", 0x6A, 0x7E), ("F16", 0x6B, 0x7F), ("F17", 0x6C, 0x80),
    ("F18", 0x6D, 0x81), ("F19", 0x6E, 0x82), ("F20", 0x6F, 0x83), ("F21", 0x70, 0x84), ("F22", 0x71, 0x85),
    ("F23", 0x72, 0x86), ("F24", 0x73, 0x87),
    ("NumLock", 0x53, 0x90), ("NumDiv", 0x54, 0x6F), ("NumMul", 0x55, 0x6A), ("NumSub", 0x56, 0x6D),
    ("NumAdd", 0x57, 0x6B), ("Num1", 0x59, 0x61), ("Num2", 0x5A, 0x62), ("Num3", 0x5B, 0x63),
    ("Num4", 0x5C, 0x64), ("Num5", 0x5D, 0x65), ("Num6", 0x5E, 0x66), ("Num7", 0x5F, 0x67),
    ("Num8", 0x60, 0x68), ("Num9", 0x61, 0x69), ("Num0", 0x62, 0x60), ("NumDot", 0x63, 0x6E),
    ("Menu", 0x65, 0x5D),
    // Japanese keyboards.
    ("Ro", 0x87, 0xE2), ("Kana", 0x88, 0xF2), ("Convert", 0x8A, 0x1C), ("NonConvert", 0x8B, 0x1D),
];

const MODS: &[(&str, u8, u16)] = &[("Ctrl", MOD_LCTRL, 0x11), ("Shift", MOD_LSHIFT, 0x10), ("Alt", MOD_LALT, 0x12), ("Win", MOD_LWIN, 0x5B)];

pub fn describe(modifiers: u8, key: u8) -> String {
    let mut parts: Vec<String> = vec![];
    // Right-hand modifiers (bits 4..7) are shown like the left ones.
    let m = modifiers | (modifiers >> 4);
    for (n, bit, _) in MODS {
        if m & bit != 0 {
            parts.push((*n).into());
        }
    }
    if key != 0 {
        parts.push(KEYS.iter().find(|k| k.1 == key).map(|k| k.0.to_string()).unwrap_or(format!("0x{:02X}", key)));
    }
    if parts.is_empty() {
        "（なし）".into()
    } else {
        parts.join("+")
    }
}

/// A parsed key combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Combo {
    pub modifiers: u8,
    pub key: u8,
}

/// Parse "Ctrl+Shift+W" (case-insensitive). Exactly one non-modifier key.
pub fn parse(s: &str) -> Result<Combo, String> {
    let mut modifiers = 0u8;
    let mut key = None;
    for part in s.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        let alias = match part.to_ascii_lowercase().as_str() {
            "control" => "ctrl".to_string(),
            "esc" | "escape" => "esc".to_string(),
            "return" => "enter".to_string(),
            "del" => "delete".to_string(),
            "win" | "windows" | "meta" | "super" => "win".to_string(),
            other => other.to_string(),
        };
        if let Some(m) = MODS.iter().find(|m| m.0.eq_ignore_ascii_case(&alias)) {
            modifiers |= m.1;
        } else if let Some(k) = KEYS.iter().find(|k| k.0.eq_ignore_ascii_case(&alias)) {
            if key.is_some() {
                return Err(format!("「{}」にキーが2つあります", s));
            }
            key = Some(k.1);
        } else {
            return Err(format!("「{}」というキーは分かりません", part));
        }
    }
    match key {
        Some(key) => Ok(Combo { modifiers, key }),
        None => Err(format!("「{}」に修飾キー以外のキーがありません", s)),
    }
}

pub fn vk_of(key: u8) -> Option<u16> {
    KEYS.iter().find(|k| k.1 == key).map(|k| k.2)
}

/// Virtual keys of the modifiers, in press order.
pub fn modifier_vks(modifiers: u8) -> Vec<u16> {
    let m = modifiers | (modifiers >> 4);
    MODS.iter().filter(|x| m & x.1 != 0).map(|x| x.2).collect()
}

/// What sending `c` does, step by step (modifiers in the order they are pressed), for the
/// dry run in the settings UI. Matches actions::send_keys.
pub fn steps(c: Combo) -> Vec<String> {
    let m = c.modifiers | (c.modifiers >> 4);
    let mods: Vec<&str> = MODS.iter().filter(|x| m & x.1 != 0).map(|x| x.0).collect();
    let key = KEYS.iter().find(|k| k.1 == c.key).map(|k| k.0).unwrap_or("?");
    let mut out: Vec<String> = mods.iter().map(|n| format!("{} を押す", n)).collect();
    out.push(format!("{} を押す", key));
    out.push(format!("{} を離す", key));
    out.extend(mods.iter().rev().map(|n| format!("{} を離す", n)));
    out
}

/// All key names, for the settings UI.
pub fn names() -> Vec<&'static str> {
    KEYS.iter().map(|k| k.0).collect()
}

/// Modifiers by side, for swapping keys (Windows reports left and right apart).
const SIDED: &[(&str, u16)] = &[
    ("LShift", 0xA0), ("RShift", 0xA1), ("LCtrl", 0xA2), ("RCtrl", 0xA3),
    ("LAlt", 0xA4), ("RAlt", 0xA5), ("LWin", 0x5B), ("RWin", 0x5C),
];

/// Keys of a Japanese keyboard that only a swap knows: their HID usage is that of ` and
/// CapsLock, but Windows reports them as keys of their own. 半角/全角 is reported as 0xF3 or
/// 0xF4 depending on the input mode; the hook takes both as 0xF3.
const JIS_ONLY: &[(&str, u16)] = &[("Zenkaku", 0xF3), ("Eisu", 0xF0)];

/// 半角/全角 is reported as one of two keys, depending on the input mode.
pub fn same_key(vk: u32) -> u32 {
    if vk == 0xF4 {
        0xF3
    } else {
        vk
    }
}

/// The swap name of a virtual key.
pub fn remap_name_of(vk: u16) -> Option<&'static str> {
    let vk = same_key(vk as u32) as u16;
    KEYS.iter()
        .map(|k| (k.0, k.2))
        .chain(JIS_ONLY.iter().copied())
        .chain(SIDED.iter().copied())
        .chain(MEDIA_KEYS.iter().copied())
        .find(|k| k.1 == vk)
        .map(|k| k.0)
}

/// Media keys a swap or macro can send (Windows sends them like keys).
const MEDIA_KEYS: &[(&str, u16)] = &[
    ("PlayPause", 0xB3), ("NextTrack", 0xB0), ("PrevTrack", 0xB1), ("MediaStop", 0xB2),
    ("VolumeMute", 0xAD), ("VolumeUp", 0xAF), ("VolumeDown", 0xAE),
];

/// Mouse buttons a swap or macro can press (Windows' virtual keys for them; sent as mouse
/// input by remap::send).
const MOUSE_KEYS: &[(&str, u16)] = &[("MouseLeft", 0x01), ("MouseRight", 0x02), ("MouseMiddle", 0x04), ("MouseBack", 0x05), ("MouseForward", 0x06)];

pub fn is_mouse_vk(vk: u16) -> bool {
    MOUSE_KEYS.iter().any(|k| k.1 == vk)
}

/// Names a key can have in a swap: the sided modifiers, then every other key, then media keys
/// and mouse buttons.
pub fn remap_names() -> Vec<&'static str> {
    SIDED
        .iter()
        .map(|k| k.0)
        .chain(KEYS.iter().map(|k| k.0))
        .chain(JIS_ONLY.iter().map(|k| k.0))
        .chain(MEDIA_KEYS.iter().map(|k| k.0))
        .chain(MOUSE_KEYS.iter().map(|k| k.0))
        .collect()
}

/// The virtual key of a swap name (case-insensitive).
pub fn remap_vk(name: &str) -> Option<u16> {
    SIDED
        .iter()
        .map(|k| (k.0, k.1))
        .chain(KEYS.iter().map(|k| (k.0, k.2)))
        .chain(JIS_ONLY.iter().copied())
        .chain(MEDIA_KEYS.iter().copied())
        .chain(MOUSE_KEYS.iter().copied())
        .find(|k| k.0.eq_ignore_ascii_case(name))
        .map(|k| k.1)
}

/// The swap target that turns a key off.
pub const DISABLED: &str = "Disabled";

/// The keys a swap sends (none for "Disabled"): one key ("LAlt") or a combination ("Ctrl+Shift+C"), in press order.
/// Plain modifier names mean the left one. None if any part is unknown or a key repeats.
pub fn remap_combo(spec: &str) -> Option<Vec<u16>> {
    // A key that does nothing while the profile is active.
    if spec.trim().eq_ignore_ascii_case(DISABLED) {
        return Some(vec![]);
    }
    let mut out: Vec<u16> = vec![];
    for part in spec.split('+').map(str::trim) {
        let vk = match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => 0xA2,
            "shift" => 0xA0,
            "alt" => 0xA4,
            "win" | "windows" | "meta" | "super" => 0x5B,
            // The same other names keys::parse accepts (the settings check combinations with it).
            "escape" => 0x1B,
            "del" => 0x2E,
            "return" => 0x0D,
            _ => remap_vk(part)?,
        };
        if out.contains(&vk) {
            return None;
        }
        out.push(vk);
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combos_for_swaps() {
        assert_eq!(remap_combo("LAlt"), Some(vec![0xA4]));
        assert_eq!(remap_combo("Ctrl+Shift+C"), Some(vec![0xA2, 0xA0, 0x43]));
        assert_eq!(remap_combo("RCtrl + F13"), Some(vec![0xA3, 0x7C]));
        assert_eq!(remap_combo("control+escape"), Some(vec![0xA2, 0x1B]));
        assert_eq!(remap_combo("Ctrl+Del"), Some(vec![0xA2, 0x2E]));
        assert_eq!(remap_combo("PlayPause"), Some(vec![0xB3]));
        assert_eq!(remap_combo("disabled"), Some(vec![]));
        assert_eq!(remap_vk("volumeup"), Some(0xAF));
        assert_eq!(remap_combo("Ctrl+Nope"), None);
        assert_eq!(remap_combo("A+A"), None);
        assert_eq!(remap_combo(""), None);
    }

    #[test]
    fn parse_and_describe() {
        let c = parse("ctrl + w").unwrap();
        assert_eq!(c, Combo { modifiers: MOD_LCTRL, key: 0x1A });
        assert_eq!(describe(c.modifiers, c.key), "Ctrl+W");
        assert_eq!(parse("Ctrl+Shift+Tab").unwrap().modifiers, MOD_LCTRL | MOD_LSHIFT);
        assert!(parse("Ctrl").is_err());
        assert!(parse("Ctrl+A+B").is_err());
        assert!(parse("Ctrl+Nope").is_err());
        assert_eq!(vk_of(0x1A), Some(0x57));
        assert_eq!(remap_vk("lshift"), Some(0xA0));
        assert_eq!(remap_vk("LAlt"), Some(0xA4));
        assert_eq!(remap_vk("F13"), Some(0x7C));
        assert_eq!(remap_vk("Shift"), None); // a side is required
    }
}

#[cfg(test)]
mod steps_tests {
    use super::*;

    #[test]
    fn steps_follow_the_send_order() {
        let c = parse("shift+ctrl+ctrl+w").unwrap();
        assert_eq!(steps(c).join(" → "), "Ctrl を押す → Shift を押す → W を押す → W を離す → Shift を離す → Ctrl を離す");
        assert!(parse("Super+W").is_ok());
        assert!(parse("Ctrl+Nope").is_err());
    }
}
