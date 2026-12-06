//! The quit request the app is asked and has not answered yet: the user's
//! (the Quit item, its Ctrl+Q) and, with `QuitRequestOptions::system` on the
//! standalone app ([`crate::app::run_app`]'s view), the session's end
//! (signing out, shutting down, restarting).
//!
//! The window procedure answers `WM_QUERYENDSESSION` at once: the main
//! thread never waits for the app. The decision comes from what the app set
//! before (a quit request listener, the options), so a session end the app
//! asks to hear is refused at once, with a block reason on the surface's
//! window (`ShutdownBlockReasonCreate`), and the app hears the request
//! afterwards ([`WindowEvent::QuitRequest`]). Windows then shows the apps
//! holding the session up, with their reasons, and the user can wait for
//! them or end the session anyway (`WM_ENDSESSION` follows). The app
//! answers with `quit()`, which removes the reason and quits as its Quit
//! item does, or `cancelQuitRequest()`, which removes the reason and keeps
//! it running. An answer that does not come in [`SYSTEM_TIMEOUT_MS`] cancels
//! the request, as on macOS.
//!
//! While the option is on, the user's requests and the session's share one
//! confirmation, as on macOS: a request that comes while one is pending
//! joins it, and the one answer settles both.

use std::cell::Cell;

use nsh_core::{
    EventKind, EventPayload, ROOT_ID,
    desktop::{QuitRequestOptions, WindowEvent},
};
use windows::Win32::System::Shutdown::{ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy};
use windows_core::{PCWSTR, w};

use crate::surface::Surface;

/// How long a session end waits for the app's answer at most (ms), as on
/// macOS, after which it is cancelled.
const SYSTEM_TIMEOUT_MS: u64 = 110_000;

/// The reason Windows shows beside the app while it holds the session's end.
const BLOCK_REASON: PCWSTR = w!("Finishing before it quits");

/// A surface's quit request state (`Chrome::quit_requests`).
#[derive(Default)]
pub(crate) struct QuitRequests {
    /// The app listens to quit requests
    /// (`DesktopCommand::SetQuitOnRequest(false)`): the Quit item and its
    /// Ctrl+Q ask it, and the session's end when the options say.
    listening: Cell<bool>,
    /// The sources the app asked to hear besides the user's
    /// (`DesktopCommand::SetQuitRequestOptions`).
    options: Cell<QuitRequestOptions>,
    /// The confirmation pending, `Some(true)` while it holds the session's
    /// end (with a block reason on the surface's window).
    pending: Cell<Option<bool>>,
    /// Changes whenever `pending` becomes `Some` or holds the session's
    /// end, so that a deferred cancel of an older request (its timeout, a
    /// listener's removal) leaves a later one alone.
    serial: Cell<u64>,
}

impl QuitRequests {
    /// A request comes, the session's when `system`: whether the app is to
    /// hear it (nothing is pending).
    fn request(&self, system: bool) -> bool {
        let pending = self.pending.get();
        if pending.is_none() || (system && pending != Some(true)) {
            self.serial.set(self.serial.get() + 1);
            self.pending.set(Some(system));
        }
        pending.is_none()
    }
}

/// The user asked to quit (`system` false: the Quit item, its Ctrl+Q) or
/// the session is ending (`system`): while the app listens to quit
/// requests and, for the session's, asked to hear it on the standalone app,
/// the app hears it ([`WindowEvent::QuitRequest`]) and decides, and this is
/// true; false when quitting (or the session's end) goes on.
pub(crate) fn ask(surface: &Surface, system: bool) -> bool {
    let requests = &surface.chrome.quit_requests;
    if !requests.listening.get() {
        return false;
    }
    let shared = requests.options.get().system && surface.standalone.get();
    if system && !shared {
        return false;
    }
    // A session end that comes again while one is held changes nothing.
    let held = requests.pending.get() == Some(true);
    let notify = !shared || requests.request(system);
    if system && !held {
        hold(surface);
    }
    if notify {
        surface.event(
            ROOT_ID,
            EventKind::Window,
            EventPayload::Window(Box::new(WindowEvent::QuitRequest)),
        );
    }
    true
}

/// The session's end waits for the app: Windows shows why, and the request
/// is cancelled after [`SYSTEM_TIMEOUT_MS`].
fn hold(surface: &Surface) {
    // SAFETY: the surface's own top-level window, on its thread; the text
    // is a static NUL-terminated constant.
    if let Err(err) = unsafe { ShutdownBlockReasonCreate(surface.hwnd(), BLOCK_REASON) } {
        log::warn!("cannot give the reason the app holds the session's end: {err}");
    }
    let (key, serial) = (surface.key(), surface.chrome.quit_requests.serial.get());
    crate::input::after_ms(SYSTEM_TIMEOUT_MS, move || {
        if answer_if_current(key, serial) {
            log::warn!(
                "the app did not answer the session's end in {} s: cancelled",
                SYSTEM_TIMEOUT_MS / 1000
            );
        }
    });
}

/// Clears the pending request, whether one was pending. The app approved
/// it (`DesktopCommand::Quit`: a session's end it held goes on once the
/// app has gone), refused it (`DesktopCommand::CancelQuitRequest`: a
/// session's end it held stays refused, the app keeps running), or it was
/// cancelled for the app.
pub(crate) fn answer(surface: &Surface) -> bool {
    let pending = surface.chrome.quit_requests.pending.take();
    if pending == Some(true) {
        // SAFETY: the surface's own window, on its thread.
        let _ = unsafe { ShutdownBlockReasonDestroy(surface.hwnd()) };
    }
    pending.is_some()
}

/// A deferred cancel: answers the request of surface `key` that was
/// pending at `serial`, unless that one is over; whether it was pending.
fn answer_if_current(key: u64, serial: u64) -> bool {
    // A later request has a later serial: a `None` pending since `serial`
    // was answered already.
    Surface::by_key(key)
        .is_some_and(|s| s.chrome.quit_requests.serial.get() == serial && answer(&s))
}

/// Whether the app listens to quit requests
/// (`DesktopCommand::SetQuitOnRequest`). A request its last listener left
/// pending is cancelled after the batch, so that a `quit()` the listener
/// called as it removed itself approves it first.
pub(crate) fn set_listening(surface: &Surface, listening: bool) {
    let requests = &surface.chrome.quit_requests;
    requests.listening.set(listening);
    if !listening && requests.pending.get().is_some() {
        let (key, serial) = (surface.key(), requests.serial.get());
        surface.ui_thread().invoke(move || {
            answer_if_current(key, serial);
        });
    }
}

/// The app's options changed (`DesktopCommand::SetQuitRequestOptions`),
/// which cancels a pending request.
pub(crate) fn set_options(surface: &Surface, options: QuitRequestOptions) {
    surface.chrome.quit_requests.options.set(options);
    answer(surface);
}

/// The app stopped (`Surface::stop`): the confirmation and options belong
/// to that app, not the one that may replace it.
pub(crate) fn stopped(surface: &Surface) {
    set_options(surface, QuitRequestOptions::default());
}

/// Makes `surface` an app that listens to quit requests, the standalone
/// app's when `standalone`, with the session's end when `system`.
#[cfg(test)]
pub(crate) fn opt_in(surface: &Surface, standalone: bool, system: bool) {
    surface.standalone.set(standalone);
    set_listening(surface, true);
    set_options(surface, QuitRequestOptions::default().system(system));
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use nsh_core::{desktop::DesktopCommand, platform::Environment};

    use super::*;

    fn app(standalone: bool, system: bool) -> Rc<Surface> {
        let surface = Surface::new(Environment::default());
        opt_in(&surface, standalone, system);
        surface
    }

    fn pending(surface: &Surface) -> Option<bool> {
        surface.chrome.quit_requests.pending.get()
    }

    #[test]
    fn the_users_requests_ask_the_app_only_while_it_listens() {
        let surface = Surface::new(Environment::default());
        assert!(!ask(&surface, false), "quits as before");
        set_listening(&surface, true);
        assert!(ask(&surface, false), "the app decides");
        set_listening(&surface, false);
        assert!(!ask(&surface, false), "quits again");
    }

    #[test]
    fn the_session_asks_only_an_app_that_opted_in() {
        let surface = app(true, false);
        assert!(!ask(&surface, true), "the session ends as before");
        assert_eq!(pending(&surface), None);
        assert!(
            !ask(&app(false, true), true),
            "an embedded view's host decides"
        );
        let surface = app(true, true);
        set_listening(&surface, false);
        assert!(!ask(&surface, true), "no listener: the session ends");
    }

    /// The standalone app's view, with a window: the platform's commands
    /// act on top-level windows only.
    fn standalone_view() -> Rc<crate::app::AppView> {
        let view = crate::app::AppView::new(None, Default::default()).unwrap();
        opt_in(view.surface(), true, true);
        view
    }

    fn close(view: Rc<crate::app::AppView>) {
        // SAFETY: the test's own window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(view.hwnd()) };
    }

    #[test]
    fn quit_approves_the_session_end() {
        let view = standalone_view();
        let surface = view.surface();
        assert!(ask(surface, true));
        assert_eq!(pending(surface), Some(true));
        crate::chrome::command(surface, &DesktopCommand::Quit);
        assert_eq!(pending(surface), None);
        close(view);
    }

    #[test]
    fn cancelling_refuses_the_session_end() {
        let view = standalone_view();
        let surface = view.surface();
        assert!(ask(surface, true));
        crate::chrome::command(surface, &DesktopCommand::CancelQuitRequest);
        assert_eq!(pending(surface), None);
        // A later session end asks again.
        assert!(ask(surface, true));
        assert_eq!(pending(surface), Some(true));
        close(view);
    }

    #[test]
    fn the_users_request_and_the_sessions_share_one_answer() {
        let surface = app(true, true);
        let requests = &surface.chrome.quit_requests;
        assert!(requests.request(false), "the user's: the app hears it");
        assert!(!requests.request(false), "another joins it");
        let serial = requests.serial.get();
        assert!(!requests.request(true), "the session's joins it too");
        assert_eq!(pending(&surface), Some(true));
        assert_ne!(requests.serial.get(), serial, "with a timeout of its own");
        assert!(
            !answer_if_current(surface.key(), serial),
            "the older timeout leaves it"
        );
        assert!(answer(&surface), "the answer settles both");
        assert_eq!(pending(&surface), None);
    }

    #[test]
    fn changing_the_options_or_replacing_the_app_cancels() {
        let surface = app(true, true);
        assert!(ask(&surface, true));
        set_options(&surface, QuitRequestOptions::default().system(true));
        assert_eq!(pending(&surface), None);
        assert!(ask(&surface, true));
        surface.stop();
        assert_eq!(pending(&surface), None);
        assert!(!ask(&surface, true), "the default options again");
    }
}
