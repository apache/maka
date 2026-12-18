//! The end of the user's session: signing out, shutting down or restarting
//! Windows, and the Restart Manager closing the app (an installer updating
//! it), which all skip `WM_CLOSE` and come as `WM_QUERYENDSESSION`, then
//! `WM_ENDSESSION`.
//!
//! - `WM_QUERYENDSESSION`: the app is leaving. Its state turns
//!   `Background` (`lifecycle()`), as when its window is minimized, so what
//!   it keeps on leaving runs now; the engine runs that before the message
//!   is answered, [`LEAVE_TIMEOUT`] at most, so a busy app never holds the
//!   session up. The answer lets the session end: the app is not asked,
//!   unless the standalone app asked to hear the session's end
//!   (`QuitRequestOptions::system`, with a quit request listener). Then the
//!   answer refuses it at once, the app hears the request and decides
//!   ([`crate::quit_request`]), and keeps its state meanwhile. The Restart
//!   Manager closing the app (`ENDSESSION_CLOSEAPP`, an installer replacing
//!   it) and a critical end (`ENDSESSION_CRITICAL`) are never held.
//! - `WM_ENDSESSION` ending it: the app stops as on quitting (its quit
//!   listeners run, `Application.on("quit")`), its storage written before
//!   the message is answered, after which Windows may end the process at
//!   any time; a window of its own then closes, so an app the Restart
//!   Manager closes exits.
//!   The user ending the session while the app holds it comes this way too.
//! - `WM_ENDSESSION` not ending it (another app refused, or the user
//!   cancelled): the app's state follows its window again. A request the
//!   app holds stays the app's to answer: approving it quits the app.
//!
//! An embedded surface hears its root window's, which only top-level
//! windows get (`window::observe_root`).

use std::{cell::Cell, sync::mpsc, time::Duration};

use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::WindowsAndMessaging::{
        ENDSESSION_CLOSEAPP, ENDSESSION_CRITICAL, PostMessageW, WM_ENDSESSION, WM_QUERYENDSESSION,
    },
};

use crate::surface::Surface;

/// How long `WM_QUERYENDSESSION` waits for the engine at most.
const LEAVE_TIMEOUT: Duration = Duration::from_millis(500);

thread_local! {
    /// The session is ending: this thread's surfaces are in the background
    /// whatever their windows show.
    static ENDING: Cell<bool> = const { Cell::new(false) };
}

/// What a session message asks of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The session may end: the app goes to the background and keeps what
    /// it has.
    Leave,
    /// The session ends: the app stops.
    End,
    /// The session goes on after all.
    Resume,
}

/// What `msg` with `wparam` asks; `None` for other messages.
pub(crate) fn step(msg: u32, wparam: WPARAM) -> Option<Step> {
    match msg {
        WM_QUERYENDSESSION => Some(Step::Leave),
        WM_ENDSESSION if wparam.0 != 0 => Some(Step::End),
        WM_ENDSESSION => Some(Step::Resume),
        _ => None,
    }
}

/// Whether the app may hold the session end `WM_QUERYENDSESSION`'s
/// `lparam` describes: signing out, shutting down or restarting, not the
/// Restart Manager closing the app or a critical end, which go ahead.
pub(crate) fn holdable(lparam: LPARAM) -> bool {
    lparam.0 as u32 & (ENDSESSION_CLOSEAPP | ENDSESSION_CRITICAL) == 0
}

/// Whether the session is ending ([`Step::Leave`] came, no
/// [`Step::Resume`] since).
pub(crate) fn ending() -> bool {
    ENDING.with(Cell::get)
}

/// Handles session message `msg` for `surface`, whose window is its own
/// top-level one when `top_level`; the message's result, `None` for other
/// messages.
pub(crate) fn message(
    surface: &Surface,
    top_level: bool,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<isize> {
    match step(msg, wparam)? {
        Step::Leave if holdable(lparam) && crate::quit_request::ask(surface, true) => {
            // FALSE: the app holds the session's end until it answers.
            Some(0)
        }
        Step::Leave => {
            ENDING.with(|e| e.set(true));
            crate::system::lifecycle_changed(surface);
            settle(surface);
            // TRUE: the session may end.
            Some(1)
        }
        Step::End => {
            // The engine stops (`Engine`'s drop): the quit listeners run,
            // its thread ends and the storage it held is written. A request
            // the app held is over (`quit_request::stopped`).
            surface.stop();
            if top_level {
                // SAFETY: posting to the surface's live window.
                let _ = unsafe {
                    PostMessageW(
                        Some(surface.hwnd()),
                        crate::window::WM_NSH_CLOSE,
                        WPARAM(0),
                        LPARAM(0),
                    )
                };
            }
            Some(0)
        }
        Step::Resume => {
            ENDING.with(|e| e.set(false));
            crate::system::lifecycle_changed(surface);
            Some(0)
        }
    }
}

/// Waits for the engine to run what is queued (the background state's
/// handlers), [`LEAVE_TIMEOUT`] at most.
fn settle(surface: &Surface) {
    let (tx, rx) = mpsc::channel();
    let mut running = false;
    surface.control(|c| {
        running = true;
        c.flush(move |_| {
            let _ = tx.send(());
        });
    });
    if running && rx.recv_timeout(LEAVE_TIMEOUT).is_err() {
        log::warn!(
            "the app did not settle in {} ms before the session ended",
            LEAVE_TIMEOUT.as_millis()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_messages_map_to_steps() {
        assert_eq!(step(WM_QUERYENDSESSION, WPARAM(0)), Some(Step::Leave));
        assert_eq!(step(WM_ENDSESSION, WPARAM(1)), Some(Step::End));
        assert_eq!(step(WM_ENDSESSION, WPARAM(0)), Some(Step::Resume));
        assert_eq!(
            step(windows::Win32::UI::WindowsAndMessaging::WM_CLOSE, WPARAM(0)),
            None
        );
    }

    #[test]
    fn only_signing_out_and_shutting_down_can_be_held() {
        use windows::Win32::UI::WindowsAndMessaging::ENDSESSION_LOGOFF;
        assert!(holdable(LPARAM(0)), "shutting down or restarting");
        assert!(holdable(LPARAM(ENDSESSION_LOGOFF as isize)), "signing out");
        assert!(
            !holdable(LPARAM(ENDSESSION_CLOSEAPP as isize)),
            "an installer"
        );
        assert!(
            !holdable(LPARAM((ENDSESSION_CRITICAL | ENDSESSION_LOGOFF) as isize)),
            "a critical end"
        );
    }

    #[test]
    fn a_held_session_end_keeps_the_app_running() {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        crate::quit_request::opt_in(&surface, true, true);
        let query = |lparam: u32| {
            message(
                &surface,
                true,
                WM_QUERYENDSESSION,
                WPARAM(0),
                LPARAM(lparam as isize),
            )
        };
        assert_eq!(query(0), Some(0), "refused while the app decides");
        assert!(!ending(), "the app keeps its state");
        crate::quit_request::answer(&surface);
        assert_eq!(
            query(ENDSESSION_CLOSEAPP),
            Some(1),
            "an installer goes ahead"
        );
        assert!(ending());
        message(&surface, true, WM_ENDSESSION, WPARAM(0), LPARAM(0));
        assert!(!ending());
    }
}
