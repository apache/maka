//! A WebView2 page's part of `WebView`'s `evaluate`, as the Apple backends
//! do it (`nsh_platform_apple::web_evaluation`): each request's script runs
//! wrapped by `nsh_core::platform::web_evaluation` (`ExecuteScript`), a
//! Promise is polled until it settles, and the reply goes back to the core
//! as `EventKind::WebEvaluation`. The core keeps the deadline (it sends
//! `Command::CancelEvaluate`); the page cancels with
//! `ERR_NSH_WEBVIEW_ABORTED` when the document navigates, the browser
//! process fails or the web view goes away, and with
//! `ERR_NSH_WEBVIEW_SCRIPT` when scripts are disabled.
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
    timer: Option<usize>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(id) = self.timer.take() {
            cancel_timer(id);
        }
    }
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
                timer: None,
            },
        );
        self.run(request, serial, &script::start_script(source, &key));
    }

    /// Answers request `request` as aborted, without running it (the page
    /// is closing or was never made).
    pub(super) fn abort(&self, request: u32, message: &str) {
        self.error(request, codes::WEBVIEW_ABORTED, message);
    }

    /// Answers request `request` as rejected because scripts are disabled,
    /// without running it (queued before the web view was ready).
    pub(super) fn reject_scripts_disabled(&self, request: u32) {
        self.error(request, codes::WEBVIEW_SCRIPT, "the page runs no scripts");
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

    #[cfg(test)]
    pub(super) fn is_process_gone(&self) -> bool {
        self.process_gone.get()
    }

    /// The page stopped running scripts: its evaluations fail.
    pub(super) fn scripts_disabled(&self) {
        self.cancel_all(codes::WEBVIEW_SCRIPT, "the page runs no scripts");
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

    fn cleanup(&self, mut entry: Pending) {
        if let Some(id) = entry.timer.take() {
            cancel_timer(id);
        }
        if let Some(web) = self.web() {
            // SAFETY: WebView2 calls on the live web view, on its thread.
            let _ = unsafe {
                web.ExecuteScript(
                    &HSTRING::from(entry.cleanup.as_str()),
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
                let timer = after(POLL_MS, move || {
                    let Some(state) = state.upgrade() else { return };
                    let poll = state
                        .pending
                        .borrow_mut()
                        .get_mut(&request)
                        .filter(|entry| entry.serial == serial)
                        .map(|entry| {
                            entry.timer = None;
                            entry.poll.clone()
                        });
                    if let Some(poll) = poll {
                        state.run(request, serial, &poll);
                    }
                });
                if let Some(timer) = timer {
                    let stale = {
                        let mut pending = self.pending.borrow_mut();
                        if let Some(entry) = pending
                            .get_mut(&request)
                            .filter(|entry| entry.serial == serial)
                        {
                            entry.timer.replace(timer)
                        } else {
                            Some(timer)
                        }
                    };
                    if let Some(id) = stale {
                        cancel_timer(id);
                    }
                }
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

/// Runs `f` on this thread's message loop after `ms` milliseconds, returning
/// the timer id so cancellation can stop it before it fires.
fn after(ms: u32, f: impl FnOnce() + 'static) -> Option<usize> {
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
        Some(id)
    } else {
        None
    }
}

/// Cancels a pending one-shot thread timer created by [`after`].
fn cancel_timer(id: usize) {
    // SAFETY: a thread timer this module set.
    let _ = unsafe { KillTimer(None, id) };
    let _ = TIMERS.try_with(|t| t.borrow_mut().remove(&id));
}

#[cfg(test)]
mod tests {
    use super::*;

    type RecordedReply = (EventKind, u32, serde_json::Value);

    fn collect_replies() -> (Rc<RefCell<Vec<RecordedReply>>>, Reply) {
        let replies = Rc::new(RefCell::new(Vec::new()));
        let sink = replies.clone();
        let send: Reply = Box::new(move |kind, payload| {
            let EventPayload::Map(fields) = payload else {
                panic!("expected map payload");
            };
            let id = fields
                .iter()
                .find_map(|(k, v)| match v {
                    PayloadValue::Number(n) if *k == "id" => Some(*n as u32),
                    _ => None,
                })
                .expect("missing evaluation request id");
            let data = fields
                .iter()
                .find_map(|(k, v)| match v {
                    PayloadValue::Str(s) if *k == "data" => {
                        Some(serde_json::from_str::<serde_json::Value>(s).expect("valid envelope"))
                    }
                    _ => None,
                })
                .expect("missing evaluation data");
            sink.borrow_mut().push((kind, id, data));
        });
        (replies, send)
    }

    fn insert_pending(evals: &Evaluations, request: u32, serial: u64) {
        let key = format!("__nsh_evaluation_{request}_{serial}");
        evals.pending.borrow_mut().insert(
            request,
            Pending {
                serial,
                poll: script::poll_script(&key),
                cleanup: script::cleanup_script(&key),
                timer: None,
            },
        );
    }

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

    #[test]
    fn scripts_disabled_cancels_in_flight_evaluations_with_script_error() {
        let (replies, send) = collect_replies();
        let evals = Evaluations::new(send);
        insert_pending(&evals, 1, 1);
        insert_pending(&evals, 2, 2);

        evals.scripts_disabled();

        assert!(evals.pending.borrow().is_empty());
        let mut recorded = replies.borrow().clone();
        recorded.sort_by_key(|(_, id, _)| *id);
        assert_eq!(recorded.len(), 2);
        for (expected_id, (kind, id, data)) in [1u32, 2u32].into_iter().zip(recorded) {
            assert_eq!(kind, EventKind::WebEvaluation);
            assert_eq!(id, expected_id);
            assert_eq!(data["status"], "error");
            assert_eq!(data["code"], codes::WEBVIEW_SCRIPT);
            assert_eq!(data["message"], "the page runs no scripts");
        }

        // A late ExecuteScript callback after scripts were disabled must be ignored.
        evals.answered(
            1,
            1,
            Some(r#""{\"status\":\"ok\",\"value\":42}""#.to_owned()),
        );
        assert_eq!(replies.borrow().len(), 2);
        assert!(evals.pending.borrow().is_empty());

        // Calling scripts_disabled again when nothing is pending sends no extra replies.
        evals.scripts_disabled();
        assert_eq!(replies.borrow().len(), 2);
    }

    #[test]
    fn scripts_disabled_cancels_pending_poll_timers_without_leaking() {
        let (replies, send) = collect_replies();
        let evals = Evaluations::new(send);
        insert_pending(&evals, 7, 1);

        // Simulate a pending Promise response that arms a poll timer.
        evals.answered(7, 1, Some(r#""{\"status\":\"pending\"}""#.to_owned()));

        let timer_id = evals
            .pending
            .borrow()
            .get(&7)
            .and_then(|entry| entry.timer)
            .expect("poll step should arm a thread timer");
        assert!(TIMERS.with(|t| t.borrow().contains_key(&timer_id)));

        evals.scripts_disabled();

        assert!(evals.pending.borrow().is_empty());
        assert!(
            !TIMERS.with(|t| t.borrow().contains_key(&timer_id)),
            "poll timer must be cancelled and removed from TIMERS"
        );
        let recorded = replies.borrow();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, EventKind::WebEvaluation);
        assert_eq!(recorded[0].1, 7);
        assert_eq!(recorded[0].2["status"], "error");
        assert_eq!(recorded[0].2["code"], codes::WEBVIEW_SCRIPT);
        assert_eq!(recorded[0].2["message"], "the page runs no scripts");
    }

    #[test]
    fn reject_scripts_disabled_replies_with_script_error() {
        let (replies, send) = collect_replies();
        let evals = Evaluations::new(send);

        evals.reject_scripts_disabled(3);

        assert!(evals.pending.borrow().is_empty());
        let recorded = replies.borrow();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, EventKind::WebEvaluation);
        assert_eq!(recorded[0].1, 3);
        assert_eq!(recorded[0].2["status"], "error");
        assert_eq!(recorded[0].2["code"], codes::WEBVIEW_SCRIPT);
        assert_eq!(recorded[0].2["message"], "the page runs no scripts");
    }
}
