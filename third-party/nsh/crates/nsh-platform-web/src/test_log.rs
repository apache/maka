//! What a test logs: the tests of this crate share a process, which takes
//! one logger.

use std::sync::{Mutex, MutexGuard, Once};

static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Capture;

impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        if record.level() == log::Level::Warn {
            warnings().push(record.args().to_string());
        }
    }

    fn flush(&self) {}
}

fn warnings() -> MutexGuard<'static, Vec<String>> {
    WARNINGS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The warnings logged while `f` runs.
pub(crate) fn warnings_of(f: impl FnOnce()) -> Vec<String> {
    static LOGGER: Once = Once::new();
    LOGGER.call_once(|| {
        log::set_logger(&Capture).expect("no other logger in these tests");
        log::set_max_level(log::LevelFilter::Warn);
    });
    warnings().clear();
    f();
    std::mem::take(&mut *warnings())
}
