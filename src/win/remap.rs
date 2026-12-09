//! Swap keys on every keyboard while the active profile asks for it.
//!
//! Nothing is sent to any device: a low-level keyboard hook replaces Windows' own key events,
//! so this works the same for every keyboard, protected ones included. The hook exists only
//! while the active profile has swaps and is removed as soon as it has none.

use crate::config::Action;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{channel, Sender};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
    MapVirtualKeyExW, HKL, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAPVK_VK_TO_CHAR, MAPVK_VK_TO_VSC_EX, MAPVK_VSC_TO_VK_EX, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, PeekMessageW, PostThreadMessageW, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK,
    KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_UP, MSG, PM_NOREMOVE, WH_KEYBOARD_LL, WM_APP, WM_TIMER,
};

/// What a physical key does while swapped.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    /// Hold these keys (pressed in order, released in reverse) for as long as the key is down.
    Hold(Vec<u16>),
    /// Run the profile's action for this key once per press (see `FIRE`).
    Fire,
}

/// What the hook does with one physical key event.
#[derive(Debug, PartialEq)]
enum Out {
    Pass,
    Swallow,
    /// Swallow it and send these (key, up) events.
    Send(Vec<(u16, bool)>),
    /// Swallow it and run the action of this key.
    Fire(u32),
    /// Swallow it: the key of an action was let go (a macro repeating while held stops).
    FireUp(u32),
}

struct State {
    /// Physical key -> what it does instead (virtual-key codes).
    table: BTreeMap<u32, Target>,
    /// Physical keys whose press was swallowed: what they hold (empty for actions, or once
    /// the replacement was let go because the table changed: the rest of the press is swallowed).
    held: BTreeMap<u32, Vec<u16>>,
    /// Physical keys passed through unchanged while down: their repeats and release stay
    /// unchanged even if a swap for them starts in between.
    passed: BTreeSet<u32>,
    /// How many held physical keys press each replacement (two keys may send the same one).
    down: BTreeMap<u16, u32>,
}

impl State {
    const fn new() -> State {
        State { table: BTreeMap::new(), held: BTreeMap::new(), passed: BTreeSet::new(), down: BTreeMap::new() }
    }

    /// Physical keys stop pressing `keys`; returns the releases for the ones no other key
    /// holds, last pressed first.
    fn drop_targets(&mut self, keys: &[u16]) -> Vec<(u16, bool)> {
        let mut out = vec![];
        for &vk in keys.iter().rev() {
            let n = self.down.entry(vk).or_insert(1);
            *n -= 1;
            if *n == 0 {
                self.down.remove(&vk);
                // The user still holds that key itself (e.g. Ctrl with a key sending Ctrl+C):
                // it stays down.
                if !self.passed.contains(&(vk as u32)) {
                    out.push((vk, true));
                }
            }
        }
        out
    }

    fn event(&mut self, vk: u32, up: bool) -> Out {
        if up {
            if self.passed.remove(&vk) {
                return Out::Pass;
            }
            return match self.held.remove(&vk) {
                Some(keys) if keys.is_empty() && self.table.get(&vk) == Some(&Target::Fire) => Out::FireUp(vk),
                Some(keys) if keys.is_empty() => Out::Swallow,
                Some(keys) => Out::Send(self.drop_targets(&keys)),
                None => Out::Pass,
            };
        }
        if self.passed.contains(&vk) {
            return Out::Pass;
        }
        if let Some(keys) = self.held.get(&vk) {
            // Auto-repeat: repeat the last key of the combination only.
            return match keys.last() {
                // A held mouse button is one press, not one per key repeat.
                Some(&k) if crate::keys::is_mouse_vk(k) => Out::Swallow,
                Some(&k) => Out::Send(vec![(k, false)]),
                None => Out::Swallow,
            };
        }
        match self.table.get(&vk).cloned() {
            // A turned-off key: the press, its repeats and its release go nowhere.
            Some(Target::Hold(keys)) if keys.is_empty() => {
                self.held.insert(vk, vec![]);
                Out::Swallow
            }
            Some(Target::Hold(keys)) => {
                let mut out = vec![];
                for &k in &keys {
                    let n = self.down.entry(k).or_insert(0);
                    *n += 1;
                    // A key another swap already holds is not pressed twice (except the last
                    // one, which is what the press is for).
                    if *n == 1 || Some(&k) == keys.last() {
                        out.push((k, false));
                    }
                }
                self.held.insert(vk, keys);
                Out::Send(out)
            }
            Some(Target::Fire) => {
                self.held.insert(vk, vec![]);
                Out::Fire(vk)
            }
            None => {
                self.passed.insert(vk);
                Out::Pass
            }
        }
    }

    /// A replacement press could not be sent: the physical press goes through after all.
    /// Returns the releases for keys of it that did go out.
    fn undo_press(&mut self, vk: u32) -> Vec<(u16, bool)> {
        let out = match self.held.remove(&vk) {
            Some(keys) => self.drop_targets(&keys),
            None => vec![],
        };
        self.passed.insert(vk);
        out
    }

    /// New swaps. Replacements whose swap ended or changed are released now (returned).
    /// Keys of the new table that are already down (`is_down`) keep their press unchanged.
    fn set_table(&mut self, table: BTreeMap<u32, Target>, is_down: impl Fn(u32) -> bool) -> Vec<(u16, bool)> {
        let mut release = vec![];
        let stale: Vec<(u32, Vec<u16>)> = self
            .held
            .iter()
            .filter(|(k, keys)| !keys.is_empty() && table.get(k) != Some(&Target::Hold(keys.to_vec())))
            .map(|(&k, keys)| (k, keys.clone()))
            .collect();
        for (k, keys) in stale {
            self.held.insert(k, vec![]);
            release.extend(self.drop_targets(&keys));
        }
        if table.is_empty() {
            // The hook goes away: nothing more is seen for these presses.
            self.held.clear();
            self.passed.clear();
        } else {
            for &k in table.keys() {
                if !self.held.contains_key(&k) && is_down(k) {
                    self.passed.insert(k);
                }
            }
        }
        self.table = table;
        release
    }
}

static STATE: Mutex<State> = Mutex::new(State::new());
/// The swaps and actions in force (also serializes callers of `set`).
static CURRENT: Mutex<(Vec<(u16, Vec<u16>)>, Vec<(u16, Action)>)> = Mutex::new((Vec::new(), Vec::new()));
/// Actions of keys that run one (looked up by the runner thread, not the hook), with the
/// generation of the table they belong to.
static FIRE: Mutex<(u64, BTreeMap<u32, Action>)> = Mutex::new((0, BTreeMap::new()));
/// Generation of the actions in force: a press queued before a profile change is dropped
/// rather than run with the next profile's action.
static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Where the hook thread answers, with the request it answers (a late answer is dropped).
static ACK: Mutex<Option<(isize, Sender<Result<(), String>>)>> = Mutex::new(None);
/// Where failures of key actions are reported (the resident's log).
static LOGGER: OnceLock<fn(&str)> = OnceLock::new();
const MSG_HOOK: u32 = WM_APP + 1;
/// While swaps are on, the hook is put back this often: some games add their own keyboard
/// hook after ours, which then sees the keys first and acts on the unswapped key.
const REHOOK_MS: u32 = 2000;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn set_logger(f: fn(&str)) {
    let _ = LOGGER.set(f);
}

fn report(s: &str) {
    if let Some(f) = LOGGER.get() {
        f(s);
    }
}

/// Send every event, also after one fails (a release that is skipped would leave a key down).
fn send_all(events: &[(u16, bool)]) -> bool {
    events.iter().fold(true, |ok, &(vk, up)| send(vk, up) && ok)
}

/// Use these swaps (physical key -> keys held instead) and key actions from now on (both
/// empty: none, and the hook is removed). Returns whether anything changed.
pub fn set(swaps: &[(u16, Vec<u16>)], actions: &[(u16, Action)]) -> Result<bool, String> {
    let mut cur = lock(&CURRENT);
    let none = swaps.is_empty() && actions.is_empty();
    if cur.0.as_slice() == swaps && cur.1.as_slice() == actions {
        // Windows drops a hook that was too slow without telling; put it back on each apply.
        return if none { Ok(false) } else { request(true).map(|_| false) };
    }
    {
        let mut f = lock(&FIRE);
        let gen = GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        *f = (gen, actions.iter().map(|(k, a)| (*k as u32, a.clone())).collect());
    }
    // A macro started by the old assignments would wait for a release that may never come
    // through the new ones. (The runner starts macros while holding FIRE, so one started
    // under the old table is already playing here and is stopped.)
    super::macros::stop_owned_by("key:");
    let mut table: BTreeMap<u32, Target> = actions.iter().map(|(k, _)| (*k as u32, Target::Fire)).collect();
    table.extend(swaps.iter().map(|(k, keys)| (*k as u32, Target::Hold(keys.clone()))));
    // Let go of replacements whose swap ended, even while their physical key is still down.
    let released = lock(&STATE).set_table(table, physically_down);
    send_all(&released);
    match request(!none) {
        Ok(()) => {
            *cur = (swaps.to_vec(), actions.to_vec());
            Ok(true)
        }
        Err(e) => {
            let released = lock(&STATE).set_table(BTreeMap::new(), |_| false);
            send_all(&released);
            GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            lock(&FIRE).1.clear();
            *cur = Default::default();
            Err(e)
        }
    }
}

/// Runs key actions away from the hook (a hook must return quickly).
fn fire(vk: u32, up: bool) {
    static TX: OnceLock<Mutex<Sender<(u32, u64, bool)>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel::<(u32, u64, bool)>();
        let _ = std::thread::Builder::new().name("key-action".into()).spawn(move || {
            while let Ok((vk, gen, up)) = rx.recv() {
                // FIRE stays locked until the action has started, so new assignments cannot
                // land between the check and the start (see `set`).
                let f = lock(&FIRE);
                if f.0 != gen {
                    continue; // pressed under another profile's keys
                }
                let Some(a) = f.1.get(&vk).cloned() else { continue };
                let owner = format!("key:{}", vk);
                if up {
                    // Only a macro that repeats while held cares about the release.
                    if let Action::Macro { mode, .. } = &a {
                        super::macros::release(*mode, &owner);
                    }
                    continue;
                }
                // The settings file can be changed by any program of the user. As
                // administrator, do not let it type macros or combinations into another
                // administrator window (key swaps still work there; stopping a macro is fine).
                let only_stops = matches!(&a, Action::Macro { mode, .. } if super::macros::press_stops(*mode));
                if super::actions::elevated() && !matches!(a, Action::Run { .. }) && !only_stops && super::foreground::input_refused_in_front() {
                    drop(f);
                    report(&format!("キーの動作 {}：前面が管理者のアプリのため、送りませんでした", a.describe()));
                    continue;
                }
                let r = match &a {
                    Action::Keys { keys } => super::actions::send_keys(keys).map_err(|e| e.to_string()),
                    Action::Macro { steps, enabled: true, mode } => super::macros::press(steps, *mode, &owner).map(|_| ()),
                    Action::Run { path, args, enabled: true } => super::actions::run(path, args.as_deref()).map_err(|e| e.to_string()),
                    _ => Err("読み込んだ設定のため止めてあります。設定画面で有効にしてください".into()),
                };
                drop(f);
                if let Err(e) = r {
                    report(&format!("キーの動作 {}：{}", a.describe(), e));
                }
            }
        });
        Mutex::new(tx)
    });
    let _ = lock(tx).send((vk, GEN.load(std::sync::atomic::Ordering::SeqCst), up));
}

fn physically_down(vk: u32) -> bool {
    let down = |vk: u32| unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 };
    // 半角/全角 is held as either of its two keys.
    down(vk) || (vk == 0xF3 && down(0xF4))
}

/// Install (true; replaces a hook already there) or remove (false) the hook on its own
/// thread, and wait for the result.
fn request(install: bool) -> Result<(), String> {
    static ID: AtomicUsize = AtomicUsize::new(0);
    let tid = hook_thread()?;
    let id = ID.fetch_add(1, Ordering::Relaxed) as isize;
    let (tx, rx) = channel();
    *lock(&ACK) = Some((id, tx));
    unsafe { PostThreadMessageW(tid, MSG_HOOK, WPARAM(install as usize), LPARAM(id)) }
        .map_err(|e| format!("キーの入れ替えの準備に失敗しました：{}", e))?;
    rx.recv_timeout(Duration::from_secs(3)).map_err(|_| "キーの入れ替えの準備が終わりません".to_string())?
}

/// The thread that owns the hook. A low-level hook is called on the thread that installed it,
/// which must keep reading its messages.
fn hook_thread() -> Result<u32, String> {
    static TID: OnceLock<u32> = OnceLock::new();
    if let Some(t) = TID.get() {
        return Ok(*t);
    }
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("key-swap".into())
        .spawn(move || run(tx))
        .map_err(|e| format!("キーの入れ替えを始められません：{}", e))?;
    let t = rx.recv().map_err(|_| "キーの入れ替えを始められません".to_string())?;
    Ok(*TID.get_or_init(|| t))
}

fn run(ready: Sender<u32>) {
    unsafe {
        let mut msg = MSG::default();
        // Create the message queue before anyone posts to it.
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        let _ = ready.send(GetCurrentThreadId());
        let mut hook: Option<HHOOK> = None;
        let install = |hook: &mut Option<HHOOK>| {
            // The new hook first, then the old one goes: no key slips through in between.
            GetModuleHandleW(None)
                .and_then(|m| SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc), HINSTANCE(m.0), 0))
                .map(|h| {
                    if let Some(old) = hook.replace(h) {
                        let _ = UnhookWindowsHookEx(old);
                    }
                })
        };
        // A thread timer: WM_TIMER arrives in this loop while the thread has no window.
        let _ = SetTimer(None, 0, REHOOK_MS, None);
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message == WM_TIMER {
                if hook.is_some() {
                    let _ = install(&mut hook);
                }
                continue;
            }
            if msg.message != MSG_HOOK {
                continue;
            }
            let r = if msg.wParam.0 == 1 {
                install(&mut hook).map_err(|e| format!("キーの入れ替えを有効にできません：{}", e))
            } else {
                match hook.take() {
                    Some(h) => UnhookWindowsHookEx(h).map_err(|e| format!("キーの入れ替えを外せません：{}", e)),
                    None => Ok(()),
                }
            };
            let mut ack = lock(&ACK);
            if ack.as_ref().is_some_and(|(id, _)| *id == msg.lParam.0) {
                let _ = ack.take().unwrap().1.send(r);
            }
        }
    }
}

unsafe extern "system" fn proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == 0 {
        let k = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        // Injected events (ours, G-key actions, other tools) are passed on untouched.
        if k.flags.0 & LLKHF_INJECTED.0 == 0 {
            let up = k.flags.0 & LLKHF_UP.0 != 0;
            let vk = crate::keys::same_key(k.vkCode);
            let (out, combo, repeat) = {
                let mut st = lock(&STATE);
                // Whether the swap is a combination is taken from the table, not from the
                // events (a key another swap holds is not sent again, a repeat sends one key).
                let combo = !up && matches!(st.table.get(&vk), Some(Target::Hold(keys)) if keys.len() > 1);
                let repeat = st.held.contains_key(&vk);
                (st.event(vk, up), combo, repeat)
            };
            match out {
                Out::Pass => {}
                Out::Swallow => return LRESULT(1),
                Out::Fire(vk) => {
                    fire(vk, false);
                    return LRESULT(1);
                }
                Out::FireUp(vk) => {
                    fire(vk, true);
                    return LRESULT(1);
                }
                Out::Send(events) => {
                    // As administrator, a combination (more than one key pressed, e.g. Win+R)
                    // goes to an administrator app only if the user allowed it, like a macro:
                    // the settings file can be changed with the user's rights. A single key
                    // swap still goes everywhere.
                    let refused = combo && super::actions::elevated() && super::foreground::input_refused_in_front();
                    if refused {
                        // Forget the press and let the physical key through. On a first press
                        // nothing was sent (no releases); on a repeat (the window in front
                        // changed while held) the keys sent earlier are let go.
                        let undo = lock(&STATE).undo_press(vk);
                        if repeat {
                            send_all(&undo);
                        }
                    } else if send_all(&events) || up {
                        return LRESULT(1);
                    } else {
                        // Injection was refused (e.g. an administrator window in front): rather
                        // than losing the key, let the physical press through.
                        let undo = lock(&STATE).undo_press(vk);
                        send_all(&undo);
                    }
                }
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

/// Press or release a mouse button (left, right, middle, back, forward by their virtual keys).
fn send_mouse(vk: u16, up: bool) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN,
        MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, MOUSE_EVENT_FLAGS,
    };
    let (flags, data): (MOUSE_EVENT_FLAGS, u32) = match (vk, up) {
        (0x01, false) => (MOUSEEVENTF_LEFTDOWN, 0),
        (0x01, true) => (MOUSEEVENTF_LEFTUP, 0),
        (0x02, false) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (0x02, true) => (MOUSEEVENTF_RIGHTUP, 0),
        (0x04, false) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (0x04, true) => (MOUSEEVENTF_MIDDLEUP, 0),
        (0x05, false) => (MOUSEEVENTF_XDOWN, 1), // XBUTTON1 = back
        (0x05, true) => (MOUSEEVENTF_XUP, 1),
        (0x06, false) => (MOUSEEVENTF_XDOWN, 2), // XBUTTON2 = forward
        (0x06, true) => (MOUSEEVENTF_XUP, 2),
        _ => return false,
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) == 1 }
}

/// Press or release `vk` by its scan code, so games that read scan codes see the right key.
/// Returns whether Windows took it.
pub(crate) fn send(vk: u16, up: bool) -> bool {
    if crate::keys::is_mouse_vk(vk) {
        return send_mouse(vk, up);
    }
    let r = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC_EX) };
    // Pause (E1 prefix) has no single scan code, and media keys (volume, play...) are read by
    // their virtual key: send those by the virtual key.
    let media = (0xAD..=0xB3).contains(&vk);
    let scan = if r >> 8 == 0xE1 || media { 0 } else { (r & 0xFF) as u16 };
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if scan != 0 {
        flags |= KEYEVENTF_SCANCODE;
    }
    if r >> 8 == 0xE0 || media {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(if scan != 0 { 0 } else { vk }), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    };
    unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) == 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page's key positions turn into the keys the hook sees. Checked in full on a
    /// Japanese (106/109-key) layout, the one this was written for; elsewhere only the letters.
    #[test]
    fn layout_keys_follow_the_keyboard() {
        let hkl = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout(0) };
        let (names, labels) = layout_keys(hkl);
        println!("{:?}
{:?}", names, labels);
        if names.get("Backquote").map(|s| s.as_str()) == Some("Zenkaku") {
            for (code, name) in [("BracketLeft", "`"), ("BracketRight", "["), ("Backslash", "]"), ("Equal", "'"), ("Semicolon", "="),
                ("Quote", ";"), ("Backquote", "Zenkaku"), ("CapsLock", "Eisu"), ("IntlYen", "\\"), ("IntlRo", "Ro"),
                ("Convert", "Convert"), ("NonConvert", "NonConvert"), ("KanaMode", "Kana"), ("KeyA", "A")] {
                assert_eq!(names.get(code).map(|s| s.as_str()), Some(name), "{}", code);
            }
            assert_eq!(labels.get("`").map(|s| s.as_str()), Some("@"));
            assert_eq!(labels.get("\\").map(|s| s.as_str()), Some("¥"));
            // Swaps the keyboard can make itself, by its key numbers.
            let swaps = vec![(0x2C, vec![0x42]), (0x13, vec![0xAF]), (0xA0, vec![0xA4]), (0x14, vec![0x59]), (0x5B, vec![]),
                (0x41, vec![0xA2, 0x43]), (0xC0, vec![0xF3]), (0x47, vec![0x01])];
            let all = |_: &str| true;
            let (hook, kb) = keyboard_side(&swaps, &[], hkl, true, &all);
            let want: BTreeMap<String, String> = [("PrintScreen", "KeyB"), ("Pause", "AudioVolumeUp"), ("ShiftLeft", "AltLeft"),
                ("MetaLeft", "Disabled"), ("KeyA", "ControlLeft+KeyC"), ("BracketLeft", "Backquote")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
            assert_eq!(kb, want);
            assert_eq!(hook, swaps); // the hook keeps every swap, for other keyboards
            // A swap of two keys stays with the hook alone.
            let (_, kb) = keyboard_side(&[(0xA0, vec![0xA4]), (0xA4, vec![0xA0]), (0x2C, vec![0x42])], &[], hkl, true, &all);
            assert_eq!(kb.keys().collect::<Vec<_>>(), vec!["PrintScreen"]);
            // Keys sent into a hook action or a hook swap stay with the hook, in a chain.
            let (hook, kb) = keyboard_side(&[(0x41, vec![0x42]), (0x43, vec![0x41]), (0x44, vec![0x14])], &[0x42], hkl, true, &all);
            assert!(kb.is_empty(), "{:?}", kb);
            assert_eq!(hook.len(), 3);
            // A recorded macro and the mouse's copy of it turn into each other.
            use crate::config::MacroStep;
            let st = |key: &str, up: bool, wait: u32| MacroStep { key: key.into(), up, wait };
            let steps = vec![st("LShift", false, 0), st("A", false, 30), st("A", true, 50), st("LShift", true, 0), st("`", false, 0), st("`", true, 20), st("MouseLeft", false, 0), st("MouseLeft", true, 0), st("VolumeUp", false, 0), st("VolumeUp", true, 0)];
            let ops = onboard_macro_ops(&steps, hkl).unwrap();
            // "`" on a Japanese layout is the key at "[" (USB 0x2F, printed @).
            assert!(ops.contains(&crate::onboard::MacroOp::Key { down: true, modifiers: 0, key: 0x2F }));
            assert_eq!(onboard_macro_steps(&ops, hkl), steps);
        } else {
            assert!(names.get("KeyA").is_some());
        }
    }

    fn hold(k: &[u16]) -> Target {
        Target::Hold(k.to_vec())
    }
    fn state(table: &[(u32, Target)]) -> State {
        let mut s = State::new();
        s.set_table(table.iter().cloned().collect(), |_| false);
        s
    }
    const SHIFT: u32 = 0xA0;
    const ALT: u16 = 0xA4;
    const CTRL: u16 = 0xA2;

    #[test]
    fn a_swapped_press_is_released_the_same_way() {
        let mut s = state(&[(SHIFT, hold(&[ALT]))]);
        assert_eq!(s.event(SHIFT, false), Out::Send(vec![(ALT, false)]));
        assert_eq!(s.event(SHIFT, false), Out::Send(vec![(ALT, false)])); // repeat
        assert_eq!(s.event(SHIFT, true), Out::Send(vec![(ALT, true)]));
        assert_eq!(s.event(0x41, false), Out::Pass);
    }

    #[test]
    fn a_combination_is_held_and_released_in_reverse() {
        let mut s = state(&[(0x70, hold(&[CTRL, 0x43]))]);
        assert_eq!(s.event(0x70, false), Out::Send(vec![(CTRL, false), (0x43, false)]));
        assert_eq!(s.event(0x70, false), Out::Send(vec![(0x43, false)])); // repeat: the key only
        assert_eq!(s.event(0x70, true), Out::Send(vec![(0x43, true), (CTRL, true)]));
    }

    #[test]
    fn a_key_held_as_a_mouse_button_presses_it_once() {
        let mut s = state(&[(0x70, hold(&[0x01]))]);
        assert_eq!(s.event(0x70, false), Out::Send(vec![(0x01, false)]));
        assert_eq!(s.event(0x70, false), Out::Swallow); // key repeat
        assert_eq!(s.event(0x70, true), Out::Send(vec![(0x01, true)]));
    }

    #[test]
    fn a_modifier_the_user_holds_stays_down() {
        let mut s = state(&[(0x70, hold(&[CTRL, 0x43]))]);
        assert_eq!(s.event(CTRL as u32, false), Out::Pass); // physical left Ctrl
        assert_eq!(s.event(0x70, false), Out::Send(vec![(CTRL, false), (0x43, false)]));
        assert_eq!(s.event(0x70, true), Out::Send(vec![(0x43, true)]));
        assert_eq!(s.event(CTRL as u32, true), Out::Pass);
    }

    #[test]
    fn a_turned_off_key_does_nothing() {
        let mut s = state(&[(0x5B, hold(&[]))]);
        assert_eq!(s.event(0x5B, false), Out::Swallow);
        assert_eq!(s.event(0x5B, false), Out::Swallow);
        assert_eq!(s.event(0x5B, true), Out::Swallow);
        assert_eq!(s.event(0x41, false), Out::Pass);
    }

    #[test]
    fn an_action_fires_once_per_press() {
        let mut s = state(&[(0x71, Target::Fire)]);
        assert_eq!(s.event(0x71, false), Out::Fire(0x71));
        assert_eq!(s.event(0x71, false), Out::Swallow); // repeat
        assert_eq!(s.event(0x71, true), Out::FireUp(0x71));
        assert_eq!(s.event(0x71, false), Out::Fire(0x71));
    }

    #[test]
    fn a_key_down_before_the_swap_stays_unchanged() {
        let mut s = state(&[]);
        assert_eq!(s.event(SHIFT, false), Out::Pass);
        s.set_table([(SHIFT, hold(&[ALT]))].into_iter().collect(), |_| false);
        assert_eq!(s.event(SHIFT, false), Out::Pass); // repeat of the old press
        assert_eq!(s.event(SHIFT, true), Out::Pass);
        let mut s = state(&[]);
        s.set_table([(SHIFT, hold(&[ALT]))].into_iter().collect(), |k| k == SHIFT);
        assert_eq!(s.event(SHIFT, false), Out::Pass);
        assert_eq!(s.event(SHIFT, true), Out::Pass);
        assert_eq!(s.event(SHIFT, false), Out::Send(vec![(ALT, false)])); // a fresh press
    }

    #[test]
    fn a_changed_profile_lets_go_of_old_replacements() {
        let mut s = state(&[(SHIFT, hold(&[ALT])), (0x41, hold(&[0x42]))]);
        s.event(SHIFT, false);
        assert_eq!(s.set_table([(0x41, hold(&[0x42]))].into_iter().collect(), |_| true), vec![(ALT, true)]);
        assert_eq!(s.event(SHIFT, false), Out::Swallow); // rest of that press swallowed
        assert_eq!(s.event(SHIFT, true), Out::Swallow);
        assert_eq!(s.event(SHIFT, false), Out::Pass); // no longer swapped
    }

    #[test]
    fn a_shared_replacement_is_released_by_the_last_key() {
        let mut s = state(&[(0x41, hold(&[ALT])), (0x42, hold(&[ALT]))]);
        s.event(0x41, false);
        s.event(0x42, false);
        assert_eq!(s.event(0x41, true), Out::Send(vec![]));
        assert_eq!(s.event(0x42, true), Out::Send(vec![(ALT, true)]));
    }

    #[test]
    fn a_refused_replacement_lets_the_key_through() {
        let mut s = state(&[(SHIFT, hold(&[ALT]))]);
        s.event(SHIFT, false);
        assert_eq!(s.undo_press(SHIFT), vec![(ALT, true)]);
        assert_eq!(s.event(SHIFT, false), Out::Pass);
        assert_eq!(s.event(SHIFT, true), Out::Pass);
        assert!(s.down.is_empty());
    }
}

/// Scan codes of the keys whose place does not depend on the layout (0xE0.. = extended).
const FIXED_SCANS: &[(&str, u32)] = &[
    ("Escape", 0x01), ("Backspace", 0x0E), ("Tab", 0x0F), ("Enter", 0x1C), ("ControlLeft", 0x1D), ("ShiftLeft", 0x2A),
    ("ShiftRight", 0x36), ("NumpadMultiply", 0x37), ("AltLeft", 0x38), ("Space", 0x39), ("F1", 0x3B), ("F2", 0x3C), ("F3", 0x3D),
    ("F4", 0x3E), ("F5", 0x3F), ("F6", 0x40), ("F7", 0x41), ("F8", 0x42), ("F9", 0x43), ("F10", 0x44), ("ScrollLock", 0x46),
    ("Numpad7", 0x47), ("Numpad8", 0x48), ("Numpad9", 0x49), ("NumpadSubtract", 0x4A), ("Numpad4", 0x4B), ("Numpad5", 0x4C),
    ("Numpad6", 0x4D), ("NumpadAdd", 0x4E), ("Numpad1", 0x4F), ("Numpad2", 0x50), ("Numpad3", 0x51), ("Numpad0", 0x52),
    ("NumpadDecimal", 0x53), ("F11", 0x57), ("F12", 0x58), ("F13", 0x64), ("F14", 0x65), ("F15", 0x66), ("F16", 0x67),
    ("F17", 0x68), ("F18", 0x69), ("F19", 0x6A), ("F20", 0x6B), ("F21", 0x6C), ("F22", 0x6D), ("F23", 0x6E), ("F24", 0x76),
    ("NumpadEnter", 0xE01C), ("ControlRight", 0xE01D), ("NumpadDivide", 0xE035), ("AltRight", 0xE038), ("Home", 0xE047),
    ("ArrowUp", 0xE048), ("PageUp", 0xE049), ("ArrowLeft", 0xE04B), ("ArrowRight", 0xE04D), ("End", 0xE04F), ("ArrowDown", 0xE050),
    ("PageDown", 0xE051), ("Insert", 0xE052), ("Delete", 0xE053), ("MetaLeft", 0xE05B), ("MetaRight", 0xE05C), ("ContextMenu", 0xE05D),
];

/// The physical key (`KeyboardEvent.code`) that gives virtual key `vk` under layout `hkl`.
pub fn code_of_vk(vk: u16, hkl: HKL) -> Option<String> {
    // Keys whose scan code Windows reports oddly, and keys without a scan code.
    let fixed = match vk {
        0x2C => Some("PrintScreen"),
        0x13 => Some("Pause"),
        0x90 => Some("NumLock"),
        0x14 => Some("CapsLock"), // a Japanese layout has no scan code for it (Shift+英数)
        0xAF => Some("AudioVolumeUp"),
        0xAE => Some("AudioVolumeDown"),
        0xAD => Some("AudioVolumeMute"),
        0xB3 => Some("MediaPlayPause"),
        0xB0 => Some("MediaTrackNext"),
        0xB1 => Some("MediaTrackPrevious"),
        0xB2 => Some("MediaStop"),
        _ => None,
    };
    if let Some(c) = fixed {
        return Some(c.to_string());
    }
    let sc = unsafe { MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_VSC_EX, hkl) };
    if sc == 0 {
        return None;
    }
    let sc = if sc & 0xFF00 == 0xE000 { sc } else { sc & 0xFF };
    layout_scans().into_iter().find(|s| s.1 == sc).map(|s| s.0).or_else(|| FIXED_SCANS.iter().find(|s| s.1 == sc).map(|s| s.0.to_string()))
}

/// A recorded macro (key names as the settings window records them) as steps a mouse plays
/// by itself: keys by their place under layout `hkl` (the mouse sends places; Windows turns
/// them into characters the same way), modifiers as modifier bits, mouse buttons, media keys.
pub fn onboard_macro_ops(steps: &[crate::config::MacroStep], hkl: HKL) -> Result<Vec<crate::onboard::MacroOp>, String> {
    use crate::onboard::MacroOp;
    let mut out = vec![];
    for s in steps {
        let mut wait = s.wait;
        while wait > 0 {
            let w = wait.min(u16::MAX as u32);
            out.push(MacroOp::Delay(w as u16));
            wait -= w;
        }
        if crate::config::is_wait(&s.key) {
            continue;
        }
        let down = !s.up;
        let vk = crate::keys::remap_vk(&s.key).ok_or_else(|| format!("「{}」はマウスのマクロにできません", s.key))?;
        const SIDED: [u16; 8] = [0xA2, 0xA0, 0xA4, 0x5B, 0xA3, 0xA1, 0xA5, 0x5C];
        let op = if let Some(i) = SIDED.iter().position(|v| *v == vk) {
            MacroOp::Key { down, modifiers: 1 << i, key: 0 }
        } else if let Some(mask) = match vk {
            0x01 => Some(1),
            0x02 => Some(2),
            0x04 => Some(4),
            0x05 => Some(8),
            0x06 => Some(16),
            _ => None,
        } {
            MacroOp::Mouse { down, mask }
        } else if let Some(usage) = match vk {
            0xAF => Some(0xE9),
            0xAE => Some(0xEA),
            0xAD => Some(0xE2),
            0xB3 => Some(0xCD),
            0xB0 => Some(0xB5),
            0xB1 => Some(0xB6),
            0xB2 => Some(0xB7),
            _ => None,
        } {
            MacroOp::Consumer { down, usage }
        } else {
            let usage = code_of_vk(vk, hkl).and_then(|c| crate::keymap::usage_of_code(&c)).ok_or_else(|| format!("「{}」はマウスのマクロにできません", s.key))?;
            MacroOp::Key { down, modifiers: 0, key: usage }
        };
        out.push(op);
    }
    Ok(out)
}

/// A mouse's macro as recorded steps (the reverse of `onboard_macro_ops`), to edit it. Keys
/// the settings window cannot name are left out.
pub fn onboard_macro_steps(ops: &[crate::onboard::MacroOp], hkl: HKL) -> Vec<crate::config::MacroStep> {
    use crate::config::MacroStep;
    use crate::onboard::MacroOp;
    let mut out: Vec<MacroStep> = vec![];
    let mut wait: u32 = 0;
    let push = |key: String, up: bool, wait: &mut u32, out: &mut Vec<MacroStep>| {
        out.push(MacroStep { key, up, wait: std::mem::take(wait).min(10_000) });
    };
    for op in ops {
        match *op {
            MacroOp::Delay(ms) => wait += ms as u32,
            MacroOp::Key { down, modifiers, key } => {
                const SIDED: [&str; 8] = ["LCtrl", "LShift", "LAlt", "LWin", "RCtrl", "RShift", "RAlt", "RWin"];
                for (i, n) in SIDED.iter().enumerate() {
                    if modifiers & (1 << i) != 0 {
                        push(n.to_string(), !down, &mut wait, &mut out);
                    }
                }
                if key != 0 {
                    let name: Option<String> = crate::keymap::code_of_usage(key)
                        .and_then(|code| {
                            let scan = layout_scans().into_iter().find(|s| s.0 == code).map(|s| s.1).or_else(|| FIXED_SCANS.iter().find(|s| s.0 == code).map(|s| s.1))?;
                            let vk = unsafe { MapVirtualKeyExW(scan, MAPVK_VSC_TO_VK_EX, hkl) } as u16;
                            crate::keys::remap_name_of(vk).map(String::from)
                        })
                        .or_else(|| Some(crate::keys::describe(0, key)));
                    if let Some(n) = name.filter(|n| crate::keys::remap_vk(n).is_some()) {
                        push(n.to_string(), !down, &mut wait, &mut out);
                    }
                }
            }
            MacroOp::Mouse { down, mask } => {
                for (bit, n) in [(1, "MouseLeft"), (2, "MouseRight"), (4, "MouseMiddle"), (8, "MouseBack"), (16, "MouseForward")] {
                    if mask & bit != 0 {
                        push(n.to_string(), !down, &mut wait, &mut out);
                    }
                }
            }
            MacroOp::Consumer { down, usage } => {
                let n = match usage {
                    0xE9 => Some("VolumeUp"),
                    0xEA => Some("VolumeDown"),
                    0xE2 => Some("VolumeMute"),
                    0xCD => Some("PlayPause"),
                    0xB5 => Some("NextTrack"),
                    0xB6 => Some("PrevTrack"),
                    0xB7 => Some("MediaStop"),
                    _ => None,
                };
                if let Some(n) = n {
                    push(n.to_string(), !down, &mut wait, &mut out);
                }
            }
        }
    }
    out
}

/// The layout of the window in front (whose keys the hook sees).
pub fn front_layout() -> HKL {
    unsafe {
        let tid = windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow(), None);
        windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout(tid)
    }
}

/// The swaps a keyboard can also make itself (so they beat what G HUB stored in it), by key
/// code; the hook keeps every swap, for the other keyboards. A swap goes to the keyboard when
/// its key is one of the keyboard's, what it sends is keys only (no mouse buttons), and none of
/// the keys it sends is a key the hook changes (`actions` or any swap's key): the keyboard's
/// keys reach the hook as real presses, which would be changed a second time. So a swap of two
/// keys stays with the hook alone.
/// `jis`: the keyboard itself is Japanese; `has`: whether the keyboard knows a key (by code).
/// The result is by key code ("PrintScreen" -> target).
pub fn keyboard_side(swaps: &[(u16, Vec<u16>)], actions: &[u16], hkl: HKL, jis: bool, has: &dyn Fn(&str) -> bool) -> (Vec<(u16, Vec<u16>)>, BTreeMap<String, String>) {
    let mut kb: Vec<(u16, Vec<u16>, String, String)> = vec![];
    for (from, to) in swaps {
        let target = if to.is_empty() {
            Some(crate::keymap::DISABLED.to_string())
        } else if jis && to.contains(&0x14) {
            None // on a Japanese keyboard the key at CapsLock sends 英数, not CapsLock
        } else {
            to.iter().map(|&v| if crate::keys::is_mouse_vk(v) { None } else { code_of_vk(v, hkl) }).collect::<Option<Vec<_>>>().map(|c| c.join("+"))
        };
        // Number-pad digits and the decimal key follow Num Lock (Num1 or End): the keyboard
        // cannot, so they stay with the hook.
        let numlock_bound = |vk: u16| matches!(vk, 0x60..=0x69 | 0x6E);
        // On a Japanese layout the key at CapsLock sends 英数 unless Shift is held: VK_CAPITAL
        // is not that key alone.
        let layout_bound = numlock_bound(*from) || to.iter().any(|v| numlock_bound(*v)) || (jis && *from == 0x14);
        let key = code_of_vk(*from, hkl).filter(|c| has(c) && !layout_bound);
        match (key, target) {
            (Some(k), Some(t)) if crate::keymap::target_bytes(&t).is_ok() => kb.push((*from, to.clone(), k, t)),
            _ => {}
        }
    }
    let taken = |vk: &u16| actions.contains(vk) || swaps.iter().any(|s| s.0 == *vk);
    kb.retain(|x| !x.1.iter().any(taken));
    (swaps.to_vec(), kb.into_iter().map(|x| (x.2, x.3)).collect())
}

/// Physical keys (by the `KeyboardEvent.code` the settings window sees) whose virtual key
/// depends on the keyboard layout, with their scan codes.
fn layout_scans() -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = vec![];
    for (i, d) in "1234567890".chars().enumerate() {
        out.push((format!("Digit{}", d), 0x02 + i as u32));
    }
    for (row, start) in [("QWERTYUIOP", 0x10), ("ASDFGHJKL", 0x1E), ("ZXCVBNM", 0x2C)] {
        for (i, c) in row.chars().enumerate() {
            out.push((format!("Key{}", c), start + i as u32));
        }
    }
    for (code, sc) in [
        ("Minus", 0x0C), ("Equal", 0x0D), ("BracketLeft", 0x1A), ("BracketRight", 0x1B), ("Semicolon", 0x27), ("Quote", 0x28),
        ("Backquote", 0x29), ("Backslash", 0x2B), ("Comma", 0x33), ("Period", 0x34), ("Slash", 0x35), ("CapsLock", 0x3A),
        ("IntlBackslash", 0x56), ("KanaMode", 0x70), ("IntlRo", 0x73), ("Convert", 0x79), ("NonConvert", 0x7B), ("IntlYen", 0x7D),
    ] {
        out.push((code.to_string(), sc));
    }
    out
}

/// For the settings window, under its keyboard layout `hkl`: the swap name of each
/// physical key whose virtual key depends on the layout (the page knows keys by position, the
/// hook by virtual key), and what the symbol keys are printed as when that differs from their
/// name (on a Japanese keyboard, the key reported as ` is @).
pub fn layout_keys(hkl: HKL) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let vk_of = |sc: u32| unsafe { MapVirtualKeyExW(sc, MAPVK_VSC_TO_VK_EX, hkl) } as u16;
    // A Japanese (106/109-key) layout, told by its keys: Japanese input on a US layout is not.
    let japanese = vk_of(0x29) == 0xF3;
    let mut names = BTreeMap::new();
    let mut labels = BTreeMap::new();
    for (code, sc) in layout_scans() {
        let vk = vk_of(sc);
        let Some(name) = crate::keys::remap_name_of(vk) else { continue };
        names.insert(code, name.to_string());
        if !(0xBA..=0xE2).contains(&vk) {
            continue; // letters, digits and named keys read as their name
        }
        let ch = unsafe { MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_CHAR, hkl) } & 0x7FFF;
        let label = match (japanese, vk) {
            (true, 0xDC) => "¥".to_string(),
            (true, 0xE2) => "ろ".to_string(),
            _ => char::from_u32(ch).filter(|c| !c.is_control()).map(|c| c.to_string()).unwrap_or_default(),
        };
        if !label.is_empty() && label != name {
            labels.insert(name.to_string(), label);
        }
    }
    (names, labels)
}
