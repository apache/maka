//! Running an app with nothing of it on the screen (the development host's
//! `--headless`, `nsh test --target windows --headless`).
//!
//! The windows are real, visible ones to Windows and to the app; DWM
//! composites them and keeps them off the screen (`DWMWA_CLOAK`), as it does
//! the windows of another virtual desktop, and leaves them out of the
//! taskbar and Alt+Tab. So they draw, answer input and have their pictures
//! taken as shown ones do, which hidden, minimized or off-screen windows
//! do not.
//!
//! The system opens windows of its own for an app (message boxes, menus,
//! tooltips, file dialogs), so a hook cloaks every top-level window of a
//! thread as it is made and before it shows ([`cover_thread`]), rather than
//! the places that open them.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        CWPSTRUCT, CallNextHookEx, GWL_STYLE, GetWindowLongPtrW, HC_ACTION, HHOOK, SWP_SHOWWINDOW,
        SetWindowsHookExW, UnhookWindowsHookEx, WH_CALLWNDPROC, WINDOWPOS, WM_CREATE,
        WM_SHOWWINDOW, WM_WINDOWPOSCHANGING, WS_CHILD,
    },
};

static HEADLESS: AtomicBool = AtomicBool::new(false);

/// Whether the app runs headless ([`enable`]).
pub(crate) fn is_enabled() -> bool {
    HEADLESS.load(Ordering::Relaxed)
}

/// Runs the app headless from now on: called once, on the UI thread, before
/// its first window.
pub(crate) fn enable() {
    HEADLESS.store(true, Ordering::Relaxed);
    // The thread's windows stay covered for as long as it runs.
    std::mem::forget(cover_thread());
}

/// Cloaks the windows a thread opens, until dropped.
#[must_use]
pub(crate) struct Cover(HHOOK);

impl Drop for Cover {
    fn drop(&mut self) {
        // SAFETY: the hook this value set, removed once.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

/// Cloaks every top-level window the calling thread opens until the result
/// is dropped, when the app runs headless.
pub(crate) fn cover_thread() -> Option<Cover> {
    if !is_enabled() {
        return None;
    }
    // SAFETY: a hook of this thread only, whose procedure is in this
    // program, as a hook without a module requires.
    match unsafe { SetWindowsHookExW(WH_CALLWNDPROC, Some(sent), None, GetCurrentThreadId()) } {
        Ok(hook) => Some(Cover(hook)),
        Err(err) => {
            log::error!("a window may show although the app runs headless: {err}");
            None
        }
    }
}

/// Sees a message before the window it is sent to does.
unsafe extern "system" fn sent(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: the message's description, as the hook documents.
        let sent = unsafe { &*(lparam.0 as *const CWPSTRUCT) };
        let opens = match sent.message {
            WM_CREATE => true,
            WM_SHOWWINDOW => sent.wParam.0 != 0,
            // SAFETY: what this message carries.
            WM_WINDOWPOSCHANGING => unsafe { (sent.lParam.0 as *const WINDOWPOS).as_ref() }
                .is_some_and(|to| to.flags.contains(SWP_SHOWWINDOW)),
            _ => false,
        };
        if opens && is_top_level(sent.hwnd) {
            crate::window::set_cloaked(sent.hwnd, true);
        }
    }
    // SAFETY: passes the message on, as every hook does.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn is_top_level(hwnd: HWND) -> bool {
    // SAFETY: a query on a live window.
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
    style as u32 & WS_CHILD.0 == 0
}

#[cfg(test)]
mod tests {
    use windows::{
        Win32::{
            Graphics::Dwm::{DWM_CLOAKED_APP, DWMWA_CLOAKED, DwmGetWindowAttribute},
            UI::WindowsAndMessaging::{
                CW_USEDEFAULT, CreateWindowExW, DestroyWindow, IsWindowVisible, SW_SHOWNOACTIVATE,
                ShowWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
            },
        },
        core::w,
    };

    use super::*;

    fn cloaked(hwnd: HWND) -> u32 {
        let mut cloaked = 0u32;
        // SAFETY: the attribute is written into a local of its size.
        unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            )
        }
        .unwrap();
        cloaked
    }

    /// A window the system makes (no class of NSH's) is cloaked from its
    /// creation on, still a visible window, and shown ones stay so. A
    /// process of its own: the mode is the process's.
    #[test]
    fn a_headless_threads_windows_are_cloaked() {
        const ALONE: &str = "NSH_HEADLESS_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let alone = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args([
                    "--exact",
                    "headless::tests::a_headless_threads_windows_are_cloaked",
                ])
                .env(ALONE, "1")
                .output()
                .expect("the test's own process");
            let report = String::from_utf8_lossy(&alone.stdout);
            assert!(
                alone.status.success() && report.contains(" 1 passed;"),
                "alone: {}\n{report}",
                alone.status
            );
            return;
        }
        enable();
        // SAFETY: a window of a system class, destroyed below.
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("headless"),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                200,
                100,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            assert_eq!(cloaked(hwnd) & DWM_CLOAKED_APP, DWM_CLOAKED_APP);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            assert!(IsWindowVisible(hwnd).as_bool());
            assert_eq!(cloaked(hwnd) & DWM_CLOAKED_APP, DWM_CLOAKED_APP);
            // What shows a window on its own (`show_main`) does not either.
            crate::window::set_cloaked(hwnd, false);
            assert_eq!(cloaked(hwnd) & DWM_CLOAKED_APP, DWM_CLOAKED_APP);
            DestroyWindow(hwnd).unwrap();
        }
    }
}
