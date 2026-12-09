//! `ahub-ui`: the settings window. A separate process from the resident; closing the window
//! ends the process, so no WebView stays behind (spec: UI 終了後に描画プロセスを残さない).
//!
//! The page talks to this process over the WebView IPC channel with JSON requests
//! `{id, cmd, args}`. Slow work runs on a thread; the reply comes back as
//! `window.__reply(id, result)`.

#![windows_subsystem = "windows"]

use alt_hub::config::{self, Config};
use alt_hub::onboard::{self as ob, Binding, Profile};
use alt_hub::win::{foreground, ghub, hidpp, onboard_dev as dev};
use alt_hub::{keys, paths};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::IconExtWindows;
use tao::window::{Icon, WindowBuilder};
use wry::{http::Request, NewWindowResponse, WebContext, WebViewBuilder, WebViewBuilderExtWindows};

const PAGE: &str = include_str!("../../ui/index.html");

enum UserEvent {
    Reply(u64, Value),
    /// Requests under way have finished after the window was closed.
    Quit,
}

/// Requests being handled. Closing the window waits for them, so a write to a device is
/// never cut off half-way.
static IN_FLIGHT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static CLOSING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The keyboard whose key numbers are being checked (its test assignments are on it): put
/// back when the window closes mid-way.
static KEY_CHECK: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The next G key pressed on keyboard `key` within 10 s (G keys taken from the keyboard
/// meanwhile, given back after; the resident also gives them back when its pause ends).
fn pick_gkey(key: &str) -> anyhow::Result<Option<u32>> {
    use alt_hub::win::hidpp::GKEY;
    let o = dev::open(key)?;
    o.authorize()?;
    check_writable(&o)?;
    let e = |e: alt_hub::win::hidpp::CallError| anyhow::anyhow!("{:?}", e);
    let index = o.ch.feature_index(o.devidx, GKEY).map_err(e)?;
    pause_resident()?;
    let r = (|| -> anyhow::Result<Option<u32>> {
        o.ch.write_call(o.devidx, GKEY, 2, &[1]).map_err(e)?;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < until {
            // A G-key event: our device, the G-key feature, function 0, software id 0.
            if let Some(r) = o.ch.next_notification(200).map_err(e)? {
                if r.len() >= 8 && r[1] == o.devidx && r[2] == index && r[3] == 0 {
                    let mask = u32::from_le_bytes([r[4], r[5], r[6], r[7]]);
                    if mask != 0 {
                        return Ok(Some(mask.trailing_zeros() + 1));
                    }
                }
            }
        }
        Ok(None)
    })();
    // Given back; if that fails, the resident does it when its pause ends.
    let back = o.ch.write_call(o.devidx, GKEY, 2, &[0]).map_err(e);
    let got = r?;
    back.map_err(|e| anyhow::anyhow!("G キーをキーボードに戻せませんでした。USB を挿し直すと戻ります。理由：{:#}", e))?;
    Ok(got)
}

/// Pause the resident's swaps and keyboard writes while a keyboard is checked (they could change
/// the keys the page waits for, or overwrite the test). Without a resident there are none.
fn pause_resident() -> anyhow::Result<()> {
    // The resident answers once its worker is paused (up to 10 s): wait a little longer.
    match alt_hub::win::remote::send_with_timeout("keycheck on", 12_000) {
        Ok(0) => {
            let _ = alt_hub::win::remote::send("keycheck off");
            anyhow::bail!("常駐が止まってくれませんでした。少し待ってから、もう一度どうぞ")
        }
        Ok(_) => Ok(()),
        Err(_) if !resident_running() => Ok(()),
        Err(e) => {
            // Given up on: a pause taking effect late must not hold the resident.
            let _ = alt_hub::win::remote::send("keycheck off");
            Err(e)
        }
    }
}

fn resident_running() -> bool {
    foreground::processes().iter().any(|(_, n)| n.eq_ignore_ascii_case("ahubd.exe"))
}

fn end_key_check() {
    let key = KEY_CHECK.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(key) = key {
        // "gkey:<unit>": a G-key pick (hand the G keys back); else a keyboard check.
        let (pick, unit) = match key.strip_prefix("gkey:") {
            Some(u) => (true, u.to_string()),
            None => (false, key.clone()),
        };
        if let Ok(o) = dev::open(&unit) {
            if o.authorize().is_ok() {
                if pick {
                    let _ = o.ch.write_call(o.devidx, alt_hub::win::hidpp::GKEY, 2, &[0]);
                } else if alt_hub::win::keymap::restore(&o).is_ok() {
                    let _ = alt_hub::win::engine::mark_keymap_live(&format!("{}:check", unit), false);
                }
            }
        }
        let _ = alt_hub::win::remote::send("keycheck off");
    }
}

/// One change of the sign-in start or administrator mode at a time (each asks Windows for
/// several steps; two at once could leave the other's result).
static STARTUP_CHANGE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The thread of the settings window, whose keyboard layout the page's keys follow.
static UI_THREAD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn main() {
    alt_hub::crash::install("ahub-ui");
    UI_THREAD.store(unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }, std::sync::atomic::Ordering::Relaxed);
    if let Err(e) = run() {
        let msg: Vec<u16> = format!("設定画面を開けませんでした：{:#}", e).encode_utf16().chain(Some(0)).collect();
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                None,
                windows::core::PCWSTR(msg.as_ptr()),
                windows::core::w!("Alt Hub"),
                windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
            );
        }
    }
}

/// Where a second launch leaves its request (page / app to add) for the window already open.
fn request_file() -> std::path::PathBuf {
    paths::home().join("ui-request.json")
}

/// One settings window at a time. A second launch hands its request to the open window
/// (picked up by the page's regular refresh) and brings that window to the front.
/// Returns false when another window is already open.
fn first_instance(page: &str, add_app: &Option<String>) -> bool {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    // A window that was closed may still be ending, hidden (it finishes requests under way):
    // then wait for it to go and open a new one, instead of handing the request to it.
    // (It may take as long as its close wait, 10 minutes, at worst.)
    let until = std::time::Instant::now() + std::time::Duration::from_secs(610);
    loop {
        let created = unsafe { CreateMutexW(None, false, windows::core::w!("Local\\AltHub.ui")) };
        let Ok(handle) = created else { return true };
        if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
            // HANDLE does not close on drop: the mutex stays held for the life of the process.
            let _ = handle;
            return true;
        }
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
        }
        if other_window_visible() || std::time::Instant::now() >= until {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let req = json!({ "page": page, "addApp": add_app });
    let _ = std::fs::create_dir_all(paths::home());
    let _ = std::fs::write(request_file(), req.to_string());
    bring_existing_to_front();
    false
}

fn other_window_visible() -> bool {
    other_window().is_some()
}

fn bring_existing_to_front() {
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE};
    if let Some(h) = other_window() {
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
        }
    }
}

/// The visible window of another settings process, if any.
fn other_window() -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible};
    let me = std::process::id();
    let pids: Vec<u32> = foreground::processes()
        .into_iter()
        .filter(|(pid, n)| *pid != me && n.eq_ignore_ascii_case("ahub-ui.exe"))
        .map(|(pid, _)| pid)
        .collect();
    struct Search {
        pids: Vec<u32>,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        let s = &mut *(lp.0 as *mut Search);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if s.pids.contains(&pid) && IsWindowVisible(hwnd).as_bool() {
            s.found = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut s = Search { pids, found: None };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut s as *mut Search as isize));
    }
    s.found
}

fn run() -> anyhow::Result<()> {
    // `ahub-ui --page devices` opens on a given page (used by the tray and for checks).
    let args: Vec<String> = std::env::args().collect();
    let page = args
        .iter()
        .position(|a| a == "--page")
        .and_then(|i| args.get(i + 1))
        // "update": the diagnostics page, checking for a new release right away (tray menu).
        .filter(|p| ["home", "profiles", "devices", "diag", "update"].contains(&p.as_str()))
        .cloned()
        .unwrap_or_else(|| "home".into());
    // `--add-app <path>` (from the resident's "new game" notification): open a draft profile.
    let add_app = args.iter().position(|a| a == "--add-app").and_then(|i| args.get(i + 1)).cloned();
    let page = if add_app.is_some() { "profiles".to_string() } else { page };
    if !first_instance(&page, &add_app) {
        return Ok(());
    }
    // A request left behind by a launch whose window then closed is stale.
    let _ = std::fs::remove_file(request_file());
    // Opening the settings starts the resident when it is not running (sign-in start may be
    // off): as administrator through its task when that is set up.
    if !resident_running() {
        let ahubd = std::env::current_exe()?.with_file_name("ahubd.exe");
        if ahubd.exists() {
            let _ = alt_hub::win::autostart::start_resident(&ahubd);
        }
    }
    hidpp::set_software_id(0x0C);
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title("Alt Hub")
        .with_inner_size(tao::dpi::LogicalSize::new(1120.0, 760.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(760.0, 520.0))
        .with_window_icon(Icon::from_resource(1, None).ok())
        // A dark title bar to match the page.
        .with_theme(Some(tao::window::Theme::Dark))
        .build(&event_loop)?;
    // Keep WebView data next to our settings (outside AppData; see paths.rs).
    let mut ctx = WebContext::new(Some(paths::home().join("webview")));
    let handler = move |req: Request<String>| {
        let Ok(msg) = serde_json::from_str::<Value>(req.body()) else { return };
        let id = msg["id"].as_u64().unwrap_or(0);
        let cmd = msg["cmd"].as_str().unwrap_or("").to_string();
        let args = msg["args"].clone();
        let proxy = proxy.clone();
        use std::sync::atomic::Ordering::SeqCst;
        // Counted before the window can see it closed: either the close waits for this
        // request, or the request is dropped.
        // The update check touches no device: closing does not wait for it.
        let counted = cmd != "checkUpdate";
        if counted {
            IN_FLIGHT.fetch_add(1, SeqCst);
        }
        if CLOSING.load(SeqCst) {
            if counted {
                IN_FLIGHT.fetch_sub(1, SeqCst);
            }
            return;
        }
        std::thread::spawn(move || {
            // Counted down however the request ends, a panic included.
            struct Done(bool);
            impl Drop for Done {
                fn drop(&mut self) {
                    if self.0 {
                        IN_FLIGHT.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            }
            let _done = Done(counted);
            alt_hub::win::com_init();
            let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(&cmd, &args))) {
                Ok(Ok(v)) => json!({ "ok": true, "data": v }),
                Ok(Err(e)) => json!({ "ok": false, "error": format!("{:#}", e) }),
                Err(_) => json!({ "ok": false, "error": "内部のエラーで止まりました。くわしくは設定フォルダーの logs\\crash.log にあります" }),
            };
            let _ = proxy.send_event(UserEvent::Reply(id, result));
        });
    };
    let dark = is_dark_mode();
    let init = format!(
        "window.__startPage = {}; window.__addApp = {};",
        serde_json::to_string(&page)?,
        serde_json::to_string(&add_app)?
    );
    let webview = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_initialization_script(init)
        .with_html(PAGE)
        .with_ipc_handler(handler)
        .with_background_color(if dark { (24, 27, 33, 255) } else { (233, 236, 239, 255) })
        .with_devtools(cfg!(debug_assertions))
        // A settings window, not a browser: no reload/print menus or browser shortcuts.
        .with_default_context_menus(cfg!(debug_assertions))
        .with_browser_accelerator_keys(false)
        // Only our embedded page may run (and reach the IPC channel): no navigation to other
        // documents, no new windows, no dropped files.
        .with_navigation_handler(|url| url.starts_with("about:") || url.starts_with("data:"))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_drag_drop_handler(|_| true)
        .build(&window)?;

    let quit_proxy = event_loop.create_proxy();
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                use std::sync::atomic::Ordering::SeqCst;
                if CLOSING.swap(true, SeqCst) {
                    return;
                }
                // Gone from the screen at once; the process ends when the requests under way
                // (a write to a device, say) are done.
                window.set_visible(false);
                let proxy = quit_proxy.clone();
                std::thread::spawn(move || {
                    // Every device request has its own time limits, so this ends; the long
                    // bound is only against a request that never returns (a flash write is
                    // never cut short by it in practice).
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(600);
                    while IN_FLIGHT.load(SeqCst) > 0 && std::time::Instant::now() < until {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    let _ = proxy.send_event(UserEvent::Quit);
                });
            }
            Event::UserEvent(UserEvent::Quit) => {
                end_key_check();
                *control_flow = ControlFlow::Exit
            }
            Event::UserEvent(UserEvent::Reply(id, v)) => {
                let _ = webview.evaluate_script(&format!("window.__reply({}, {})", id, v));
            }
            _ => {}
        }
    });
}

fn is_dark_mode() -> bool {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let mut v: u32 = 1;
    let mut n = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            windows::core::w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as *mut _),
            Some(&mut n),
        )
    };
    r.is_ok() && v == 0
}

fn s(v: &Value, k: &str) -> anyhow::Result<String> {
    v[k].as_str().map(String::from).ok_or_else(|| anyhow::anyhow!("{} がありません", k))
}

fn n(v: &Value, k: &str) -> anyhow::Result<u64> {
    v[k].as_u64().ok_or_else(|| anyhow::anyhow!("{} がありません", k))
}

fn handle(cmd: &str, a: &Value) -> anyhow::Result<Value> {
    match cmd {
        "state" => state(),
        // A request from a second launch (see first_instance), taken once.
        "takeRequest" => {
            let f = request_file();
            let Ok(text) = std::fs::read_to_string(&f) else { return Ok(Value::Null) };
            let _ = std::fs::remove_file(&f);
            Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
        }
        "apps" => {
            let mut apps: Vec<Value> = foreground::visible_apps(std::process::id())
                .into_iter()
                .filter(|f| f.kind == alt_hub::resolve::ForegroundKind::App)
                .filter_map(|f| {
                    let path = f.exe_path.clone()?;
                    Some(json!({ "name": f.exe_name, "path": path }))
                })
                .collect();
            apps.sort_by_key(|v| v["name"].as_str().unwrap_or("").to_lowercase());
            apps.dedup_by(|x, y| x["path"] == y["path"]);
            Ok(json!(apps))
        }
        "saveConfig" => {
            let new: Config = serde_json::from_value(a["config"].clone())?;
            let base = s(a, "base")?;
            let issues = new.validate();
            if !issues.is_empty() {
                anyhow::bail!(issues.into_iter().map(|i| i.message).collect::<Vec<_>>().join("\n"));
            }
            let rev = config::edit(&paths::config_file(), |c| {
                // Someone else (CLI, another window, a hand edit) changed the settings since
                // this draft was opened: do not overwrite their change.
                if config::revision(c) != base {
                    anyhow::bail!("ほかの場所で設定が変更されています。「読み直す」を押してから、もう一度編集してください");
                }
                *c = new;
                Ok(config::revision(c))
            })?;
            Ok(json!({ "rev": rev }))
        }
        "onboard" => onboard_read(&s(a, "key")?),
        "setButton" => {
            let key = s(a, "key")?;
            let profile = n(a, "profile")? as usize;
            let button = n(a, "button")? as usize;
            let kind = s(a, "kind")?;
            let value = s(a, "value")?;
            let b = Binding::parse_typed(&kind, &value).map_err(|m| anyhow::anyhow!(m))?;
            let kept = onboard_write(&key, profile, Some(button), |sector| ob::patch_button(sector, button, false, &b))?;
            Ok(with_kept(onboard_read(&key)?, kept))
        }
        "setButtonMacro" => {
            // A macro the mouse plays itself: written to a free sector of its memory, then the
            // button points at it (the profile sector backed up and read back as usual).
            let key = s(a, "key")?;
            let profile = n(a, "profile")? as usize;
            let button = n(a, "button")? as usize;
            let steps: Vec<config::MacroStep> = serde_json::from_value(a["steps"].clone())?;
            if steps.is_empty() {
                anyhow::bail!("先にマクロを記録してください");
            }
            let ops = alt_hub::win::remap::onboard_macro_ops(&steps, ui_layout()).map_err(|m| anyhow::anyhow!(m))?;
            let body = ob::encode_macro(&ops);
            let o = dev::open(&key)?;
            check_writable(&o)?;
            // One lock from the first read to the button's read-back, so nothing else can take
            // the sector or change the profile in between.
            let _lock = dev::lock_device(&o)?;
            let inf = dev::info(&o)?;
            if let Some(why) = dev::write_blocker(&o, &inf) {
                anyhow::bail!(why);
            }
            if inf.macro_format != 1 {
                anyhow::bail!("この機器のマクロの形式 {} には書き込めません", inf.macro_format);
            }
            let image = ob::macro_sector_image(&body, inf.sector_size as usize)
                .ok_or_else(|| anyhow::anyhow!("マクロが長すぎます。{1} バイトまでで、いまは {0} バイトです", body.len(), inf.sector_size))?;
            // Check the button and the profile (its checksum too) before anything is written.
            let (entry, before) = onboard_target(&o, &inf, profile, Some(button))?;
            ob::patch_button(&before, button, false, &Binding::Macro { page: 0, offset: 0 }).map_err(|m| anyhow::anyhow!(m))?;
            let candidates = dev::macro_sector_candidates(&o, &inf)?;
            if candidates.is_empty() {
                anyhow::bail!("マウスのマクロの置き場所に空きがありません");
            }
            dev::save_dump(&dev::dump(&o)?)?;
            // A sector used before may refuse the new bytes; then the next place is tried.
            let mut written = None;
            let mut last_err = None;
            for sector in candidates.into_iter().take(3) {
                match dev::write_macro_sector(&o, sector, &image) {
                    Ok(()) => {
                        written = Some(sector);
                        break;
                    }
                    // Only a sector that refused the bytes sends the macro to the next place.
                    Err(e) if e.is::<dev::WriteFailed>() => last_err = Some(e),
                    Err(e) => return Err(e),
                }
            }
            let Some(sector) = written else {
                return Err(last_err.unwrap_or_else(|| anyhow::anyhow!("マクロを書き込めませんでした")));
            };
            let b = Binding::Macro { page: sector as u8, offset: 0 };
            let after = ob::patch_button(&before, button, false, &b).map_err(|m| anyhow::anyhow!(m))?;
            let mut kept = None;
            if after != before {
                dev::write_profile_sector(&o, entry.sector, &after)?;
                kept = kept_or_warning(follow_kept_copies(&o.unit_id(), profile, &before, &after));
            }
            drop(_lock);
            Ok(with_kept(onboard_read(&key)?, kept))
        }
        "setDpi" => {
            let key = s(a, "key")?;
            let profile = n(a, "profile")? as usize;
            let dpi: Vec<u16> = serde_json::from_value(a["dpi"].clone())?;
            let def = n(a, "default")? as u8;
            let kept = onboard_write(&key, profile, None, |sector| ob::patch_dpi(sector, &dpi, def))?;
            Ok(with_kept(onboard_read(&key)?, kept))
        }
        "analog" => {
            // Stored actuation points of a magnetic keyboard (read only).
            let key = s(a, "key")?;
            let o = dev::open(&key)?;
            o.authorize()?; // protected devices: nothing is sent beyond identifying them
            Ok(serde_json::to_value(alt_hub::win::analog::read(&o)?)?)
        }
        "pickKey" => {
            // The next key pressed on a magnetic keyboard (its key number), within 10 s.
            // One at a time: a second watch would turn the stream off under the first.
            static PICKING: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let Ok(_one) = PICKING.try_lock() else { anyhow::bail!("ほかのキー選びが進行中です") };
            let key = s(a, "key")?;
            let o = dev::open(&key)?;
            o.authorize()?;
            let mut got = None;
            alt_hub::win::analog::watch_keys(&o, 10_000, |k| {
                got = Some(k);
                true
            })?;
            Ok(json!({ "id": got.map(|k| format!("{:02x}", k)) }))
        }
        "pickGkey" => {
            // The next G key pressed (within 10 s): G keys are taken from the keyboard for the
            // time being (the resident hands its own back meanwhile), then given back.
            let key = s(a, "key")?;
            // One session at a time with the keyboard checks (they share the resident's pause).
            {
                let mut active = KEY_CHECK.lock().unwrap_or_else(|e| e.into_inner());
                if active.is_some() {
                    anyhow::bail!("ほかのキーボードを確かめている途中です");
                }
                *active = Some(format!("gkey:{}", key));
            }
            let r = pick_gkey(&key);
            *KEY_CHECK.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let _ = alt_hub::win::remote::send("keycheck off");
            Ok(json!({ "g": r?.map(|n| format!("G{}", n)) }))
        }
        "fnKeys" => {
            // What F1-F12 do without Fn (NewFnInversion 0x40A2): false = F1-F12, true = their
            // media functions. Kept by the keyboard. With "set", changes it first.
            use alt_hub::win::hidpp::NEW_FN_INVERSION;
            let key = s(a, "key")?;
            let o = dev::open(&key)?;
            o.authorize()?;
            let e = |e: alt_hub::win::hidpp::CallError| anyhow::anyhow!("{:?}", e);
            if let Some(on) = a.get("set").and_then(|v| v.as_bool()) {
                check_writable(&o)?;
                o.ch.write_call(o.devidx, NEW_FN_INVERSION, 1, &[on as u8]).map_err(e)?;
            }
            let r = o.ch.call(o.devidx, NEW_FN_INVERSION, 0, &[]).map_err(e)?;
            Ok(json!({ "media": r.first().is_some_and(|b| b & 1 == 1), "default_media": r.get(1).is_some_and(|b| b & 1 == 1) }))
        }
        "keymapCheck" => {
            // Check a keyboard's key numbers, or learn the ones not known:
            // "start" sends the check keys as number-pad keys (the page asks for them),
            // "learn" sends each unknown key number as its own letter or digit (the page asks for
            // number-pad and other keys), "stop" puts the keyboard's own back, "ok" also records
            // the model as checked, "learned" also records the learned numbers ({code: number}).
            use alt_hub::keymap as km;
            use alt_hub::win::keymap as wkm;
            let key = s(a, "key")?;
            let phase = s(a, "phase")?;
            if phase == "renew" {
                // Still checking: the resident keeps its pause.
                return pause_resident().map(|_| json!({}));
            }
            if phase != "start" && phase != "learn" {
                // The session ends whatever happens to the keyboard (unplugged, say): the
                // keyboard's own assignments go back first, then the resident resumes.
                let was = KEY_CHECK.lock().unwrap_or_else(|e| e.into_inner()).take();
                if was.is_none() {
                    anyhow::bail!("確かめは終わっています");
                }
                let restored = dev::open(&key).and_then(|o| {
                    o.authorize()?;
                    wkm::restore(&o)
                });
                if restored.is_ok() {
                    let _ = alt_hub::win::engine::mark_keymap_live(&format!("{}:check", key), false);
                }
                let _ = alt_hub::win::remote::send("keycheck off");
                restored?;
            }
            let o = dev::open(&key)?;
            o.authorize()?;
            let models = o.probe.model_ids.clone();
            let Some(model) = models.first().map(|m| m.to_ascii_uppercase()) else { anyhow::bail!("機種の番号が読めません") };
            if phase == "start" || phase == "learn" {
                check_writable(&o)?;
                if KEY_CHECK.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|k| k != &key) {
                    // Another keyboard's check, or a G-key pick.
                    anyhow::bail!("ほかのキーボードを確かめている途中です");
                }
                let cfg = config::load(&paths::config_file()).map(|l| l.config).unwrap_or_else(|_| config::starter());
                let list = wkm::control_list(&o)?;
                let index = wkm::index_of(&list, wkm::is_jis(&o)?, &models, &cfg.keyboard_keys);
                let (file, reply) = if phase == "start" {
                    let Some(f) = km::check_file(&index) else {
                        anyhow::bail!("このキーボードは対応していない機種のため、確かめに使うキーの番号が分かりません");
                    };
                    (f, json!({ "keys": km::CHECK_KEYS }))
                } else {
                    let unknown = km::unknown_numbers(&list, &index);
                    let prompts: Vec<&str> = km::LEARN_CODES.iter().copied().filter(|c| !index.contains_key(*c)).collect();
                    if unknown.is_empty() || prompts.is_empty() {
                        return Ok(json!({ "prompts": [] }));
                    }
                    let (f, sent) = km::learn_file(&unknown);
                    (f, json!({ "prompts": prompts, "sent": sent }))
                };
                pause_resident()?;
                let mut active = KEY_CHECK.lock().unwrap_or_else(|e| e.into_inner());
                *active = Some(key.clone());
                // Recorded before the test is written, so a crash is undone by the next run.
                if let Err(e) = alt_hub::win::engine::mark_keymap_live(&format!("{}:check", key), true) {
                    *active = None;
                    let _ = alt_hub::win::remote::send("keycheck off");
                    return Err(e.into());
                }
                if let Err(e) = wkm::send(&o, &file) {
                    *active = None;
                    let _ = wkm::restore(&o);
                    let _ = alt_hub::win::remote::send("keycheck off");
                    return Err(e);
                }
                return Ok(reply);
            }
            if phase != "ok" && phase != "learned" {
                return Ok(json!({}));
            }
            let learned: BTreeMap<String, u8> = if phase == "learned" { serde_json::from_value(a["learned"].clone())? } else { BTreeMap::new() };
            if learned.keys().any(|c| !km::LEARN_CODES.contains(&c.as_str())) {
                anyhow::bail!("覚えるキーではありません");
            }
            let (before, rev) = config::edit(&paths::config_file(), |c| {
                let before = config::revision(c);
                if phase == "ok" && !c.verified_keyboards.iter().any(|m| m.eq_ignore_ascii_case(&model)) {
                    c.verified_keyboards.push(model.clone());
                }
                if !learned.is_empty() {
                    let m = c.keyboard_keys.entry(model.clone()).or_default();
                    m.extend(learned.iter().map(|(k, n)| (k.clone(), format!("{:02x}", n))));
                }
                Ok((before, config::revision(c)))
            })?;
            Ok(json!({ "rev": rev, "before": before, "model": model }))
        }
        "readSlot" => {
            // Copy an onboard slot so a profile can keep it on the PC (written back on switch).
            let unit = s(a, "unit")?;
            let slot = n(a, "slot")? as u16;
            let o = dev::open(&unit)?;
            let inf = dev::info(&o)?;
            if let Some(why) = dev::stored_writable(&o, &inf) {
                anyhow::bail!(why);
            }
            Ok(json!({ "hex": dev::to_hex(&dev::read_slot(&o, slot)?) }))
        }
        "setLed" => {
            let key = s(a, "key")?;
            let profile = n(a, "profile")? as usize;
            let block = n(a, "block")? as usize;
            let led: ob::Led = serde_json::from_value(a["led"].clone())?;
            let kept = onboard_write(&key, profile, None, |sector| ob::patch_led(sector, block, &led))?;
            Ok(with_kept(onboard_read(&key)?, kept))
        }
        "backups" => {
            let unit = s(a, "unit")?;
            let dir = paths::home().join("backups");
            let mut list: Vec<Value> = std::fs::read_dir(&dir)
                .map(|rd| {
                    rd.flatten()
                        .filter(|e| e.file_name().to_string_lossy().starts_with(&format!("{}-", unit)))
                        .map(|e| {
                            let name = e.file_name().to_string_lossy().into_owned();
                            let ms: u128 = name.trim_end_matches(".json").rsplit('-').next().and_then(|x| x.parse().ok()).unwrap_or(0);
                            json!({ "file": name, "ms": ms as u64 })
                        })
                        .collect()
                })
                .unwrap_or_default();
            list.sort_by_key(|v| std::cmp::Reverse(v["ms"].as_u64().unwrap_or(0)));
            Ok(json!(list))
        }
        "moveDevice" => {
            let (old, new) = (s(a, "old")?, s(a, "new")?);
            let n = config::edit(&paths::config_file(), |c| config::move_device(c, &old, &new))?;
            Ok(json!(n))
        }
        "migrateSources" => {
            // Old mice to copy from: every backup (one per write) and, in the UI, the
            // connected devices. Protected devices have no backups (they are never read).
            let dir = paths::home().join("backups");
            let mut list: Vec<Value> = std::fs::read_dir(&dir)
                .map(|rd| {
                    rd.flatten()
                        .filter_map(|e| {
                            let name = e.file_name().to_string_lossy().into_owned();
                            let d: dev::Dump = serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()?;
                            // Only mice with a layout we can read correctly.
                            if dev::migrate_source_blocker(&d.info, d.kind.as_deref(), false).is_some() {
                                return None;
                            }
                            Some(json!({ "file": name, "ms": d.created_unix_ms as u64, "name": d.device_name, "unit": d.unit_id,
                                "profiles": d.profiles.len(), "buttonCount": d.info.button_count }))
                        })
                        .collect()
                })
                .unwrap_or_default();
            list.sort_by_key(|v| std::cmp::Reverse(v["ms"].as_u64().unwrap_or(0)));
            Ok(json!(list))
        }
        "migrate" => {
            // Preview unless "apply" is true. Copies by button number; see onboard::migrate.
            let (src, src_count) = migrate_source(a)?;
            let target = s(a, "target")?;
            let profile = n(a, "targetProfile")? as usize;
            let basic = a.get("basic").and_then(Value::as_bool).unwrap_or(false);
            let dpi = a.get("dpi").and_then(Value::as_bool).unwrap_or(true);
            let apply = a.get("apply").and_then(Value::as_bool).unwrap_or(false);
            let dst_count = {
                let o = dev::open(&target)?;
                // Mouse bindings must not land on a keyboard's G keys.
                if o.probe.device_type.as_deref() != Some("マウス") {
                    anyhow::bail!("移す先はマウスだけです");
                }
                dev::info(&o)?.button_count as usize
            };
            if apply {
                // Write only what the preview showed: both profiles must be unchanged since.
                let (want_src, want_dst) = (s(a, "sourceHash")?, s(a, "targetHash")?);
                if ob::fingerprint(&src) != want_src {
                    anyhow::bail!("元のプロファイルがプレビューのあとで変わりました。もう一度プレビューしてください");
                }
                let kept = onboard_write(&target, profile, None, |sector| {
                    if ob::fingerprint(sector) != want_dst {
                        return Err("このマウスのプロファイルがプレビューのあとで変わりました。もう一度プレビューしてください".into());
                    }
                    ob::migrate(&src, sector, src_count, dst_count, basic, dpi).map(|p| p.sector)
                })?;
                return Ok(with_kept(onboard_read(&target)?, kept));
            }
            let o = dev::open(&target)?;
            let inf = dev::info(&o)?;
            let entry = dev::read_directory(&o, &inf)?
                .get(profile.wrapping_sub(1))
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("プロファイル {} はありません", profile))?;
            let dst = dev::read_sector(&o, entry.sector, inf.sector_size)?;
            let plan = ob::migrate(&src, &dst, src_count, dst_count, basic, dpi).map_err(|m| anyhow::anyhow!(m))?;
            let mut v = serde_json::to_value(&plan)?;
            v["changes"] = json!(plan.sector != dst);
            v["blocked"] = json!(dev::write_blocker(&o, &inf));
            Ok(v)
        }
        "restore" => {
            let key = s(a, "key")?;
            // Only a backup file name inside our backups folder (never an arbitrary path).
            let name = s(a, "file")?;
            if name.contains(['\\', '/', ':']) || !name.ends_with(".json") {
                anyhow::bail!("バックアップのファイル名が正しくありません");
            }
            let file = paths::home().join("backups").join(&name);
            let o = dev::open(&key)?;
            check_writable(&o)?;
            let _lock = dev::lock_device(&o)?;
            let d: dev::Dump = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
            // Snapshot first, so a restore can be undone too.
            let snap = dev::dump(&o)?;
            dev::save_dump(&snap)?;
            let r = dev::restore(&o, &d, true)?;
            // PC copies of the restored slots follow, as after an edit here.
            let mut kept = vec![];
            let mut warnings = vec![];
            for (i, old) in snap.profiles.iter().enumerate() {
                let Ok(before) = dev::from_hex(&old.hex) else { continue };
                let after = match dev::slot_contents(&o, i as u16 + 1) {
                    Ok(a) => a,
                    Err(e) => {
                        warnings.push(format!("本体プロファイル {} を読み直せず、PC に保存した中身と比べられませんでした（{:#}）", i + 1, e));
                        continue;
                    }
                };
                if before != after {
                    match kept_or_warning(follow_kept_copies(&o.unit_id(), i + 1, &before, &after)) {
                        Some(k) if k.get("warning").is_some() => warnings.push(k["warning"].as_str().unwrap_or_default().to_string()),
                        Some(k) => kept.push(k),
                        None => {}
                    }
                }
            }
            drop(_lock);
            let mut v = onboard_read(&key)?;
            // The restore's own note, the PC copies that followed, and those that could not.
            let mut notes: Vec<String> = r.note().into_iter().collect();
            if !kept.is_empty() {
                let names: Vec<String> = kept.iter().flat_map(|k| serde_json::from_value::<Vec<String>>(k["names"].clone()).unwrap_or_default()).collect();
                notes.push(format!("PC に保存した「{}」の中身も、戻した内容に書き換えました", names.join("」「")));
                v["keptAll"] = json!(kept);
            }
            notes.extend(warnings);
            if !notes.is_empty() {
                v["note"] = json!(notes.join("。"));
            }
            Ok(v)
        }
        "log" => {
            // The trace asks for more: it filters by time, so it must not lose recent lines
            // to a line limit or to a rotation (ahubd.1.log is the previous file).
            let trace = a.get("trace").and_then(|v| v.as_bool()).unwrap_or(false);
            let dir = paths::log_dir();
            let mut text = String::new();
            if trace {
                text.push_str(&std::fs::read_to_string(dir.join("ahubd.1.log")).unwrap_or_default());
            }
            text.push_str(&std::fs::read_to_string(dir.join("ahubd.log")).unwrap_or_default());
            let lines: Vec<&str> = text.lines().collect();
            let keep = if trace { 20_000 } else { 300 };
            let tail = lines[lines.len().saturating_sub(keep)..].join("\n");
            Ok(json!(tail))
        }
        "checkUpdate" => {
            // At most once a day unless asked (force); the answer is kept in the settings folder.
            let current = env!("CARGO_PKG_VERSION");
            let force = a["force"].as_bool().unwrap_or(false);
            let c = if force { alt_hub::update::check_now()? } else { alt_hub::update::check_daily()? };
            Ok(json!({ "current": current, "latest": c.latest, "newer": alt_hub::update::is_newer(&c.latest, current), "at": c.at_ms as u64 }))
        }
        "openReleases" => {
            // Always the fixed page of the public repository.
            alt_hub::win::actions::run(alt_hub::update::RELEASES_PAGE, None)?;
            Ok(json!(true))
        }
        "open" => {
            let which = s(a, "which")?;
            let p = match which.as_str() {
                "logs" => paths::log_dir(),
                "backups" => paths::home().join("backups"),
                _ => paths::home(),
            };
            let _ = std::fs::create_dir_all(&p);
            alt_hub::win::actions::run(&p.to_string_lossy(), None)?;
            Ok(json!(true))
        }
        "testKeys" => {
            // Validate a key combination without sending it.
            let k = s(a, "keys")?;
            let c = keys::parse(&k).map_err(|m| anyhow::anyhow!(m))?;
            Ok(json!({ "name": keys::describe(c.modifiers, c.key), "steps": keys::steps(c) }))
        }
        "adminState" => {
            // The task exists, and whether the resident running now has administrator rights.
            // Only a pid that is a running ahubd.exe counts (the file may be stale).
            let pid = std::fs::read_to_string(paths::status_file())
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v.get("pid").and_then(Value::as_u64))
                .map(|p| p as u32)
                .filter(|p| foreground::processes().iter().any(|(q, n)| q == p && n.eq_ignore_ascii_case("ahubd.exe")));
            let elevated = pid.and_then(foreground::is_elevated);
            let task = alt_hub::win::autostart::admin_enabled()?;
            Ok(json!({
                "task": task,
                // Started at sign-in: the administrator task or the Startup shortcut.
                "startup": task || alt_hub::win::autostart::is_enabled()?,
                "running": pid.is_some(),
                "elevated": elevated,
                "possible": alt_hub::win::autostart::can_be_admin(),
            }))
        }
        "setAdmin" => {
            // Done by `ahub autostart admin on|off` next to this program: it asks for the
            // administrator prompt, then restarts the resident.
            use std::os::windows::process::CommandExt;
            let _one = STARTUP_CHANGE.lock().unwrap_or_else(|e| e.into_inner());
            let on = a.get("on").and_then(Value::as_bool).unwrap_or(false);
            let ahub = std::env::current_exe()?.with_file_name("ahub.exe");
            let out = std::process::Command::new(&ahub)
                .args(["autostart", "admin", if on { "on" } else { "off" }])
                .creation_flags(0x0800_0000)
                .output()
                .map_err(|e| anyhow::anyhow!("{} を起動できません：{}", ahub.display(), e))?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
            if !out.status.success() {
                anyhow::bail!("{}", text.trim().trim_start_matches("エラー: "));
            }
            Ok(json!({ "message": text.trim() }))
        }
        "adminApps" => Ok(json!({ "apps": alt_hub::win::autostart::admin_dir()
            .ok()
            .and_then(|d| std::fs::read_to_string(d.join(alt_hub::win::autostart::ALLOWED_APPS)).ok())
            .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
            .unwrap_or_default() })),
        "setAdminApps" => {
            // Written by `ahub admin-apply apps` behind the administrator prompt.
            let _one = STARTUP_CHANGE.lock().unwrap_or_else(|e| e.into_inner());
            let apps: Vec<String> = serde_json::from_value(a["apps"].clone())?;
            let apps = alt_hub::win::autostart::check_allowed_apps(&apps)?;
            let ahub = alt_hub::win::autostart::elevation_program(&std::env::current_exe()?.with_file_name("ahub.exe"));
            alt_hub::win::autostart::run_elevated(&ahub, &format!("admin-apply apps \"{}\"", apps.join("|")))?;
            Ok(json!({ "apps": apps }))
        }
        "setStartup" => {
            // Start the resident at sign-in or not. Off also ends administrator mode (that is a
            // sign-in task); the resident keeps running now either way.
            use std::os::windows::process::CommandExt;
            let _one = STARTUP_CHANGE.lock().unwrap_or_else(|e| e.into_inner());
            let on = a.get("on").and_then(Value::as_bool).unwrap_or(false);
            let ahub = std::env::current_exe()?.with_file_name("ahub.exe");
            let run = |args: &[&str]| -> anyhow::Result<String> {
                let out = std::process::Command::new(&ahub)
                    .args(args)
                    .creation_flags(0x0800_0000)
                    .output()
                    .map_err(|e| anyhow::anyhow!("{} を起動できません：{}", ahub.display(), e))?;
                let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
                if !out.status.success() {
                    anyhow::bail!("{}", text.trim().trim_start_matches("エラー: "));
                }
                Ok(text.trim().to_string())
            };
            let msg = if on {
                run(&["autostart", "enable"])?
            } else {
                if alt_hub::win::autostart::admin_enabled()? {
                    run(&["autostart", "admin", "off"])?;
                }
                run(&["autostart", "disable"])?
            };
            Ok(json!({ "message": msg }))
        }
        "testCombo" => {
            // A key held as another key or combination (key assignments): the resident's parser.
            let k = s(a, "keys")?;
            keys::remap_combo(&k).ok_or_else(|| anyhow::anyhow!("「{}」は送れません。キーの名前が誤っているか、同じキーが 2 回あります", k))?;
            Ok(json!({ "ok": true }))
        }
        _ => anyhow::bail!("不明な操作：{}", cmd),
    }
}

fn state() -> anyhow::Result<Value> {
    let status: Value = std::fs::read_to_string(paths::status_file())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let alive = status["pid"]
        .as_u64()
        .is_some_and(|pid| foreground::processes().iter().any(|(p, n)| *p as u64 == pid && n.eq_ignore_ascii_case("ahubd.exe")));
    let path = paths::config_file();
    let (cfg, warning) = if path.exists() || config::backup_path(&path).exists() {
        match config::load(&path) {
            Ok(l) => (l.config, l.warning),
            Err(e) => (config::starter(), Some(format!("{:#}", e))),
        }
    } else {
        (config::starter(), None)
    };
    // The layout of the window the keys are pressed in (each thread may have its own).
    let hkl = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout(UI_THREAD.load(std::sync::atomic::Ordering::Relaxed)) };
    let (layout_keys, key_labels) = alt_hub::win::remap::layout_keys(hkl);
    Ok(json!({
        "status": status,
        "alive": alive,
        "configRev": config::revision(&cfg),
        "config": cfg,
        "configWarning": warning,
        "ghubWriters": ghub::report().writers(),
        "allowWithGhub": std::env::var("AHUB_ALLOW_WITH_GHUB").as_deref() == Ok("1"),
        "specials": ob::SPECIALS.iter().map(|s| json!({ "id": s.1, "name": s.2 })).collect::<Vec<_>>(),
        "media": ob::MEDIA.iter().map(|m| json!({ "id": m.1, "name": m.2, "usage": m.0 })).collect::<Vec<_>>(),
        "keys": keys::names(),
        "remapKeys": keys::remap_names(),
        "keymapTargets": alt_hub::keymap::target_codes(),
        "layoutKeys": layout_keys,
        "keyLabels": key_labels,
        "home": paths::home(),
    }))
}

/// The profile sector to copy from: a backup file (by name, inside our backups folder) or a
/// connected device. Returns the sector and that mouse's button count.
fn migrate_source(a: &Value) -> anyhow::Result<(Vec<u8>, usize)> {
    let profile = n(a, "sourceProfile")? as usize;
    if let Some(name) = a.get("backup").and_then(Value::as_str) {
        if name.contains(['\\', '/', ':']) || !name.ends_with(".json") {
            anyhow::bail!("バックアップのファイル名が正しくありません");
        }
        let d: dev::Dump = serde_json::from_str(&std::fs::read_to_string(paths::home().join("backups").join(name))?)?;
        if let Some(why) = dev::migrate_source_blocker(&d.info, d.kind.as_deref(), false) {
            anyhow::bail!(why);
        }
        let sec = d.profiles.get(profile.wrapping_sub(1)).ok_or_else(|| anyhow::anyhow!("バックアップにプロファイル {} はありません", profile))?;
        return Ok((dev::from_hex(&sec.hex)?, d.info.button_count as usize));
    }
    let key = s(a, "source")?;
    let o = dev::open(&key)?; // refuses protected devices
    let inf = dev::info(&o)?;
    if let Some(why) = dev::migrate_source_blocker(&inf, o.probe.device_type.as_deref(), true) {
        anyhow::bail!(why);
    }
    let entry = dev::read_directory(&o, &inf)?
        .get(profile.wrapping_sub(1))
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("元の機器にプロファイル {} はありません", profile))?;
    Ok((dev::read_sector(&o, entry.sector, inf.sector_size)?, inf.button_count as usize))
}

fn check_writable(o: &dev::Opened) -> anyhow::Result<()> {
    o.authorize()?;
    let writers = ghub::writers_checked().map_err(|m| anyhow::anyhow!(m))?;
    if !writers.is_empty() && std::env::var("AHUB_ALLOW_WITH_GHUB").as_deref() != Ok("1") {
        anyhow::bail!("G HUB が動いているため書き込みません。G HUB を終了してから試してください。動いているもの：{}", dedup(writers).join("、"));
    }
    Ok(())
}

fn dedup(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v.dedup();
    v
}

fn onboard_read(key: &str) -> anyhow::Result<Value> {
    let o = dev::open(key)?;
    let inf = dev::info(&o)?;
    // Why this device's onboard memory must not be written (protected, unverified format).
    let protected = dev::write_blocker(&o, &inf);
    let mut profiles = vec![];
    for (i, e) in dev::read_directory(&o, &inf)?.iter().enumerate() {
        let data = dev::read_sector(&o, e.sector, inf.sector_size)?;
        match Profile::parse(&data) {
            Ok(p) => profiles.push(json!({
                "number": i + 1,
                "sector": e.sector,
                "enabled": e.enabled,
                "name": p.name,
                "reportRateMs": p.report_rate_ms,
                "defaultDpi": p.default_dpi_index,
                "dpi": p.dpi.iter().copied().filter(|d| *d != 0 && *d != 0xFFFF).collect::<Vec<_>>(),
                "buttons": p.buttons.iter().take(inf.button_count as usize).map(|b| {
                    let ops = macro_ops(&o, &inf, b);
                    json!({ "label": b.describe(), "binding": b, "macro": ops.as_ref().map(|o| macro_text(o)),
                        "macroSteps": ops.map(|o| alt_hub::win::remap::onboard_macro_steps(&o, ui_layout())) })
                }).collect::<Vec<_>>(),
                "leds": ob::leds(&data),
            })),
            Err(m) => profiles.push(json!({ "number": i + 1, "sector": e.sector, "error": m })),
        }
    }
    Ok(json!({
        "name": o.name(),
        "kind": o.probe.device_type,
        "unit": o.unit_id(),
        "protected": protected,
        "mode": dev::mode(&o)?,
        "current": dev::current_profile(&o)?,
        "buttonCount": inf.button_count,
        // Lighting blocks are edited only on mice that have lights (ColorLedEffects / RgbEffects).
        "hasLights": o.probe.features.iter().any(|f| f.id == "0x8070" || f.id == "0x8071"),
        // What each button did out of the box (names the buttons on any model).
        "factory": dev::factory_bindings(&o, &inf).ok(),
        // Macros the mouse plays itself can be written (macro format 1, writable profiles).
        "macroOk": inf.macro_format == 1 && dev::write_blocker(&o, &inf).is_none() && o.probe.device_type.as_deref() != Some("キーボード"),
        "profiles": profiles,
    }))
}

/// The layout of the settings window (its keys and macros follow it).
fn ui_layout() -> windows::Win32::UI::Input::KeyboardAndMouse::HKL {
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout(UI_THREAD.load(std::sync::atomic::Ordering::Relaxed)) }
}

/// A button's onboard macro (None for other bindings or unreadable ones).
fn macro_ops(o: &dev::Opened, inf: &dev::Info, b: &Binding) -> Option<Vec<ob::MacroOp>> {
    let Binding::Macro { page, offset } = b else { return None };
    let data = dev::read_sector(o, *page as u16, inf.sector_size).ok()?;
    ob::decode_macro(data.get(*offset as usize..)?)
}

/// What an onboard macro does, as text.
fn macro_text(ops: &[ob::MacroOp]) -> String {
    let parts: Vec<String> = ops
        .iter()
        .map(|op| match op {
            ob::MacroOp::Delay(ms) => format!("{} ms", ms),
            ob::MacroOp::Key { down, modifiers, key } => format!("{} を{}", keys::describe(*modifiers, *key), if *down { "押す" } else { "離す" }),
            ob::MacroOp::Mouse { down, mask } => format!("マウス {} を{}", mask, if *down { "押す" } else { "離す" }),
            ob::MacroOp::Consumer { down, usage } => format!("メディア 0x{:02X} を{}", usage, if *down { "押す" } else { "離す" }),
        })
        .collect();
    if parts.is_empty() { "空のマクロ".into() } else { parts.join(" → ") }
}

/// Back up the device, patch one profile sector, write it and verify by reading back.
/// The profile sector to change and its contents, after checking the button exists.
fn onboard_target(o: &dev::Opened, inf: &dev::Info, profile: usize, button: Option<usize>) -> anyhow::Result<(ob::DirEntry, Vec<u8>)> {
    if button.is_some_and(|b| b >= inf.button_count as usize) {
        anyhow::bail!("ボタン番号 {} はこの機器にありません", button.unwrap());
    }
    let entry = dev::read_directory(o, inf)?
        .get(profile.wrapping_sub(1))
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("プロファイル {} はありません", profile))?;
    let before = dev::read_sector(o, entry.sector, inf.sector_size)?;
    Ok((entry, before))
}

/// After a slot of `unit` changed from `before` to `after` here, profiles that keep that slot's
/// contents on the PC would write the old copy back on the next switch or reconnect. Their copy
/// follows the edit: the only profile keeping the slot, or those whose copy was what the slot
/// held (with several, a copy of another profile's contents is left alone).
fn follow_kept_copies(unit: &str, slot: usize, before: &[u8], after: &[u8]) -> anyhow::Result<Option<Value>> {
    let hex = dev::to_hex(after);
    let keeps = |d: &config::DeviceSettings| d.stored.is_some() && d.onboard_slot.map(usize::from) == Some(slot);
    let res = config::edit(&paths::config_file(), |c| {
        let keepers: Vec<usize> = (0..c.profiles.len())
            .filter(|&i| c.profiles[i].devices.get(unit).is_some_and(|d| keeps(d)))
            .collect();
        let held = |i: &usize| {
            c.profiles[*i].devices[unit].stored.as_deref().and_then(|h| ob::from_hex(h).ok()).as_deref() == Some(before)
        };
        let chosen: Vec<usize> = if keepers.len() == 1 { keepers } else { keepers.into_iter().filter(held).collect() };
        let chosen: Vec<usize> = chosen
            .into_iter()
            .filter(|&i| c.profiles[i].devices[unit].stored.as_deref() != Some(hex.as_str()))
            .collect();
        if chosen.is_empty() {
            return Ok(None);
        }
        let before_rev = config::revision(c);
        let mut ids = vec![];
        let mut names = vec![];
        let mut prev = serde_json::Map::new();
        for i in chosen {
            let p = &mut c.profiles[i];
            if let Some(d) = p.devices.get_mut(unit) {
                prev.insert(p.id.clone(), json!(d.stored.clone()));
                d.stored = Some(hex.clone());
            }
            ids.push(p.id.clone());
            names.push(p.name.clone());
        }
        // `slot` and `prev` (each copy before): the page's draft follows only where it still
        // has those, whatever the page has polled meanwhile.
        Ok(Some(json!({ "before": before_rev, "rev": config::revision(c), "unit": unit, "hex": hex, "ids": ids, "names": names,
            "slot": slot, "prev": prev })))
    })?;
    Ok(res)
}

/// The note shown after a write when PC copies followed it.
fn with_kept(mut v: Value, kept: Option<Value>) -> Value {
    if let Some(w) = kept.as_ref().and_then(|k| k["warning"].as_str()) {
        v["note"] = json!(w);
        return v;
    }
    if let Some(k) = kept {
        let names: Vec<String> = serde_json::from_value(k["names"].clone()).unwrap_or_default();
        v["note"] = json!(format!("PC に保存した「{}」の中身も、マウスと同じ内容に書き換えました", names.join("」「")));
        v["kept"] = k;
    }
    v
}

fn onboard_write(
    key: &str,
    profile: usize,
    button: Option<usize>,
    patch: impl FnOnce(&[u8]) -> Result<Vec<u8>, String>,
) -> anyhow::Result<Option<Value>> {
    let o = dev::open(key)?;
    check_writable(&o)?;
    // One edit at a time per device, from the first read to the read-back (UI and CLI).
    let _lock = dev::lock_device(&o)?;
    let inf = dev::info(&o)?;
    if let Some(why) = dev::write_blocker(&o, &inf) {
        anyhow::bail!(why);
    }
    // Format 4 keyboards: only the G-key slots were checked on a device.
    if dev::g_keys_only(&inf, o.probe.device_type.as_deref()) && button.is_none() {
        anyhow::bail!("形式 4 のキーボードの本体プロファイルには、G キーの割り当てだけを書き込みます");
    }
    let (entry, before) = onboard_target(&o, &inf, profile, button)?;
    let after = patch(&before).map_err(|m| anyhow::anyhow!(m))?;
    if after == before {
        return Ok(None);
    }
    dev::save_dump(&dev::dump(&o)?)?;
    dev::write_profile_sector(&o, entry.sector, &after)?;
    Ok(kept_or_warning(follow_kept_copies(&o.unit_id(), profile, &before, &after)))
}

/// The device write is done either way: a PC copy that could not follow is reported, not
/// turned into a failed write (a retry would find nothing to write and leave the copy stale).
fn kept_or_warning(r: anyhow::Result<Option<Value>>) -> Option<Value> {
    match r {
        Ok(k) => k,
        Err(e) => Some(json!({ "warning": format!(
            "PC に保存した中身は書き換えられませんでした（{:#}）。そのプロファイルの「いまの中身で保存し直す」を押してください", e) })),
    }
}
