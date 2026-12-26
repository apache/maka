use std::{
    rc::Rc,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_base::input;
use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, rc::Retained},
    objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSTextField, NSTextInputClient, NSTextView, NSView,
        NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSNotFound, NSPoint, NSRange, NSRect, NSRunLoop, NSSize, NSString},
};

const TYPED: &str = "\"x\" ";
const TYPED_WITH_SMART_QUOTES: &str = "\u{201C}x\u{201D} ";
const INSERTED_BY_THE_APP: &str = "{\"key\": \"a -- b\"}";

const NO_ACTION: u8 = 0;
const FOCUS: u8 = 1;
const INSERT: u8 = 2;
const SELECT: u8 = 3;
const BLUR: u8 = 4;
const CLEAR: u8 = 5;
const SELECT_ALL: u8 = 6;
const RESET: u8 = 7;
const FORMAT: u8 = 8;
const EMOJI: u8 = 9;
const SPLIT_CARET: u8 = 10;
const SPLIT_RANGE: u8 = 11;

static NEXT_ACTION: AtomicU8 = AtomicU8::new(NO_ACTION);
static REPORTED_VALUE: Mutex<String> = Mutex::new(String::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

#[component]
fn Field() -> impl IntoElement {
    let value = signal(String::new());
    let field = element_ref();
    set_interval(Duration::from_millis(5), move || {
        match NEXT_ACTION.swap(NO_ACTION, Ordering::SeqCst) {
            FOCUS => field.focus(),
            INSERT => field.insert_text(INSERTED_BY_THE_APP),
            _ => {}
        }
    });
    view().p(px(20.0)).child(
        input()
            .element_ref(&field)
            .multiline(true)
            .value(move || value.get())
            .on_change(move |text: &str| {
                *lock(&REPORTED_VALUE) = text.to_owned();
                value.set(text.to_owned());
            })
            .w(px(280.0))
            .h(px(80.0)),
    )
}

#[component]
fn Line() -> impl IntoElement {
    let value = signal(String::from("ab cd ef"));
    let field = element_ref();
    set_interval(Duration::from_millis(5), move || {
        match NEXT_ACTION.swap(NO_ACTION, Ordering::SeqCst) {
            FOCUS => field.focus(),
            INSERT => field.insert_text("X\nY"),
            SELECT => field.set_selection(3, 5),
            BLUR => field.blur(),
            CLEAR => value.set(String::new()),
            SELECT_ALL => field.set_selection(0, 8),
            RESET => value.set("ab cd ef".into()),
            FORMAT => value.set("ab,cd.efg".into()),
            EMOJI => value.set("a\u{1F600}b".into()),
            // Between the emoji's two UTF-16 units, and from there on.
            SPLIT_CARET => field.set_selection(2, 2),
            SPLIT_RANGE => field.set_selection(2, 3),
            _ => {}
        }
    });
    view().p(px(20.0)).child(
        input()
            .element_ref(&field)
            .max_length(12)
            .value(move || value.get())
            .on_change(move |text: &str| {
                *lock(&REPORTED_VALUE) = text.to_owned();
                value.set(text.to_owned());
            })
            .w(px(280.0))
            .h(px(32.0)),
    )
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

fn text_field(view: &NSView) -> Option<Retained<NSTextField>> {
    view.subviews().iter().find_map(|child| {
        let field = child.clone().downcast::<NSTextField>().ok();
        field
            .filter(|field| !field.isHidden())
            .or_else(|| text_field(&child))
    })
}

fn act(action: u8) {
    NEXT_ACTION.store(action, Ordering::SeqCst);
}

fn reported(expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && *lock(&REPORTED_VALUE) != expected {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
    assert_eq!(*lock(&REPORTED_VALUE), expected, "the text reported");
}

/// A single-line input that is not edited has no editor: the text goes over
/// the selection it had, without taking the focus.
fn into_an_unfocused_line() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    act(NO_ACTION);
    lock(&REPORTED_VALUE).clear();
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(320.0, 120.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let options = platform::AppOptions {
        size: (320, 120),
        ..Default::default()
    };
    let surface: Rc<platform::AppView> = platform::AppView::new(mtm, options);
    let root = surface.view();
    window.setContentView(Some(&root));
    surface.load(platform::App::Rust(platform::Root::of::<Line>()));
    window.makeKeyAndOrderFront(None);
    let mut field = None;
    until("the field showing its value", || {
        field = text_field(&root);
        field
            .as_ref()
            .is_some_and(|field| field.stringValue().to_string() == "ab cd ef")
    });
    let field = field.expect("the input's field");

    act(FOCUS);
    until("the input taking the focus", || {
        field.currentEditor().is_some()
    });
    act(SELECT);
    until("the selection", || {
        field
            .currentEditor()
            .is_some_and(|editor| editor.selectedRange() == NSRange::new(3, 2))
    });
    act(BLUR);
    until("the input losing the focus", || {
        field.currentEditor().is_none()
    });
    act(INSERT);
    reported("ab X Y ef");
    assert!(field.currentEditor().is_none(), "inserting took the focus");
    assert_eq!(field.stringValue().to_string(), "ab X Y ef");
    // After the text just inserted, within `maxLength`.
    act(INSERT);
    reported("ab X YX Y ef");
    act(FOCUS);
    until("the input taking the focus again", || {
        field.currentEditor().is_some()
    });
    let caret = field.currentEditor().map(|editor| editor.selectedRange());
    assert_eq!(caret, Some(NSRange::new(9, 0)), "the caret after the text");
    act(BLUR);
    until("the input losing the focus again", || {
        field.currentEditor().is_none()
    });
    act(CLEAR);
    until("the value being cleared", || {
        field.stringValue().length() == 0
    });
    act(INSERT);
    reported("X Y");
    // A value the app sets makes the range it had a caret at its end.
    for (select, range, expected) in [
        (SELECT, NSRange::new(3, 2), "ab,cdX Y.efg"),
        (SELECT_ALL, NSRange::new(0, 8), "ab,cd.efgX Y"),
    ] {
        act(RESET);
        until("the value being reset", || {
            field.stringValue().to_string() == "ab cd ef"
        });
        act(FOCUS);
        until("the input taking the focus", || {
            field.currentEditor().is_some()
        });
        act(select);
        until("the selection", || {
            field
                .currentEditor()
                .is_some_and(|editor| editor.selectedRange() == range)
        });
        act(BLUR);
        until("the input losing the focus", || {
            field.currentEditor().is_none()
        });
        act(FORMAT);
        until("the value being formatted", || {
            field.stringValue().to_string() == "ab,cd.efg"
        });
        act(INSERT);
        reported(expected);
    }
    // A selection that would cut a character in two does not.
    for (select, expected) in [(SPLIT_CARET, "aX Y\u{1F600}b"), (SPLIT_RANGE, "aX Yb")] {
        act(EMOJI);
        until("the value with an emoji", || {
            field.stringValue().to_string() == "a\u{1F600}b"
        });
        act(select);
        until("the action being taken", || {
            NEXT_ACTION.load(Ordering::SeqCst) == NO_ACTION
        });
        act(INSERT);
        reported(expected);
    }
    surface.stop();
    window.close();
}

pub(super) fn run() {
    into_an_unfocused_line();
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    NEXT_ACTION.store(NO_ACTION, Ordering::SeqCst);
    lock(&REPORTED_VALUE).clear();
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(320.0, 120.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("NSH inserted text regression"));
    let options = platform::AppOptions {
        size: (320, 120),
        ..Default::default()
    };
    let surface: Rc<platform::AppView> = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Field>()));
    window.makeKeyAndOrderFront(None);
    NEXT_ACTION.store(FOCUS, Ordering::SeqCst);
    let mut editor: Option<Retained<NSTextView>> = None;
    until("the input taking the focus", || {
        editor = window
            .firstResponder()
            .and_then(|responder| responder.downcast::<NSTextView>().ok());
        editor.is_some()
    });
    let editor = editor.expect("the input's text view");
    editor.setAutomaticQuoteSubstitutionEnabled(true);
    editor.setAutomaticDashSubstitutionEnabled(true);
    unsafe {
        editor.insertText_replacementRange(
            &NSString::from_str(TYPED),
            NSRange::new(NSNotFound as usize, 0),
        );
    }
    let typed_at = Instant::now();
    until("the typed quotes turning into smart quotes", || {
        *lock(&REPORTED_VALUE) == TYPED_WITH_SMART_QUOTES
    });
    let time_to_rewrite_typing = typed_at.elapsed();
    NEXT_ACTION.store(INSERT, Ordering::SeqCst);
    let expected = format!("{TYPED_WITH_SMART_QUOTES}{INSERTED_BY_THE_APP}");
    until("the insertion being reported", || {
        *lock(&REPORTED_VALUE) == expected
    });
    let inserted_at = Instant::now();
    let wait = (time_to_rewrite_typing * 5).max(Duration::from_secs(1));
    until("the time the system takes to rewrite typing", || {
        inserted_at.elapsed() >= wait
    });
    assert_eq!(
        editor.string().to_string(),
        expected,
        "the system rewrote the inserted text"
    );
    assert_eq!(
        *lock(&REPORTED_VALUE),
        expected,
        "the input reported a rewritten text"
    );
    assert_eq!(
        editor.selectedRange(),
        NSRange::new(expected.encode_utf16().count(), 0),
        "the caret is not after the inserted text"
    );
    let undo = editor.undoManager().expect("the input's undo manager");
    undo.undo();
    until("the undo of only the insertion being reported", || {
        *lock(&REPORTED_VALUE) == TYPED_WITH_SMART_QUOTES
    });
    undo.redo();
    until("the redo of the insertion being reported", || {
        *lock(&REPORTED_VALUE) == expected
    });
    surface.stop();
    window.close();
    println!(
        "inserted_text: typing rewritten in {} ms; the inserted text unchanged {} ms later",
        time_to_rewrite_typing.as_millis(),
        wait.as_millis()
    );
}
