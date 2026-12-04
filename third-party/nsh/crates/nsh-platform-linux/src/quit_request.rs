//! The quit request the app is asked and has not answered yet: the user's
//! (the Quit item, its Ctrl+Q) and, with `QuitRequestOptions::system` on the
//! standalone app ([`crate::run_app`]), the session's end (signing out,
//! shutting down, restarting).
//!
//! The session's end is heard only where a session manager tells the app
//! first: GtkApplication's `query-end`, through the GNOME session manager
//! or the XDG portal's Inhibit (`register-session`). There, a session end
//! the app asks to hear holds a logout inhibitor
//! (`gtk_application_inhibit`) while the `query-end` handler runs, so the
//! session manager waits and shows the app as holding the session up, and
//! the app hears the request afterwards ([`WindowEvent::QuitRequest`]). The
//! app answers with `quit()`, which releases the inhibitor and quits as its
//! Quit item does, or `cancelQuitRequest()`, which keeps it running. A
//! refused session end keeps the inhibitor until one of the app's windows
//! has the focus again (the user is back, the session went on) or another
//! request comes: releasing it at once would let the session manager's
//! query go on and end the session. An answer that does not come in
//! [`SYSTEM_TIMEOUT_MS`] cancels the request, as on macOS.
//!
//! Without a session manager (most tiling compositors without the portal)
//! nothing asks first: the session ends as before (`crate::session`).
//!
//! While the option is on, the user's requests and the session's share one
//! confirmation, as on macOS: a request that comes while one is pending
//! joins it, and the one answer settles both.

use std::cell::Cell;

use gtk4::{self as gtk, glib, prelude::*};
use nsh_core::{
    EventKind, EventPayload, ROOT_ID,
    desktop::{QuitRequestOptions, WindowEvent},
};

use crate::surface::Surface;

/// How long a session end waits for the app's answer at most (ms), as on
/// macOS, after which it is cancelled.
const SYSTEM_TIMEOUT_MS: u64 = 110_000;

/// The reason the session manager shows beside the app while it holds the
/// session's end.
const BLOCK_REASON: &str = "Finishing before it quits";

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
    /// end.
    pending: Cell<Option<bool>>,
    /// Changes whenever `pending` becomes `Some` or holds the session's
    /// end, so that a deferred cancel of an older request leaves a later
    /// one alone.
    serial: Cell<u64>,
    /// The session's end is held: the logout inhibitor's cookie, `Some(0)`
    /// when there was no application to inhibit with (tests).
    inhibitor: Cell<Option<u32>>,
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

/// The user asked to quit (`system` false) or the session is ending
/// (`system`, from `query-end`): while the app listens to quit requests
/// and, for the session's, asked to hear it on the standalone app, the app
/// hears it ([`WindowEvent::QuitRequest`]) and decides, and this is true;
/// false when quitting (or the session's end) goes on.
pub(crate) fn ask(surface: &Surface, system: bool) -> bool {
    let requests = &surface.chrome.quit_requests;
    if !requests.listening.get() {
        return false;
    }
    let shared = requests.options.get().system && surface.standalone.get();
    if system && !shared {
        return false;
    }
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

/// The session's end waits for the app: a logout inhibitor (a refused one
/// still held is reused), and the request is cancelled after
/// [`SYSTEM_TIMEOUT_MS`].
fn hold(surface: &Surface) {
    let requests = &surface.chrome.quit_requests;
    if requests.inhibitor.get().is_none() {
        let cookie = crate::app::standalone().map_or(0, |app| {
            let window = crate::chrome::window(surface);
            let cookie = app.inhibit(
                window.as_ref(),
                gtk::ApplicationInhibitFlags::LOGOUT,
                Some(BLOCK_REASON),
            );
            if cookie == 0 {
                log::warn!("the session manager refused the app's logout inhibitor");
            }
            cookie
        });
        requests.inhibitor.set(Some(cookie));
    }
    let (key, serial) = (surface.key(), requests.serial.get());
    glib::timeout_add_local_once(
        std::time::Duration::from_millis(SYSTEM_TIMEOUT_MS),
        move || {
            if answer_if_current(key, serial) {
                log::warn!(
                    "the app did not answer the session's end in {} s: cancelled",
                    SYSTEM_TIMEOUT_MS / 1000
                );
            }
        },
    );
}

/// Releases the logout inhibitor the surface holds, if any.
fn release(surface: &Surface) {
    if let Some(cookie) = surface.chrome.quit_requests.inhibitor.take()
        && cookie != 0
        && let Some(app) = crate::app::standalone()
    {
        app.uninhibit(cookie);
    }
}

/// The app approved the pending request (`DesktopCommand::Quit`): a
/// session's end it held goes on as the app quits.
pub(crate) fn approve(surface: &Surface) {
    surface.chrome.quit_requests.pending.take();
    release(surface);
}

/// Clears the pending request, whether one was pending: the app refused it
/// (`DesktopCommand::CancelQuitRequest`) or it was cancelled for the app. A
/// session's end it held stays refused until [`resumed`].
pub(crate) fn answer(surface: &Surface) -> bool {
    surface.chrome.quit_requests.pending.take().is_some()
}

/// One of the app's windows has the focus again after the session might
/// have ended: a refused session end is over, its inhibitor goes.
pub(crate) fn resumed() {
    for surface in Surface::all() {
        if surface.chrome.quit_requests.pending.get().is_none() {
            release(&surface);
        }
    }
}

/// A deferred cancel: answers the request of surface `key` that was
/// pending at `serial`, unless that one is over; whether it was pending.
fn answer_if_current(key: u64, serial: u64) -> bool {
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
        glib::idle_add_local_once(move || {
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

/// The app stopped (`Surface::stop`): the confirmation, the options and the
/// inhibitor belong to that app, not the one that may replace it.
pub(crate) fn stopped(surface: &Surface) {
    set_options(surface, QuitRequestOptions::default());
    release(surface);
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
    use nsh_core::desktop::DesktopCommand;

    use super::*;
    use crate::gtk_test;

    fn pending(surface: &Surface) -> Option<bool> {
        surface.chrome.quit_requests.pending.get()
    }

    fn held(surface: &Surface) -> bool {
        surface.chrome.quit_requests.inhibitor.get().is_some()
    }

    #[test]
    fn the_users_requests_ask_the_app_only_while_it_listens() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            assert!(!ask(&surface, false), "quits as before");
            set_listening(&surface, true);
            assert!(ask(&surface, false), "the app decides");
            set_listening(&surface, false);
            assert!(!ask(&surface, false), "quits again");
        });
    }

    #[test]
    fn the_session_asks_only_an_app_that_opted_in() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            opt_in(&surface, true, false);
            assert!(!ask(&surface, true), "the session ends as before");
            assert_eq!(pending(&surface), None);
            let embedded = gtk_test::surface();
            opt_in(&embedded, false, true);
            assert!(!ask(&embedded, true), "an embedded view's host decides");
            let surface = gtk_test::surface();
            opt_in(&surface, true, true);
            set_listening(&surface, false);
            assert!(!ask(&surface, true), "no listener: the session ends");
            assert!(!held(&surface));
        });
    }

    #[test]
    fn quit_approves_the_session_end() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            opt_in(&surface, true, true);
            assert!(ask(&surface, true));
            assert_eq!(pending(&surface), Some(true));
            assert!(held(&surface));
            approve(&surface);
            assert_eq!(pending(&surface), None);
            assert!(!held(&surface), "the session's end goes on");
        });
    }

    #[test]
    fn cancelling_refuses_the_session_end() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            opt_in(&surface, true, true);
            assert!(ask(&surface, true));
            crate::chrome::command(&surface, &DesktopCommand::CancelQuitRequest);
            assert_eq!(pending(&surface), None);
            assert!(held(&surface), "still refused while the query lasts");
            // A later session end asks again, with the same inhibitor.
            assert!(ask(&surface, true));
            assert_eq!(pending(&surface), Some(true));
            answer(&surface);
            resumed();
            assert!(!held(&surface), "the user is back: released");
        });
    }

    #[test]
    fn the_users_request_and_the_sessions_share_one_answer() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            opt_in(&surface, true, true);
            assert!(ask(&surface, false));
            assert_eq!(pending(&surface), Some(false));
            assert!(ask(&surface, true), "joins the pending request");
            assert_eq!(pending(&surface), Some(true));
            assert!(held(&surface));
            approve(&surface);
            assert!(!held(&surface));
        });
    }

    #[test]
    fn stopping_releases_the_session_end() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            opt_in(&surface, true, true);
            assert!(ask(&surface, true));
            stopped(&surface);
            assert_eq!(pending(&surface), None);
            assert!(!held(&surface));
            assert!(!ask(&surface, true), "the next app has not opted in");
        });
    }
}
