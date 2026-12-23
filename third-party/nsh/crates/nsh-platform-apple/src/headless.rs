//! Running an AppKit app with nothing of it on the screen (the development
//! hosts' `--headless`, `nsh test --target macos --headless`).
//!
//! The windows are real and ordered in, at window levels below the desktop
//! picture: the window server composites them as it does any window (blur
//! and glass, filters, video, web views), their display links fire, and
//! pictures of them are the ones a user would see, but the desktop picture
//! covers them. The alternatives lose one of these: a window that is not
//! ordered in, or lies off every screen, gets no display link, and one with
//! no alpha has a clear picture.
//!
//! AppKit opens windows of its own for an app (alerts, menus, file panels,
//! tooltips), so the levels are kept where every window passes, in
//! `NSWindow`'s own methods, rather than where the backend makes windows.
//! Full screen is a space of its own, which the user's screen would switch
//! to, so a headless window only fills its screen and says it is in it.
//! Only an app that called [`enable`] has them replaced.

use std::{sync::OnceLock, time::Duration};

use dispatch2::{DispatchQueue, DispatchTime, MainThreadBound};
use objc2::{
    ClassType, MainThreadMarker, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, Imp, Sel},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationOcclusionState, NSScreen, NSWindow,
    NSWindowDidEnterFullScreenNotification, NSWindowDidExitFullScreenNotification, NSWindowLevel,
    NSWindowOcclusionState, NSWindowStyleMask, NSWindowWillEnterFullScreenNotification,
    NSWindowWillExitFullScreenNotification,
};
use objc2_core_graphics::{
    CGWindowLevelForKey, CGWindowLevelKey, kCGDockWindowLevel, kCGMainMenuWindowLevel,
};
use objc2_foundation::{
    NSActivityOptions, NSInteger, NSNotificationCenter, NSNotificationName, NSProcessInfo, NSRect,
    NSString, NSUInteger, NSValue,
};

/// The levels headless windows have, from the lowest up, each with the
/// lowest level of a visible app's it stands for. They keep the order of
/// windows of different kinds (a menu over a floating window over a normal
/// one); within one, windows are ordered as always. There is room for 19
/// levels below the desktop picture's.
const BANDS: [NSWindowLevel; 9] = [
    NSWindowLevel::MIN,
    // Normal windows.
    0,
    // Floating windows.
    1,
    // Modal panels.
    8,
    // The Dock's.
    kCGDockWindowLevel as NSWindowLevel,
    kCGDockWindowLevel as NSWindowLevel + 1,
    // Above the menu bar (its own level included in the band before).
    kCGMainMenuWindowLevel as NSWindowLevel + 1,
    // Popup menus.
    101,
    // Screen savers' and up.
    1000,
];

/// The methods' own implementations, called by the ones in their place.
struct Originals {
    init: Imp,
    set_level: Imp,
    order: Imp,
    order_front_regardless: Imp,
    occlusion: Imp,
    app_occlusion: Imp,
    style: Imp,
    set_style: Imp,
}

static ORIGINALS: OnceLock<Originals> = OnceLock::new();

/// Whether the app runs headless ([`enable`]).
pub fn is_enabled() -> bool {
    ORIGINALS.get().is_some()
}

/// Runs the app headless from now on: called once, before its first window.
pub fn enable(_mtm: MainThreadMarker) {
    ORIGINALS.get_or_init(|| {
        let window = NSWindow::class();
        let app = NSApplication::class();
        // SAFETY: the implementations are functions of the methods'
        // signatures, which call the originals for what they change. The
        // main thread replaces them before any window exists, and nothing
        // calls one before `get_or_init` returns: they run on this thread.
        unsafe {
            Originals {
                init: replace(
                    window,
                    sel!(initWithContentRect:styleMask:backing:defer:),
                    std::mem::transmute::<InitFn, Imp>(init),
                ),
                set_level: replace(
                    window,
                    sel!(setLevel:),
                    std::mem::transmute::<SetLevelFn, Imp>(set_level),
                ),
                order: replace(
                    window,
                    sel!(orderWindow:relativeTo:),
                    std::mem::transmute::<OrderFn, Imp>(order),
                ),
                order_front_regardless: replace(
                    window,
                    sel!(orderFrontRegardless),
                    std::mem::transmute::<PlainFn, Imp>(order_front_regardless),
                ),
                occlusion: replace(
                    window,
                    sel!(occlusionState),
                    std::mem::transmute::<StateFn, Imp>(occlusion_state),
                ),
                app_occlusion: replace(
                    app,
                    sel!(occlusionState),
                    std::mem::transmute::<StateFn, Imp>(app_occlusion_state),
                ),
                style: {
                    replace(
                        window,
                        sel!(toggleFullScreen:),
                        std::mem::transmute::<ActionFn, Imp>(toggle_full_screen),
                    );
                    replace(
                        window,
                        sel!(styleMask),
                        std::mem::transmute::<StateFn, Imp>(style_mask),
                    )
                },
                set_style: replace(
                    window,
                    sel!(setStyleMask:),
                    std::mem::transmute::<SetStateFn, Imp>(set_style_mask),
                ),
            }
        }
    });
    // No App Nap: the system slows the timers of an app nobody sees.
    let activity = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
        NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
        &NSString::from_str("a headless app runs as a visible one"),
    );
    // For as long as the process runs.
    std::mem::forget(activity);
}

/// Ends this process when the one that started it ends, however it does: a
/// development host nobody sees must not outlive the command that started
/// it. A packaged app's parent is the system.
pub fn quit_with_parent() {
    // SAFETY: plain system calls; the event is a local the calls only read
    // and write while they run.
    std::thread::spawn(|| unsafe {
        let parent = libc::getppid();
        let queue = libc::kqueue();
        let mut event: libc::kevent = std::mem::zeroed();
        event.ident = parent as usize;
        event.filter = libc::EVFILT_PROC;
        event.flags = libc::EV_ADD | libc::EV_ONESHOT;
        event.fflags = libc::NOTE_EXIT;
        let added = libc::kevent(queue, &event, 1, std::ptr::null_mut(), 0, std::ptr::null());
        // One that ended before the event was added is this one's no more.
        if added == 0 && libc::getppid() == parent {
            while libc::kevent(queue, std::ptr::null(), 0, &mut event, 1, std::ptr::null()) < 1 {
                if *libc::__error() != libc::EINTR {
                    return;
                }
            }
        }
        std::process::exit(0);
    });
}

/// The level of a visible app's window that headless level `level` stands
/// for (the lowest of its kind); any other level is itself. What depends on
/// a window's level (how close to the Dock its overlays come) reads it
/// through this.
pub fn shown_level(level: NSWindowLevel) -> NSWindowLevel {
    if !is_enabled() {
        return level;
    }
    let band = level.saturating_sub(lowest() + 1);
    usize::try_from(band)
        .ok()
        .and_then(|band| BANDS.get(band))
        .copied()
        .unwrap_or(level)
}

/// The level below every window's.
fn lowest() -> NSWindowLevel {
    CGWindowLevelForKey(CGWindowLevelKey::MinimumWindowLevelKey) as NSWindowLevel
}

/// The headless level a window that asks for `level` gets, `lowest` being
/// the level below every window's: one below the desktop picture's.
fn hidden_level(level: NSWindowLevel, lowest: NSWindowLevel) -> NSWindowLevel {
    let highest = lowest + BANDS.len() as NSWindowLevel;
    if level <= highest {
        // A headless one already.
        return level;
    }
    let band = BANDS.partition_point(|&from| from <= level) - 1;
    lowest + 1 + band as NSWindowLevel
}

type InitFn = unsafe extern "C-unwind" fn(
    *mut AnyObject,
    Sel,
    NSRect,
    NSUInteger,
    NSUInteger,
    Bool,
) -> *mut AnyObject;
type SetLevelFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, NSWindowLevel);
type OrderFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, NSInteger, NSInteger);
type PlainFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel);
type ActionFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject);
type StateFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> NSUInteger;
type SetStateFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, NSUInteger);

/// Puts `new` in the place of `class`'s method `selector`; returns the
/// implementation it had.
///
/// # Safety
///
/// `new` has the method's signature and keeps its contract.
unsafe fn replace(class: &'static objc2::runtime::AnyClass, selector: Sel, new: Imp) -> Imp {
    let method = class
        .instance_method(selector)
        .expect("AppKit has the method");
    // SAFETY: the caller's.
    unsafe { method.set_implementation(new) }
}

/// The original implementations. Set whenever one of the functions below
/// runs: [`enable`] puts them in place and stores these on the main thread,
/// where AppKit calls them.
fn originals() -> &'static Originals {
    ORIGINALS.get().expect("set as the methods are replaced")
}

unsafe extern "C-unwind" fn init(
    this: *mut AnyObject,
    sel: Sel,
    rect: NSRect,
    style: NSUInteger,
    backing: NSUInteger,
    defer: Bool,
) -> *mut AnyObject {
    // SAFETY: the original initializer with the arguments it was sent; a
    // new window, when it makes one, takes messages.
    unsafe {
        let original: InitFn = std::mem::transmute(originals().init);
        let window = original(this, sel, rect, style, backing, defer);
        if !window.is_null() {
            let level: NSWindowLevel = msg_send![window, level];
            let _: () = msg_send![window, setLevel: level];
        }
        window
    }
}

unsafe extern "C-unwind" fn set_level(this: *mut AnyObject, sel: Sel, level: NSWindowLevel) {
    // SAFETY: the original method with a level of its type.
    unsafe {
        let original: SetLevelFn = std::mem::transmute(originals().set_level);
        original(this, sel, hidden_level(level, lowest()));
    }
}

unsafe extern "C-unwind" fn order(
    this: *mut AnyObject,
    sel: Sel,
    place: NSInteger,
    other: NSInteger,
) {
    // SAFETY: the original method with the arguments it was sent.
    unsafe {
        keep_below(this);
        let original: OrderFn = std::mem::transmute(originals().order);
        original(this, sel, place, other);
    }
}

unsafe extern "C-unwind" fn order_front_regardless(this: *mut AnyObject, sel: Sel) {
    // SAFETY: the original method, which takes no arguments.
    unsafe {
        keep_below(this);
        let original: PlainFn = std::mem::transmute(originals().order_front_regardless);
        original(this, sel);
    }
}

/// Gives a window its headless level before it is ordered in: AppKit sets
/// the levels of some of its own without `setLevel:`.
///
/// # Safety
///
/// `window` is a live `NSWindow`.
unsafe fn keep_below(window: *mut AnyObject) {
    // SAFETY: the caller's.
    unsafe {
        let level: NSWindowLevel = msg_send![window, level];
        if level != hidden_level(level, lowest()) {
            let _: () = msg_send![window, setLevel: level];
        }
    }
}

/// A window ordered in shows, as far as the app can tell.
unsafe extern "C-unwind" fn occlusion_state(this: *mut AnyObject, sel: Sel) -> NSUInteger {
    // SAFETY: the original method, and a getter of the window.
    unsafe {
        let original: StateFn = std::mem::transmute(originals().occlusion);
        let state = original(this, sel);
        let ordered_in: bool = msg_send![this, isVisible];
        if ordered_in {
            state | NSWindowOcclusionState::Visible.0
        } else {
            state
        }
    }
}

/// So does the app.
unsafe extern "C-unwind" fn app_occlusion_state(this: *mut AnyObject, sel: Sel) -> NSUInteger {
    // SAFETY: the original method.
    unsafe {
        let original: StateFn = std::mem::transmute(originals().app_occlusion);
        original(this, sel) | NSApplicationOcclusionState::Visible.0
    }
}

/// The key of the frame a window in full screen returns to (an `NSValue`
/// associated with it): the static's address.
static FULL_SCREEN: u8 = 0;

/// The key of the value a window has while it goes in or out.
static CHANGING: u8 = 0;

/// How long it goes in or out: AppKit's animation takes longer, but an app
/// sees the mode in between there too.
const TRANSITION: Duration = Duration::from_millis(200);

/// Takes a window into full screen or out of it without a space, with the
/// notifications AppKit posts as it begins and ends. Ignored in between, as
/// AppKit does.
unsafe extern "C-unwind" fn toggle_full_screen(
    this: *mut AnyObject,
    _sel: Sel,
    _sender: *mut AnyObject,
) {
    // SAFETY: the receiver is a live window, on the main thread as AppKit
    // requires of its windows.
    let (Some(window), Some(mtm)) = (
        unsafe { Retained::retain(this.cast::<NSWindow>()) },
        MainThreadMarker::new(),
    ) else {
        return;
    };
    let key = (&raw const FULL_SCREEN).cast();
    let changing = || (&raw const CHANGING).cast();
    // SAFETY: a query on a live object, and a value it keeps while it lives.
    unsafe {
        if !objc2::ffi::objc_getAssociatedObject(this, changing()).is_null() {
            return;
        }
        objc2::ffi::objc_setAssociatedObject(
            this,
            changing(),
            this.cast(),
            objc2::ffi::OBJC_ASSOCIATION_ASSIGN,
        );
    }
    // SAFETY: the value this function associates, read back.
    let returns_to = unsafe {
        objc2::ffi::objc_getAssociatedObject(this, key)
            .cast::<NSValue>()
            .as_ref()
            .map(|value| value.get::<NSRect>())
    };
    let post = |name: &NSNotificationName, window: &NSWindow| {
        // SAFETY: AppKit's own notification, with its object.
        unsafe {
            NSNotificationCenter::defaultCenter().postNotificationName_object(name, Some(window));
        }
    };
    let enters = returns_to.is_none();
    // SAFETY: AppKit's names are set from its load on.
    post(
        unsafe {
            if enters {
                NSWindowWillEnterFullScreenNotification
            } else {
                NSWindowWillExitFullScreenNotification
            }
        },
        &window,
    );
    let (frame, saved) = match returns_to {
        Some(frame) => (frame, None),
        None => {
            let screen = window.screen().or_else(|| NSScreen::mainScreen(mtm));
            let frame = screen.map_or(window.frame(), |screen| screen.frame());
            // SAFETY: a plain structure the value copies.
            (frame, Some(NSValue::new(window.frame())))
        }
    };
    // SAFETY: the window keeps the value for as long as it lives.
    unsafe {
        objc2::ffi::objc_setAssociatedObject(
            this,
            key,
            saved.as_ref().map_or(std::ptr::null_mut(), |v| {
                Retained::as_ptr(v).cast_mut().cast()
            }),
            objc2::ffi::OBJC_ASSOCIATION_RETAIN,
        );
    }
    window.setFrame_display(frame, true);
    let window = MainThreadBound::new(window, mtm);
    let end = move || {
        if let Some(mtm) = MainThreadMarker::new() {
            // SAFETY: as above; the window is kept until here.
            unsafe {
                objc2::ffi::objc_setAssociatedObject(
                    Retained::as_ptr(window.get(mtm)).cast_mut().cast(),
                    changing(),
                    std::ptr::null_mut(),
                    objc2::ffi::OBJC_ASSOCIATION_ASSIGN,
                );
            }
            // SAFETY: as above.
            let did = unsafe {
                if enters {
                    NSWindowDidEnterFullScreenNotification
                } else {
                    NSWindowDidExitFullScreenNotification
                }
            };
            post(did, window.get(mtm));
        }
    };
    let at = DispatchTime::try_from(TRANSITION).unwrap_or(DispatchTime::NOW);
    if DispatchQueue::main().after(at, end).is_err() {
        log::error!("a headless window stays on its way into full screen");
    }
}

/// Whether a headless window is in full screen.
fn in_full_screen(window: *mut AnyObject) -> bool {
    // SAFETY: a query on a live object.
    unsafe {
        !objc2::ffi::objc_getAssociatedObject(window, (&raw const FULL_SCREEN).cast()).is_null()
    }
}

/// A window's style says it is in full screen.
unsafe extern "C-unwind" fn style_mask(this: *mut AnyObject, sel: Sel) -> NSUInteger {
    // SAFETY: the original method.
    let style = unsafe {
        let original: StateFn = std::mem::transmute(originals().style);
        original(this, sel)
    };
    if in_full_screen(this) {
        style | NSWindowStyleMask::FullScreen.0
    } else {
        style
    }
}

/// A style made from the one read back: AppKit takes full screen's bit only
/// from its own transitions.
unsafe extern "C-unwind" fn set_style_mask(this: *mut AnyObject, sel: Sel, style: NSUInteger) {
    // SAFETY: the original method with a style of its type.
    unsafe {
        let original: SetStateFn = std::mem::transmute(originals().set_style);
        original(this, sel, style & !NSWindowStyleMask::FullScreen.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOWEST: NSWindowLevel = -2_147_483_647;
    /// The desktop picture's (`kCGDesktopWindowLevel`).
    const DESKTOP: NSWindowLevel = LOWEST + 20;

    #[test]
    fn headless_levels_are_below_the_desktop_picture_in_the_order_asked() {
        let asked = [
            -1,
            0,
            3,
            8,
            20,
            21,
            25,
            101,
            1000,
            i32::MAX as NSWindowLevel,
        ];
        let got: Vec<_> = asked.iter().map(|&l| hidden_level(l, LOWEST)).collect();
        assert!(got.iter().all(|&l| LOWEST < l && l < DESKTOP), "{got:?}");
        assert!(got.is_sorted(), "{got:?}");
        assert!(got[1] < got[2] && got[2] < got[3] && got[6] < got[7]);
    }

    #[test]
    fn a_headless_level_stays_as_it_is() {
        for level in [0, 3, 101] {
            let once = hidden_level(level, LOWEST);
            assert_eq!(hidden_level(once, LOWEST), once);
        }
    }

    #[test]
    fn the_real_desktop_picture_leaves_room() {
        let desktop = CGWindowLevelForKey(CGWindowLevelKey::DesktopWindowLevelKey) as NSWindowLevel;
        assert!(lowest() + (BANDS.len() as NSWindowLevel) < desktop);
    }
}
