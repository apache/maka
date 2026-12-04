//! A WebKitGTK page's part of `WebView`'s `evaluate`, as the Apple
//! backends do it (`nsh_platform_apple::web_evaluation`): each request's
//! script runs wrapped by `nsh_core::platform::web_evaluation`, a Promise is
//! polled until it settles, and the reply goes back to the core as
//! `EventKind::WebEvaluation`. The core keeps the deadline (it sends
//! `Command::CancelEvaluate`); the page cancels with
//! `ERR_NSH_WEBVIEW_ABORTED` when the document navigates, the web process
//! ends or the web view goes away.
//!
//! Callbacks hold only weak state; a per-request serial makes late ones
//! harmless after a navigation, a cancellation or a reused request id.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

use gtk4::{gio, glib, prelude::*};
use nsh_core::{
    EventKind, EventPayload, PayloadValue, element::codes, platform::web_evaluation as script,
};
use webkit6::{WebView, prelude::*};

/// How often a pending Promise is polled.
const POLL: Duration = Duration::from_millis(25);

/// Hands a reply to the engine.
pub(super) type Reply = Box<dyn Fn(EventKind, EventPayload)>;

/// The evaluations of one web view.
pub(super) struct Evaluations {
    send: Reply,
    web: glib::WeakRef<WebView>,
    pending: RefCell<HashMap<u32, Pending>>,
    serial: Cell<u64>,
    process_gone: Cell<bool>,
}

struct Pending {
    serial: u64,
    poll: String,
    cleanup: String,
}

impl Evaluations {
    pub(super) fn new(web: &WebView, send: Reply) -> Rc<Self> {
        Rc::new(Self {
            send,
            web: web.downgrade(),
            pending: RefCell::default(),
            serial: Cell::new(0),
            process_gone: Cell::new(false),
        })
    }

    /// Runs request `request`'s script; `scripts`: the page runs scripts
    /// (`javascriptEnabled`).
    pub(super) fn start(self: &Rc<Self>, request: u32, source: &str, scripts: bool) {
        if self.web().is_none() {
            self.error(request, codes::WEBVIEW_ABORTED, "the web view went away");
            return;
        }
        if !scripts {
            self.error(request, codes::WEBVIEW_SCRIPT, "the page runs no scripts");
            return;
        }
        self.cancel(request);
        let serial = self.serial.get().wrapping_add(1);
        self.serial.set(serial);
        let key = format!("__nsh_evaluation_{request}_{serial}");
        self.pending.borrow_mut().insert(
            request,
            Pending {
                serial,
                poll: script::poll_script(&key),
                cleanup: script::cleanup_script(&key),
            },
        );
        self.run(request, serial, &script::start_script(source, &key));
    }

    /// Forgets request `request` without replying (the core gave up on it).
    pub(super) fn cancel(&self, request: u32) {
        let entry = self.pending.borrow_mut().remove(&request);
        if let Some(entry) = entry {
            self.cleanup(entry);
        }
    }

    /// The document navigates: its evaluations are aborted.
    pub(super) fn navigated(&self) {
        self.process_gone.set(false);
        self.cancel_all(codes::WEBVIEW_ABORTED, "the document navigated");
    }

    /// The web process ended: its evaluations are aborted, and new ones
    /// wait for the next navigation.
    pub(super) fn process_terminated(&self) {
        self.process_gone.set(true);
        self.cancel_all(codes::WEBVIEW_ABORTED, "the web content process ended");
    }

    /// The web view goes away: its evaluations are aborted.
    pub(super) fn dispose(&self) {
        self.cancel_all(codes::WEBVIEW_ABORTED, "the web view went away");
        self.web.set(None);
    }

    fn web(&self) -> Option<WebView> {
        if self.process_gone.get() {
            return None;
        }
        self.web.upgrade()
    }

    fn reply(&self, request: u32, data: String) {
        (self.send)(
            EventKind::WebEvaluation,
            EventPayload::Map(vec![
                ("id", PayloadValue::Number(request as f64)),
                ("data", PayloadValue::Str(data)),
            ]),
        );
    }

    fn error(&self, request: u32, code: &str, message: &str) {
        self.reply(request, envelope(code, message));
    }

    fn active(&self, request: u32, serial: u64) -> bool {
        self.pending
            .borrow()
            .get(&request)
            .is_some_and(|entry| entry.serial == serial)
    }

    fn cleanup(&self, entry: Pending) {
        if let Some(web) = self.web() {
            web.evaluate_javascript(
                &entry.cleanup,
                None,
                None,
                None::<&gio::Cancellable>,
                |_| {},
            );
        }
    }

    fn cancel_all(&self, code: &str, message: &str) {
        let pending = std::mem::take(&mut *self.pending.borrow_mut());
        for (request, entry) in pending {
            self.cleanup(entry);
            self.error(request, code, message);
        }
    }

    fn finish(&self, request: u32, serial: u64, data: String) {
        if !self.active(request, serial) {
            return;
        }
        self.cancel(request);
        self.reply(request, data);
    }

    fn run(self: &Rc<Self>, request: u32, serial: u64, source: &str) {
        if !self.active(request, serial) {
            return;
        }
        let Some(web) = self.web() else {
            self.finish(
                request,
                serial,
                envelope(codes::WEBVIEW_ABORTED, "the web view went away"),
            );
            return;
        };
        let state = Rc::downgrade(self);
        web.evaluate_javascript(
            source,
            None,
            None,
            None::<&gio::Cancellable>,
            move |result| {
                let Some(state) = state.upgrade() else { return };
                if !state.active(request, serial) {
                    return;
                }
                let text = match result {
                    Ok(value) if value.is_string() => Some(value.to_str().to_string()),
                    Ok(_) => None,
                    Err(err) => {
                        log::debug!("web view: evaluate: {err}");
                        state.finish(
                            request,
                            serial,
                            envelope(codes::WEBVIEW_SCRIPT, "the page could not run the script"),
                        );
                        return;
                    }
                };
                match classify(text.as_deref()) {
                    Step::Poll => {
                        let state = Rc::downgrade(&state);
                        glib::timeout_add_local_once(POLL, move || {
                            let Some(state) = state.upgrade() else { return };
                            let poll = state
                                .pending
                                .borrow()
                                .get(&request)
                                .filter(|entry| entry.serial == serial)
                                .map(|entry| entry.poll.clone());
                            if let Some(poll) = poll {
                                state.run(request, serial, &poll);
                            }
                        });
                    }
                    Step::Done => state.finish(request, serial, text.unwrap_or_default()),
                    Step::Fail(code, message) => {
                        state.finish(request, serial, envelope(code, message))
                    }
                }
            },
        );
    }
}

/// What a page's answer leads to.
#[derive(Debug, PartialEq)]
pub(super) enum Step {
    /// A Promise is still pending: poll again.
    Poll,
    /// The final envelope (the core decodes it).
    Done,
    /// No usable answer: this error.
    Fail(&'static str, &'static str),
}

/// Reads the page's answer (the envelope string, `None` when it gave
/// none) without trusting it.
pub(super) fn classify(text: Option<&str>) -> Step {
    let Some(text) = text else {
        return Step::Fail(codes::WEBVIEW_SCRIPT, "the page gave no answer");
    };
    if text.len() > script::MAX_RESULT_BYTES + 1024 {
        return Step::Fail(codes::QUOTA_EXCEEDED, "the script's result is too large");
    }
    let status = serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get("status").and_then(|s| s.as_str()).map(str::to_owned));
    match status.as_deref() {
        Some("pending") => Step::Poll,
        Some("ok" | "error") => Step::Done,
        _ => Step::Fail(codes::WEBVIEW_SCRIPT, "the page gave no answer"),
    }
}

fn envelope(code: &str, message: &str) -> String {
    serde_json::json!({ "status": "error", "code": code, "message": message }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_page_answers() {
        assert_eq!(classify(Some(r#"{"status":"pending"}"#)), Step::Poll);
        assert_eq!(classify(Some(r#"{"status":"ok","value":1}"#)), Step::Done);
        assert_eq!(
            classify(Some(r#"{"status":"error","code":"x","message":"y"}"#)),
            Step::Done
        );
        for bad in [None, Some("1"), Some("{}"), Some("not json")] {
            assert!(matches!(
                classify(bad),
                Step::Fail(codes::WEBVIEW_SCRIPT, _)
            ));
        }
        let big = "x".repeat(script::MAX_RESULT_BYTES + 2000);
        assert!(matches!(
            classify(Some(&big)),
            Step::Fail(codes::QUOTA_EXCEEDED, _)
        ));
    }
}
