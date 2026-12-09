//! A panic leaves a line in `logs/crash.log` (the program name, the thread, where and why),
//! instead of the process vanishing without a trace.

static PANICKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether any thread of this program has panicked (the resident starts again then: a thread
/// that handled keys may be gone, leaving keys without their action).
pub fn panicked() -> bool {
    PANICKED.load(std::sync::atomic::Ordering::SeqCst)
}

/// Install the panic hook for this program. The default hook still runs afterwards.
pub fn install(program: &'static str) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        PANICKED.store(true, std::sync::atomic::Ordering::SeqCst);
        let thread = std::thread::current().name().unwrap_or("?").to_string();
        let what = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "（内容なし）".into());
        let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let line = format!("{} {} [{}] {} at {}\n", crate::status::unix_ms(), program, thread, what, at);
        let dir = crate::paths::log_dir();
        if crate::paths::check_write(&dir.join("crash.log")).is_ok() && crate::paths::create_dir(&dir).is_ok() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("crash.log")) {
                let _ = f.write_all(line.as_bytes());
            }
        }
        default(info);
    }));
}
