//! Sends the keyboard's own key assignments (format in crate::keymap).

use super::analog;
use super::onboard_dev::Opened;
use anyhow::Result;

pub use crate::keymap::FEATURE;
/// The live file the keyboard uses for its assignments.
const LIVE: u8 = 1;

/// The keyboard's control list (CID of each key number; HID++ 0x1B10), empty when it has no
/// such feature. A failed read is an error (to be tried again), not an empty list.
pub fn control_list(o: &Opened) -> Result<Vec<u16>> {
    use super::hidpp::CONTROL_LIST;
    let e = |e: super::hidpp::CallError| anyhow::anyhow!("{:?}", e);
    if !o.probe.features.iter().any(|f| f.id == format!("0x{:04X}", CONTROL_LIST)) {
        return Ok(vec![]);
    }
    let r = o.ch.call(o.devidx, CONTROL_LIST, 0, &[]).map_err(e)?;
    let n = *r.first().unwrap_or(&0) as usize;
    let mut out = vec![];
    while out.len() < n {
        let r = o.ch.call(o.devidx, CONTROL_LIST, 1, &[out.len() as u8]).map_err(e)?;
        let before = out.len();
        out.extend(r.chunks(2).take(8).filter(|c| c.len() == 2).map(|c| u16::from_be_bytes([c[0], c[1]])));
        if out.len() == before {
            break;
        }
    }
    out.truncate(n);
    Ok(out)
}

/// Whether the keyboard is Japanese (layout code 0x0a from 0x4540; without that feature, no).
pub fn is_jis(o: &Opened) -> Result<bool> {
    use super::hidpp::KEYBOARD_LAYOUT;
    if !o.probe.features.iter().any(|f| f.id == format!("0x{:04X}", KEYBOARD_LAYOUT)) {
        return Ok(false);
    }
    let r = o.ch.call(o.devidx, KEYBOARD_LAYOUT, 0, &[]).map_err(|e| anyhow::anyhow!("{:?}", e))?;
    Ok(r.first().copied() == Some(0x0a))
}

/// What the key numbers of a keyboard are, by key code: from its control list, the checked
/// models' own table, then what was learned for the model (`learned`: code -> hex number).
pub fn index_of(list: &[u16], jis: bool, model_ids: &[String], learned: &std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>) -> std::collections::BTreeMap<String, u8> {
    let mut m = crate::keymap::code_index(list, jis);
    if crate::keymap::verified(model_ids, &[]) {
        m.extend(crate::keymap::static_index(jis));
    }
    for id in model_ids {
        if let Some((_, l)) = learned.iter().find(|(k, _)| k.eq_ignore_ascii_case(id)) {
            m.extend(l.iter().filter_map(|(c, n)| u8::from_str_radix(n, 16).ok().map(|n| (c.clone(), n))));
        }
    }
    m
}

/// The keyboard cannot take assignments from the PC (see `stored`): nothing was written.
#[derive(Debug)]
pub struct Refused(pub String);
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Refused {}

/// The keyboard's own assignments: its stored file (None = it has none). More than one (one
/// per onboard profile, say) is refused: which one is in use is not known, so what to go back
/// to is not known either.
fn stored(o: &Opened) -> Result<Option<analog::Entry>> {
    let stored: Vec<analog::Entry> = analog::entries(&analog::directory(o)?).into_iter().filter(|e| e.feature == FEATURE).collect();
    match stored.as_slice() {
        [] => Ok(None),
        [en] => Ok(Some(*en)),
        _ => Err(Refused(format!("キーボードに保存された割り当てが {} 組あり、どれに戻すか分からないため変えません", stored.len())).into()),
    }
}

/// Send the assignments live, laid over the keyboard's own (its other keys keep what G HUB
/// set). Refused before anything is written when they could not be undone or merged.
pub fn send(o: &Opened, file: &[u8]) -> Result<()> {
    let merged = match stored(o)? {
        Some(en) => {
            let base = analog::read_entry(o, &en)?;
            if analog::crc32(&base) != en.crc {
                return Err(Refused("キーボードに保存された割り当てのチェック値が合わないため変えません".into()).into());
            }
            crate::keymap::overlay(&base, file).map_err(|e| Refused(format!("{:#}", e)))?
        }
        None => file.to_vec(),
    };
    analog::send_live_as(o, FEATURE, LIVE, &merged)
}

/// Put the keyboard's own assignments back (none, when it keeps none).
pub fn restore(o: &Opened) -> Result<()> {
    match stored(o)? {
        Some(en) => analog::apply_stored_as(o, FEATURE, LIVE, &en),
        None => analog::send_live_as(o, FEATURE, LIVE, &[0, 0]),
    }
}
