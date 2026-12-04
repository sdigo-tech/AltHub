//! Replays recorded macros (G keys) on their own thread, with their timing.
//!
//! One macro plays at a time. Pressing a macro key while one plays stops it. Keys the macro
//! pressed are always released at the end, even when stopped or when sending fails.

use crate::config::MacroStep;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The macro playing now: its stop flag, thread, and the key that started it ("key:<vk>",
/// "g:<unit>:G1"). Stays set until its cleanup has finished, so a new macro never starts while
/// the old one may still release keys.
struct Playing {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
    owner: String,
}
static PLAYING: Mutex<Option<Playing>> = Mutex::new(None);

fn slot() -> std::sync::MutexGuard<'static, Option<Playing>> {
    PLAYING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Stop the macro playing now (if any) and wait until it has released its keys.
pub fn stop_and_wait() {
    let taken = slot().take();
    if let Some(Playing { stop, thread: h, .. }) = taken {
        stop.store(true, Ordering::SeqCst);
        let _ = h.join();
    }
}

/// What a press of a macro key did.
#[derive(Debug, PartialEq)]
pub enum Started {
    Playing,
    StoppedPrevious,
}

/// The macro as (virtual key, key-up, pause before it). Unknown keys make it unplayable.
pub fn compile(steps: &[MacroStep]) -> Result<Vec<(u16, bool, Duration)>, String> {
    if let Some(m) = crate::config::macro_problem(steps) {
        return Err(m);
    }
    Ok(steps
        .iter()
        .map(|s| (crate::keys::remap_vk(&s.key).unwrap_or(0), s.up, Duration::from_millis(s.wait as u64)))
        .collect())
}

/// The events actually sent: a release only for a key this macro pressed, and at the end a
/// release for every key still down (last pressed first).
pub fn plan(events: &[(u16, bool, Duration)]) -> Vec<(u16, bool, Duration)> {
    let mut held: Vec<u16> = vec![];
    let mut out = vec![];
    let mut carry = Duration::ZERO;
    for &(vk, up, wait) in events {
        let wait = wait + carry;
        carry = Duration::ZERO;
        if vk == 0 {
            out.push((0, false, wait)); // a pause step: nothing is sent
            continue;
        }
        if up {
            match held.iter().position(|&k| k == vk) {
                Some(i) => {
                    held.remove(i);
                }
                None => {
                    // Never release a key the user holds: keep the pause, drop the event.
                    carry = wait;
                    continue;
                }
            }
        } else if !held.contains(&vk) {
            held.push(vk);
        }
        out.push((vk, up, wait));
    }
    out.extend(held.iter().rev().map(|&k| (k, true, Duration::ZERO)));
    out
}

/// Play `steps` once, or (`repeat`) again and again until stopped. A press while one plays
/// stops it instead (Started::StoppedPrevious).
pub fn play(steps: &[MacroStep], repeat: bool, owner: &str) -> Result<Started, String> {
    let events = plan(&compile(steps)?);
    let mut slot = slot();
    if let Some(Playing { stop, thread: h, .. }) = slot.as_ref() {
        if !h.is_finished() {
            // A press while playing stops it; the slot stays taken until its keys are released.
            stop.store(true, Ordering::SeqCst);
            return Ok(Started::StoppedPrevious);
        }
    }
    if let Some(Playing { thread: h, .. }) = slot.take() {
        let _ = h.join();
    }
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let h = std::thread::Builder::new()
        .name("ahub-macro".into())
        .spawn(move || {
            // 1 ms timer resolution while playing, so short pauses keep their length.
            unsafe { windows::Win32::Media::timeBeginPeriod(1) };
            loop {
                let started = Instant::now();
                if !run(&events, &flag) || !repeat || flag.load(Ordering::SeqCst) {
                    break;
                }
                // A repeating macro without pauses would flood the input: at least 10 ms a round.
                let round = started.elapsed();
                if round < Duration::from_millis(10) {
                    std::thread::sleep(Duration::from_millis(10) - round);
                }
            }
            unsafe { windows::Win32::Media::timeEndPeriod(1) };
        })
        .map_err(|e| format!("マクロを始められませんでした：{}", e))?;
    *slot = Some(Playing { stop, thread: h, owner: owner.to_string() });
    Ok(Started::Playing)
}

/// Whether a macro is playing now.
pub fn playing() -> bool {
    slot().as_ref().is_some_and(|p| !p.thread.is_finished())
}

/// Ask the macro playing now to stop (it releases its keys on the way out); does not wait.
pub fn stop() {
    if let Some(p) = slot().as_ref() {
        p.stop.store(true, Ordering::SeqCst);
    }
}

/// Stop the macro playing now if a key whose name starts with `prefix` started it (a keyboard
/// that went away cannot release its key).
pub fn stop_owned_by(prefix: &str) {
    if let Some(p) = slot().as_ref() {
        if p.owner.starts_with(prefix) {
            p.stop.store(true, Ordering::SeqCst);
        }
    }
}

/// Whether a press of `mode` now would only stop what plays (a second press of an on/off
/// macro): allowed even where starting one is not.
pub fn press_stops(mode: crate::config::MacroMode) -> bool {
    mode == crate::config::MacroMode::Toggle && playing()
}

/// A macro key (`owner`) went down: play the macro as its mode says.
pub fn press(steps: &[MacroStep], mode: crate::config::MacroMode, owner: &str) -> Result<Started, String> {
    use crate::config::MacroMode::*;
    match mode {
        Once => play(steps, false, owner),
        WhileHeld => {
            stop_and_wait(); // a leftover round from an earlier press
            play(steps, true, owner)
        }
        Toggle => {
            if playing() {
                stop();
                Ok(Started::StoppedPrevious)
            } else {
                play(steps, true, owner)
            }
        }
    }
}

/// A macro key (`owner`) went up: a macro that repeats while held stops, if that key started it.
pub fn release(mode: crate::config::MacroMode, owner: &str) {
    if mode == crate::config::MacroMode::WhileHeld {
        if let Some(p) = slot().as_ref() {
            if p.owner == owner {
                p.stop.store(true, Ordering::SeqCst);
            }
        }
    }
}

/// One round of the macro. Returns false if it was stopped or could not send.
fn run(events: &[(u16, bool, Duration)], stop: &AtomicBool) -> bool {
    let mut down: Vec<u16> = vec![];
    let mut next = Instant::now();
    let mut complete = true;
    for &(vk, up, wait) in events {
        next += wait;
        loop {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let now = Instant::now();
            if now >= next {
                break;
            }
            std::thread::sleep((next - now).min(Duration::from_millis(20)));
        }
        if stop.load(Ordering::SeqCst) {
            complete = false;
            break;
        }
        if vk == 0 {
            continue; // a pause step
        }
        // As administrator, never type into another administrator window (the settings are
        // user-writable); the window in front may have changed since the macro started.
        if super::actions::elevated() && super::foreground::input_refused_in_front() {
            complete = false;
            break;
        }
        if !super::remap::send(vk, up) {
            complete = false;
            break; // e.g. an elevated window has focus: stop rather than send half a macro
        }
        if up {
            down.retain(|&k| k != vk);
        } else {
            down.push(vk);
        }
    }
    for &k in down.iter().rev() {
        super::remap::send(k, true);
    }
    complete
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(key: &str, up: bool, wait: u32) -> MacroStep {
        MacroStep { key: key.into(), up, wait }
    }

    #[test]
    fn releases_only_what_it_pressed_and_everything_it_pressed() {
        // "A up" without a press (recording started while A was held) is dropped, its pause kept.
        let ev = compile(&[st("A", true, 30), st("B", false, 10), st("LShift", false, 5)]).unwrap();
        let p = plan(&ev);
        let ms: Vec<(u16, bool, u64)> = p.iter().map(|e| (e.0, e.1, e.2.as_millis() as u64)).collect();
        assert_eq!(ms, vec![(0x42, false, 40), (0xA0, false, 5), (0xA0, true, 0), (0x42, true, 0)]);
    }

    #[test]
    fn pause_steps_keep_their_time_and_send_nothing() {
        let ev = compile(&[st("A", false, 0), st("A", true, 30), st("Wait", false, 200)]).unwrap();
        let p = plan(&ev);
        let ms: Vec<(u16, bool, u64)> = p.iter().map(|e| (e.0, e.1, e.2.as_millis() as u64)).collect();
        assert_eq!(ms, vec![(0x41, false, 0), (0x41, true, 30), (0, false, 200)]);
        assert!(compile(&[st("MouseLeft", false, 0)]).is_ok());
    }

    #[test]
    fn bad_macros_are_refused() {
        assert!(compile(&[]).is_err());
        assert!(compile(&[st("Nope", false, 0)]).is_err());
        assert!(compile(&[st("A", false, 10_001)]).is_err());
        assert!(compile(&[st("a", false, 0), st("A", true, 50)]).is_ok());
    }
}
