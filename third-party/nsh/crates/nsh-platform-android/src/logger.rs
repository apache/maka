//! `log` facade -> Android's log (`adb logcat -s nsh`), or the dev server's
//! terminal while connected (development builds).
//!
//! A process has one logger, and an app's own comes first, as on the other
//! platforms: its `#[native_module]` may install one, so NSH installs its
//! logger only after the app's UI sets were built ([`crate::ui_sets`]). That
//! code needs the `Context` of the first `NshView` ([`crate::context`]), so
//! it cannot run as the library loads. NSH's own errors until then go
//! straight to Android's log ([`early_error`]).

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
        let priority = match record.level() {
            log::Level::Error => 6,
            log::Level::Warn => 5,
            log::Level::Info => 4,
            log::Level::Debug => 3,
            log::Level::Trace => 2,
        };
        let text = CString::new(format!("{}: {message}", record.target()).replace('\0', " "))
            .unwrap_or_default();
        // SAFETY: valid NUL-terminated strings.
        unsafe { __android_log_write(priority, c"nsh".as_ptr(), text.as_ptr()) };
    }

    fn flush(&self) {}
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
