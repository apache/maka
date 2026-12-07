//! A WebView2 page's part of `WebView`'s `evaluate`, as the Apple backends
//! do it (`nsh_platform_apple::web_evaluation`): each request's script runs
//! wrapped by `nsh_core::platform::web_evaluation` (`ExecuteScript`), a
//! Promise is polled until it settles, and the reply goes back to the core
//! as `EventKind::WebEvaluation`. The core keeps the deadline (it sends
//! `Command::CancelEvaluate`); the page cancels with
//! `ERR_NSH_WEBVIEW_ABORTED` when the document navigates, the browser
//! process fails or the web view goes away.
//!
//! Callbacks hold only weak state; a per-request serial makes late ones
//! harmless after a navigation, a cancellation or a reused request id.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use nsh_core::{
    EventKind, EventPayload, PayloadValue, element::codes, platform::web_evaluation as script,
};
use webview2_com::{
    ExecuteScriptCompletedHandler,
    Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2ExecuteScriptCompletedHandler},
};
use windows::{
    Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer},
    core::HSTRING,
};

/// How often a pending Promise is polled, in milliseconds.
const POLL_MS: u32 = 25;

/// Hands a reply to the engine.
pub(super) type Reply = Box<dyn Fn(EventKind, EventPayload)>;

/// The evaluations of one web view.
pub(super) struct Evaluations {
    send: Reply,
    web: RefCell<Option<ICoreWebView2>>,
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
    pub(super) fn new(send: Reply) -> Rc<Self> {
        Rc::new(Self {
            send,
            web: RefCell::new(None),
            pending: RefCell::default(),
            serial: Cell::new(0),
            process_gone: Cell::new(false),
        })
    }

    /// The web view the scripts run in, once made.
    pub(super) fn set_web(&self, web: Option<ICoreWebView2>) {
        *self.web.borrow_mut() = web;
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

    /// Answers request `request` as aborted, without running it (the page
    /// is closing or was never made).
    pub(super) fn abort(&self, request: u32, message: &str) {
        self.error(request, codes::WEBVIEW_ABORTED, message);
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

    /// The page's process failed: its evaluations are aborted, and new
    /// ones wait for the next navigation.
    pub(super) fn process_terminated(&self) {
        self.process_gone.set(true);
        self.cancel_all(codes::WEBVIEW_ABORTED, "the web content process ended");
    }

    /// The web view goes away: its evaluations are aborted.
    pub(super) fn dispose(&self) {
        self.cancel_all(codes::WEBVIEW_ABORTED, "the web view went away");
        self.set_web(None);
    }

    fn web(&self) -> Option<ICoreWebView2> {
        if self.process_gone.get() {
            return None;
        }
        self.web.borrow().clone()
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
            // SAFETY: WebView2 calls on the live web view, on its thread.
            let _ = unsafe {
                web.ExecuteScript(
                    &HSTRING::from(entry.cleanup),
                    None::<&ICoreWebView2ExecuteScriptCompletedHandler>,
                )
            };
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
        let done = ExecuteScriptCompletedHandler::create(Box::new(move |result, json| {
            if let Some(state) = state.upgrade() {
                state.answered(request, serial, result.ok().map(|()| json));
            }
            Ok(())
        }));
        // SAFETY: WebView2 calls on the live web view, on its thread; it
        // calls the handler back on this thread.
        let sent = unsafe { web.ExecuteScript(&HSTRING::from(source), &done) };
        if sent.is_err() {
            self.finish(
                request,
                serial,
                envelope(codes::WEBVIEW_SCRIPT, "the page could not run the script"),
            );
        }
    }

    /// `ExecuteScript`'s answer: the script's value as JSON (`None`: it
    /// failed).
    fn answered(self: &Rc<Self>, request: u32, serial: u64, json: Option<String>) {
        if !self.active(request, serial) {
            return;
        }
        let Some(json) = json else {
            self.finish(
                request,
                serial,
                envelope(codes::WEBVIEW_SCRIPT, "the page could not run the script"),
            );
            return;
        };
        // The JSON string of the largest envelope (escapes may double it):
        // anything longer is refused before it is decoded.
        if json.len() > 2 * (script::MAX_RESULT_BYTES + 1024) + 2 {
            self.finish(
                request,
                serial,
                envelope(codes::QUOTA_EXCEEDED, "the script's result is too large"),
            );
            return;
        }
        let text = page_string(&json);
        match classify(text.as_deref()) {
            Step::Poll => {
                let state = Rc::downgrade(self);
                after(POLL_MS, move || {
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
            Step::Done => self.finish(request, serial, text.unwrap_or_default()),
            Step::Fail(code, message) => self.finish(request, serial, envelope(code, message)),
        }
    }
}

/// The string `ExecuteScript` answered (its result comes as JSON: the
/// envelope is a JSON string); `None` for any other value.
pub(super) fn page_string(json: &str) -> Option<String> {
    serde_json::from_str::<String>(json).ok()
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

thread_local! {
    /// One-shot thread timers ([`after`]) by their `SetTimer` id.
    static TIMERS: RefCell<HashMap<usize, Box<dyn FnOnce()>>> = RefCell::default();
}

/// Runs `f` on this thread's message loop after `ms` milliseconds.
fn after(ms: u32, f: impl FnOnce() + 'static) {
    unsafe extern "system" fn fire(_: windows::Win32::Foundation::HWND, _: u32, id: usize, _: u32) {
        // SAFETY: a thread timer this module set.
        let _ = unsafe { KillTimer(None, id) };
        let f = TIMERS
            .try_with(|t| t.borrow_mut().remove(&id))
            .ok()
            .flatten();
        if let Some(f) = f {
            f();
        }
    }
    // SAFETY: a thread timer whose TIMERPROC lives for the program.
    let id = unsafe { SetTimer(None, 0, ms, Some(fire)) };
    if id != 0 {
        TIMERS.with(|t| t.borrow_mut().insert(id, Box::new(f)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_execute_script_answers() {
        assert_eq!(
            page_string(r#""{\"status\":\"ok\",\"value\":1}""#).as_deref(),
            Some(r#"{"status":"ok","value":1}"#)
        );
        assert_eq!(page_string("null"), None);
        assert_eq!(page_string("42"), None);
        assert_eq!(classify(Some(r#"{"status":"pending"}"#)), Step::Poll);
        assert_eq!(classify(Some(r#"{"status":"ok","value":1}"#)), Step::Done);
        for bad in [None, Some("1"), Some("{}")] {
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
