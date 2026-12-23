use std::{
    io::{self, Write},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{DevClient, DevEvent, HostInfo};

struct Destination {
    client: Weak<DevClient>,
    /// While connected, logs go to the dev server only (the developer's
    /// terminal); otherwise to stderr.
    connected: Arc<AtomicBool>,
}

/// The client of the most recent session: logs go there.
static DESTINATION: Mutex<Option<Destination>> = Mutex::new(None);

pub fn init() {
    static LOGGER: DevLogger = DevLogger;
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

pub fn start_client(
    url: String,
    host: HostInfo,
    mut on_event: impl FnMut(DevEvent) + Send + 'static,
) -> io::Result<Arc<DevClient>> {
    let connected = Arc::new(AtomicBool::new(false));
    let state = connected.clone();
    let client = DevClient::start(url, host, move |event| {
        match event {
            DevEvent::Connected => state.store(true, Ordering::Relaxed),
            DevEvent::Disconnected => state.store(false, Ordering::Relaxed),
            _ => {}
        }
        on_event(event);
    })?;
    let client = Arc::new(client);
    *DESTINATION.lock().unwrap_or_else(|e| e.into_inner()) = Some(Destination {
        client: Arc::downgrade(&client),
        connected,
    });
    Ok(client)
}

struct DevLogger;

impl log::Log for DevLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.target().starts_with("nsh")
            || metadata.target() == "js"
            || metadata.level() <= log::Level::Warn
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let message = record.args().to_string();
        let client = DESTINATION.lock().ok().and_then(|slot| {
            slot.as_ref()
                .filter(|d| d.connected.load(Ordering::Relaxed))
                .and_then(|d| d.client.upgrade())
        });
        if let Some(client) = client {
            client.log(record.level().into(), record.target(), &message);
        } else {
            let _ = writeln!(
                io::stderr().lock(),
                "{:>5} {} {message}",
                record.level(),
                record.target()
            );
        }
    }

    fn flush(&self) {}
}
