//! `ahubd`: the resident process (tray). Watches the active window, decides the profile and
//! hands it to the device engine (worker thread), which applies it to unprotected devices.

#![windows_subsystem = "windows"]

use alt_hub::config::{self, Config};
use alt_hub::resolve::{self, Decision, Foreground};
use alt_hub::status::{self, ApplyState, DeviceStatus, Status};
use alt_hub::win::{camera, engine, foreground as fg, ghub, status_ui};
use alt_hub::{paths, DEVICE_WRITE_ENABLED};
use std::cell::RefCell;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::io::Write;
use std::time::Instant;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY: u32 = WM_APP + 1;
const WM_ENGINE: u32 = WM_APP + 2;
const WM_DEVICECHANGE_: u32 = 0x0219;
const DBT_DEVNODES_CHANGED: usize = 0x0007;
const WM_POWERBROADCAST_: u32 = 0x0218;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;

const TIMER_RECONCILE: usize = 1; // low-frequency foreground check (missed events)
const TIMER_DEVICES: usize = 2; // debounced device refresh
const TIMER_GHUB: usize = 3; // G HUB process check

const CMD_AUTO: usize = 100;
const CMD_OPEN_STATUS: usize = 101;
const CMD_OPEN_LOGS: usize = 102;
const CMD_RELOAD: usize = 103;
const CMD_QUIT: usize = 104;
const CMD_OFFICIAL: usize = 105;
const CMD_RESUME: usize = 106;
const CMD_SETTINGS: usize = 107;
const CMD_PROMPT: usize = 108;
const CMD_UPDATE: usize = 109;
const CMD_PIN_BASE: usize = 1000;

struct App {
    hwnd: HWND,
    cfg: Config,
    config_warning: Option<String>,
    decision: Option<Decision>,
    foreground: Option<Foreground>,
    pinned: Option<String>,
    generation: u64,
    started: u128,
    ghub_writers: Vec<String>,
    devices: Vec<DeviceStatus>,
    latencies: Vec<f64>,
    taskbar_created: u32,
    official_mode: bool,
    config_mtime: Option<std::time::SystemTime>,
    last_app: Option<Foreground>,
    engine: Sender<engine::Cmd>,
    engine_shared: Arc<Mutex<engine::Shared>>,
    cameras: Vec<DeviceStatus>,
    /// AHUB_ALLOW_WITH_GHUB=1: apply to unprotected test devices even while G HUB runs.
    allow_with_ghub: bool,
    apply_ms: Option<f64>,
    batteries: Vec<status::Battery>,
    /// Units already warned about a low battery (cleared once charging or above 20%).
    low_warned: std::collections::BTreeSet<String>,
    /// A full-screen app is in front: the desktop note hides.
    fullscreen: bool,
}

impl App {
    /// Why device writes are suspended right now, if they are.
    fn suspended(&self) -> Option<ApplyState> {
        if self.official_mode {
            Some(ApplyState::OfficialToolMode)
        } else if !self.ghub_writers.is_empty() && !self.allow_with_ghub {
            Some(ApplyState::SuspendedForGHub)
        } else {
            None
        }
    }

    fn icon_id(&self) -> u16 {
        match self.suspended() {
            Some(ApplyState::OfficialToolMode) => 3,
            Some(_) => 2,
            None => 1,
        }
    }
}

/// Hand the current decision to the device engine (it keeps only the newest).
fn send_apply() {
    with_app(|app| {
        let Some(d) = &app.decision else { return };
        let desired = engine::Desired {
            generation: app.generation,
            config: app.cfg.clone(),
            profile_id: d.profile_id.clone(),
            pinned: app.pinned.clone(),
            suspended: app.suspended(),
        };
        let _ = app.engine.send(engine::Cmd::Apply(Box::new(desired)));
    });
}

/// Pull device statuses and log lines from the engine.
fn engine_update() {
    let Some(shared) = with_app(|a| a.engine_shared.clone()) else { return };
    let (statuses, lines, ms, batteries) = match shared.lock() {
        Ok(mut s) => (s.statuses.clone(), std::mem::take(&mut s.log), s.apply_ms, s.batteries.clone()),
        Err(_) => return,
    };
    for l in lines {
        log(&l);
    }
    with_app(|app| {
        let mut all = statuses;
        all.extend(app.cameras.iter().cloned());
        app.devices = all;
        app.apply_ms = ms;
        app.batteries = batteries;
    });
    warn_low_battery();
    tray(NIM_MODIFY);
    write_status();
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

fn log(msg: &str) {
    let dir = paths::log_dir();
    let _ = paths::create_dir(&dir);
    let path = dir.join("ahubd.log");
    if paths::check_write(&path).is_err() || paths::check_write(&dir.join("ahubd.1.log")).is_err() {
        return;
    }
    if std::fs::metadata(&path).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&path, dir.join("ahubd.1.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} {}", status::unix_ms(), msg);
    }
}

fn config_mtime() -> Option<std::time::SystemTime> {
    std::fs::metadata(paths::config_file()).and_then(|m| m.modified()).ok()
}

/// Re-read the settings. Rejected = the previous ones stay in use; Warning = loaded, with a
/// note (backup used, no file so the starter settings).
#[derive(Clone, Copy, PartialEq)]
enum Reload {
    Rejected = 0,
    Clean = 1,
    Warning = 2,
}

fn reload_config(trigger: &str) -> Reload {
    let mtime_before = config_mtime();
    let (cfg, warn) = match try_load_config() {
        Ok(v) => v,
        Err(e) => {
            // Keep running with the last valid config.
            log(&format!("config rejected ({}): {}", trigger, e));
            with_app(|app| {
                app.config_warning = Some(format!("新しい設定に問題があるため、前の設定のまま動作中：{}", e));
                app.config_mtime = mtime_before;
            });
            write_status();
            tray(NIM_MODIFY);
            return Reload::Rejected;
        }
    };
    let clean = if warn.is_none() { Reload::Clean } else { Reload::Warning };
    if let Some(w) = &warn {
        log(&format!("config: {}", w));
    }
    with_app(|app| {
        app.cfg = cfg;
        app.config_warning = warn;
        app.config_mtime = mtime_before;
        // Keep the previous decision only if that profile still exists.
        if app.decision.as_ref().is_some_and(|d| app.cfg.profile(&d.profile_id).is_none()) {
            app.decision = None;
        }
        if app.pinned.as_ref().is_some_and(|p| app.cfg.profile(p).is_none()) {
            app.pinned = None;
        }
        // Force re-decision of the current app under the new rules.
        app.foreground = None;
    });
    log(&format!("config reloaded ({})", trigger));
    reevaluate(trigger);
    send_apply();
    tray(NIM_MODIFY);
    clean
}

/// Ok((config, warning)) for a usable config; Err(reason) if neither the file nor its backup
/// is valid. Never writes the user's file.
fn try_load_config() -> Result<(Config, Option<String>), String> {
    let path = paths::config_file();
    if !path.exists() && !config::backup_path(&path).exists() {
        return Ok((config::starter(), Some(format!("{} がないため既定の設定で動作中", path.display()))));
    }
    config::load(&path).map(|l| (l.config, l.warning)).map_err(|e| format!("{:#}", e))
}

fn load_config() -> (Config, Option<String>) {
    match try_load_config() {
        Ok(v) => v,
        Err(e) => (config::starter(), Some(format!("設定を読めないため既定で動作中：{}", e))),
    }
}

fn main() {
    // As administrator (the elevated task): no AHUB_HOME, no writes through links.
    paths::set_admin(alt_hub::win::actions::elevated());
    alt_hub::crash::install("ahubd");
    unsafe {
        // After a crash the old resident may still be ending (it waits for the engine and any
        // flash write, up to about 135 s): wait for it longer than that.
        let after_crash = std::env::args().any(|a| a == "--after-crash");
        let mut tries = if after_crash { 900 } else { 1 }; // 180 s: longer than its exit (≤ 135 s)
        let _mutex = loop {
            let m = match CreateMutexW(None, true, w!("Local\\AltHub.ahubd")) {
                Ok(m) => m,
                Err(_) => return,
            };
            if GetLastError() != ERROR_ALREADY_EXISTS {
                break m;
            }
            let _ = windows::Win32::Foundation::CloseHandle(m);
            tries -= 1;
            if tries == 0 {
                return; // already running
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        };
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        let started = Instant::now();
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("AltHubTray");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("Alt Hub"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            hinst,
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                log(&format!("window creation failed: {}", e));
                return;
            }
        };

        // As administrator, Windows drops messages from normal programs. Let through the ones
        // that only ask: quit (`ahub stop`, the installer), commands from `ahub` (pin, reload),
        // and Explorer's "taskbar restarted" (to show the tray icon again).
        {
            use windows::Win32::UI::WindowsAndMessaging::{ChangeWindowMessageFilterEx, MSGFLT_ALLOW};
            for m in [WM_CLOSE, WM_COPYDATA, RegisterWindowMessageW(w!("TaskbarCreated"))] {
                let _ = ChangeWindowMessageFilterEx(hwnd, m, MSGFLT_ALLOW, None);
            }
        }
        let (cfg, config_warning) = load_config();
        let hwnd_raw = hwnd.0 as isize;
        let (engine_tx, engine_shared) = engine::spawn(move || {
            let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_ENGINE, WPARAM(0), LPARAM(0));
        });
        let allow_with_ghub = std::env::var("AHUB_ALLOW_WITH_GHUB").as_deref() == Ok("1");
        if allow_with_ghub {
            log("AHUB_ALLOW_WITH_GHUB=1: G HUB 動作中でもテスト機に適用します（保護中の機器は対象外）");
        }
        if let Some(w) = &config_warning {
            log(&format!("config: {}", w));
        }
        let app = App {
            hwnd,
            cfg,
            config_warning,
            decision: None,
            foreground: None,
            pinned: None,
            generation: 0,
            started: status::unix_ms(),
            ghub_writers: vec![],
            devices: vec![],
            latencies: vec![],
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            official_mode: false,
            config_mtime: config_mtime(),
            last_app: None,
            engine: engine_tx,
            engine_shared,
            cameras: vec![],
            allow_with_ghub,
            apply_ms: None,
            batteries: vec![],
            low_warned: Default::default(),
            fullscreen: false,
        };
        APP.with(|a| *a.borrow_mut() = Some(app));

        alt_hub::win::remap::set_logger(log);
        // Saved settings first: tray and decision are usable before any device enumeration.
        tray(NIM_ADD);
        evaluate(fg::current(std::process::id()), None, "起動");
        log(&format!("ready in {:.1} ms (device writes enabled: {})", started.elapsed().as_secs_f64() * 1000.0, DEVICE_WRITE_ENABLED));
        let pl = alt_hub::protect::list();
        log(&match &pl.broken {
            Some(why) => why.clone(),
            None => format!("protected: usb {:?} unit {:?} model {:?}", pl.usb_pids, pl.unit_ids, pl.model_ids),
        });

        let own = std::process::id();
        if let Err(e) = fg::install_hook(Box::new(move |_h, tick| {
            let t0 = Instant::now();
            let queued = GetTickCount().wrapping_sub(tick) as f64;
            // Spec: the event is only a wake-up; read whatever is foreground now.
            evaluate(fg::current(own), Some((t0, queued)), "前面の変化");
        })) {
            log(&format!("SetWinEventHook failed: {}", e));
        }
        SetTimer(hwnd, TIMER_RECONCILE, 2000, None);
        SetTimer(hwnd, TIMER_GHUB, 5000, None);
        SetTimer(hwnd, TIMER_DEVICES, 300, None); // first device scan shortly after start

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        shutdown_engine();
        tray(NIM_DELETE);
        log("exit");
    }
}

/// Decide the profile for `f`. `timing` = (handler entry, ms the event waited in the queue).
fn evaluate(f: Foreground, timing: Option<(Instant, f64)>, trigger: &str) {
    let changed = with_app(|app| {
        let d = resolve::resolve(&app.cfg, &f, app.decision.as_ref(), app.pinned.as_deref());
        if let Some((t0, queued)) = timing {
            app.latencies.push(queued + t0.elapsed().as_secs_f64() * 1000.0);
            if app.latencies.len() > 500 {
                app.latencies.remove(0);
            }
        }
        let profile_changed = app.decision.as_ref().map(|p| p.profile_id != d.profile_id).unwrap_or(true);
        if profile_changed {
            app.generation += 1;
            let name = app.cfg.profile(&d.profile_id).map(|p| p.name.clone()).unwrap_or_default();
            log(&format!(
                "gen {} [{}] {} → {}（{}）",
                app.generation,
                trigger,
                f.exe_path.as_deref().or(f.exe_name.as_deref()).unwrap_or("-"),
                name,
                d.reason.describe()
            ));
        } else if f.kind == resolve::ForegroundKind::App
            && app.last_app.as_ref().map(|l| l.app_key()) != Some(f.app_key())
        {
            // Another app came forward but the profile stays: still recorded, so the trace
            // can explain a switch that did not happen.
            let name = app.cfg.profile(&d.profile_id).map(|p| p.name.clone()).unwrap_or_default();
            log(&format!(
                "same [{}] {} → {}（{}）",
                trigger,
                f.exe_path.as_deref().or(f.exe_name.as_deref()).unwrap_or("-"),
                name,
                d.reason.describe()
            ));
        }
        app.decision = Some(d);
        if f.kind == resolve::ForegroundKind::App {
            app.last_app = Some(f.clone());
        }
        app.foreground = Some(f);
        profile_changed
    })
    .unwrap_or(false);
    if changed {
        tray(NIM_MODIFY);
        send_apply();
        // A short note in the corner, without taking focus (can be turned off in the settings).
        let note = with_app(|app| {
            if !app.cfg.osd {
                return None;
            }
            let d = app.decision.as_ref()?;
            let name = app.cfg.profile(&d.profile_id)?.name.clone();
            let name = if app.pinned.is_some() { format!("{}・固定中", name) } else { name };
            // Say so when the devices are not being changed right now.
            Some(if app.suspended().is_some() { format!("{}・機器は未反映", name) } else { name })
        })
        .flatten();
        let keys = with_app(|app| key_note(app)).flatten();
        if let Some(k) = &keys {
            log(k);
        }
        if let Some(n) = note {
            // Said once here, where it is seen: the keys of this profile will not work.
            alt_hub::win::osd::show(&if keys.is_some() { format!("{}。管理者のアプリのため、キーの割り当ては効きません", n) } else { n });
        }
    }
    write_status();
}

/// Key swaps and actions use a hook and simulated keys, which Windows does not let reach an
/// app running as administrator unless the resident does too.
fn key_note(app: &App) -> Option<String> {
    let d = app.decision.as_ref()?;
    if !app.cfg.profile(&d.profile_id)?.has_key_changes() {
        return None;
    }
    let f = app.foreground.as_ref()?;
    let elevated = fg::is_elevated(f.pid)?;
    let me = fg::is_elevated(std::process::id()).unwrap_or(false);
    (elevated && !me).then(|| {
        format!(
            "{} は管理者として動いているようです。キーの割り当てとマクロが届きません",
            f.exe_name.as_deref().unwrap_or("前面のアプリ")
        )
    })
}

/// The app the user was last using, if no profile has it yet (offered in the tray menu, only
/// when the user asks; nothing is created automatically).
fn unregistered_last_app() -> Option<String> {
    with_app(|app| {
        let f = app.last_app.as_ref()?;
        let d = resolve::resolve(&app.cfg, f, None, None);
        if d.reason != resolve::Reason::Unregistered {
            return None;
        }
        let path = f.exe_path.clone()?;
        if path.to_lowercase().starts_with("c:\\windows\\") {
            return None;
        }
        Some(path)
    })
    .flatten()
}

/// The settings window: the one in the user's folder (as administrator, the resident runs
/// from Program Files and only it is there), else next to the resident.
fn settings_program(resident: &std::path::Path) -> std::path::PathBuf {
    let installed = paths::home().join("bin").join("ahub-ui.exe");
    if installed.exists() { installed } else { resident.with_file_name("ahub-ui.exe") }
}

/// Open the settings window with a draft profile for the app in use (user-triggered).
fn open_settings_for_app(path: &str) {
    if let Ok(exe) = std::env::current_exe() {
        let ui = settings_program(&exe);
        if ui.exists() {
            let args = format!("--add-app \"{}\"", path.replace('"', ""));
            if let Err(e) = alt_hub::win::actions::run(&ui.to_string_lossy(), Some(&args)) {
                log(&format!("settings window: {:#}", e));
            }
        }
    }
}

/// Fail-safe on exit / logoff: let the engine hand diverted keys back. The engine takes the
/// request after the step it is in, so a write to a device under way is finished first.
fn shutdown_engine() {
    let (tx, rx) = std::sync::mpsc::channel();
    if with_app(|a| a.engine.send(engine::Cmd::Shutdown(tx))).is_some() {
        // The engine answers after the step it is in (a device write finishes first).
        if rx.recv_timeout(std::time::Duration::from_secs(15)).is_err() {
            log("exit: the engine is still busy; waiting up to 60 s more");
            let _ = rx.recv_timeout(std::time::Duration::from_secs(60));
        }
        // A write to a device's memory that is still running is never cut off by the exit.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while alt_hub::win::onboard_dev::flash_writing() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        engine_update();
    }
}

fn refresh_devices() {
    let mut cams = vec![];
    if let Ok(names) = camera::names() {
        for n in names.into_iter().filter(|n| n.contains("C920")) {
            cams.push(DeviceStatus {
                key: "camera".into(),
                name: n,
                connection: "USB カメラ".into(),
                apply: ApplyState::NotConfigured,
                detail: Some("カメラの設定は未対応".into()),
                protected: false,
                unit_id: None,
                capabilities: vec![],
                onboard_profiles: None,
                gkey_count: None,
            });
        }
    }
    with_app(|app| {
        app.cameras = cams;
        let _ = app.engine.send(engine::Cmd::Rescan);
    });
    send_apply();
    write_status();
}

/// The engine (or another thread, such as the one running key actions) stopped on a panic:
/// start a new resident and end this one. Not again within two minutes of the last time, so a
/// panic on every start does not loop.
fn check_engine() {
    static HANDLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let crashed = with_app(|a| a.engine_shared.lock().map(|s| s.crashed).unwrap_or(true)).unwrap_or(false);
    if !(crashed || alt_hub::crash::panicked()) {
        return;
    }
    // Once: the timer keeps calling while a message box is up.
    if HANDLED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let stamp = paths::log_dir().join("crash-restart");
    let recent = std::fs::metadata(&stamp)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|d| d < std::time::Duration::from_secs(120));
    // Without the stamp a crash at every start would restart forever: then stop instead.
    let stamped = !recent && paths::check_write(&stamp).is_ok() && std::fs::write(&stamp, b"").is_ok();
    if !stamped {
        log("engine stopped again soon after a restart, or the restart could not be recorded: not restarting (see crash.log)");
        show_message("Alt Hub の内部でエラーが続いたため、止まりました。くわしくは設定フォルダーの logs\\crash.log にあります。");
        unsafe { PostQuitMessage(0) };
        return;
    }
    log("engine stopped (see crash.log): restarting the resident");
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("--after-crash").spawn();
    }
    unsafe { PostQuitMessage(0) };
}

fn check_ghub() {
    check_engine();
    // A process list that cannot be read is not "no G HUB": writes stay stopped until it can.
    let writers: Vec<String> = ghub::writers_checked().unwrap_or_else(|_| vec!["（プログラムの一覧を読めません）".into()]);
    let changed = with_app(|app| {
        if app.ghub_writers != writers {
            log(&format!("G HUB writers: {:?}", writers));
            app.ghub_writers = writers;
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    if changed {
        tray(NIM_MODIFY);
        send_apply();
        write_status();
    }
}

fn write_status() {
    let Some(s) = with_app(|app| {
        let d = app.decision.clone();
        let (pid, pname, reason) = match &d {
            Some(d) => (
                d.profile_id.clone(),
                app.cfg.profile(&d.profile_id).map(|p| p.name.clone()).unwrap_or_default(),
                d.reason.describe(),
            ),
            None => (String::new(), String::new(), String::new()),
        };
        Status {
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").into(),
            started_unix_ms: app.started,
            updated_unix_ms: status::unix_ms(),
            generation: app.generation,
            pinned: app.pinned.clone(),
            profile_id: pid,
            profile_name: pname,
            reason,
            decision: d,
            foreground: app.foreground.clone(),
            ghub_running: app.ghub_writers.clone(),
            devices: app.devices.clone(),
            config_warning: app.config_warning.clone(),
            latency: status::latency_stats(&app.latencies),
            device_write_enabled: DEVICE_WRITE_ENABLED,
            official_tool_mode: app.official_mode,
            batteries: app.batteries.clone(),
            key_note: key_note(app),
        }
    }) else {
        return;
    };
    let path = paths::status_file();
    let _ = paths::create_dir(&paths::home());
    let tmp = path.with_extension("json.tmp");
    if paths::check_write(&tmp).is_err() || paths::check_write(&path).is_err() {
        return;
    }
    if let Ok(text) = serde_json::to_string_pretty(&s) {
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn tip_text() -> String {
    with_app(|app| {
        let name = app
            .decision
            .as_ref()
            .and_then(|d| app.cfg.profile(&d.profile_id))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "?".into());
        let mode = if app.pinned.is_some() { "固定" } else { "自動" };
        let ghub = if app.official_mode {
            "\n公式ツール使用中"
        } else if app.ghub_writers.is_empty() {
            ""
        } else {
            "\nG HUB 動作中"
        };
        let mut tip = format!("Alt Hub：{}・{}{}", name, mode, ghub);
        if app.cfg.status.tooltip {
            for b in &app.batteries {
                tip.push('\n');
                tip.push_str(&battery_text(b));
            }
        }
        tip
    })
    .unwrap_or_default()
}

thread_local! {
    static ICONS: RefCell<[Option<HICON>; 4]> = const { RefCell::new([None; 4]) };
}

/// Tray icons are loaded once and reused (owned icons would leak on every update otherwise).
fn load_icon(id: u16) -> HICON {
    let i = (id as usize).min(3);
    if let Some(h) = ICONS.with(|c| c.borrow()[i]) {
        return h;
    }
    let h = load_icon_uncached(id);
    ICONS.with(|c| c.borrow_mut()[i] = Some(h));
    h
}

fn load_icon_uncached(id: u16) -> HICON {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cx = GetSystemMetrics(SM_CXSMICON);
        let cy = GetSystemMetrics(SM_CYSMICON);
        match LoadImageW(hinst, PCWSTR(id as usize as *const u16), IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR) {
            Ok(h) => HICON(h.0),
            Err(_) => LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
        }
    }
}

fn tray(op: windows::Win32::UI::Shell::NOTIFY_ICON_MESSAGE) {
    let Some((hwnd, icon)) = with_app(|a| (a.hwnd, a.icon_id())) else { return };
    unsafe {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: load_icon(icon),
            ..Default::default()
        };
        let tip: Vec<u16> = tip_text().encode_utf16().take(nid.szTip.len() - 1).collect();
        nid.szTip[..tip.len()].copy_from_slice(&tip);
        let _ = Shell_NotifyIconW(op, &nid);
    }
    if op == NIM_DELETE {
        status_ui::set_battery_icon(HWND::default(), 0, None);
        status_ui::set_widget(None, false);
        return;
    }
    if op == NIM_ADD {
        status_ui::battery_icon_lost();
    }
    update_status_display();
}

/// "G502 X LIGHTSPEED 99%・充電中"
fn battery_text(b: &status::Battery) -> String {
    let state = if b.stale {
        "・スリープ中のため前の値"
    } else if b.charging {
        "・充電中"
    } else {
        ""
    };
    format!("{} {}%{}", short_name(&b.name), b.percent, state)
}

/// Device names without the connection note ("G502 X LIGHTSPEED（有線）" -> "G502 X LIGHTSPEED").
fn short_name(n: &str) -> &str {
    n.split('（').next().unwrap_or(n).trim()
}

/// The battery icon, the desktop note and their texts, from the current state and settings.
fn update_status_display() {
    let Some((hwnd, show, batteries, profile, fullscreen)) = with_app(|app| {
        let profile = app.decision.as_ref().and_then(|d| app.cfg.profile(&d.profile_id)).map(|p| p.name.clone());
        (app.hwnd, app.cfg.status.clone(), app.batteries.clone(), profile, app.fullscreen)
    }) else {
        return;
    };
    // The icon shows the emptiest battery; the hover text lists all of them.
    let lowest = batteries.iter().min_by_key(|b| (b.charging, b.percent));
    let mut lines: Vec<String> = batteries.iter().map(battery_text).collect();
    if show.show_profile {
        if let Some(p) = &profile {
            lines.push(format!("プロファイル：{}", p));
        }
    }
    match lowest {
        Some(b) if show.battery_icon => {
            let tip = lines.join("\n");
            status_ui::set_battery_icon(hwnd, WM_TRAY, Some((b.percent, status_ui::Level::of(b.percent, b.charging), &tip)));
        }
        _ => status_ui::set_battery_icon(hwnd, 0, None),
    }
    let note: Vec<String> = batteries
        .iter()
        .map(|b| format!("{} {}%{}", short_name(&b.name), b.percent, if b.charging { " ⚡" } else { "" }))
        .chain(if show.show_profile { profile.clone() } else { None })
        .collect();
    if show.desktop && !note.is_empty() {
        status_ui::set_widget(Some(&note.join("   ")), fullscreen);
    } else {
        status_ui::set_widget(None, false);
    }
}

/// One notification when a battery drops to 15% or below (not while charging).
fn warn_low_battery() {
    let Some((hwnd, on, warn)) = with_app(|app| {
        let mut warn = vec![];
        for b in app.batteries.iter().filter(|b| !b.stale) {
            if b.charging || b.percent >= 20 {
                app.low_warned.remove(&b.unit_id);
            } else if b.percent <= 15 && app.low_warned.insert(b.unit_id.clone()) {
                warn.push(format!("{} の電池が残り {}% です", short_name(&b.name), b.percent));
            }
        }
        (app.hwnd, app.cfg.status.low_alert, warn)
    }) else {
        return;
    };
    if on {
        for w in warn {
            log(&w);
            status_ui::notify(hwnd, "電池が少なくなっています", &w);
        }
    }
}

fn show_menu(hwnd: HWND) {
    let Some((profiles, current, pinned, official, warning, batteries)) = with_app(|app| {
        let cur = app.decision.as_ref().map(|d| d.profile_id.clone()).unwrap_or_default();
        let profiles: Vec<(String, String)> = app.cfg.profiles.iter().map(|p| (p.id.clone(), p.name.clone())).collect();
        let batteries: Vec<String> = if app.cfg.status.tooltip { app.batteries.iter().map(battery_text).collect() } else { vec![] };
        (profiles, cur, app.pinned.clone(), app.official_mode, app.config_warning.clone(), batteries)
    }) else {
        return;
    };
    // Kept short for people who never open the settings: devices, the switching reason and the
    // diagnostics live in the settings window (home and diagnostics pages).
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let Ok(pin_menu) = CreatePopupMenu() else {
            let _ = DestroyMenu(menu);
            return;
        };
        let add_to = |m: HMENU, flags: MENU_ITEM_FLAGS, id: usize, text: &str| {
            // "&" marks an access key in menus; names like "R&D" must show as typed.
            let t: Vec<u16> = text.replace('&', "&&").encode_utf16().chain(Some(0)).collect();
            let _ = AppendMenuW(m, flags, id, PCWSTR(t.as_ptr()));
        };
        let add = |flags: MENU_ITEM_FLAGS, id: usize, text: &str| add_to(menu, flags, id, text);
        let cur_name = profiles.iter().find(|(id, _)| *id == current).map(|(_, n)| n.as_str()).unwrap_or("?");
        add(MF_STRING | MF_DEFAULT, CMD_SETTINGS, "設定を開く");
        if let Some(p) = unregistered_last_app() {
            let name = p.rsplit('\\').next().unwrap_or(&p).trim_end_matches(".exe").to_string();
            add(MF_STRING, CMD_PROMPT, &format!("「{}」用のプロファイルを作る", name));
        }
        add(MF_SEPARATOR, 0, "");
        let how = if official {
            "G HUB を使用中のため一時停止"
        } else if pinned.is_some() {
            "固定中"
        } else {
            "アプリに合わせて自動"
        };
        add(MF_STRING | MF_GRAYED, 0, &format!("今：{}・{}", cur_name, how));
        for b in &batteries {
            add(MF_STRING | MF_GRAYED, 0, &format!("電池：{}", b));
        }
        if let Some(w) = &warning {
            add(MF_STRING | MF_GRAYED, 0, &format!("設定：{}", w));
        }
        for (i, (id, name)) in profiles.iter().enumerate() {
            let checked = if pinned.as_deref() == Some(id.as_str()) { MF_CHECKED } else { MF_UNCHECKED };
            add_to(pin_menu, MF_STRING | checked, CMD_PIN_BASE + i, name);
        }
        add_to(pin_menu, MF_SEPARATOR, 0, "");
        add_to(
            pin_menu,
            if pinned.is_some() { MF_STRING } else { MF_STRING | MF_GRAYED | MF_CHECKED },
            CMD_AUTO,
            "固定せず、アプリに合わせて切り替える",
        );
        add(MF_STRING | MF_POPUP, pin_menu.0 as usize, "プロファイルを固定する");
        add(MF_SEPARATOR, 0, "");
        if official {
            add(MF_STRING, CMD_RESUME, "Alt Hub を再開する");
        } else {
            add(MF_STRING, CMD_OFFICIAL, "Alt Hub を止めて G HUB を使う");
        }
        add(MF_STRING, CMD_UPDATE, "アップデートを確認");
        add(MF_STRING, CMD_QUIT, "Alt Hub を終了");
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, None).0 as usize;
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        handle_command(cmd, &profiles);
    }
}

fn handle_command(cmd: usize, profiles: &[(String, String)]) {
    // With the user's normal rights, also when the resident runs as administrator.
    let open = |p: &std::path::Path| {
        if let Err(e) = alt_hub::win::actions::run(&p.to_string_lossy(), None) {
            log(&format!("open: {:#}", e));
        }
    };
    match cmd {
        0 => {}
        CMD_QUIT => unsafe { PostQuitMessage(0) },
        CMD_OPEN_STATUS => open(&paths::status_file()),
        CMD_OPEN_LOGS => open(&paths::log_dir()),
        CMD_RELOAD => {
            reload_config("設定の読み直し");
        }
        CMD_PROMPT => {
            if let Some(p) = unregistered_last_app() {
                open_settings_for_app(&p);
            }
        }
        CMD_UPDATE => {
            // The settings window asks GitHub; the resident itself never goes online.
            if let Ok(exe) = std::env::current_exe() {
                let ui = settings_program(&exe);
                if !ui.exists() {
                    log("ahub-ui.exe が見つかりません");
                } else if let Err(e) = alt_hub::win::actions::run(&ui.to_string_lossy(), Some("--page update")) {
                    log(&format!("settings window: {:#}", e));
                }
            }
        }
        CMD_SETTINGS => {
            if let Ok(exe) = std::env::current_exe() {
                let ui = settings_program(&exe);
                if ui.exists() {
                    open(&ui);
                } else {
                    log("ahub-ui.exe が見つかりません");
                }
            }
        }
        CMD_OFFICIAL => {
            // Spec: hand diverted keys back and stop writing before the official tool starts.
            with_app(|app| app.official_mode = true);
            let (tx, rx) = std::sync::mpsc::channel();
            let sent = with_app(|app| app.engine.send(engine::Cmd::Release(tx)).is_ok()).unwrap_or(false);
            let released = if sent { rx.recv_timeout(std::time::Duration::from_secs(5)) } else { Err(std::sync::mpsc::RecvTimeoutError::Disconnected) };
            send_apply();
            engine_update();
            match released {
                Ok(Ok(())) => log("official tool mode: devices released"),
                Ok(Err(e)) => {
                    log(&format!("official tool mode: {}", e));
                    show_message(&format!("{}。USB を挿し直してから公式ツールを使ってください。", e));
                    tray(NIM_MODIFY);
                    write_status();
                    return;
                }
                Err(_) => {
                    log("official tool mode: release timed out");
                    show_message("機器の解放が終わらないため、公式ツールの起動をやめました。少し待ってからもう一度試してください。");
                    tray(NIM_MODIFY);
                    write_status();
                    return;
                }
            }
            let ghub = std::path::Path::new("C:\\Program Files\\LGHUB\\lghub.exe");
            if ghub.exists() {
                open(ghub);
            }
            tray(NIM_MODIFY);
            write_status();
        }
        CMD_RESUME => {
            with_app(|app| app.official_mode = false);
            log("resume control");
            check_ghub();
            refresh_devices();
            reevaluate("制御を再開");
            send_apply();
            tray(NIM_MODIFY);
        }
        CMD_AUTO => set_auto("自動切替に戻す"),
        c if c >= CMD_PIN_BASE && c - CMD_PIN_BASE < profiles.len() => {
            let id = profiles[c - CMD_PIN_BASE].0.clone();
            let _ = pin_profile(&id, "手動固定");
        }
        _ => {}
    }
}

fn set_auto(trigger: &str) {
    with_app(|app| app.pinned = None);
    log("pin cleared");
    reevaluate(trigger);
    send_apply();
    tray(NIM_MODIFY);
}

/// Pin a profile by id. False if it does not exist (e.g. config reloaded meanwhile).
fn pin_profile(id: &str, trigger: &str) -> bool {
    let exists = with_app(|app| app.cfg.profile(id).is_some()).unwrap_or(false);
    if !exists {
        log(&format!("pin ignored, profile {} does not exist", id));
        return false;
    }
    log(&format!("pinned {}", id));
    with_app(|app| app.pinned = Some(id.to_string()));
    reevaluate(trigger);
    send_apply();
    tray(NIM_MODIFY);
    true
}

/// Commands from `ahub` (WM_COPYDATA, tag MGH_COPYDATA): "pin <id>", "auto", "reload".
/// Only a process of the same user on the same desktop can send these.
/// Reply: 0 = refused, 1 = done, 2 = done with a note (see the status).
fn handle_remote_command(text: &str) -> isize {
    let mut parts = text.splitn(2, ' ');
    match (parts.next(), parts.next()) {
        (Some("pin"), Some(id)) => pin_profile(id.trim(), "コマンドで固定") as isize,
        (Some("auto"), None) => {
            set_auto("コマンドで自動に戻す");
            1
        }
        (Some("reload"), None) => reload_config("コマンドで読み直し") as isize,
        // The settings window checks a keyboard's key numbers: no swaps meanwhile (they could
        // change the keys it waits for), and the keyboard's assignments are sent again after.
        (Some("keycheck"), Some(on @ ("on" | "off"))) => {
            let on = on == "on";
            let (tx, rx) = std::sync::mpsc::channel();
            if !with_app(|app| app.engine.send(engine::Cmd::KeyCheck(on, tx)).is_ok()).unwrap_or(false) {
                return 0;
            }
            // Reply once the worker is paused (an apply under way finishes first).
            rx.recv_timeout(std::time::Duration::from_secs(10)).is_ok() as isize
        }
        _ => {
            log(&format!("unknown remote command: {:?}", text));
            0
        }
    }
}

fn show_message(text: &str) {
    let t: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(None, PCWSTR(t.as_ptr()), w!("Alt Hub"), MB_ICONWARNING);
    }
}

fn reevaluate(trigger: &str) {
    let now = fg::current(std::process::id());
    // After a tray menu our own hidden window is foreground; decide for the app the user was in.
    let target = if now.kind == resolve::ForegroundKind::App {
        now
    } else {
        with_app(|app| app.last_app.clone()).flatten().unwrap_or(now)
    };
    evaluate(target, None, trigger);
}

/// Missed-event recovery: re-read the foreground and re-decide only if the app changed.
fn reconcile() {
    let full = status_ui::fullscreen_in_front();
    if with_app(|app| std::mem::replace(&mut app.fullscreen, full) != full).unwrap_or(false) {
        update_status_display();
    }
    let changed = with_app(|app| app.config_mtime != config_mtime()).unwrap_or(false);
    if changed {
        reload_config("設定ファイルの変更");
        return;
    }
    let now = fg::current(std::process::id());
    let differs = with_app(|app| match &app.foreground {
        Some(prev) => prev.app_key() != now.app_key() || prev.kind != now.kind,
        None => true,
    })
    .unwrap_or(false);
    if differs {
        evaluate(now, None, "定期照合");
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ENGINE => {
            engine_update();
            LRESULT(0)
        }
        WM_TRAY => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                show_menu(hwnd);
            } else if ev == WM_LBUTTONDBLCLK {
                handle_command(CMD_SETTINGS, &[]);
            } else if ev == WM_LBUTTONUP {
                show_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_RECONCILE => reconcile(),
                TIMER_GHUB => check_ghub(),
                TIMER_DEVICES => {
                    let _ = KillTimer(hwnd, TIMER_DEVICES);
                    check_ghub();
                    refresh_devices();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DEVICECHANGE_ => {
            if wparam.0 == DBT_DEVNODES_CHANGED {
                SetTimer(hwnd, TIMER_DEVICES, 1000, None);
            }
            LRESULT(1)
        }
        WM_POWERBROADCAST_ => {
            if wparam.0 == PBT_APMRESUMEAUTOMATIC {
                log("resume");
                reevaluate("スリープ復帰");
                // Devices may have lost volatile state: re-apply after re-enumeration.
                SetTimer(hwnd, TIMER_DEVICES, 2000, None);
            }
            LRESULT(1)
        }
        // `ahub stop` / installers ask us to quit cleanly (fail-safe runs on the way out).
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_COPYDATA => {
            let cds = &*(lparam.0 as *const windows::Win32::System::DataExchange::COPYDATASTRUCT);
            if cds.dwData != alt_hub::MGH_COPYDATA || cds.lpData.is_null() || cds.cbData as usize > 1024 {
                return LRESULT(0);
            }
            let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
            let text = String::from_utf8_lossy(bytes).into_owned();
            LRESULT(handle_remote_command(text.trim()))
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                log("end session");
                shutdown_engine();
            }
            LRESULT(0)
        }
        _ => {
            if with_app(|a| a.taskbar_created).is_some_and(|m| m == msg) {
                tray(NIM_ADD);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}
