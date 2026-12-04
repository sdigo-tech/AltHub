//! Actuation points and Rapid Trigger of magnetic (analog) keyboards such as the G515 RAPID.
//!
//! Layout from a public capture of G HUB with a PRO X TKL RAPID (RigDeck), matched on a G515:
//! ProfileManagement 0x8101 keeps files; a directory (bank 0, sector 0) lists them as
//! `[id, feature u16, flags|len_hi, len_lo, crc32 ×4, sector]`. Files of AnalogKeys 0x1B08 are
//! `count u16` + `count × [key id, value]`, value in 0.1 mm.
//!
//! Writes are live only (RigDeck, verified there on a PRO X TKL RAPID): the file goes into the
//! device buffer (0x8101 fn 2, fn 3) and is applied with fn 9 without touching the flash. The
//! stored files come back on a replug or an onboard profile switch, or when applied again
//! (fn 9 with their directory entry). Live file 0 = actuation, file 1 = Rapid Trigger.

use std::collections::BTreeMap;

use super::hidpp::{ANALOG_KEYS, PROFILE_MANAGEMENT};
use super::onboard_dev::Opened;
use anyhow::{anyhow, bail, Result};
use serde::Serialize;

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct AnalogFile {
    pub id: u8,
    pub flags: u8,
    pub sector: u8,
    /// (key id, value in 0.1 mm)
    pub keys: Vec<(u8, u8)>,
    /// What the file holds, as far as known (by its id, as on the PRO X TKL RAPID).
    pub kind: &'static str,
}

fn kind(id: u8) -> &'static str {
    match id {
        7 => "作動点",
        4 => "ラピッドトリガーの感度",
        _ => "不明",
    }
}

#[derive(Serialize, Debug, Clone)]
pub struct Analog {
    /// Full travel in 0.1 mm (AnalogKeys getInfo), when known.
    pub travel: Option<u8>,
    pub files: Vec<AnalogFile>,
    /// Layout code from KeyboardInternationalLayouts 0x4540 (0x0a on a Japanese G515), when known.
    pub layout: Option<u8>,
}

fn e(err: super::hidpp::CallError) -> anyhow::Error {
    anyhow!("{:?}", err)
}

fn read_file(o: &Opened, sector: u8, len: u16) -> Result<Vec<u8>> {
    let l = len.to_be_bytes();
    o.ch.call(o.devidx, PROFILE_MANAGEMENT, 8, &[0, sector, l[0], l[1]]).map_err(e)?;
    let mut out = vec![];
    let mut off: u16 = 0;
    while (out.len() as u16) < len {
        let b = off.to_be_bytes();
        let r = o.ch.call(o.devidx, PROFILE_MANAGEMENT, 0xC, &[b[0], b[1]]).map_err(e)?;
        if r.len() < 16 {
            bail!("ファイルの読み取りが短すぎます");
        }
        out.extend_from_slice(&r[..16]);
        off += 16;
    }
    out.truncate(len as usize);
    Ok(out)
}

/// The directory of the files the keyboard keeps.
pub fn directory(o: &Opened) -> Result<Vec<u8>> {
    let _exclusive = o.ch.exclusive().map_err(e)?;
    read_file(o, 0, 0x400)
}

/// The contents of a stored file.
pub fn read_entry(o: &Opened, en: &Entry) -> Result<Vec<u8>> {
    if en.len == 0 || en.len > 0x1000 {
        bail!("ファイルの長さが想定と違います（{}）", en.len);
    }
    let _exclusive = o.ch.exclusive().map_err(e)?;
    read_file(o, en.sector, en.len)
}

/// Every file the keyboard keeps (directory entry and contents), read only. For looking into
/// formats not handled yet.
pub fn dump(o: &Opened) -> Result<(Vec<u8>, Vec<(Entry, Result<Vec<u8>>)>)> {
    let _exclusive = o.ch.exclusive().map_err(e)?;
    let dir = read_file(o, 0, 0x400)?;
    let files = entries(&dir)
        .into_iter()
        .map(|en| (en, if en.len == 0 || en.len > 0x1000 { Err(anyhow::anyhow!("長さ {}", en.len)) } else { read_file(o, en.sector, en.len) }))
        .collect();
    Ok((dir, files))
}

/// Directory entries: (id, feature, flags, length, sector).
pub fn parse_directory(d: &[u8]) -> Vec<(u8, u16, u8, u16, u8)> {
    entries(d).into_iter().map(|e| (e.id, e.feature, e.flags, e.len, e.sector)).collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    pub id: u8,
    pub feature: u16,
    pub flags: u8,
    pub len: u16,
    pub crc: u32,
    pub sector: u8,
}

pub fn entries(d: &[u8]) -> Vec<Entry> {
    let mut out = vec![];
    let Some(&count) = d.get(4) else { return out };
    for i in 0..count as usize {
        let at = 5 + 10 * i;
        let Some(x) = d.get(at..at + 10) else { break };
        if x[0] == 0xFF {
            break;
        }
        out.push(Entry {
            id: x[0],
            feature: u16::from_be_bytes([x[1], x[2]]),
            flags: x[3] & 0xF0,
            len: (((x[3] & 0x0F) as u16) << 8) | x[4] as u16,
            crc: u32::from_be_bytes([x[5], x[6], x[7], x[8]]),
            sector: x[9],
        });
    }
    out
}

/// CRC-32 as zlib computes it (what fn 7 and fn 9 expect).
pub fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// The bytes of a live file: count, then (key id, value in 0.1 mm) pairs.
pub fn file_bytes(keys: &[(u8, u8)]) -> Vec<u8> {
    let mut f = (keys.len() as u16).to_be_bytes().to_vec();
    for (k, v) in keys {
        f.extend_from_slice(&[*k, *v]);
    }
    f
}

/// The fn 9 request that applies the buffer live: [feature, file, 02, len u24, crc u32].
pub fn live_apply_params(file: u8, data: &[u8]) -> Vec<u8> {
    live_params(ANALOG_KEYS, file, data)
}

/// The fn 9 request that applies the buffer live as a file of `feature`.
pub fn live_params(feature: u16, file: u8, data: &[u8]) -> Vec<u8> {
    let len = (data.len() as u32).to_be_bytes();
    let f = feature.to_be_bytes();
    let mut p = vec![f[0], f[1], file, 0x02, len[1], len[2], len[3]];
    p.extend_from_slice(&crc32(data).to_be_bytes());
    p
}

/// The fn 9 request that applies a stored file again: [feature, file, 00, entry, len u16, crc u32].
pub fn stored_apply_params(file: u8, e: &Entry) -> Vec<u8> {
    stored_params(ANALOG_KEYS, file, e)
}

/// The fn 9 request that applies a stored file of `feature` again.
pub fn stored_params(feature: u16, file: u8, e: &Entry) -> Vec<u8> {
    let f = feature.to_be_bytes();
    let mut p = vec![f[0], f[1], file, 0x00, e.id];
    p.extend_from_slice(&e.len.to_be_bytes());
    p.extend_from_slice(&e.crc.to_be_bytes());
    p
}

pub fn parse_values(f: &[u8]) -> Result<Vec<(u8, u8)>> {
    if f.len() < 2 {
        bail!("ファイルが短すぎます");
    }
    let n = u16::from_be_bytes([f[0], f[1]]) as usize;
    if f.len() != 2 + 2 * n {
        bail!("ファイルの件数（{}）と長さが合いません", n);
    }
    Ok((0..n).map(|i| (f[2 + 2 * i], f[3 + 2 * i])).collect())
}

pub fn read(o: &Opened) -> Result<Analog> {
    let travel = o.ch.call(o.devidx, ANALOG_KEYS, 0, &[]).ok().and_then(|r| r.get(3).copied());
    let layout = o.ch.call(o.devidx, super::hidpp::KEYBOARD_LAYOUT, 0, &[]).ok().and_then(|r| r.first().copied());
    // The open file is device state: no other request may open another one in between.
    let _exclusive = o.ch.exclusive().map_err(e)?;
    let dir = read_file(o, 0, 0x400)?;
    let mut files = vec![];
    for (id, feature, flags, len, sector) in parse_directory(&dir) {
        if feature != ANALOG_KEYS || len < 2 || len > 0x400 {
            continue;
        }
        // Other record layouts (e.g. 4-byte records) are not this format: left out.
        if let Ok(keys) = parse_values(&read_file(o, sector, len)?) {
            files.push(AnalogFile { id, flags, sector, keys, kind: kind(id) });
        }
    }
    Ok(Analog { travel, files, layout })
}

/// Live file numbers.
pub const ACTUATION: u8 = 0;
pub const RAPID_TRIGGER: u8 = 1;
/// Directory ids of the stored files (as on the G515 RAPID TKL and PRO X TKL RAPID).
const STORED_ACTUATION: u8 = 7;
const STORED_RAPID_TRIGGER: u8 = 4;

/// What the keyboard keeps: the key ids and the stored files to go back to.
#[derive(Clone, Debug)]
pub struct Stored {
    pub travel: Option<u8>,
    pub keys: Vec<u8>,
    /// Stored actuation per key, and the stored Rapid Trigger keys with their sensitivity.
    pub actuation_values: Vec<(u8, u8)>,
    pub rt_values: Vec<(u8, u8)>,
    pub actuation: Option<Entry>,
    pub rapid_trigger: Option<Entry>,
    /// The Rapid Trigger switch as the keyboard had it.
    pub rt_on: Option<bool>,
}

pub fn stored(o: &Opened) -> Result<Stored> {
    let travel = o.ch.call(o.devidx, ANALOG_KEYS, 0, &[]).ok().and_then(|r| r.get(3).copied());
    let rt_on = o.ch.call(o.devidx, ANALOG_KEYS, 1, &[]).ok().and_then(|r| r.first().map(|b| b & 1 == 1));
    let _exclusive = o.ch.exclusive().map_err(e)?;
    let dir = entries(&read_file(o, 0, 0x400)?);
    let find = |id: u8| dir.iter().find(|x| x.id == id && x.feature == ANALOG_KEYS).copied();
    let actuation = find(STORED_ACTUATION);
    // The same checksum the keyboard checks on writes: if it does not match here, the layout is
    // not what this code expects, and nothing is written.
    let values = |en: Entry, what: &str| -> Result<Vec<(u8, u8)>> {
        if en.len < 2 || en.len > 0x400 {
            bail!("保存された{}の長さが想定と違います", what);
        }
        let f = read_file(o, en.sector, en.len)?;
        if crc32(&f) != en.crc {
            bail!("保存された{}のチェック値が合いません。形式が想定と違うため、書き込みません", what);
        }
        parse_values(&f)
    };
    let Some(act) = actuation else { bail!("この機器の作動点の一覧が見つかりません") };
    let actuation_values = values(act, "作動点")?;
    let rapid_trigger = find(STORED_RAPID_TRIGGER);
    let rt_values = match rapid_trigger {
        Some(en) => values(en, "ラピッドトリガー")?,
        None => vec![],
    };
    let keys = actuation_values.iter().map(|k| k.0).collect();
    Ok(Stored { travel, keys, actuation_values, rt_values, actuation, rapid_trigger, rt_on })
}

/// Send `data` as live file `file` (not stored).
fn send_live(o: &Opened, file: u8, data: &[u8]) -> Result<()> {
    send_live_as(o, ANALOG_KEYS, file, data)
}

/// Send `data` as live file `file` of `feature` (not stored).
pub fn send_live_as(o: &Opened, feature: u16, file: u8, data: &[u8]) -> Result<()> {
    let _exclusive = o.ch.exclusive().map_err(e)?;
    let len = (data.len() as u16).to_be_bytes();
    o.ch.write_call(o.devidx, PROFILE_MANAGEMENT, 2, &[len[0], len[1], 0]).map_err(e)?;
    for chunk in data.chunks(16) {
        let mut c = [0u8; 16];
        c[..chunk.len()].copy_from_slice(chunk);
        o.ch.write_call(o.devidx, PROFILE_MANAGEMENT, 3, &c).map_err(e)?;
    }
    o.ch.write_call(o.devidx, PROFILE_MANAGEMENT, 9, &live_params(feature, file, data)).map_err(e)?;
    Ok(())
}

/// Apply stored file `en` of `feature` again as live file `file`.
pub fn apply_stored_as(o: &Opened, feature: u16, file: u8, en: &Entry) -> Result<()> {
    let _exclusive = o.ch.exclusive().map_err(e)?;
    o.ch.write_call(o.devidx, PROFILE_MANAGEMENT, 9, &stored_params(feature, file, en)).map_err(e)?;
    Ok(())
}

/// What to send for actuation and Rapid Trigger: a global value and per-key values on top
/// (0.1 mm; for Rapid Trigger 0 = off). None for a part = the keyboard's stored file.
pub fn targets(
    st: &Stored,
    actuation: Option<u8>,
    actuation_keys: &BTreeMap<u8, u8>,
    rapid_trigger: Option<u8>,
    rt_keys: &BTreeMap<u8, u8>,
) -> (Option<Vec<(u8, u8)>>, Option<Vec<(u8, u8)>>) {
    let act = (actuation.is_some() || !actuation_keys.is_empty()).then(|| {
        st.actuation_values.iter().map(|&(k, v)| (k, actuation_keys.get(&k).copied().or(actuation).unwrap_or(v))).collect()
    });
    let rt = (rapid_trigger.is_some() || !rt_keys.is_empty()).then(|| {
        // "All keys" = every key in the keyboard's actuation list, like the actuation itself.
        let mut m: BTreeMap<u8, u8> = match rapid_trigger {
            Some(0) => BTreeMap::new(),
            Some(t) => st.keys.iter().map(|&k| (k, t)).collect(),
            None => st.rt_values.iter().copied().collect(),
        };
        for (&k, &v) in rt_keys {
            if v == 0 {
                m.remove(&k);
            } else if st.keys.contains(&k) {
                m.insert(k, v);
            }
        }
        m.into_iter().collect()
    });
    (act, rt)
}

/// Send actuation per key, live.
pub fn send_actuation(o: &Opened, st: &Stored, values: &[(u8, u8)]) -> Result<()> {
    for v in values {
        check_depth(st, v.1)?;
    }
    send_live(o, ACTUATION, &file_bytes(values))
}

/// Send the Rapid Trigger keys, live; the switch is on when any key has it.
pub fn send_rapid_trigger(o: &Opened, st: &Stored, values: &[(u8, u8)]) -> Result<()> {
    for v in values {
        check_depth(st, v.1)?;
    }
    o.ch.write_call(o.devidx, ANALOG_KEYS, 2, &[!values.is_empty() as u8]).map_err(e)?;
    send_live(o, RAPID_TRIGGER, &file_bytes(values))
}

/// Every key actuates at `tenths` (0.1 mm), live.
pub fn set_actuation(o: &Opened, st: &Stored, tenths: u8) -> Result<()> {
    let (a, _) = targets(st, Some(tenths), &BTreeMap::new(), None, &BTreeMap::new());
    send_actuation(o, st, &a.unwrap_or_default())
}

/// Rapid Trigger on every key at `tenths` (0.1 mm), or off (None), live.
pub fn set_rapid_trigger(o: &Opened, st: &Stored, tenths: Option<u8>) -> Result<()> {
    let (_, r) = targets(st, None, &BTreeMap::new(), Some(tenths.unwrap_or(0)), &BTreeMap::new());
    send_rapid_trigger(o, st, &r.unwrap_or_default())
}

/// Put the stored actuation, Rapid Trigger and its switch back.
pub fn restore(o: &Opened, st: &Stored) -> Result<()> {
    let _exclusive = o.ch.exclusive().map_err(e)?;
    // The switch follows the stored Rapid Trigger file: keys in it means on. The switch read now
    // may be a live change from this program, so it is only the fallback without a stored file.
    if let Some(on) = stored_rt_on(st) {
        o.ch.write_call(o.devidx, ANALOG_KEYS, 2, &[on as u8]).map_err(e)?;
    }
    for (file, entry) in [(ACTUATION, st.actuation), (RAPID_TRIGGER, st.rapid_trigger)] {
        if let Some(en) = entry {
            o.ch.write_call(o.devidx, PROFILE_MANAGEMENT, 9, &stored_apply_params(file, &en)).map_err(e)?;
        }
    }
    Ok(())
}

/// Whether the keyboard's own settings have Rapid Trigger on: the stored file holds a count
/// (2 bytes) and then 2 bytes per key.
pub fn stored_rt_on(st: &Stored) -> Option<bool> {
    match st.rapid_trigger {
        Some(en) => Some(en.len > 2),
        None => st.rt_on,
    }
}

/// Turn the key-depth stream on for `ms` and report each key pressed past 1.0 mm, once per
/// press. The stream is turned off again whatever happens; `stop` ends early when it returns true.
pub fn watch_keys(o: &Opened, ms: u64, mut on_key: impl FnMut(u8) -> bool) -> Result<()> {
    let idx = o.ch.feature_index(o.devidx, ANALOG_KEYS).map_err(e)?;
    o.ch.write_call(o.devidx, ANALOG_KEYS, 3, &[1]).map_err(e)?;
    let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    let mut down = std::collections::HashSet::new();
    let r = (|| -> Result<()> {
        while std::time::Instant::now() < end {
            let Some(r) = o.ch.next_notification(100).map_err(e)? else { continue };
            // Event: our device, the analog feature, function 0, software id 0: [key id, depth].
            if r.len() < 6 || r[0] != 0x11 || r[1] != o.devidx || r[2] != idx || r[3] != 0 {
                continue;
            }
            let (key, depth) = (r[4], r[5]);
            if depth >= 10 {
                if down.insert(key) && on_key(key) {
                    break;
                }
            } else if depth <= 2 {
                down.remove(&key);
            }
        }
        Ok(())
    })();
    let off = o.ch.write_call(o.devidx, ANALOG_KEYS, 3, &[0]).map_err(e);
    r?;
    off?;
    Ok(())
}

fn check_depth(st: &Stored, tenths: u8) -> Result<()> {
    let max = st.travel.unwrap_or(25).saturating_sub(1).max(2);
    if !(1..=max).contains(&tenths) {
        bail!("{:.1} mm は範囲外です。0.1〜{:.1} mm で指定します", tenths as f32 / 10.0, max as f32 / 10.0);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_layout_seen_on_a_g515() {
        // Start of the directory read from a G515 RAPID TKL.
        let d = crate::onboard::from_hex("161FA53308018101406DA8CC17CD08041B0840BE89C47AA00BFF").unwrap();
        let dir = parse_directory(&d);
        assert_eq!(dir[0], (1, 0x8101, 0x40, 0x6D, 8));
        assert_eq!(dir[1], (4, 0x1B08, 0x40, 0xBE, 0x0B));
        assert_eq!(dir.len(), 2);
        let v = parse_values(&crate::onboard::from_hex("00021D0F2304").unwrap()).unwrap();
        assert_eq!(v, vec![(0x1D, 15), (0x23, 4)]);
        assert!(parse_values(&[0, 3, 1, 2]).is_err());
        assert!(parse_values(&crate::onboard::from_hex("0002232101001D220100").unwrap()).is_err()); // 4-byte records
    }

    #[test]
    fn live_requests_match_the_capture() {
        // Standard zlib CRC-32 check value.
        assert_eq!(crc32(b"123456789"), 0xCBF43926);
        // RigDeck's Rapid Trigger example: key 0x1D at 1.0 mm.
        let f = file_bytes(&[(0x1D, 0x0A)]);
        assert_eq!(f, vec![0, 1, 0x1D, 0x0A]);
        let c = crc32(&f).to_be_bytes();
        assert_eq!(live_apply_params(1, &f), vec![0x1B, 0x08, 1, 2, 0, 0, 4, c[0], c[1], c[2], c[3]]);
        let en = Entry { id: 7, feature: 0x1B08, flags: 0x40, len: 0xCE, crc: 0x11223344, sector: 0x10 };
        assert_eq!(stored_apply_params(0, &en), vec![0x1B, 0x08, 0, 0, 7, 0, 0xCE, 0x11, 0x22, 0x33, 0x44]);
    }

    #[test]
    fn restore_turns_rapid_trigger_back_on_from_the_stored_file() {
        let en = |len| Entry { id: 4, feature: 0x1B08, flags: 0, len, crc: 0, sector: 0x11 };
        let st = |rt, live| Stored { travel: Some(25), keys: vec![], actuation_values: vec![], rt_values: vec![], actuation: None, rapid_trigger: rt, rt_on: live };
        // Switched off live, but the keyboard keeps 94 keys: back on.
        assert_eq!(stored_rt_on(&st(Some(en(2 + 94 * 2)), Some(false))), Some(true));
        assert_eq!(stored_rt_on(&st(Some(en(2)), Some(true))), Some(false));
        assert_eq!(stored_rt_on(&st(None, Some(true))), Some(true));
    }

    #[test]
    fn per_key_values_go_on_top_of_the_global_value() {
        let st = Stored {
            travel: Some(25),
            keys: vec![0x1d, 0x23, 0x57],
            actuation_values: vec![(0x1d, 13), (0x23, 13), (0x57, 15)],
            rt_values: vec![(0x1d, 4), (0x23, 4)],
            actuation: None,
            rapid_trigger: None,
            rt_on: Some(true),
        };
        let none = BTreeMap::new();
        assert_eq!(targets(&st, None, &none, None, &none), (None, None));
        let w: BTreeMap<u8, u8> = [(0x1d, 5)].into_iter().collect();
        // Only W changes; the rest keep the stored values.
        assert_eq!(targets(&st, None, &w, None, &none).0, Some(vec![(0x1d, 5), (0x23, 13), (0x57, 15)]));
        assert_eq!(targets(&st, Some(20), &w, None, &none).0, Some(vec![(0x1d, 5), (0x23, 20), (0x57, 20)]));
        // Rapid Trigger off for A only; off everywhere except W; unknown keys left out.
        let a_off: BTreeMap<u8, u8> = [(0x23, 0), (0x99, 3)].into_iter().collect();
        assert_eq!(targets(&st, None, &none, None, &a_off).1, Some(vec![(0x1d, 4)]));
        assert_eq!(targets(&st, Some(0), &none, Some(0), &w).1, Some(vec![(0x1d, 5)]));
        assert_eq!(targets(&st, None, &none, Some(8), &none).1, Some(vec![(0x1d, 8), (0x23, 8), (0x57, 8)]));
    }
}
