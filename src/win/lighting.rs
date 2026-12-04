//! Keyboard lighting set by the PC (RgbEffects 0x8071): an effect (fixed color, breathing,
//! color cycle, wave, ripple) or off, per profile; and the brightness (BrightnessControl 0x8040).
//!
//! The keyboard's own (onboard) effect comes back when the PC lets go of the lighting, so
//! nothing here is stored on the device (RAM only).

use super::hidpp::{BRIGHTNESS, COLOR_LED_EFFECTS, PER_KEY_LIGHTING, RGB_EFFECTS};
use crate::config::KeyLight;
use super::onboard_dev::Opened;
use anyhow::{anyhow, Result};

/// Which lighting feature a keyboard has: RgbEffects 0x8071 (G515, G813) or the older
/// ColorLedEffects 0x8070 (G512): the same effects by id, other requests and layouts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Api {
    #[default]
    Rgb,
    Led,
}

/// The effects of one lighting cluster (keys, logo...): (index, effect id).
#[derive(Clone, Debug, Default)]
pub struct Cluster {
    pub id: u8,
    pub effects: Vec<(u8, u16)>,
    pub api: Api,
    /// ColorLedEffects: each effect's period unit in ms (id, unit); periods sent must be
    /// multiples of it (G512: 1000 for breathing and cycling, 30 for wave and ripple).
    pub units: Vec<(u16, u16)>,
}

impl Cluster {
    fn unit(&self, effect: u16) -> u16 {
        self.units.iter().find(|u| u.0 == effect).map(|u| u.1).filter(|u| *u > 0).unwrap_or(1)
    }
}

/// `ms` as the nearest multiple of `unit` (at least one unit).
fn round_to(ms: u16, unit: u16) -> u16 {
    let n = ((ms as u32 + unit as u32 / 2) / unit as u32).max(1);
    (n * unit as u32).min(u16::MAX as u32 / unit as u32 * unit as u32) as u16
}

impl Cluster {
    fn index(&self, effect: u16) -> Option<u8> {
        self.effects.iter().find(|e| e.1 == effect).map(|e| e.0)
    }
}

fn e(err: super::hidpp::CallError) -> anyhow::Error {
    anyhow!("{:?}", err)
}

/// Read the zones of ColorLedEffects 0x8070 and their effects (getInfo: zone count first;
/// getZoneInfo [zone, FF, 0]: effect count at 3; getZoneEffectInfo [zone, i, 0]: id at 2..4).
pub fn led_zones(o: &Opened) -> Result<Vec<Cluster>> {
    let info = o.ch.call(o.devidx, COLOR_LED_EFFECTS, 0, &[]).map_err(e)?;
    let count = *info.first().ok_or_else(|| anyhow!("照明の情報が短すぎます"))?;
    let mut out = vec![];
    for z in 0..count.min(8) {
        let zi = o.ch.call(o.devidx, COLOR_LED_EFFECTS, 1, &[z, 0xFF, 0]).map_err(e)?;
        let effects = zi.get(3).copied().unwrap_or(0);
        let mut cl = Cluster { id: z, api: Api::Led, ..Default::default() };
        for i in 0..effects.min(16) {
            let r = o.ch.call(o.devidx, COLOR_LED_EFFECTS, 2, &[z, i, 0]).map_err(e)?;
            let id = u16::from_be_bytes([r.get(2).copied().unwrap_or(0xFF), r.get(3).copied().unwrap_or(0xFF)]);
            if !cl.effects.iter().any(|x| x.1 == id) {
                cl.effects.push((i, id));
                cl.units.push((id, u16::from_be_bytes([r.get(6).copied().unwrap_or(0), r.get(7).copied().unwrap_or(0)])));
            }
        }
        out.push(cl);
    }
    Ok(out)
}

/// What each ColorLedEffects zone shows now (getZoneEffect: [zone, effect index, 10 params]),
/// to put back when the PC lets go (the effect is set without taking the lighting over, so
/// the keyboard does not bring its own back by itself).
pub fn led_saved(o: &Opened, clusters: &[Cluster]) -> Result<Vec<Vec<u8>>> {
    clusters
        .iter()
        .map(|cl| {
            let r = o.ch.call(o.devidx, COLOR_LED_EFFECTS, 0xE, &[cl.id]).map_err(e)?;
            let mut p = r.get(..12).ok_or_else(|| anyhow!("照明の状態の応答が短すぎます"))?.to_vec();
            p.push(0x00); // RAM only
            Ok(p)
        })
        .collect()
}

/// The kinds of lighting (KeyLight type names) at least one cluster can show.
pub fn kinds(clusters: &[Cluster], per_key: bool) -> Vec<&'static str> {
    let samples: [(&str, KeyLight); 6] = [
        ("off", KeyLight::Off),
        ("fixed", KeyLight::Fixed { color: [0; 3] }),
        ("breathing", KeyLight::Breathing { color: [0; 3], period_ms: 5000 }),
        ("cycle", KeyLight::Cycle { period_ms: 8000 }),
        ("wave", KeyLight::Wave { period_ms: 4000, direction: 1 }),
        ("ripple", KeyLight::Ripple { color: [0; 3] }),
    ];
    let mut out: Vec<&str> = samples.iter().filter(|(_, l)| clusters.iter().any(|c| cluster_params(c, l).is_some())).map(|(k, _)| *k).collect();
    if per_key {
        out.push("keys");
    }
    out
}

/// Read the clusters and the effects each one has.
pub fn clusters(o: &Opened) -> Result<Vec<Cluster>> {
    let info = o.ch.call(o.devidx, RGB_EFFECTS, 0, &[0xFF, 0xFF, 0]).map_err(e)?;
    let count = *info.get(2).ok_or_else(|| anyhow!("照明の情報が短すぎます"))?;
    let mut out = vec![];
    for c in 0..count.min(8) {
        let ci = o.ch.call(o.devidx, RGB_EFFECTS, 0, &[c, 0xFF, 0]).map_err(e)?;
        let effects = ci.get(4).copied().unwrap_or(0);
        let mut cl = Cluster { id: c, ..Default::default() };
        for i in 0..effects.min(16) {
            let r = o.ch.call(o.devidx, RGB_EFFECTS, 0, &[c, i, 0]).map_err(e)?;
            let id = u16::from_be_bytes([r.get(2).copied().unwrap_or(0xFF), r.get(3).copied().unwrap_or(0xFF)]);
            if !cl.effects.iter().any(|x| x.1 == id) {
                cl.effects.push((i, id));
                cl.units.push((id, u16::from_be_bytes([r.get(6).copied().unwrap_or(0), r.get(7).copied().unwrap_or(0)])));
            }
        }
        out.push(cl);
    }
    Ok(out)
}

const OFF: u16 = 0x0000;
const FIXED: u16 = 0x0001;
const BREATHING: u16 = 0x000A;
const CYCLE: u16 = 0x0015;
const WAVE: u16 = 0x0016;
const RIPPLE: u16 = 0x0017;

/// Effect id and its 10 parameter bytes (layouts of RgbEffects v4, as on the G515 TKL).
pub fn effect(light: &KeyLight) -> (u16, [u8; 10]) {
    let mut p = [0u8; 10];
    let period = |p: &mut [u8; 10], at: usize, ms: u16| p[at..at + 2].copy_from_slice(&ms.to_be_bytes());
    let id = match light {
        KeyLight::Off => OFF,
        KeyLight::Fixed { color } => {
            p[..3].copy_from_slice(color);
            p[3] = 0x02; // switch at once
            FIXED
        }
        KeyLight::Breathing { color, period_ms } => {
            p[..3].copy_from_slice(color);
            period(&mut p, 3, *period_ms);
            p[6] = 100; // intensity
            BREATHING
        }
        KeyLight::Cycle { period_ms } => {
            p[1] = 0xFF; // saturation
            period(&mut p, 6, *period_ms);
            p[8] = 100;
            CYCLE
        }
        KeyLight::Wave { period_ms, direction } => {
            p[1] = 0xFF;
            period(&mut p, 6, *period_ms);
            p[8] = 100;
            p[9] = *direction;
            WAVE
        }
        // Shown with show_keys; as an effect (keyboards without per-key colors) the base color.
        KeyLight::Keys { color, .. } => {
            p[..3].copy_from_slice(color);
            p[3] = 0x02;
            FIXED
        }
        KeyLight::Ripple { color } => {
            p[..3].copy_from_slice(color);
            p[3] = 0xFF;
            period(&mut p, 6, 50);
            RIPPLE
        }
    };
    (id, p)
}

/// Effect id and its 10 parameter bytes for ColorLedEffects 0x8070 (layouts of the feature's
/// spec, as collected in logirgb's research notes: static color 0 mode 3; breathe color 0
/// period 3-4 waveform 5 intensity 6; cycle period 5-6 intensity 7; wave start/stop colors 0-5,
/// period LSB 6, direction 7, intensity 8, period MSB 9; ripple color 0 period 4-5).
/// Periods are rounded to the effect's unit by `cluster_params`.
pub fn led_effect(light: &KeyLight) -> (u16, [u8; 10]) {
    let mut p = [0u8; 10];
    let period = |p: &mut [u8; 10], at: usize, ms: u16| p[at..at + 2].copy_from_slice(&ms.to_be_bytes());
    let id = match light {
        KeyLight::Off => OFF,
        KeyLight::Fixed { color } | KeyLight::Keys { color, .. } => {
            p[..3].copy_from_slice(color);
            p[3] = 0x02; // no ramp
            FIXED
        }
        KeyLight::Breathing { color, period_ms } => {
            p[..3].copy_from_slice(color);
            period(&mut p, 3, *period_ms);
            p[6] = 100;
            BREATHING
        }
        KeyLight::Cycle { period_ms } => {
            period(&mut p, 5, *period_ms);
            p[7] = 100;
            0x0003
        }
        KeyLight::Wave { period_ms, direction } => {
            let [hi, lo] = period_ms.to_be_bytes();
            p[6] = lo;
            p[7] = *direction;
            p[8] = 100;
            p[9] = hi;
            0x0004
        }
        KeyLight::Ripple { color } => {
            p[..3].copy_from_slice(color);
            period(&mut p, 4, 30);
            0x000B
        }
    };
    (id, p)
}

/// The period of an 0x8070 effect, where its layout keeps it: (MSB offset, LSB offset).
fn led_period_at(id: u16) -> Option<(usize, usize)> {
    match id {
        0x000A => Some((3, 4)),
        0x0003 => Some((5, 6)),
        0x0004 => Some((9, 6)),
        0x000B => Some((4, 5)),
        _ => None,
    }
}

/// The request for one cluster, if the cluster has that effect. RAM only.
pub fn cluster_params(cl: &Cluster, light: &KeyLight) -> Option<[u8; 16]> {
    let (mut id, mut params) = if cl.api == Api::Led { led_effect(light) } else { effect(light) };
    // Older RgbEffects (G813, v0) list the effects by the older ids (cycle 0x03, wave 0x04,
    // ripple 0x0B), with the older layouts.
    let older = cl.api == Api::Rgb && cl.index(id).is_none() && {
        let (oid, _) = led_effect(light);
        oid != id && cl.index(oid).is_some()
    };
    if older {
        (id, params) = led_effect(light);
    }
    if cl.api == Api::Led || older {
        if let Some((hi, lo)) = led_period_at(id) {
            let ms = round_to(u16::from_be_bytes([params[hi], params[lo]]), cl.unit(id));
            [params[hi], params[lo]] = ms.to_be_bytes();
        }
    }
    let mut p = [0u8; 16];
    p[0] = cl.id;
    p[1] = cl.index(id)?;
    p[2..12].copy_from_slice(&params);
    // RAM only: the keyboard's own effect returns when released.
    p[12] = if cl.api == Api::Led { LED_RAM } else { 0x01 };
    Some(p)
}

/// Take the lighting over and show `light` on every cluster that can.
/// Checks support first; if a request fails after the takeover, hands the lighting back.
pub fn show(o: &Opened, clusters: &[Cluster], light: &KeyLight) -> Result<()> {
    let reqs: Vec<[u8; 16]> = clusters.iter().filter_map(|cl| cluster_params(cl, light)).collect();
    if reqs.is_empty() {
        return Err(super::onboard_dev::Settled(format!("この機器の照明は「{}」に対応していません", light.describe())).into());
    }
    let api = clusters.first().map(|c| c.api).unwrap_or_default();
    // ColorLedEffects: not taken over (the keyboard would stop animating); its own effect is
    // written back on release instead (see led_saved).
    if api == Api::Rgb {
        take(o, api)?;
    } else {
        // Per-key colors may have taken it over before.
        let _ = o.ch.write_call(o.devidx, COLOR_LED_EFFECTS, 8, &[0x00, 0x00]);
    }
    let (feature, f) = if api == Api::Led { (COLOR_LED_EFFECTS, 3) } else { (RGB_EFFECTS, 1) };
    for p in &reqs {
        if let Err(err) = o.ch.write_call(o.devidx, feature, f, p) {
            if api == Api::Rgb {
                let _ = release(o, api, &[]);
            }
            return Err(e(err));
        }
    }
    Ok(())
}

/// Take the lighting over from the keyboard's own effect.
fn take(o: &Opened, api: Api) -> Result<()> {
    match api {
        Api::Rgb => o.ch.write_call(o.devidx, RGB_EFFECTS, 5, &[0x01, 0x03, 0x00]),
        Api::Led => o.ch.write_call(o.devidx, COLOR_LED_EFFECTS, 8, &[0x01, 0x00]),
    }
    .map_err(e)?;
    Ok(())
}

/// Key zones the keyboard can color one by one (PerKeyLightingV2 0x8081 getInfo: a bitmap
/// after two header bytes, zone i = bit i%8 of byte i/8).
pub fn key_zone_pages(o: &Opened) -> Result<Vec<Vec<u8>>> {
    (0..3u8).map(|page| o.ch.call(o.devidx, PER_KEY_LIGHTING, 0, &[0, 0, page]).map_err(e)).collect()
}

pub fn key_zones(o: &Opened) -> Result<Vec<u8>> {
    // The G515 answers every page the same (zones 1..111), so only the first is read.
    let r = o.ch.call(o.devidx, PER_KEY_LIGHTING, 0, &[0, 0, 0]).map_err(e)?;
    Ok(zones_of(r.get(2..).unwrap_or(&[])))
}

fn zones_of(bitmap: &[u8]) -> Vec<u8> {
    (1..=254u8).filter(|&i| bitmap.get(i as usize / 8).is_some_and(|b| b >> (i % 8) & 1 == 1)).collect()
}

/// The requests that paint `base` on every zone, then each of `keys` in its own color:
/// (function, params).
pub fn key_requests(zones: &[u8], base: [u8; 3], keys: &[(u8, [u8; 3])]) -> Vec<(u8, Vec<u8>)> {
    let mut out = vec![];
    // The base color as single zones too: the G515 refuses the range and many-zone requests.
    let mut all: Vec<(u8, [u8; 3])> = zones.iter().filter(|z| !keys.iter().any(|k| k.0 == **z)).map(|&z| (z, base)).collect();
    all.extend_from_slice(keys);
    let keys = &all[..];
    // Keys four at a time (setIndividualRgbZones), grouped by color.
    let mut by_color: Vec<([u8; 3], Vec<u8>)> = vec![];
    for &(z, c) in keys {
        match by_color.iter_mut().find(|x| x.0 == c) {
            Some(x) => x.1.push(z),
            None => by_color.push((c, vec![z])),
        }
    }
    let singles: Vec<(u8, [u8; 3])> = by_color.into_iter().flat_map(|(c, zs)| zs.into_iter().map(move |z| (z, c))).collect();
    for chunk in singles.chunks(4) {
        out.push((1, chunk.iter().flat_map(|(z, c)| [*z, c[0], c[1], c[2]]).collect()));
    }
    out.push((7, vec![0])); // frame end: show it
    out
}

/// Take the lighting over and color the keys one by one (RAM only, like `show`).
pub fn show_keys(o: &Opened, zones: &[u8], base: [u8; 3], keys: &[(u8, [u8; 3])]) -> Result<()> {
    take(o, Api::Rgb)?;
    for (f, p) in key_requests(zones, base, keys) {
        if let Err(err) = o.ch.write_call(o.devidx, PER_KEY_LIGHTING, f, &p) {
            let _ = release(o, Api::Rgb, &[]);
            return Err(anyhow!("キーごとの色を送れません（{:?}、関数 {} {:02X?}）", err, f, p));
        }
    }
    Ok(())
}

/// The USB usage of a lighting zone (zones are usage - 3; Japanese keys 99-103; modifiers
/// 104-111), for the older per-key lighting that takes usages.
pub fn usage_of_zone(z: u8) -> Option<u8> {
    match z {
        1..=98 => Some(z + 3),
        99..=103 => Some(0x87 + (z - 99)),
        104..=111 => Some(0xE0 + (z - 104)),
        _ => None,
    }
}

/// The requests of the older per-key lighting (PerKeyLighting 0x8080): keys three at a time
/// (fn 3: key type 0001 = keyboard keys, count, (usage, r, g, b)...), then the frame end (fn 5).
pub fn key_requests_v1(keys: &[(u8, [u8; 3])]) -> Vec<(u8, Vec<u8>)> {
    let mut out: Vec<(u8, Vec<u8>)> = keys
        .chunks(3)
        .map(|c| {
            let mut p = vec![0x00, 0x01, 0x00, c.len() as u8];
            for (u, rgb) in c {
                p.extend_from_slice(&[*u, rgb[0], rgb[1], rgb[2]]);
            }
            (3, p)
        })
        .collect();
    out.push((5, vec![0]));
    out
}

/// Older keyboards (G512): the base color as a fixed effect (ColorLedEffects), then the keys'
/// own colors on top (PerKeyLighting 0x8080). RAM only, like `show`.
pub fn show_keys_v1(o: &Opened, clusters: &[Cluster], base: [u8; 3], keys: &[(u8, [u8; 3])]) -> Result<()> {
    show(o, clusters, &KeyLight::Fixed { color: base })?;
    take(o, Api::Led)?;
    let keys: Vec<(u8, [u8; 3])> = keys.iter().filter_map(|(z, c)| Some((usage_of_zone(*z)?, *c))).collect();
    for (f, p) in key_requests_v1(&keys) {
        if let Err(err) = o.ch.write_call(o.devidx, super::hidpp::PER_KEY_LIGHTING_V1, f, &p) {
            let _ = o.ch.write_call(o.devidx, COLOR_LED_EFFECTS, 8, &[0x00, 0x00]);
            return Err(anyhow!("キーごとの色を送れません（{:?}、関数 {} {:02X?}）", err, f, p));
        }
    }
    Ok(())
}

/// Brightness in percent of the keyboard's range (BrightnessControl 0x8040).
pub fn brightness(o: &Opened) -> Result<u16> {
    let r = o.ch.call(o.devidx, BRIGHTNESS, 1, &[]).map_err(e)?;
    Ok(u16::from_be_bytes([*r.first().ok_or_else(|| anyhow!("明るさの応答が短すぎます"))?, r.get(1).copied().unwrap_or(0)]))
}

/// Set the raw brightness value. `percent_of` turns a percent into the keyboard's scale.
pub fn set_brightness(o: &Opened, raw: u16) -> Result<()> {
    o.ch.write_call(o.devidx, BRIGHTNESS, 2, &raw.to_be_bytes()).map_err(e)?;
    Ok(())
}

/// (min, max) of the keyboard's brightness scale.
pub fn brightness_range(o: &Opened) -> Result<(u16, u16)> {
    let r = o.ch.call(o.devidx, BRIGHTNESS, 0, &[]).map_err(e)?;
    if r.len() < 6 {
        anyhow::bail!("明るさの情報が短すぎます");
    }
    let max = u16::from_be_bytes([r[0], r[1]]);
    let min = u16::from_be_bytes([r[4], r[5]]);
    Ok((min, max.max(1)))
}

pub fn percent_of(range: (u16, u16), percent: u8) -> u16 {
    let (min, max) = range;
    (min as u32 + (max.saturating_sub(min) as u32) * percent.min(100) as u32 / 100) as u16
}

/// Give the lighting back to the keyboard (its own effect runs again). ColorLedEffects:
/// `saved` (led_saved) is written back, as the keyboard keeps what was set last.
pub fn release(o: &Opened, api: Api, saved: &[Vec<u8>]) -> Result<()> {
    match api {
        Api::Rgb => o.ch.write_call(o.devidx, RGB_EFFECTS, 5, &[0x01, 0x00, 0x00]).map_err(e)?,
        Api::Led => {
            o.ch.write_call(o.devidx, COLOR_LED_EFFECTS, 8, &[0x00, 0x00]).map_err(e)?;
            for p in saved {
                o.ch.write_call(o.devidx, COLOR_LED_EFFECTS, 3, p).map_err(e)?;
            }
            vec![]
        }
    };
    Ok(())
}

/// The last byte of a ColorLedEffects setZoneEffect: RAM only (not stored in the keyboard).
const LED_RAM: u8 = 0x00;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_match_what_the_keyboards_accepted() {
        // G813 / G515: cluster 0, fixed = index 1, off = index 0.
        let cl = Cluster { id: 0, effects: vec![(0, 0x0000), (1, 0x0001), (2, 0x000A), (3, 0x0015), (4, 0x0016), (5, 0x0017)], api: Api::Rgb, units: vec![] };
        let p = cluster_params(&cl, &KeyLight::Fixed { color: [0xFF, 0x80, 0] }).unwrap();
        assert_eq!(p[..13], [0, 1, 0xFF, 0x80, 0, 2, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(cluster_params(&cl, &KeyLight::Off).unwrap()[..2], [0, 0]);
        assert!(cluster_params(&Cluster { id: 1, effects: vec![], api: Api::Rgb, units: vec![] }, &KeyLight::Off).is_none());
        // G512 (ColorLedEffects): effects as it listed them (index, id).
        let led = Cluster {
            id: 0,
            effects: vec![(0, 0), (1, 1), (2, 0x0A), (3, 0x03), (4, 0x04), (5, 0x05), (6, 0x0B)],
            api: Api::Led,
            units: vec![(0x0A, 1000), (0x03, 1000), (0x04, 30), (0x0B, 30)],
        };
        assert_eq!(cluster_params(&led, &KeyLight::Fixed { color: [1, 2, 3] }).unwrap()[..13], [0, 1, 1, 2, 3, 2, 0, 0, 0, 0, 0, 0, LED_RAM]);
        assert_eq!(cluster_params(&led, &KeyLight::Cycle { period_ms: 8000 }).unwrap()[..12], [0, 3, 0, 0, 0, 0, 0, 0x1F, 0x40, 100, 0, 0]);
        assert_eq!(cluster_params(&led, &KeyLight::Breathing { color: [9, 9, 9], period_ms: 3000 }).unwrap()[..12], [0, 2, 9, 9, 9, 0x0B, 0xB8, 0, 100, 0, 0, 0]);
        assert_eq!(cluster_params(&led, &KeyLight::Ripple { color: [1, 1, 1] }).unwrap()[..8], [0, 6, 1, 1, 1, 0, 0, 30]);
        // Wave: period split (LSB at 6, MSB at 9), rounded to its 30 ms unit (4000 -> 3990).
        let w = cluster_params(&led, &KeyLight::Wave { period_ms: 4000, direction: 6 }).unwrap();
        assert_eq!(w[..12], [0, 4, 0, 0, 0, 0, 0, 0, 0x96, 6, 100, 0x0F]);
        // Breathing at 2500 ms becomes 3000 (a 1000 ms unit).
        assert_eq!(cluster_params(&led, &KeyLight::Breathing { color: [0; 3], period_ms: 2500 }).unwrap()[5..7], [0x0B, 0xB8]);
        assert_eq!(round_to(10, 30), 30);
        // G813 (RgbEffects v0): cycle, wave and ripple by the older ids and layouts.
        let g813 = Cluster { id: 1, effects: vec![(0, 0), (1, 1), (2, 0x0A), (3, 0x03), (4, 0x04), (5, 0x0B)], api: Api::Rgb, units: vec![(0x0B, 0)] };
        assert_eq!(cluster_params(&g813, &KeyLight::Ripple { color: [1, 2, 3] }).unwrap()[..8], [1, 5, 1, 2, 3, 0, 0, 30]);
        assert_eq!(cluster_params(&g813, &KeyLight::Cycle { period_ms: 8000 }).unwrap()[..2], [1, 3]);
        assert_eq!(kinds(&[g813], false), vec!["off", "fixed", "breathing", "cycle", "wave", "ripple"]);
    }

    #[test]
    fn effect_layouts() {
        let cl = Cluster { id: 0, effects: vec![(2, 0x000A), (3, 0x0015), (4, 0x0016), (5, 0x0017)], api: Api::Rgb, units: vec![] };
        let b = cluster_params(&cl, &KeyLight::Breathing { color: [0, 0, 0xFF], period_ms: 3000 }).unwrap();
        assert_eq!(b[..13], [0, 2, 0, 0, 0xFF, 0x0B, 0xB8, 0, 100, 0, 0, 0, 1]);
        let c = cluster_params(&cl, &KeyLight::Cycle { period_ms: 8000 }).unwrap();
        assert_eq!(c[..13], [0, 3, 0, 0xFF, 0, 0, 0, 0, 0x1F, 0x40, 100, 0, 1]);
        let w = cluster_params(&cl, &KeyLight::Wave { period_ms: 4000, direction: 1 }).unwrap();
        assert_eq!(w[..13], [0, 4, 0, 0xFF, 0, 0, 0, 0, 0x0F, 0xA0, 100, 1, 1]);
        let r = cluster_params(&cl, &KeyLight::Ripple { color: [1, 2, 3] }).unwrap();
        assert_eq!(r[..13], [0, 5, 1, 2, 3, 0xFF, 0, 0, 0, 50, 0, 0, 1]);
    }

    #[test]
    fn key_color_requests() {
        assert_eq!(zones_of(&[0b0000_0110, 0b1000_0000]), vec![1, 2, 15]);
        let r = key_requests(&[1, 2, 3], [0, 0, 9], &[(2, [255, 0, 0])]);
        assert_eq!(r, vec![(1, vec![1, 0, 0, 9, 3, 0, 0, 9, 2, 255, 0, 0]), (7, vec![0])]);
        let many: Vec<(u8, [u8; 3])> = (1..=5).map(|z| (z, [1, 2, 3])).collect();
        let r = key_requests(&[], [0, 0, 0], &many);
        assert_eq!(r.len(), 3); // 4 + 1 keys, then the frame end
    }

    #[test]
    fn older_key_color_requests() {
        assert_eq!(usage_of_zone(1), Some(0x04)); // A
        assert_eq!(usage_of_zone(104), Some(0xE0)); // left Ctrl
        assert_eq!(usage_of_zone(102), Some(0x8A)); // 変換
        let keys: Vec<(u8, [u8; 3])> = (4..8).map(|u| (u, [1, 2, 3])).collect();
        let r = key_requests_v1(&keys);
        assert_eq!(r[0], (3, vec![0, 1, 0, 3, 4, 1, 2, 3, 5, 1, 2, 3, 6, 1, 2, 3]));
        assert_eq!(r[1], (3, vec![0, 1, 0, 1, 7, 1, 2, 3]));
        assert_eq!(r[2], (5, vec![0]));
    }

    #[test]
    fn brightness_scale() {
        assert_eq!(percent_of((0, 100), 40), 40);
        assert_eq!(percent_of((10, 110), 50), 60);
        assert_eq!(percent_of((0, 255), 200), 255);
    }
}
