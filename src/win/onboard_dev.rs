//! OnboardProfiles (0x8100) on a real device: dump, write a sector with read-back, select.
//!
//! Every write goes through `Channel::write_call`, i.e. through the protection list.
//! A sector is only written after it was read and parsed (CRC verified), and every write is
//! read back and compared byte for byte.

use super::hid::{self, UsbDevice};
use super::hidpp::{self, CallError, Channel, DeviceProbe, ONBOARD_PROFILES};
use crate::onboard::{self, Profile};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Sectors at or above this are read-only ROM (factory profiles).
pub const ROM_SECTOR_BASE: u16 = 0x0100;

fn e(c: CallError) -> anyhow::Error {
    anyhow!("{}", c)
}

pub struct Opened {
    pub ch: Channel,
    pub devidx: u8,
    pub usb: UsbDevice,
    pub probe: DeviceProbe,
}

impl Opened {
    pub fn name(&self) -> String {
        self.probe.name.clone().unwrap_or_else(|| self.usb.product.clone())
    }
    pub fn unit_id(&self) -> String {
        self.probe.unit_id.clone().unwrap_or_default()
    }
    /// Allow writes to this device (fails for protected / unidentified devices). The unit ID
    /// is read again on this very channel, so a swapped or re-paired device is never written
    /// with an identity taken from an earlier listing.
    pub fn authorize(&self) -> Result<()> {
        let r = self.ch.call(self.devidx, hidpp::DEVICE_INFO, 0, &[]).map_err(e)?;
        let unit: String = r[1..5].iter().map(|x| format!("{:02X}", x)).collect();
        if self.probe.unit_id.as_deref() != Some(unit.as_str()) {
            bail!("機器の取り違えを防ぐため書き込みません。ユニット ID が一致しません");
        }
        self.ch
            .authorize_writes(self.devidx, self.usb.pid, self.probe.unit_id.clone(), self.probe.model_ids.clone())
            .map_err(|m| anyhow!(m))
    }
}

/// Open the HID++ channel of the one HID++ device matching `selector`: its unit ID, its
/// HID++ name, or (for a USB device with a single HID++ device) its USB key or model name.
/// A receiver with several devices must be addressed by unit ID or device name.
pub fn open(selector: &str) -> Result<Opened> {
    let sel = selector.to_lowercase();
    let devices = hid::list(true)?;
    let mut matches: Vec<(UsbDevice, DeviceProbe)> = vec![];
    for d in devices.into_iter().filter(|d| !d.is_virtual) {
        let usb_match = d.key.to_lowercase().contains(&sel)
            || d.known_as.is_some_and(|k| k.to_lowercase().contains(&sel))
            || d.product.to_lowercase().contains(&sel);
        let direct: Vec<DeviceProbe> = d
            .hidpp
            .iter()
            .filter(|p| {
                p.unit_id.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(selector.trim()))
                    || p.name.as_deref().is_some_and(|n| n.to_lowercase().contains(&sel))
            })
            .cloned()
            .collect();
        if !direct.is_empty() {
            for p in direct {
                matches.push((d.clone(), p));
            }
        } else if usb_match {
            match d.hidpp.len() {
                0 => bail!("{} は HID++ に応答していません", d.key),
                1 => matches.push((d.clone(), d.hidpp[0].clone())),
                _ => bail!("{} には機器が複数つながっています。ユニット ID か機器名で指定してください", d.key),
            }
        }
    }
    let (dev, probe) = match matches.len() {
        0 => bail!("「{}」に当てはまる機器がありません。`ahub devices` で確かめられます", selector),
        1 => matches.into_iter().next().unwrap(),
        _ => bail!(
            "「{}」に当てはまる機器が複数あります：{}",
            selector,
            matches
                .iter()
                .map(|(d, p)| format!("{}（{}）", p.name.clone().unwrap_or(d.key.clone()), p.unit_id.clone().unwrap_or_default()))
                .collect::<Vec<_>>()
                .join("、")
        ),
    };
    open_device(dev, probe)
}

/// Onboard profile formats whose layout we verified (libratbag formats 1–3; G502 HERO = 2).
/// Other formats are shown but never written.
pub const WRITABLE_FORMATS: &[u8] = &[1, 2, 3];
/// Format 4 (G813/G815 keyboards): same sector layout and CRC for the key slots at 0x20 (read
/// from a G813: G1–G5 hold the keys set there, the CRC matches), so keyboards may write it.
pub const KEYBOARD_FORMATS: &[u8] = &[4];

pub fn format_writable(inf: &Info, kind: Option<&str>) -> bool {
    inf.memory_model == 1
        && (WRITABLE_FORMATS.contains(&inf.profile_format) || kind == Some("キーボード") && KEYBOARD_FORMATS.contains(&inf.profile_format))
}

/// Why the onboard memory of this device must not be written, if so.
pub fn write_blocker(o: &Opened, inf: &Info) -> Option<String> {
    if let Err(e) = o.authorize() {
        return Some(e.to_string());
    }
    if !format_writable(inf, o.probe.device_type.as_deref()) {
        return Some(format!(
            "本体プロファイルの形式 メモリ {}・形式 {} は、データの並びを確かめていないため、表示だけにして書き込みません",
            inf.memory_model, inf.profile_format
        ));
    }
    None
}

/// Why bindings must not be copied from this source (a backup or a connected device): its
/// layout is not one we verified, or it is a keyboard (G keys are not mouse buttons).
/// `live` = a connected device (false = a backup file).
pub fn migrate_source_blocker(inf: &Info, kind: Option<&str>, live: bool) -> Option<String> {
    if kind == Some("キーボード") {
        return Some("キーボードの割り当ては、マウスへ移せません".into());
    }
    if kind.is_none() {
        // Unknown kind: a keyboard cannot be ruled out.
        return Some(if live {
            "この機器の種類を読み取れなかったため、元にできません".into()
        } else {
            "機器の種類が記録されていない古いバックアップです。前のマウスをつなぎ、`ahub onboard dump \"<前のマウスの名前>\"` で新しいバックアップを取ってください（読み取りだけです）".into()
        });
    }
    if inf.memory_model != 1 || !WRITABLE_FORMATS.contains(&inf.profile_format) {
        return Some(format!(
            "元の本体プロファイルの形式 メモリ {}・形式 {} は、データの並びを確かめていないため移せません",
            inf.memory_model, inf.profile_format
        ));
    }
    None
}

/// Serialize onboard edits of one device across processes (UI, CLI): held from the first read
/// through backup, write and read-back.
pub fn lock_device(o: &Opened) -> Result<DeviceLocks> {
    // A file lock works across Windows sessions and users (unlike a Local\ mutex). The
    // machine-wide folder is resolved through the known-folder API; if it cannot be found the
    // edit is refused rather than locking somewhere other editors would not look.
    let dir = programdata()?.join("AltHub").join("locks");
    std::fs::create_dir_all(&dir)?;
    let name = format!("onboard-{}", o.unit_id());
    let shared = crate::config::FileLock::acquire(&dir.join(&name))?;
    // Also take the lock older versions used (per user), so an old window still open during an
    // upgrade cannot edit the same device at the same time.
    let mut legacy = vec![];
    // Earlier builds used: a per-user folder, and ProgramData under the pre-rename name
    // ("MyGHub", the name before Alt Hub).
    let env_dir = std::env::var_os("ProgramData")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("MyGHub")
        .join("locks");
    // Compare resolved locations (junctions, different spellings) against every lock we hold.
    let resolve = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let mut held = vec![resolve(&dir)];
    for d in [crate::paths::legacy_device_lock_dir(), env_dir] {
        if std::fs::create_dir_all(&d).is_err() {
            continue;
        }
        let real = resolve(&d);
        if held.contains(&real) {
            continue;
        }
        legacy.push((d.clone(), crate::config::FileLock::acquire(&d.join(&name))?));
        held.push(real);
    }
    Ok(DeviceLocks { _shared: shared, _legacy: legacy.into_iter().map(|(_, l)| l).collect() })
}

/// All device locks, released together.
pub struct DeviceLocks {
    _shared: crate::config::FileLock,
    _legacy: Vec<crate::config::FileLock>,
}

fn programdata() -> Result<std::path::PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramData, KF_FLAG_DEFAULT, None)
            .map_err(|e| anyhow!("共有フォルダー ProgramData が見つからないため書き込みません：{}", e.message()))?;
        Ok(std::path::PathBuf::from(super::take_pwstr(p)))
    }
}

/// Read the profile directory and refuse to use it if its CRC does not match.
pub fn read_directory(o: &Opened, inf: &Info) -> Result<Vec<onboard::DirEntry>> {
    let dir = read_sector(o, 0, inf.sector_size)?;
    if !onboard::crc_ok(&dir) {
        bail!("プロファイルの一覧のセクター 0 で、チェックサムが一致しません。書き込みません");
    }
    Ok(onboard::parse_directory(&dir))
}

/// Open the HID++ channel of an already listed device.
pub fn open_device(dev: UsbDevice, probe: DeviceProbe) -> Result<Opened> {
    let path = dev
        .interfaces
        .iter()
        .find(|i| i.role == "HID++ long")
        .map(|i| i.path.clone())
        .ok_or_else(|| anyhow!("HID++ long のコレクションがありません"))?;
    let api = hidapi::HidApi::new()?;
    let cpath = std::ffi::CString::new(path)?;
    let ch = hidpp::open(&api, &cpath, dev.pid, Duration::from_millis(500))?;
    Ok(Opened { ch, devidx: probe.device_index, usb: dev, probe })
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Info {
    pub memory_model: u8,
    pub profile_format: u8,
    pub macro_format: u8,
    pub profile_count: u8,
    pub profile_count_oob: u8,
    pub button_count: u8,
    pub sector_count: u8,
    pub sector_size: u16,
}

pub fn info(o: &Opened) -> Result<Info> {
    let r = o.ch.call(o.devidx, ONBOARD_PROFILES, 0, &[]).map_err(e)?;
    Ok(Info {
        memory_model: r[0],
        profile_format: r[1],
        macro_format: r[2],
        profile_count: r[3],
        profile_count_oob: r[4],
        button_count: r[5],
        sector_count: r[6],
        sector_size: u16::from_be_bytes([r[7], r[8]]),
    })
}

/// 1 = onboard (device applies its stored profile), 2 = host (software controls it).
pub fn mode(o: &Opened) -> Result<u8> {
    Ok(o.ch.call(o.devidx, ONBOARD_PROFILES, 2, &[]).map_err(e)?[0])
}

/// Current profile number (1-based) or sector, as reported by the device.
pub fn current_profile(o: &Opened) -> Result<u16> {
    let r = o.ch.call(o.devidx, ONBOARD_PROFILES, 4, &[]).map_err(e)?;
    Ok(u16::from_be_bytes([r[0], r[1]]))
}

/// What each button did out of the box: the first factory (ROM) profile, read only.
pub fn factory_bindings(o: &Opened, inf: &Info) -> Result<Vec<onboard::Binding>> {
    let dir = read_sector(o, ROM_SECTOR_BASE, inf.sector_size)?;
    let first = onboard::parse_directory(&dir)
        .into_iter()
        .find(|e| e.sector > ROM_SECTOR_BASE)
        .ok_or_else(|| anyhow!("出荷時のプロファイルが見つかりません"))?;
    Ok(onboard::factory_bindings(&read_sector(o, first.sector, inf.sector_size)?, inf.button_count as usize))
}

pub fn current_dpi_index(o: &Opened) -> Result<u8> {
    Ok(o.ch.call(o.devidx, ONBOARD_PROFILES, 0xB, &[]).map_err(e)?[0])
}

pub fn read_sector(o: &Opened, sector: u16, size: u16) -> Result<Vec<u8>> {
    let size = size as usize;
    if size < 16 {
        bail!("セクターの大きさが不正です（{}）", size);
    }
    let mut out = vec![0u8; size];
    let mut off = 0usize;
    while off < size {
        // The device refuses reads past the end; read the last chunk aligned to the end.
        let at = off.min(size - 16);
        let s = sector.to_be_bytes();
        let a = (at as u16).to_be_bytes();
        let r = o
            .ch
            .call(o.devidx, ONBOARD_PROFILES, 5, &[s[0], s[1], a[0], a[1]])
            .map_err(e)
            .with_context(|| format!("セクター 0x{:04X} の {} バイト目を読めません", sector, at))?;
        out[at..at + 16].copy_from_slice(&r[..16]);
        off = at + 16;
    }
    Ok(out)
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct SectorDump {
    pub sector: u16,
    pub hex: String,
    pub crc_ok: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Dump {
    pub created_unix_ms: u128,
    pub device_name: String,
    /// "マウス" / "キーボード" (absent in older backups).
    #[serde(default)]
    pub kind: Option<String>,
    pub usb_pid: u16,
    pub unit_id: String,
    pub info: Info,
    pub mode: u8,
    pub current_profile: u16,
    pub directory: SectorDump,
    pub profiles: Vec<SectorDump>,
}

pub fn to_hex(b: &[u8]) -> String {
    onboard::to_hex(b)
}

pub fn from_hex(s: &str) -> Result<Vec<u8>> {
    onboard::from_hex(s).map_err(|m| anyhow!(m))
}

/// Read the directory and every user profile sector it lists (plus ROM ones for reference).
pub fn dump(o: &Opened) -> Result<Dump> {
    let inf = info(o)?;
    let dir = read_sector(o, 0, inf.sector_size)?;
    let mut profiles = vec![];
    for entry in onboard::parse_directory(&dir) {
        let data = read_sector(o, entry.sector, inf.sector_size)?;
        profiles.push(SectorDump { sector: entry.sector, crc_ok: onboard::crc_ok(&data), hex: to_hex(&data) });
    }
    Ok(Dump {
        created_unix_ms: crate::status::unix_ms(),
        device_name: o.name(),
        kind: o.probe.device_type.clone(),
        usb_pid: o.usb.pid,
        unit_id: o.unit_id(),
        mode: mode(o)?,
        current_profile: current_profile(o)?,
        directory: SectorDump { sector: 0, crc_ok: onboard::crc_ok(&dir), hex: to_hex(&dir) },
        info: inf,
        profiles,
    })
}

/// Save a dump under `~/.alt-hub/backups` and return its path.
pub fn save_dump(d: &Dump) -> Result<std::path::PathBuf> {
    let dir = crate::paths::home().join("backups");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}-{}.json", d.unit_id, d.created_unix_ms));
    std::fs::write(&path, serde_json::to_string_pretty(d)? + "\n")?;
    Ok(path)
}

/// Write one user profile sector and verify by reading it back.
/// Refuses ROM sectors, sectors not listed in the directory, and data that does not parse.
/// A sector a new macro may go to: after the profiles, not listed in the directory, not used
/// by any profile's button, and erased (all 0xFF: flash only turns 1s into 0s, so a macro is
/// written into erased space only).
pub fn free_macro_sector(o: &Opened, inf: &Info) -> Result<Option<u16>> {
    let dir = read_directory(o, inf)?;
    let mut used: Vec<u16> = dir.iter().map(|d| d.sector).collect();
    for d in &dir {
        if let Ok(p) = Profile::parse(&read_sector(o, d.sector, inf.sector_size)?) {
            for b in p.buttons.iter().chain(p.alt_buttons.iter()) {
                if let onboard::Binding::Macro { page, .. } = b {
                    used.push(*page as u16);
                }
            }
        }
    }
    let first = inf.profile_count as u16 + 1;
    for s in first..inf.sector_count as u16 {
        if s == 0 || used.contains(&s) {
            continue;
        }
        if read_sector(o, s, inf.sector_size)?.iter().all(|b| *b == 0xFF) {
            return Ok(Some(s));
        }
    }
    Ok(None)
}

/// Write a macro sector (no CRC, as G HUB does). The device answers the end of the write with
/// error 0x04 (no valid CRC) but keeps the bytes, so the sector is read back to be sure.
pub fn write_macro_sector(o: &Opened, sector: u16, data: &[u8]) -> Result<()> {
    let inf = info(o)?;
    if let Some(why) = write_blocker(o, &inf) {
        bail!(why);
    }
    if data.len() != inf.sector_size as usize {
        bail!("データの大きさ（{}）がセクターの大きさ（{}）と違います", data.len(), inf.sector_size);
    }
    if sector <= inf.profile_count as u16 || sector >= inf.sector_count as u16 || read_directory(o, &inf)?.iter().any(|d| d.sector == sector) {
        bail!("セクター 0x{:04X} はマクロの置き場所ではありません", sector);
    }
    let s = sector.to_be_bytes();
    let n = (data.len() as u16).to_be_bytes();
    let _exclusive = o.ch.exclusive().map_err(e)?;
    let failed = |err: anyhow::Error| anyhow::Error::new(WriteFailed(format!("{:#}", err)));
    o.ch.write_call(o.devidx, ONBOARD_PROFILES, 6, &[s[0], s[1], 0, 0, n[0], n[1]]).map_err(|x| failed(e(x)))?;
    for chunk in data.chunks(16) {
        let mut buf = [0u8; 16];
        buf[..chunk.len()].copy_from_slice(chunk);
        o.ch.write_call(o.devidx, ONBOARD_PROFILES, 7, &buf).map_err(|x| failed(e(x)))?;
    }
    match o.ch.write_call(o.devidx, ONBOARD_PROFILES, 8, &[]) {
        Ok(_) | Err(super::hidpp::CallError::Device(0x04)) => {}
        Err(x) => return Err(failed(e(x))),
    }
    let back = read_sector(o, sector, inf.sector_size).map_err(failed)?;
    if back != data {
        return Err(failed(anyhow!("マクロを書き込んだあと、読み戻した中身が一致しません。セクター 0x{:04X}", sector)));
    }
    Ok(())
}

pub fn write_profile_sector(o: &Opened, sector: u16, data: &[u8]) -> Result<()> {
    write_sector_checked(o, sector, data, false)
}

/// Like [`write_profile_sector`], but with `repair` the current contents may be corrupt
/// (used by restore: a validated backup may replace a sector damaged by an interrupted write).
fn write_sector_checked(o: &Opened, sector: u16, data: &[u8], repair: bool) -> Result<()> {
    let inf = info(o)?;
    if let Some(why) = write_blocker(o, &inf) {
        bail!(why);
    }
    if data.len() != inf.sector_size as usize {
        bail!("データの大きさ（{}）がセクターの大きさ（{}）と違います", data.len(), inf.sector_size);
    }
    if sector == 0 || sector >= ROM_SECTOR_BASE {
        bail!("セクター 0x{:04X} は、ディレクトリか ROM なので書き込みません", sector);
    }
    if !read_directory(o, &inf)?.iter().any(|d| d.sector == sector) {
        bail!("セクター 0x{:04X} はプロファイルの一覧にありません", sector);
    }
    Profile::parse(data).map_err(|m| anyhow!(m))?;
    // The sector being replaced must itself be a profile we understand (except when repairing
    // it from a validated backup of this very device).
    if !repair {
        Profile::parse(&read_sector(o, sector, inf.sector_size)?)
            .map_err(|m| anyhow!("いまのセクター 0x{:04X} を解釈できないため書き込みません：{}", sector, m))?;
    }
    let s = sector.to_be_bytes();
    let n = (data.len() as u16).to_be_bytes();
    // From the first write to the read-back, no other request may come in between.
    let _exclusive = o.ch.exclusive().map_err(e)?;
    // From here on flash may change: failures are reported as WriteFailed (counted by callers).
    let failed = |err: anyhow::Error| anyhow::Error::new(WriteFailed(format!("{:#}", err)));
    o.ch.write_call(o.devidx, ONBOARD_PROFILES, 6, &[s[0], s[1], 0, 0, n[0], n[1]]).map_err(|x| failed(e(x)))?;
    for chunk in data.chunks(16) {
        let mut buf = [0u8; 16];
        buf[..chunk.len()].copy_from_slice(chunk);
        o.ch.write_call(o.devidx, ONBOARD_PROFILES, 7, &buf).map_err(|x| failed(e(x)))?;
    }
    o.ch.write_call(o.devidx, ONBOARD_PROFILES, 8, &[]).map_err(|x| failed(e(x)))?;
    let back = read_sector(o, sector, inf.sector_size).map_err(failed)?;
    if back != data {
        return Err(failed(anyhow!("書き込んだあと、読み戻した中身が一致しません。バックアップから戻してください。セクター 0x{:04X}", sector)));
    }
    Ok(())
}

/// An error that retrying will not fix (the settings or the device do not allow it).
#[derive(Debug)]
pub struct Settled(pub String);
impl std::fmt::Display for Settled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Settled {}

/// A write to flash was attempted and failed (counted, so it is not repeated forever).
#[derive(Debug)]
pub struct WriteFailed(pub String);
impl std::fmt::Display for WriteFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for WriteFailed {}

/// Whether a whole sector copy can be written back to this device (put_stored_profile).
pub fn stored_writable(o: &Opened, inf: &Info) -> Option<String> {
    if let Some(why) = write_blocker(o, inf) {
        return Some(why);
    }
    if inf.profile_format == 4 {
        return Some("形式 4 のこの機器には、本体プロファイルを丸ごと書き込みません".into());
    }
    None
}

/// Contents already backed up by this process (fingerprints), so repeated tries add no files.
static BACKED_UP: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Put a profile kept on the PC into onboard slot `slot` (1-based), unless it is already there.
/// Before replacing contents that no PC profile keeps (`kept` says whether one does), every
/// slot is backed up (once per distinct contents). A slot left corrupt by an interrupted write
/// is repaired from the copy. Returns whether it wrote.
pub fn put_stored_profile(o: &Opened, slot: u16, data: &[u8], kept: impl Fn(&[u8]) -> bool) -> Result<bool> {
    let inf = info(o)?;
    // A device that cannot be reached is retried; a format we do not write is not.
    o.authorize()?;
    if inf.memory_model != 1 || !format_writable(&inf, o.probe.device_type.as_deref()) {
        return Err(Settled(format!("本体プロファイルの形式 {} には、PC に保存した中身を書き込みません", inf.profile_format)).into());
    }
    if data.len() != inf.sector_size as usize {
        return Err(Settled(format!("PC に保存した中身の大きさ {} が、この機器のセクターの大きさ {} と違います", data.len(), inf.sector_size)).into());
    }
    Profile::parse(data).map_err(|m| Settled(format!("PC に保存した中身を解釈できません：{}", m)))?;
    let _lock = lock_device(o)?;
    let entry = read_directory(o, &inf)?
        .get((slot as usize).wrapping_sub(1))
        .cloned()
        .ok_or_else(|| Settled(format!("本体プロファイル {} はありません", slot)))?;
    let before = read_sector(o, entry.sector, inf.sector_size)?;
    if before == data {
        return Ok(false); // already there: the slot is just selected (also on format 4)
    }
    if inf.profile_format == 4 {
        return Err(Settled("形式 4 のこの機器には、本体プロファイルを丸ごと書き込みません".into()).into());
    }
    if !kept(&before) {
        let fp = format!("{}:{}:{}", o.unit_id(), entry.sector, onboard::fingerprint(&before));
        let mut done = BACKED_UP.lock().unwrap_or_else(|e| e.into_inner());
        if !done.contains(&fp) {
            save_dump(&dump(o)?)?;
            done.push(fp);
        }
    }
    let corrupt = Profile::parse(&before).is_err();
    write_sector_checked(o, entry.sector, data, corrupt)?;
    Ok(true)
}

/// The contents of onboard slot `slot` (1-based), checked to be a profile we understand.
pub fn read_slot(o: &Opened, slot: u16) -> Result<Vec<u8>> {
    let inf = info(o)?;
    let entry = read_directory(o, &inf)?
        .get((slot as usize).wrapping_sub(1))
        .cloned()
        .ok_or_else(|| anyhow!("本体プロファイル {} はありません", slot))?;
    let data = read_sector(o, entry.sector, inf.sector_size)?;
    Profile::parse(&data).map_err(|m| anyhow!(m))?;
    Ok(data)
}

pub fn set_mode(o: &Opened, mode: u8) -> Result<()> {
    if mode != 1 && mode != 2 {
        bail!("モードは 1（本体）か 2（PC）です");
    }
    o.authorize()?;
    o.ch.write_call(o.devidx, ONBOARD_PROFILES, 1, &[mode]).map_err(e)?;
    let now = self::mode(o)?;
    if now != mode {
        bail!("モードを {} にしましたが、読み戻すと {} でした", mode, now);
    }
    Ok(())
}

pub fn set_current_profile(o: &Opened, number: u16) -> Result<()> {
    o.authorize()?;
    let n = number.to_be_bytes();
    o.ch.write_call(o.devidx, ONBOARD_PROFILES, 3, &[n[0], n[1]]).map_err(e)?;
    let now = current_profile(o)?;
    if now != number {
        bail!("プロファイル {} を選びましたが、読み戻すと {} でした", number, now);
    }
    Ok(())
}

/// Write back every user sector from a dump (only for the same unit).
/// Every entry is checked before the first write, so a bad backup changes nothing.
pub fn restore(o: &Opened, d: &Dump) -> Result<usize> {
    if d.unit_id.is_empty() || d.unit_id != o.unit_id() || d.usb_pid != o.usb.pid {
        bail!("バックアップは別の機器のものです：{} / PID {:04X}", d.unit_id, d.usb_pid);
    }
    let inf = info(o)?;
    if let Some(why) = write_blocker(o, &inf) {
        bail!(why);
    }
    let listed = read_directory(o, &inf)?;
    let mut plan = vec![];
    for p in &d.profiles {
        if p.sector == 0 || p.sector >= ROM_SECTOR_BASE {
            continue;
        }
        if !listed.iter().any(|e| e.sector == p.sector) {
            bail!("バックアップのセクター 0x{:04X} はいまの一覧にありません。戻しません", p.sector);
        }
        let data = from_hex(&p.hex)?;
        if data.len() != inf.sector_size as usize {
            bail!("バックアップのセクター 0x{:04X} の大きさが違います。戻しません", p.sector);
        }
        Profile::parse(&data).map_err(|m| anyhow!("バックアップのセクター 0x{:04X}：{}", p.sector, m))?;
        plan.push((p.sector, data));
    }
    for (sector, data) in &plan {
        write_sector_checked(o, *sector, data, true)?;
    }
    Ok(plan.len())
}
