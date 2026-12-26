//! `log` facade -> Android's log (`adb logcat -s nsh`), or the dev server's
//! terminal while connected (development builds).
//!
//! A process has one logger, and an app's own comes first, as on the other
//! platforms: its `#[native_module]` may install one, so NSH installs its
//! logger only after the app's UI sets were built ([`crate::ui_sets`]). That
//! code needs the `Context` of the first `NshView` ([`crate::context`]), so
//! it cannot run as the library loads. NSH's own errors until then go
//! straight to Android's log ([`early_error`]), and so do panics
//! ([`log_panics`]).

use std::{
    ffi::{CString, c_char, c_int},
    sync::atomic::{AtomicBool, Ordering},
};

#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

struct Logger;

impl log::Log for Logger {
    /// Info and up: nsh's, JS's and a Rust app's own logs.
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let message = record.args().to_string();
        #[cfg(feature = "dev")]
        if crate::dev::forward(record.level(), record.target(), &message) {
            return;
        }
        write(record.level(), &format!("{}: {message}", record.target()));
    }

    fn flush(&self) {}
}

/// Writes `text` to Android's log.
fn write(level: log::Level, text: &str) {
    let priority = match level {
        log::Level::Error => 6,
        log::Level::Warn => 5,
        log::Level::Info => 4,
        log::Level::Debug => 3,
        log::Level::Trace => 2,
    };
    let text = CString::new(text.replace('\0', " ")).unwrap_or_default();
    // SAFETY: valid NUL-terminated strings.
    unsafe { __android_log_write(priority, c"nsh".as_ptr(), text.as_ptr()) };
}

static LOGGER: Logger = Logger;

/// Whether the process has its logger, NSH's or the app's ([`init`] ran).
static READY: AtomicBool = AtomicBool::new(false);

/// Makes NSH's logger the process's, unless the app installed its own, whose
/// level stays too.
pub(crate) fn init() {
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
    READY.store(true, Ordering::Release);
}

/// Whether [`init`] ran.
pub(crate) fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

/// Logs an error of NSH's that can come before [`init`].
macro_rules! early_error {
    ($($arg:tt)+) => {
        $crate::logger::write_error(module_path!(), format_args!($($arg)+))
    };
}
pub(crate) use early_error;

/// Writes every panic to Android's log, then runs the hook the process had.
/// Rust prints them to stderr, which an Android app has nowhere: a caught one
/// (the engine thread's, which leaves the view on screen without its engine)
/// would leave no trace. Called as the library loads, before any of the
/// app's code, whose own hook then comes first and runs this one.
///
/// Straight to the log, not through the process's logger: the thread may
/// have panicked while it logs, holding what a logger locks.
pub(crate) fn log_panics() {
    let write = |text: &str| write(log::Level::Error, &format!("panic: {text}"));
    let previous = std::panic::take_hook();
    std::panic::set_hook(nsh_engine::logging::panic_hook(write, previous));
}

pub(crate) fn write_error(target: &str, message: std::fmt::Arguments<'_>) {
    if ready() {
        log::error!(target: target, "{message}");
        return;
    }
    log::Log::log(
        &LOGGER,
        &log::Record::builder()
            .level(log::Level::Error)
            .target(target)
            .args(message)
            .build(),
    );
}

#[cfg(test)]
mod tests {
    /// What a process reads of its own log.
    fn own_log() -> String {
        let output = std::process::Command::new("logcat")
            .args(["-d", "-v", "tag", "-s", "nsh:E", "--pid"])
            .arg(std::process::id().to_string())
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[test]
    fn a_panic_reaches_androids_log_with_its_thread_and_place() {
        super::log_panics();
        let thread = std::thread::Builder::new()
            .name("nsh-engine".into())
            .spawn(|| {
                let count = 3;
                panic!("lost {count} rows")
            })
            .unwrap();
        assert!(thread.join().is_err());
        // logd takes the line on its own thread.
        let mut log = own_log();
        for _ in 0..50 {
            if log.contains("lost 3 rows") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            log = own_log();
        }
        assert!(log.contains("E/nsh"), "{log}");
        assert!(
            log.contains("panic: thread 'nsh-engine' panicked at "),
            "{log}"
        );
        assert!(log.contains("logger.rs:"), "{log}");
        assert!(log.contains("lost 3 rows"), "{log}");
    }
}
