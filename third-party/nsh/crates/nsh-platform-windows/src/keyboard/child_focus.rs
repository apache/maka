//! A renderer can move focus between child windows without the parent
//! receiving WM_SETFOCUS. Observe those changes on NSH's UI thread.

use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use rustc_hash::FxHashMap;
use windows::Win32::{
    Foundation::HWND,
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            EVENT_OBJECT_FOCUS, GUITHREADINFO, GetGUIThreadInfo, GetWindowThreadProcessId, IsChild,
            WINEVENT_OUTOFCONTEXT,
        },
    },
};

use crate::{
    surface::Surface,
    view::{NshView, WeakView},
};

struct Target {
    child: HWND,
    surface: Weak<Surface>,
    view: WeakView,
}

thread_local! {
    // Out-of-context callbacks run on the thread that installed the hook.
    static TARGETS: RefCell<FxHashMap<usize, Target>> = RefCell::default();
}

pub(crate) struct FocusWatch {
    hook: HWINEVENTHOOK,
}

impl FocusWatch {
    pub(crate) fn new(surface: &Rc<Surface>, view: &NshView, child: HWND) -> Option<Self> {
        let mut process = 0;
        // SAFETY: the output is a live local. Never install a desktop-wide hook.
        unsafe { GetWindowThreadProcessId(child, Some(&mut process)) };
        if process == 0 {
            return None;
        }
        // SAFETY: the callback lives for the process lifetime. Listen across
        // threads because descendants may belong to a separate renderer thread.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_FOCUS,
                EVENT_OBJECT_FOCUS,
                None,
                Some(focus_event),
                process,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.is_invalid() {
            return None;
        }
        let target = Target {
            child,
            surface: Rc::downgrade(surface),
            view: view.downgrade(),
        };
        TARGETS.with_borrow_mut(|targets| targets.insert(hook.0 as usize, target));
        Some(Self { hook })
    }
}

impl Drop for FocusWatch {
    fn drop(&mut self) {
        let _ = TARGETS.try_with(|targets| targets.borrow_mut().remove(&(self.hook.0 as usize)));
        // SAFETY: the component owns the registration on this UI thread.
        let _ = unsafe { UnhookWinEvent(self.hook) };
    }
}

unsafe extern "system" fn focus_event(
    hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _object: i32,
    _child: i32,
    thread: u32,
    _time: u32,
) {
    if hwnd.is_invalid() || thread == 0 {
        return;
    }
    let Some((child, surface, view)) = TARGETS.with_borrow(|targets| {
        let target = targets.get(&(hook.0 as usize))?;
        Some((
            target.child,
            target.surface.upgrade()?,
            target.view.upgrade()?,
        ))
    }) else {
        return;
    };
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: read-only window queries and a live output buffer. The event
    // may have been queued before focus moved to another control.
    unsafe {
        if (hwnd != child && !IsChild(child, hwnd).as_bool())
            || GetGUIThreadInfo(thread, &mut info).is_err()
            || info.hwndFocus != hwnd
        {
            return;
        }
    }
    let window = crate::app_window::window_of(&surface, &view);
    let _root = crate::app_window::enter(&surface, window);
    super::child_focused(&surface, &view);
}
