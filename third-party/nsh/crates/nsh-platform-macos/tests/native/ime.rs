//! An input method's composition (marked text, set through
//! `NSTextInputClient` as an input method sets it) when its input loses the
//! keyboard focus: the composed text stays, committed, and the app hears it
//! (`onChangeText`) before the composition ends, as a browser's blur
//! commits a composition. For a single line (the window's field editor) the
//! app blurs, and for a multiline input (a text view) whose focus the window
//! gives to another field.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_core::{element::input, prelude::*};
use nsh_platform_macos as platform;
use platform::{
    objc2::{AnyThread, MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSTextField, NSTextInputClient,
        NSTextView, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRange, NSRect, NSRunLoop, NSSize, NSString},
};

/// What the inputs reported, in order.
static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// The test sets it for the app to blur the single line.
static BLUR: AtomicBool = AtomicBool::new(false);

fn record(event: String) {
    EVENTS.lock().unwrap().push(event);
}

/// A single line and a multiline input that tell their changes and
/// compositions.
#[component]
fn Fields() -> impl IntoElement {
    let line = element_ref();
    let anchor = element_ref();
    let query = signal(String::new());
    set_interval(Duration::from_millis(10), move || {
        if BLUR.swap(false, Ordering::SeqCst) {
            line.blur();
        }
    });
    let field = |name: &'static str| {
        input()
            .test_id(name)
            .w(px(300.0))
            .h(px(40.0))
            .on_change(move |text: &str| record(format!("{name} change {text}")))
            .on_composition_change(move |c: &Composition| {
                record(format!("{name} composition {} {}", c.composing, c.text));
            })
    };
    let fields = view()
        .flex_1()
        .p(px(16.0))
        .gap(px(8.0))
        .child(field("line").element_ref(&line))
        .child(field("area").multiline(true))
        .child(
            input()
                .test_id("query")
                .element_ref(&anchor)
                .multiline(true)
                .h(px(40.0))
                .on_change(move |value: &str| query.set(value.to_owned())),
        )
        .child(when(
            move || query.with(|q| q.starts_with('@')),
            move || {
                nsh_core::element::overlay()
                    .anchor(&anchor)
                    .w(px(240.0))
                    .h(px(50.0))
                    .child(
                        view()
                            .test_id("choice")
                            .w_full()
                            .h(px(30.0))
                            .focusable(true)
                            .disabled(move || query.with(|q| q == "@a"))
                            .style_when(
                                move || query.with(|q| q == "@a"),
                                |s| s.h(px(40.0)).bg(rgb(0xcccccc)),
                            )
                            .child(text("Choice")),
                    )
            },
        ))
        .child(field("incomplete").multiline(true))
        .child(field("limited").max_length(3u32))
        .child(field("limited_area").multiline(true).max_length(3u32))
        .child(field("accepted").max_length(3u32))
        .child(field("accepted_area").multiline(true).max_length(3u32));
    #[cfg(feature = "rich-editor")]
    let fields = fields.child(rich_field());
    fields
}

#[cfg(feature = "rich-editor")]
fn rich_field() -> impl IntoElement {
    use nsh_base::rich_editor::{
        extensions::starter,
        state::{EditorState, EditorStateConfig},
        view::{EditorSession, NodeViews, RichEditorChange, rich_editor},
    };

    let schema = starter::schema();
    let plugins = starter::plugins(&schema);
    let state = EditorState::create(EditorStateConfig::new(schema).plugins(plugins)).unwrap();
    let session = EditorSession::new(state, NodeViews::new());
    view().test_id("rich").h(px(60.0)).child(
        rich_editor()
            .editor(session.clone())
            .size_full()
            .on_change(move |_: &RichEditorChange| {
                let state = session.state();
                let doc = state.doc();
                record(format!(
                    "rich {}",
                    doc.text_between(0, doc.content().size(), None, None)
                ));
            }),
    )
}

fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

/// Runs the main run loop until `done` holds, for at most 5 s.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(
            Instant::now() < deadline,
            "{what} never happened: {:?}",
            EVENTS.lock().unwrap()
        );
        pump(10);
    }
}

/// The view with identifier `id` under `view`.
fn view_with_id(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|i| i.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|c| view_with_id(&c, id))
}

/// The first view under `view` (itself included) that `matches`.
fn find(view: &NSView, matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    if matches(view) {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|c| find(&c, matches))
}

/// Gives input `id` the keyboard focus and composes `text` in it as an
/// input method does (`setMarkedText:selectedRange:replacementRange:` on
/// the text view that edits).
fn compose(window: &NSWindow, root: &NSView, id: &str, marked: &NSString) {
    let input = view_with_id(root, id).unwrap_or_else(|| panic!("no input {id}"));
    // A multiline input's text view (its placeholder is a label, a text
    // field), else a single line's field.
    let editor = find(&input, &|v| v.downcast_ref::<NSTextView>().is_some())
        .or_else(|| find(&input, &|v| v.downcast_ref::<NSTextField>().is_some()))
        .expect("the input's editor");
    assert!(
        window.makeFirstResponder(Some(&editor)),
        "{id} takes the focus"
    );
    pump(50);
    mark(window, marked);
}

/// Composes `marked` in the focused input as an input method does, in place
/// of what it composed before.
fn mark(window: &NSWindow, marked: &NSString) {
    let responder = window.firstResponder().expect("a first responder");
    // SAFETY: NSTextInputClient's method, on the text view that edits (the
    // field editor of a field), on the main thread.
    let _: () = unsafe {
        msg_send![
            &*responder,
            setMarkedText: marked,
            selectedRange: NSRange::new(marked.length(), 0),
            replacementRange: NSRange::new(isize::MAX as usize, 0)
        ]
    };
}

/// Commits `text` in the focused input as an input method does
/// (`insertText:replacementRange:`, in place of what it marked) and returns
/// the editor's text.
fn commit(window: &NSWindow, text: &str) -> String {
    let responder = window.firstResponder().expect("a first responder");
    // SAFETY: NSTextInputClient's method, on the text view that edits, on
    // the main thread.
    let _: () = unsafe {
        msg_send![
            &*responder,
            insertText: &*NSString::from_str(text),
            replacementRange: NSRange::new(isize::MAX as usize, 0)
        ]
    };
    editor_text(window)
}

/// The editor with the keyboard focus.
fn editor(window: &NSWindow) -> Retained<NSTextView> {
    let responder = window.firstResponder().expect("a first responder");
    responder
        .downcast::<NSTextView>()
        .unwrap_or_else(|_| panic!("a text view"))
}

/// The text of the editor with the keyboard focus.
fn editor_text(window: &NSWindow) -> String {
    editor(window).string().to_string()
}

/// How many times `name` reported `event`.
fn reported(name: &str, event: &str) -> usize {
    let event = format!("{name} {event}");
    EVENTS
        .lock()
        .unwrap()
        .iter()
        .filter(|e| **e == event)
        .count()
}

/// Checks that `name` reported `text` composed, then committed before the
/// composition's end.
fn assert_committed(name: &str, text: &str) {
    let change = format!("{name} change {text}");
    let end = format!("{name} composition false ");
    until(&format!("{name}'s composition end"), || {
        EVENTS.lock().unwrap().contains(&end)
    });
    let events = EVENTS.lock().unwrap().clone();
    let at = |e: &str| events.iter().position(|x| x == e);
    let started = at(&format!("{name} composition true {text}"));
    assert!(started.is_some(), "{name} composed {text}: {events:?}");
    assert!(
        at(&change).is_some_and(|c| c > started.unwrap() && c < at(&end).unwrap()),
        "{name}: the committed text comes after the composition and before its end: {events:?}"
    );
}

/// Composes pinyin past the room `maxLength` (3) leaves in empty input
/// `name`: the composition stays whole while it is composed (no pinyin
/// becomes text), as in a browser.
fn compose_nihao(window: &NSWindow, root: &NSView, name: &str) {
    for (i, pinyin) in ["n", "ni", "nih", "niha", "nihao"].iter().enumerate() {
        if i == 0 {
            compose(window, root, name, &NSString::from_str(pinyin));
        } else {
            mark(window, &NSString::from_str(pinyin));
        }
        assert_eq!(editor_text(window), *pinyin, "{name} composing {pinyin}");
    }
    until(&format!("{name}'s composition"), || {
        reported(name, "composition true nihao") == 1
    });
}

/// Checks that `name` committed `text` once, with the composition ended
/// after it (its `ends`th end), and never committed pinyin.
fn assert_clipped_commit(window: &NSWindow, name: &str, text: &str, ends: usize) {
    until(&format!("{name}'s commit of {text}"), || {
        reported(name, &format!("change {text}")) == 1
            && reported(name, "composition false ") == ends
    });
    assert!(
        !editor(window).hasMarkedText(),
        "{name}: no composition is left after {text}"
    );
    let events = EVENTS.lock().unwrap().clone();
    let at = |e: &str| events.iter().rposition(|x| x == e);
    assert!(
        at(&format!("{name} change {text}")) < at(&format!("{name} composition false ")),
        "{name}: {text} is reported before the composition's end: {events:?}"
    );
    assert!(
        !events
            .iter()
            .filter_map(|e| e.strip_prefix(&format!("{name} change ")))
            .any(|text| text.chars().any(|c| c.is_ascii_lowercase())),
        "{name}: no pinyin is committed: {events:?}"
    );
}

/// `maxLength` (3) of input `name` limits what an input method commits, not
/// what it composes: what the pinyin turns into is clipped when committed,
/// as a browser does.
fn commits_past_max_length(window: &NSWindow, root: &NSView, name: &str) {
    compose_nihao(window, root, name);
    assert_eq!(commit(window, "你好"), "你好", "{name}: the commit fits");
    assert_clipped_commit(window, name, "你好", 1);
    mark(window, &NSString::from_str("ma"));
    assert_eq!(
        editor_text(window),
        "你好ma",
        "{name}: a composition past the room"
    );
    assert_eq!(
        commit(window, "妈妈"),
        "你好妈",
        "{name}: the commit is clipped"
    );
    assert_clipped_commit(window, name, "你好妈", 2);
}

/// A composition past the room `maxLength` (3) leaves in input `name` that
/// is accepted as it is (`unmarkText`, as a return during a composition
/// does), not committed: what it leaves is clipped as a commit is.
fn accepts_past_max_length(window: &NSWindow, root: &NSView, name: &str) {
    compose_nihao(window, root, name);
    editor(window).unmarkText();
    assert_eq!(
        editor_text(window),
        "nih",
        "{name}: the accepted text is clipped"
    );
    until(&format!("{name}'s accepted text"), || {
        reported(name, "change nih") == 1 && reported(name, "composition false ") == 1
    });
    assert!(
        !editor(window).hasMarkedText(),
        "{name}: no composition is left"
    );
}

/// Checks composition reporting and commit through real native editors.
// `AppOptions` is non-exhaustive: its fields are set after `default()`.
#[allow(clippy::field_reassign_with_default)]
pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(700.0, 100.0), NSSize::new(400.0, 420.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    let mut options = platform::AppOptions::default();
    options.size = (400, 420);
    let surface = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Fields>()));
    window.makeKeyAndOrderFront(None);
    let root = surface.view();
    until("the inputs' mount", || {
        view_with_id(&root, "area").is_some()
    });

    // The app blurs a single line while it composes.
    compose(&window, &root, "line", &NSString::from_str("にほん"));
    until("the line's composition", || {
        EVENTS
            .lock()
            .unwrap()
            .contains(&"line composition true にほん".to_owned())
    });
    BLUR.store(true, Ordering::SeqCst);
    assert_committed("line", "にほん");

    // The window gives the focus from a multiline input that composes to
    // another field.
    compose(&window, &root, "area", &NSString::from_str("かな"));
    until("the area's composition", || {
        EVENTS
            .lock()
            .unwrap()
            .contains(&"area composition true かな".to_owned())
    });
    let line = view_with_id(&root, "line").expect("the line");
    let field = find(&line, &|v| v.downcast_ref::<NSTextField>().is_some()).expect("its field");
    window.makeFirstResponder(Some(&field));
    assert_committed("area", "かな");

    // A transient, incomplete UTF-16 composition is reported lossily without
    // replacing AppKit's native text or crashing in NSString's UTF-8 conversion.
    let mut units = [0x306b, 0xd800, 0x307b];
    // SAFETY: The initialized buffer contains units.len() UTF-16 units.
    let incomplete = unsafe {
        NSString::initWithCharacters_length(
            NSString::alloc(),
            std::ptr::NonNull::new(units.as_mut_ptr()).unwrap(),
            units.len(),
        )
    };
    compose(&window, &root, "incomplete", &incomplete);
    until("the incomplete composition", || {
        EVENTS
            .lock()
            .unwrap()
            .contains(&"incomplete composition true に�ほ".to_owned())
    });
    let responder = window.firstResponder().unwrap();
    let editor = responder.downcast_ref::<NSTextView>().unwrap();
    assert_eq!(editor.string().characterAtIndex(1), 0xd800);
    window.makeFirstResponder(Some(&field));
    assert_committed("incomplete", "に�ほ");

    #[cfg(feature = "rich-editor")]
    {
        let app = NSApplication::sharedApplication(mtm);
        compose(&window, &root, "rich", &NSString::from_str("a's'd"));
        commit(&window, "阿斯顿");
        until("the first candidate", || reported("rich", "阿斯顿") == 1);
        for _ in 0..3 {
            super::keymap_ime::press(&app, &window, 51, "\u{7f}");
        }
        until("the deleted candidate", || {
            reported("rich", "") == 1 && editor_text(&window).is_empty()
        });
        mark(&window, &NSString::from_str("a's'd"));
        commit(&window, "阿斯顿");
        until("the full retyped candidate", || {
            reported("rich", "阿斯顿") == 2
        });
    }

    // `maxLength` limits what is committed, not what an input method
    // composes, in a single line and in a multiline input.
    commits_past_max_length(&window, &root, "limited");
    commits_past_max_length(&window, &root, "limited_area");
    accepts_past_max_length(&window, &root, "accepted");
    accepts_past_max_length(&window, &root, "accepted_area");

    // Disabling a focusable row in an inactive overlay panel must not steal
    // keyboard focus from the main window's editing input.
    compose(&window, &root, "query", &NSString::from_str("@"));
    assert_eq!(commit(&window, "@"), "@");
    let choice_height = || {
        window.childWindows()?.iter().find_map(|panel| {
            let row = view_with_id(&*panel.contentView()?, "choice")?;
            Some(row.frame().size.height)
        })
    };
    until("the suggestion", || choice_height() == Some(30.0));
    assert_eq!(commit(&window, "a"), "@a");
    until("the disabled suggestion", || choice_height() == Some(40.0));
    assert_eq!(editor_text(&window), "@a");
    assert_eq!(commit(&window, "b"), "@ab");

    println!("ime: a composition is committed and reported when its input loses the focus");
    surface.stop();
    window.close();
    content_size_after_composition(mtm);
    #[cfg(feature = "js")]
    reparenting_composing_multiline_commits_and_unfocuses(mtm);
}

#[cfg(feature = "js")]
fn reparenting_composing_multiline_commits_and_unfocuses(mtm: MainThreadMarker) {
    use std::sync::{Arc, Mutex as StdMutex};

    let channel = nsh_engine::HostChannel::new();
    let log: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
    let log_cb = log.clone();
    channel.handle("evt", move |mut call| {
        if let Some(s) = call.take_data().as_str() {
            log_cb.lock().unwrap().push(s.to_owned());
        }
    });
    let js = r#"
        import { mount, host } from "nsh";
        import { element, prop, append } from "nsh:rt";
        mount(() => {
            const root = element("view");
            prop(root, "style", { flex: 1, padding: 16, gap: 8 });
            const slotA = element("view");
            prop(slotA, "testID", "slot-a");
            prop(slotA, "style", { width: 320, height: 100 });
            const slotB = element("view");
            const detached = element("view");
            prop(slotB, "testID", "slot-b");
            prop(slotB, "style", { width: 320, height: 100 });
            const single = element("input");
            prop(single, "testID", "reparent-single");
            prop(single, "style", { width: 300, height: 32 });
            prop(single, "onBlur", () => host.post("evt", "single-blur"));
            const area = element("input");
            prop(area, "testID", "reparent-area");
            prop(area, "multiline", true);
            prop(area, "style", { width: 300, height: 40 });
            prop(area, "onChange", (e) => host.post("evt", "change " + e.value));
            prop(area, "onCompositionChange", (c) => host.post("evt", "comp " + c.composing + " " + c.text));
            prop(area, "onBlur", () => host.post("evt", "area-blur"));
            append(slotA, single);
            append(slotA, area);
            append(root, slotA);
            append(root, slotB);
            host.on("move-single", () => append(slotB, single));
            host.on("move-area", () => append(slotB, area));
            host.on("move-area-back", () => append(slotA, area));
            host.on("detach-area", () => append(detached, area));
            return root;
        });
    "#;
    let mut bundle = nsh_engine::Bundle::source(js.to_owned());
    bundle.policy.declared = Some(
        nsh_core::access::Capabilities::from_json(&serde_json::json!({ "host": true })).unwrap(),
    );
    let frame = NSRect::new(NSPoint::new(220.0, 220.0), NSSize::new(400.0, 260.0));
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    let options = platform::AppOptions {
        size: (400, 260),
        host: channel.clone(),
        ..Default::default()
    };
    let surface = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Js(bundle));
    window.makeKeyAndOrderFront(None);
    let root = surface.view();
    until("reparent inputs mount", || {
        view_with_id(&root, "reparent-single").is_some()
            && view_with_id(&root, "reparent-area").is_some()
    });

    // 1. Focused single-line input without composition keeps focus across a same-window move.
    let single_host = view_with_id(&root, "reparent-single").expect("single host");
    let tf = find(&single_host, &|v| v.downcast_ref::<NSTextField>().is_some())
        .and_then(|v| v.downcast::<NSTextField>().ok())
        .expect("single text field");
    assert!(window.makeFirstResponder(Some(&tf)));
    until("single editor active", || tf.currentEditor().is_some());
    channel
        .send("move-single", serde_json::Value::Null)
        .unwrap();
    until("reparent-single moved to slot-b", || {
        view_with_id(&root, "slot-b").is_some_and(|b| view_with_id(&b, "reparent-single").is_some())
    });
    pump(50);
    assert!(
        tf.currentEditor().is_some(),
        "focused single-line input must keep its field editor across same-window reparent"
    );
    assert!(
        !log.lock().unwrap().iter().any(|e| e == "single-blur"),
        "same-window move must not blur a focused single-line input: {:?}",
        log.lock().unwrap()
    );

    // 2. Focused multiline input without composition keeps focus across a same-window move.
    let area_host = view_with_id(&root, "reparent-area").expect("area host");
    let tv = find(&area_host, &|v| v.downcast_ref::<NSTextView>().is_some())
        .and_then(|v| v.downcast::<NSTextView>().ok())
        .expect("multiline text view");
    assert!(window.makeFirstResponder(Some(&tv)));
    until("area first responder", || {
        window.firstResponder().is_some_and(|r| {
            std::ptr::eq(&*r as *const _ as *const (), &*tv as *const _ as *const ())
        })
    });
    channel.send("move-area", serde_json::Value::Null).unwrap();
    until("reparent-area moved to slot-b", || {
        view_with_id(&root, "slot-b").is_some_and(|b| view_with_id(&b, "reparent-area").is_some())
    });
    pump(50);
    assert!(
        window.firstResponder().is_some_and(|r| std::ptr::eq(
            &*r as *const _ as *const (),
            &*tv as *const _ as *const ()
        )),
        "focused multiline input must stay first responder across same-window reparent"
    );
    assert!(
        !log.lock().unwrap().iter().any(|e| e == "area-blur"),
        "same-window move must not blur a focused multiline input: {:?}",
        log.lock().unwrap()
    );
    assert!(
        !tv.isHiddenOrHasHiddenAncestor(),
        "in-tree pad must stay unhidden after same-window reparent"
    );

    // 3. A composing multiline input keeps focus and its active IME composition across
    // a same-window reparent, then commits and blurs when detached from the window.
    compose(&window, &root, "reparent-area", &NSString::from_str("かな"));
    until("reparent-area composition started", || {
        log.lock().unwrap().iter().any(|e| e == "comp true かな")
    });
    channel
        .send("move-area-back", serde_json::Value::Null)
        .unwrap();
    until("reparent-area moved back to slot-a", || {
        view_with_id(&root, "slot-a").is_some_and(|a| view_with_id(&a, "reparent-area").is_some())
    });
    pump(50);
    assert!(
        tv.hasMarkedText(),
        "same-window reparent must keep active IME composition intact"
    );
    assert!(
        window.firstResponder().is_some_and(|r| std::ptr::eq(
            &*r as *const _ as *const (),
            &*tv as *const _ as *const ()
        )),
        "same-window reparent must keep composing multiline input as first responder"
    );
    assert!(
        !log.lock().unwrap().iter().any(|e| e == "area-blur"),
        "same-window reparent must not blur a composing multiline input: {:?}",
        log.lock().unwrap()
    );
    channel
        .send("detach-area", serde_json::Value::Null)
        .unwrap();
    until("reparent-area detached", || {
        view_with_id(&root, "reparent-area").is_none()
    });
    until("detached area committed and ended composition", || {
        let events = log.lock().unwrap();
        events.iter().any(|e| e == "change かな")
            && events.iter().any(|e| e == "comp false ")
            && events.iter().any(|e| e == "area-blur")
    });
    assert!(
        !tv.hasMarkedText(),
        "marked text must be committed before leaving the window"
    );
    assert!(
        !tv.isHidden(),
        "in-tree pad must stay unhidden after leaving the window"
    );
    surface.stop();
    window.close();
}

/// Auto-growing multiline inputs that report their content size, and when
/// they compose: an app that keeps its height while candidates are chosen
/// takes the size reported once the composition ended.
#[component]
fn Growing() -> impl IntoElement {
    let field = |name: &'static str| {
        input()
            .test_id(name)
            .multiline(true)
            .w(px(100.0))
            .on_change(move |text: &str| record(format!("{name} change {text}")))
            .on_composition_change(move |c: &Composition| {
                record(format!("{name} composition {} {}", c.composing, c.text));
            })
            .on_content_size_change(move |size: &Size<Points>| {
                record(format!("{name} size {}", size.height.0));
            })
    };
    view()
        .flex_1()
        .p(px(16.0))
        .gap(px(8.0))
        .child(field("same"))
        .child(field("shrunk"))
        .child(field("cancelled"))
}

/// The heights input `name` reported, in order, from the `from`th event.
fn heights(name: &str, from: usize) -> Vec<f32> {
    let prefix = format!("{name} size ");
    EVENTS.lock().unwrap()[from..]
        .iter()
        .filter_map(|e| e.strip_prefix(&prefix).and_then(|h| h.parse().ok()))
        .collect()
}

/// Waits for input `name` to end its composition, then for the content
/// size it reports after that, once; returns its height.
fn settled(name: &str) -> f32 {
    let end = format!("{name} composition false ");
    until(&format!("{name}'s composition end"), || {
        EVENTS.lock().unwrap().contains(&end)
    });
    let after = EVENTS
        .lock()
        .unwrap()
        .iter()
        .position(|e| *e == end)
        .unwrap()
        + 1;
    until(&format!("{name}'s size after its composition"), || {
        !heights(name, after).is_empty()
    });
    // Nothing more comes.
    pump(300);
    let reported = heights(name, after);
    assert_eq!(
        reported.len(),
        1,
        "{name}: its committed size, once: {:?}",
        EVENTS.lock().unwrap()
    );
    reported[0]
}

/// Composes pinyin that wraps a second line in input `name`, as typing it
/// does; returns the height reported for it.
fn compose_wrapping(window: &NSWindow, root: &NSView, name: &str) -> f32 {
    let from = EVENTS.lock().unwrap().len();
    let pinyin = "womenmingtianqunali";
    for end in 1..=pinyin.len() {
        let marked = NSString::from_str(&pinyin[..end]);
        if end == 1 {
            compose(window, root, name, &marked);
        } else {
            mark(window, &marked);
        }
    }
    until(&format!("{name}'s wrapped composition"), || {
        heights(name, from).len() >= 2
    });
    *heights(name, from).last().unwrap()
}

/// Commits and cancels in auto-growing inputs (#6135): the input is
/// measured with the text committed, and the size it settles at is
/// reported once the composition ended, even when a composition was
/// reported at that size.
// `AppOptions` is non-exhaustive: its fields are set after `default()`.
#[allow(clippy::field_reassign_with_default)]
fn content_size_after_composition(mtm: MainThreadMarker) {
    EVENTS.lock().unwrap().clear();
    // SAFETY: The window is created on the process main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(700.0, 100.0), NSSize::new(300.0, 300.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope retains the window until after it closes.
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    let mut options = platform::AppOptions::default();
    options.size = (300, 300);
    let surface = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Growing>()));
    window.makeKeyAndOrderFront(None);
    let root = surface.view();
    until("the inputs' sizes", || {
        ["same", "shrunk", "cancelled"]
            .iter()
            .all(|name| !heights(name, 0).is_empty())
    });
    let line = heights("same", 0)[0];

    // Committed as it was composed (as Return commits the letters): the
    // same text, at the size reported while it was composed.
    let two = compose_wrapping(&window, &root, "same");
    assert!(two > line, "the pinyin wraps: {two} > {line}");
    assert_eq!(
        commit(&window, "womenmingtianqunali"),
        "womenmingtianqunali"
    );
    assert_eq!(settled("same"), two);

    // Committed as characters that take one line: measured as committed.
    let wrapped = compose_wrapping(&window, &root, "shrunk");
    assert_eq!(commit(&window, "我们"), "我们");
    let shrunk = settled("shrunk");
    assert!(shrunk < wrapped, "one line: {shrunk} < {wrapped}");

    // Composed back to one line, then cancelled.
    compose_wrapping(&window, &root, "cancelled");
    let from = EVENTS.lock().unwrap().len();
    mark(&window, &NSString::from_str("wo"));
    until("the shorter composition", || {
        heights("cancelled", from) == [line]
    });
    mark(&window, &NSString::from_str(""));
    editor(&window).unmarkText();
    assert_eq!(editor_text(&window), "");
    assert_eq!(settled("cancelled"), line);

    println!("ime: an auto-growing input reports its size once its composition ends");
    surface.stop();
    window.close();
}
