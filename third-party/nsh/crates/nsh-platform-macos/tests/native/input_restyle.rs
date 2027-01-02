//! #3028: restyling a focused single-line input (a new placeholder, a new
//! text color as a color scheme switch brings) must not report a blur. AppKit
//! ends editing and starts it again in the same field for a new placeholder;
//! the field keeps the focus, typing still goes into it, and the blur comes
//! once the focus really leaves. Read from a real `AppView` in a window.
//!
//! `NSH_INPUT_RESTYLE_CHECK_ONLY=1` runs this check alone.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_base::input;
use nsh_core::{LineHeight, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSScrollView, NSTextField,
        NSTextInputClient, NSTextView, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRange, NSRect, NSRunLoop, NSSize, NSString},
};

/// The fixture's style step: 0 first, 1 a new placeholder, 2 a new color.
static STEP: AtomicU8 = AtomicU8::new(0);
/// Focus and blur events, in order, as `focus a` / `blur a`.
static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn note(event: String) {
    EVENTS.lock().unwrap().push(event);
}

#[component]
fn Page() -> impl IntoElement {
    let step = signal(STEP.load(Ordering::SeqCst));
    let val = signal(String::new());
    let stale_val = signal(String::new());
    let log = signal(String::new());
    set_interval(Duration::from_millis(5), move || {
        let now = STEP.load(Ordering::SeqCst);
        if step.get_untracked() != now {
            step.set(now);
            if now == 3 {
                nsh_core::i18n::set_locale(nsh_core::platform::Locale::parse("ja"));
            } else if now == 4 {
                val.set(String::new());
            } else if now == 6 {
                stale_val.set("stale".to_owned());
            }
        }
        let now = EVENTS.lock().unwrap().join(", ");
        if log.get_untracked() != now {
            log.set(now);
        }
    });
    let field = |id: &'static str| {
        input()
            .test_id(id)
            .w(px(240.0))
            .h(px(32.0))
            .p(px(6.0))
            .on_focus(move || note(format!("focus {id}")))
            .on_blur(move || note(format!("blur {id}")))
    };
    view()
        .size_full()
        .p(px(24.0))
        .gap(px(12.0))
        .child(
            field("a")
                .value(move || val.get())
                .on_change(move |text: &str| val.set(text.to_owned()))
                .placeholder(move || {
                    if step.get() == 0 {
                        "first hint".to_owned()
                    } else {
                        "second hint".to_owned()
                    }
                })
                .text_color(move || {
                    if step.get() >= 2 {
                        AdaptiveColor::from(rgb(0x2563eb))
                    } else {
                        AdaptiveColor::from(rgb(0x111111))
                    }
                }),
        )
        .child(field("b"))
        .child(
            input()
                .test_id("area")
                .multiline(true)
                .w(px(240.0))
                .h(px(64.0))
                .p(px(6.0))
                .placeholder(move || {
                    if step.get() >= 5 {
                        "area second".to_owned()
                    } else {
                        "area first".to_owned()
                    }
                })
                .line_height(move || {
                    LineHeight::Points(px(if step.get() >= 5 { 26.0 } else { 20.0 }))
                })
                .text_color(move || {
                    if step.get() >= 5 {
                        AdaptiveColor::from(rgb(0x2563eb))
                    } else {
                        AdaptiveColor::from(rgb(0x111111))
                    }
                })
                .selected_range(move || if step.get() >= 5 { (0, 0) } else { (1, 1) }),
        )
        .child(
            input()
                .test_id("area_stale")
                .multiline(true)
                .w(px(240.0))
                .h(px(48.0))
                .p(px(6.0))
                .placeholder("default color hint")
                .value(move || stale_val.get())
                .text_color(move || {
                    if step.get() >= 6 {
                        AdaptiveColor::from(rgb(0x2563eb))
                    } else {
                        AdaptiveColor::from(rgb(0x111111))
                    }
                })
                .selected_range(move || if step.get() >= 6 { (0, 0) } else { (1, 1) }),
        )
        .child(text(move || format!("events: {}", log.get())).text_color(rgb(0x111111)))
}

fn find(view: &NSView, matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    if matches(view) {
        return Some(view.retain());
    }
    view.subviews()
        .iter()
        .find_map(|child| find(&child, matches))
}

fn field(root: &NSView, id: &str) -> Option<Retained<NSTextField>> {
    let input = find(root, &|v| {
        v.accessibilityIdentifier()
            .is_some_and(|s| s.to_string() == id)
    })?;
    find(&input, &|v| {
        v.downcast_ref::<NSTextField>().is_some() && !v.isHiddenOrHasHiddenAncestor()
    })?
    .downcast::<NSTextField>()
    .ok()
}

fn area(root: &NSView, id: &str) -> Option<Retained<NSTextView>> {
    let input = find(root, &|v| {
        v.accessibilityIdentifier()
            .is_some_and(|s| s.to_string() == id)
    })?;
    let scroller = find(&input, &|v| v.downcast_ref::<NSScrollView>().is_some())?
        .downcast::<NSScrollView>()
        .ok()?;
    scroller.documentView()?.downcast::<NSTextView>().ok()
}

fn settle() {
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.05));
}

/// Runs the loop until `done`, failing with `what` after a few seconds.
fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        settle();
    }
}

/// With `NSH_INPUT_RESTYLE_SHOTS` set to a path prefix outside the
/// repository, writes the window's content as `<prefix>-<name>.png`.
fn shot(root: &NSView, name: &str) {
    let Some(prefix) = std::env::var_os("NSH_INPUT_RESTYLE_SHOTS") else {
        return;
    };
    use platform::{
        objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRepPropertyKey},
        objc2_foundation::NSDictionary,
    };
    let rep = root
        .bitmapImageRepForCachingDisplayInRect(root.bounds())
        .unwrap();
    root.cacheDisplayInRect_toBitmapImageRep(root.bounds(), &rep);
    let properties =
        NSDictionary::<NSBitmapImageRepPropertyKey, platform::objc2::runtime::AnyObject>::new();
    // SAFETY: an empty property dictionary is valid for PNG.
    let bytes =
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties) }
            .unwrap();
    std::fs::write(
        format!("{}-{name}.png", std::path::Path::new(&prefix).display()),
        bytes.to_vec(),
    )
    .unwrap();
}

fn events() -> Vec<String> {
    EVENTS.lock().unwrap().clone()
}

/// Types `text` at the end of the field's editor, as a key press inserts.
fn type_into(field: &NSTextField, text: &str) {
    let editor = field
        .currentEditor()
        .expect("the field is not being edited")
        .downcast::<NSTextView>()
        .unwrap();
    let end = editor.string().length();
    editor.setSelectedRange(NSRange::new(end, 0));
    // SAFETY: NSTextInputClient insertion on the active field editor.
    let _: () = unsafe {
        msg_send![&*editor, insertText: &*NSString::from_str(text), replacementRange: NSRange::new(isize::MAX as usize, 0)]
    };
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    // SAFETY: window creation and ownership on the main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(400.0, 200.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: retained here through close.
    unsafe { window.setReleasedWhenClosed(false) };
    let surface = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (400, 200),
            ..Default::default()
        },
    );
    let root = surface.view();
    window.setContentView(Some(&root));
    STEP.store(0, Ordering::SeqCst);
    EVENTS.lock().unwrap().clear();
    surface.load(platform::App::Rust(platform::Root::of::<Page>()));
    window.makeKeyAndOrderFront(None);
    app.activate();
    until("inputs did not mount", || field(&root, "b").is_some());
    let a = field(&root, "a").unwrap();
    let b = field(&root, "b").unwrap();

    assert!(window.makeFirstResponder(Some(&a)));
    until("no focus a", || events() == ["focus a"]);

    // The field is empty, so its placeholder shows: AppKit restarts
    // editing for a new one only then.
    let editing = |field: &NSTextField| {
        field
            .currentEditor()
            .expect("the field is not being edited")
            .downcast::<NSTextView>()
            .unwrap()
    };

    // A new placeholder, then a new text color, while `a` is edited.
    for (step, what) in [(1, "placeholder"), (2, "text color")] {
        STEP.store(step, Ordering::SeqCst);
        let hint = if step == 1 { "second hint" } else { "" };
        until(&format!("{what} not applied"), || {
            hint.is_empty()
                || a.placeholderAttributedString()
                    .is_some_and(|s| s.string().to_string() == hint)
        });
        for _ in 0..6 {
            settle();
        }
        shot(&root, &format!("step{step}"));
        assert_eq!(
            events(),
            ["focus a"],
            "a {what} change while focused reported a focus change"
        );
        assert!(
            a.currentEditor().is_some(),
            "a {what} change ended editing in a"
        );
        let range = editing(&a).selectedRange();
        println!("input_restyle: selection after the {what} change: {range:?}");
        assert_eq!(range, NSRange::new(0, 0), "a {what} change moved the caret");
    }

    // Typing still goes into `a`.
    type_into(&a, "x");
    settle();
    assert_eq!(a.stringValue().to_string(), "x");

    // Start an active IME composition on `a` (which has a non-empty
    // placeholder) and switch app locale mid-composition. The placeholder
    // update must defer so AppKit does not end/restart editing and commit
    // the marked text prematurely.
    {
        let ed = editing(&a);
        let marked = NSString::from_str("zh");
        // SAFETY: NSTextInputClient on the active field editor on the main thread.
        let _: () = unsafe {
            msg_send![
                &*ed,
                setMarkedText: &*marked,
                selectedRange: NSRange::new(marked.length(), 0),
                replacementRange: NSRange::new(isize::MAX as usize, 0)
            ]
        };
        assert!(ed.hasMarkedText(), "marked text did not start");
        let marked_before = ed.markedRange();
        let sel_before = ed.selectedRange();
        assert_eq!(marked_before, NSRange::new(1, 2));

        STEP.store(3, Ordering::SeqCst);
        for _ in 0..8 {
            settle();
        }
        assert_eq!(
            events(),
            ["focus a"],
            "locale switch during composition reported focus change"
        );
        let ed_after = editing(&a);
        assert!(
            ed_after.hasMarkedText(),
            "locale switch prematurely committed IME marked text"
        );
        assert_eq!(ed_after.markedRange(), marked_before);
        assert_eq!(ed_after.selectedRange(), sel_before);

        // Committing the composition as an IME does must flush the deferred
        // locale onto both pre-existing and newly committed text.
        let committed = NSString::from_str("直");
        // SAFETY: NSTextInputClient commit on the active field editor.
        let _: () = unsafe {
            msg_send![
                &*ed_after,
                insertText: &*committed,
                replacementRange: marked_before
            ]
        };
        let key = NSString::from_str("NSLanguage");
        let ja = NSString::from_str("ja");
        until(
            "deferred locale did not apply to storage after IME commit",
            || {
                let ed_now = editing(&a);
                // SAFETY: the field editor owns its storage during this check.
                let Some(storage) = (unsafe { ed_now.textStorage() }) else {
                    return false;
                };
                let all = NSRange::new(0, storage.length());
                if all.length == 0 {
                    return false;
                }
                let mut effective = NSRange::new(0, 0);
                // SAFETY: `all` covers `storage`.
                let got = unsafe {
                    storage.attribute_atIndex_longestEffectiveRange_inRange(
                        &key,
                        0,
                        &mut effective,
                        all,
                    )
                };
                effective == all
                    && got.as_deref().and_then(|v| v.downcast_ref::<NSString>()) == Some(&*ja)
            },
        );
    }

    // Controlled programmatic clear while `a` is still focused must flush the
    // deferred placeholder immediately (before blur) without reporting a blur.
    STEP.store(4, Ordering::SeqCst);
    let key = NSString::from_str("NSLanguage");
    let ja = NSString::from_str("ja");
    until(
        "programmatic clear did not flush deferred placeholder before blur",
        || {
            if !a.stringValue().to_string().is_empty() {
                return false;
            }
            let Some(hint) = a.placeholderAttributedString() else {
                return false;
            };
            // SAFETY: index 0 is within the non-empty placeholder string.
            let got =
                unsafe { hint.attribute_atIndex_effectiveRange(&key, 0, std::ptr::null_mut()) };
            got.as_deref().and_then(|v| v.downcast_ref::<NSString>()) == Some(&*ja)
        },
    );
    assert_eq!(
        events(),
        ["focus a"],
        "programmatic clear with deferred placeholder flush reported focus change"
    );
    let _ = editing(&a);

    // The focus really leaves: `a` reports its blur, then `b` its focus,
    // and the placeholder still carries the new locale.
    assert!(window.makeFirstResponder(Some(&b)));
    until("no blur a after the focus left", || {
        events() == ["focus a", "blur a", "focus b"]
    });
    {
        let key = NSString::from_str("NSLanguage");
        let ja = NSString::from_str("ja");
        let hint = a
            .placeholderAttributedString()
            .expect("placeholder attributed string");
        // SAFETY: index 0 is within the non-empty placeholder string.
        let got = unsafe { hint.attribute_atIndex_effectiveRange(&key, 0, std::ptr::null_mut()) };
        assert_eq!(
            got.as_deref().and_then(|v| v.downcast_ref::<NSString>()),
            Some(&*ja),
            "deferred placeholder did not pick up ja after blur"
        );
    }
    for _ in 0..4 {
        settle();
    }
    shot(&root, "left");

    // Multiline Editor::Area: restyling (placeholder, text color, line height)
    // and setSelection while IME marked text is active must not interrupt or
    // commit the marked text, and must flush once composition commits.
    let tv = area(&root, "area").expect("multiline area did not mount");
    assert!(window.makeFirstResponder(Some(&tv)));
    settle();
    let seed = NSString::from_str("a");
    // SAFETY: NSTextInputClient insertion on the active multiline NSTextView.
    let _: () = unsafe {
        msg_send![
            &*tv,
            insertText: &*seed,
            replacementRange: NSRange::new(isize::MAX as usize, 0)
        ]
    };
    settle();
    let marked = NSString::from_str("ni");
    // SAFETY: NSTextInputClient marked text on the active multiline NSTextView.
    let _: () = unsafe {
        msg_send![
            &*tv,
            setMarkedText: &*marked,
            selectedRange: NSRange::new(marked.length(), 0),
            replacementRange: NSRange::new(isize::MAX as usize, 0)
        ]
    };
    assert!(tv.hasMarkedText(), "area marked text did not start");
    let area_marked = tv.markedRange();
    let area_sel = tv.selectedRange();
    assert_eq!(area_marked, NSRange::new(1, 2));

    STEP.store(5, Ordering::SeqCst);
    for _ in 0..10 {
        settle();
    }
    assert!(
        tv.hasMarkedText(),
        "restyle/setSelection during multiline composition interrupted IME marked text"
    );
    assert_eq!(tv.markedRange(), area_marked);
    assert_eq!(tv.selectedRange(), area_sel);

    let committed = NSString::from_str("你");
    // SAFETY: NSTextInputClient commit on the active multiline NSTextView.
    let _: () = unsafe {
        msg_send![
            &*tv,
            insertText: &*committed,
            replacementRange: area_marked
        ]
    };
    until(
        "deferred multiline style and selection did not flush after IME commit",
        || {
            !tv.hasMarkedText()
                && tv.selectedRange() == NSRange::new(0, 0)
                && tv
                    .defaultParagraphStyle()
                    .is_some_and(|p| ((p.minimumLineHeight() + p.lineSpacing()) - 26.0).abs() < 0.5)
        },
    );

    // Stale InputValue + paired SetSelection deferred during IME composition
    // must both be discarded when the user's commit advances edit_count, and
    // default placeholder color (no explicit placeholderColor) must follow
    // text color changes.
    let stale_tv = area(&root, "area_stale").expect("stale multiline area did not mount");
    assert!(window.makeFirstResponder(Some(&stale_tv)));
    settle();
    let seed = NSString::from_str("a");
    // SAFETY: NSTextInputClient insertion on the active multiline NSTextView.
    let _: () = unsafe {
        msg_send![
            &*stale_tv,
            insertText: &*seed,
            replacementRange: NSRange::new(isize::MAX as usize, 0)
        ]
    };
    settle();
    let marked = NSString::from_str("ni");
    // SAFETY: NSTextInputClient marked text on the active multiline NSTextView.
    let _: () = unsafe {
        msg_send![
            &*stale_tv,
            setMarkedText: &*marked,
            selectedRange: NSRange::new(marked.length(), 0),
            replacementRange: NSRange::new(isize::MAX as usize, 0)
        ]
    };
    assert!(
        stale_tv.hasMarkedText(),
        "area_stale marked text did not start"
    );
    let stale_marked = stale_tv.markedRange();

    // Batch sends InputValue("stale") + SetSelection(0, 0) + textColor(#2563eb).
    STEP.store(6, Ordering::SeqCst);
    for _ in 0..8 {
        settle();
    }
    assert!(
        stale_tv.hasMarkedText(),
        "stale value+selection batch interrupted area_stale IME marked text"
    );

    let committed = NSString::from_str("你");
    // SAFETY: NSTextInputClient commit on the active multiline NSTextView.
    let _: () = unsafe {
        msg_send![
            &*stale_tv,
            insertText: &*committed,
            replacementRange: stale_marked
        ]
    };
    for _ in 0..8 {
        settle();
    }
    assert!(!stale_tv.hasMarkedText());
    assert_eq!(stale_tv.string().to_string(), "a你");
    assert_eq!(
        stale_tv.selectedRange(),
        NSRange::new(2, 0),
        "stale paired SetSelection pulled caret back after IME commit"
    );
    let stale_container = find(&root, &|v| {
        v.accessibilityIdentifier()
            .is_some_and(|s| s.to_string() == "area_stale")
    })
    .expect("area_stale container");
    let placeholder_label = find(&stale_container, &|v| {
        v.downcast_ref::<NSTextField>().is_some()
    })
    .expect("area_stale placeholder label")
    .downcast::<NSTextField>()
    .unwrap();
    let placeholder_rgb = placeholder_label
        .textColor()
        .expect("placeholder textColor")
        .colorUsingColorSpace(&nsh_platform_macos::objc2_app_kit::NSColorSpace::sRGBColorSpace())
        .expect("sRGB placeholder color");
    assert!(
        placeholder_rgb.blueComponent() > placeholder_rgb.redComponent() + 0.4,
        "default placeholder color did not follow text color update: r={}, g={}, b={}",
        placeholder_rgb.redComponent(),
        placeholder_rgb.greenComponent(),
        placeholder_rgb.blueComponent()
    );

    surface.stop();
    window.close();
}
