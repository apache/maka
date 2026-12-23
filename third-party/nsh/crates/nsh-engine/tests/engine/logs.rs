//! The `js` lines engines log (the app's `console` and its errors),
//! captured: the logger is the process's, shared by every test, so each
//! test looks for words only it logs, or for the lines of its own engine's
//! thread ([`lines_containing_on_thread_of`]).

use std::{
    sync::Mutex,
    thread::ThreadId,
    time::{Duration, Instant},
};

/// What was logged: whether it is an error, the thread that logged it, the
/// line.
static LINES: Mutex<Vec<(bool, ThreadId, String)>> = Mutex::new(Vec::new());

struct Capture;

impl log::Log for Capture {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        // `console.debug` is `Debug`: every line an app prints; the graph's
        // debug warnings of signal writes too.
        (metadata.target() == "js" && metadata.level() <= log::Level::Debug)
            || (metadata.target().starts_with("nsh_core::reactive")
                && metadata.level() <= log::Level::Warn)
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            LINES.lock().unwrap().push((
                record.level() == log::Level::Error,
                std::thread::current().id(),
                record.args().to_string(),
            ));
        }
    }

    fn flush(&self) {}
}

static CAPTURE: Capture = Capture;

/// Captures from here on (installed once).
pub(crate) fn capture() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        if log::set_logger(&CAPTURE).is_ok() {
            log::set_max_level(log::LevelFilter::Debug);
        }
    });
}

/// The errors logged so far that contain `word`.
pub(crate) fn containing(word: &str) -> Vec<String> {
    LINES
        .lock()
        .unwrap()
        .iter()
        .filter(|(error, _, l)| *error && l.contains(word))
        .map(|(_, _, l)| l.clone())
        .collect()
}

/// The lines of every level logged so far that contain `word`.
pub(crate) fn lines_containing(word: &str) -> Vec<String> {
    LINES
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, _, l)| l.contains(word))
        .map(|(_, _, l)| l.clone())
        .collect()
}

/// The lines of every level that contain `word`, logged so far on the thread
/// that logged `marker`: an engine's own lines, without those of the engines
/// of tests running beside it.
pub(crate) fn lines_containing_on_thread_of(marker: &str, word: &str) -> Vec<String> {
    let lines = LINES.lock().unwrap();
    let threads: Vec<ThreadId> = lines
        .iter()
        .filter(|(_, _, l)| l.contains(marker))
        .map(|(_, thread, _)| *thread)
        .collect();
    assert!(!threads.is_empty(), "nothing logged {marker:?}");
    lines
        .iter()
        .filter(|(_, thread, l)| threads.contains(thread) && l.contains(word))
        .map(|(_, _, l)| l.clone())
        .collect()
}

/// The errors that contain `word`, once there is one (or after 5 s).
pub(crate) fn wait_for(word: &str) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let lines = containing(word);
        if !lines.is_empty() || Instant::now() > deadline {
            return lines;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
