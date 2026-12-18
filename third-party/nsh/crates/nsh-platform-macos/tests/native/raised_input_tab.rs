//! Tab and Shift+Tab go through inputs under a scaled view in the order of
//! the views: a stop (`top`), ordinary and glass-backed fields, then a
//! scaled view holding a field (`line`), a text view (`area`) and a stop
//! (`beside`), then a stop (`after`). The scale raises the inputs' pads
//! out of the scaled view to its parent (`place_pad`), so in AppKit's view
//! tree the editors no longer sit before `beside`. Read from the window's
//! first responder in a real `AppView`, Tab sent as AppKit sends the key.
//!
//! `NSH_RAISED_INPUT_TAB_CHECK_ONLY=1` runs this check alone.
use std::time::{Duration, Instant};

use nsh_base::input;
use nsh_core::{GlassEffect, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{
        MainThreadMarker, MainThreadOnly, Message, msg_send,
        rc::Retained,
        runtime::{AnyClass, NSObjectProtocol},
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags,
        NSEventType, NSTextField, NSTextView, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSSize, NSString},
};

/// The stops that are views, read from the first responder's ancestors.
const STOPS: [&str; 3] = ["top", "beside", "after"];

#[component]
fn Page() -> impl IntoElement {
    let stop = |id| {
        view()
            .test_id(id)
            .w(px(120.0))
            .h(px(28.0))
            .on_press(|| {})
            .child(text(id))
    };
    let field = |id: &'static str| {
        input()
            .test_id(id)
            .default_value(id)
            .w(px(200.0))
            .h(px(28.0))
    };
    view()
        .size_full()
        .p(px(12.0))
        .gap(px(6.0))
        .child(stop("top"))
        .child(field("plain"))
        .child(field("glass").glass_effect(GlassEffect::Regular))
        .child(
            view()
                .gap(px(6.0))
                .origin_top_left()
                .scale(1.05)
                .child(field("line").p(px(6.0)))
                .child(
                    input()
                        .test_id("area")
                        .multiline(true)
                        .w(px(200.0))
                        .h(px(44.0))
                        .p(px(6.0)),
                )
                .child(stop("beside")),
        )
        .child(stop("after"))
}

fn find(view: &NSView, matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    if matches(view) {
        return Some(view.retain());
    }
    view.subviews()
        .iter()
        .find_map(|child| find(&child, matches))
}

/// Find a field by its initial value even when its pad was raised out of its input.
fn line(root: &NSView, name: &str) -> Option<Retained<NSTextField>> {
    find(root, &|v| {
        v.downcast_ref::<NSTextField>()
            .is_some_and(|f| f.stringValue().to_string() == name)
            && !v.isHiddenOrHasHiddenAncestor()
    })?
    .downcast::<NSTextField>()
    .ok()
}

/// The multiline input's text view: the only one that is not a field
/// editor.
fn area(root: &NSView) -> Option<Retained<NSTextView>> {
    find(root, &|v| {
        v.downcast_ref::<NSTextView>()
            .is_some_and(|t| !t.isFieldEditor())
            && !v.isHiddenOrHasHiddenAncestor()
    })?
    .downcast::<NSTextView>()
    .ok()
}

/// What has the keyboard focus: an input whose editor is the first
/// responder, or the stop holding it.
fn focused(window: &NSWindow, root: &NSView) -> Option<&'static str> {
    let responder = window.firstResponder()?;
    let is = |view: &NSView| {
        std::ptr::eq(
            view as *const _ as *const (),
            &*responder as *const _ as *const (),
        )
    };
    for name in ["plain", "glass", "line"] {
        if line(root, name)
            .and_then(|f| f.currentEditor())
            .is_some_and(|editor| is(&editor))
        {
            return Some(name);
        }
    }
    if area(root).is_some_and(|t| is(&t)) {
        return Some("area");
    }
    let mut at = responder.downcast::<NSView>().ok();
    while let Some(view) = at {
        if let Some(id) = view.accessibilityIdentifier().map(|s| s.to_string())
            && let Some(id) = STOPS.into_iter().find(|i| *i == id)
        {
            return Some(id);
        }
        // SAFETY: a plain getter of the view tree, on the main thread.
        at = unsafe { view.superview() };
    }
    None
}

/// Tab (or Shift+Tab), sent to the window as AppKit sends the key.
fn tab(window: &NSWindow, backward: bool) {
    let (flags, chars) = if backward {
        (NSEventModifierFlags::Shift, "\u{19}")
    } else {
        (NSEventModifierFlags::empty(), "\t")
    };
    let chars = NSString::from_str(chars);
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::new(0.0, 0.0),
            flags,
            NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            &chars,
            &chars,
            false,
            48,
        )
        .expect("a key event");
        window.sendEvent(&event);
    }
}

fn pump(ms: u64) {
    NSRunLoop::currentRunLoop()
        .runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(ms as f64 / 1000.0));
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        pump(5);
    }
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    // SAFETY: a plain titled window, released by its owner.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(320.0, 280.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the retained window owns its lifetime after close.
    unsafe { window.setReleasedWhenClosed(false) };
    let view = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (320, 280),
            ..Default::default()
        },
    );
    let root = view.view();
    window.setContentView(Some(&root));
    view.load(platform::App::Rust(platform::Root::of::<Page>()));
    window.makeKeyAndOrderFront(None);
    let stop = |id: &str| {
        find(&root, &|v| {
            v.accessibilityIdentifier()
                .is_some_and(|s| s.to_string() == id)
        })
    };
    until("the page mounts", || {
        stop("after").is_some() && line(&root, "line").is_some() && area(&root).is_some()
    });
    pump(100);

    for id in ["plain", "glass", "line"] {
        let input = stop(id).expect("input");
        let mut pad = Retained::into_super(Retained::into_super(line(&root, id).expect("field")));
        while pad.class().name().to_bytes() != b"NshInputPad" {
            // SAFETY: the field is mounted in its input pad.
            pad = unsafe { pad.superview() }.expect("input pad");
        }
        // SAFETY: the mounted pad has a parent.
        let parent = unsafe { pad.superview() }.expect("pad parent");
        if id == "line" {
            assert!(
                !pad.isDescendantOf(&input),
                "scaled field's pad must be raised"
            );
        } else if id == "glass"
            && let Some(class) = AnyClass::get(c"NSGlassEffectView")
        {
            let effect = find(&input, &|v| v.isKindOfClass(class)).expect("glass effect");
            // SAFETY: the available NSGlassEffectView hosts this input's clipped content.
            let content: Retained<NSView> = unsafe { msg_send![&*effect, contentView] };
            assert_eq!(parent, content);
        } else {
            assert_eq!(parent, input);
        }
    }

    let step = |backward: bool, to: &str| {
        tab(&window, backward);
        until(
            &format!(
                "{}Tab reaching {to} (focus on {:?})",
                if backward { "Shift+" } else { "" },
                focused(&window, &root)
            ),
            || focused(&window, &root) == Some(to),
        );
    };

    let top = stop("top").unwrap();
    assert!(window.makeFirstResponder(Some(&top)));
    until("the first stop takes the focus", || {
        focused(&window, &root) == Some("top")
    });
    for to in ["plain", "glass", "line", "area", "beside", "after", "top"] {
        step(false, to);
    }
    for to in ["after", "beside", "area", "line", "glass", "plain", "top"] {
        step(true, to);
    }

    window.close();
    println!("raised input tab: ok");
}
