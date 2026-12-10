//! The Edit menu's Copy, Cut, Paste, Undo and Redo chosen with the mouse
//! (an action sent to an NSH view, no key-down in flight) run the bindings
//! their keys have where the focus is, as Cmd+C does when pressed: a
//! focused table copies its cells (#4177), a focused canvas undoes its own
//! history (#5140). The items are enabled only when something takes them;
//! a text field keeps its own Copy.

use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{keymap::When, prelude::*};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained, runtime::Bool, sel},
    objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSMenuItem, NSResponder,
        NSTextView, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
    },
};

static COPIES: AtomicUsize = AtomicUsize::new(0);
static PASTES: AtomicUsize = AtomicUsize::new(0);
static UNDOS: AtomicUsize = AtomicUsize::new(0);
static REDOS: AtomicUsize = AtomicUsize::new(0);

#[component]
fn Fixture() -> impl IntoElement {
    for (key, count) in [
        ("mod+c", &COPIES),
        ("mod+v", &PASTES),
        ("mod+z", &UNDOS),
        ("mod+shift+z", &REDOS),
    ] {
        on_key_with(
            key,
            KeyOptions {
                when: When::NotEditing,
                repeat: false,
                ..Default::default()
            },
            move |_| {
                count.fetch_add(1, Ordering::SeqCst);
            },
        );
    }
    view()
        .flex_1()
        .p_4()
        .child(text("Menu Copy reaches the focused view's binding"))
        .child(view().test_id("host").focusable(true).h(px(50.0)).w_full())
}

fn pump(ms: u64) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let deadline = Instant::now() + Duration::from_millis(ms);
    // SAFETY: AppKit's immutable default run-loop mode.
    let mode = unsafe { NSDefaultRunLoopMode };
    while Instant::now() < deadline {
        if let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            platform::objc2_app_kit::NSEventMask::Any,
            Some(&NSDate::dateWithTimeIntervalSinceNow(0.005)),
            mode,
            true,
        ) {
            app.sendEvent(&event);
        }
        app.updateWindows();
    }
}

fn find(view: &NSView) -> Option<Retained<NSView>> {
    use platform::{objc2::Message, objc2_app_kit::NSAccessibility};
    if view
        .accessibilityIdentifier()
        .is_some_and(|id| id.to_string() == "host")
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|child| find(&child))
}

/// Whether a menu item of `action` is enabled with `target` focused, as
/// the menu asks it.
fn enables(target: &NSView, action: platform::objc2::runtime::Sel) -> bool {
    use platform::objc2::Message;
    let mtm = MainThreadMarker::new().unwrap();
    // SAFETY: a new item with a valid selector, on the main thread.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("Item"),
            Some(action),
            &NSString::new(),
        )
    };
    // As AppKit validates an item without a target: the first responder up
    // the chain from `target` that answers the action decides.
    let mut next: Option<Retained<NSResponder>> = Some(target.retain().into_super());
    while let Some(responder) = next {
        if responder.respondsToSelector(action) {
            if !responder.respondsToSelector(sel!(validateMenuItem:)) {
                return true;
            }
            // SAFETY: NSMenuItemValidation answers with a BOOL.
            let enabled: Bool = unsafe { msg_send![&*responder, validateMenuItem: &*item] };
            return enabled.as_bool();
        }
        // SAFETY: AppKit's responder chain, read on the main thread.
        next = unsafe { responder.nextResponder() };
    }
    false
}

/// Chooses a menu command for `target`: its action, with no key pressed.
fn choose(app: &NSApplication, target: &NSView, action: platform::objc2::runtime::Sel) {
    // SAFETY: a standard action sent to a view that answers it.
    let sent = unsafe { app.sendAction_to_from(action, Some(target), None) };
    assert!(sent, "the action reached the view");
    pump(100);
}

#[allow(clippy::field_reassign_with_default)]
pub(super) fn run() {
    COPIES.store(0, Ordering::SeqCst);
    PASTES.store(0, Ordering::SeqCst);
    UNDOS.store(0, Ordering::SeqCst);
    REDOS.store(0, Ordering::SeqCst);
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    app.finishLaunching();
    // SAFETY: The window is created and retained on the main thread.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(700.0, 300.0), NSSize::new(480.0, 200.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: The scope retains the window through close.
    unsafe { window.setReleasedWhenClosed(false) };
    let mut options = platform::AppOptions::default();
    options.size = (480, 200);
    let surface = platform::AppView::new(mtm, options);
    window.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Fixture>()));
    window.makeKeyAndOrderFront(None);
    let deadline = Instant::now() + Duration::from_secs(5);
    let host = loop {
        if let Some(host) = find(&surface.view()) {
            break host;
        }
        assert!(Instant::now() < deadline, "fixture did not mount");
        pump(10);
    };
    // AppKit's focus is the root, as in an app: NSH moves its own focus
    // among its views, and the Edit menu's actions reach the root.
    let container = surface.view();
    let mut root = host.clone();
    // SAFETY: the views are alive and read on the main thread.
    while let Some(parent) = unsafe { root.superview() }
        && parent != container
    {
        root = parent;
    }
    assert!(window.makeFirstResponder(Some(&root)));
    pump(50);

    // Copy and Paste have bindings, Cut none.
    assert!(enables(&root, sel!(copy:)), "Copy enabled by its binding");
    assert!(enables(&root, sel!(paste:)), "Paste enabled by its binding");
    assert!(!enables(&root, sel!(cut:)), "Cut has nothing to cut");
    choose(&app, &root, sel!(copy:));
    assert_eq!(COPIES.load(Ordering::SeqCst), 1, "menu Copy fires mod+c");
    choose(&app, &root, sel!(paste:));
    assert_eq!(PASTES.load(Ordering::SeqCst), 1, "menu Paste fires mod+v");
    choose(&app, &root, sel!(cut:));
    assert_eq!(COPIES.load(Ordering::SeqCst), 1);
    assert_eq!(PASTES.load(Ordering::SeqCst), 1);

    // Undo and Redo reach the view's own history (#5140), not only a text
    // field's undo manager.
    assert!(enables(&root, sel!(undo:)), "Undo enabled by its binding");
    assert!(enables(&root, sel!(redo:)), "Redo enabled by its binding");
    choose(&app, &root, sel!(undo:));
    assert_eq!(UNDOS.load(Ordering::SeqCst), 1, "menu Undo fires mod+z");
    choose(&app, &root, sel!(redo:));
    assert_eq!(
        REDOS.load(Ordering::SeqCst),
        1,
        "menu Redo fires mod+shift+z"
    );
    assert_eq!(UNDOS.load(Ordering::SeqCst), 1, "Redo is not Undo");

    // A text field has the focus: its own Copy, not the app's binding
    // (`When::NotEditing`).
    let field = NSTextView::initWithFrame(NSTextView::alloc(mtm), host.bounds());
    host.addSubview(&field);
    assert!(window.makeFirstResponder(Some(&field)));
    choose(&app, &field, sel!(copy:));
    assert_eq!(
        COPIES.load(Ordering::SeqCst),
        1,
        "a focused field keeps its own Copy"
    );
    // The root asked while the field has the focus: the binding is off.
    assert!(!enables(&root, sel!(copy:)), "no binding while editing");
    // The field's edits undo through the window's undo manager, past the
    // root's Undo: the app's binding stays off.
    field.setAllowsUndo(true);
    let typed = NSString::from_str("typed");
    // NSNotFound: at the selection, as the input system types.
    let at = platform::objc2_foundation::NSRange::new(isize::MAX as usize, 0);
    // SAFETY: NSTextInputClient's insertion, typed into the focused field.
    let (): () = unsafe { msg_send![&*field, insertText: &*typed, replacementRange: at] };
    assert!(
        !field.respondsToSelector(sel!(undo:)),
        "the field leaves Undo to the responders above it"
    );
    assert!(
        enables(&field, sel!(undo:)),
        "the field's Undo stays enabled"
    );
    // The menu's Undo, sent up the focused field's responder chain (the
    // window is not key in a locked session, so not through `sendAction`).
    // SAFETY: a standard action sent up the field's chain.
    assert!(unsafe { field.tryToPerform_with(sel!(undo:), None) });
    pump(100);
    assert_eq!(
        field.string().to_string(),
        "",
        "menu Undo undoes the field's typing"
    );
    assert_eq!(
        UNDOS.load(Ordering::SeqCst),
        1,
        "a focused field keeps its own Undo"
    );

    surface.stop();
    window.close();
    println!("menu-copy: Edit menu commands reach the focused view's bindings");
}
