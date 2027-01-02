use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

struct LoggerState {
    start: Instant,
    file: Mutex<File>,
}

static LOGGER: OnceLock<LoggerState> = OnceLock::new();

pub fn init_if_requested(args: &[String]) {
    for i in 0..args.len() {
        if args[i] == "--debug-log"
            && let Some(path) = args.get(i + 1)
            && let Ok(file) = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(Path::new(path))
        {
            let _ = LOGGER.set(LoggerState {
                start: Instant::now(),
                file: Mutex::new(file),
            });
            log_event("init", "debug logger started");
            break;
        }
    }
}

#[inline]
pub fn is_enabled() -> bool {
    LOGGER.get().is_some()
}

pub fn log_event(tag: &str, detail: &str) {
    log_fmt(tag, format_args!("{detail}"));
}

pub fn log_fmt(tag: &str, args: std::fmt::Arguments<'_>) {
    if let Some(st) = LOGGER.get() {
        let ms = st.start.elapsed().as_millis();
        if let Ok(mut f) = st.file.lock() {
            let _ = writeln!(f, "[{ms:>7}ms] [{tag}] {args}");
            let _ = f.flush();
        }
    }
}
