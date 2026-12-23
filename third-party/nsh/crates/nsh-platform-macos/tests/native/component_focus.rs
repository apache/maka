//! A `focusable` native component is one stop of Tab: Tab reaches its
//! view and its component focuses a control of its own (`focus(Forward)`),
//! `focus_next()` hands the focus on to the stop after its view (its own
//! control is passed over) and the component hears `blur()`; Shift+Tab
//! comes back with `focus(Backward)`. Read from the window's first
//! responder in a real `AppView`.
//!
//! `NSH_COMPONENT_FOCUS_CHECK_ONLY=1` runs this check alone.
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

use nsh_base::input;
use nsh_core::prelude::*;
use nsh_platform_macos::{
    self as platform, ComponentContext, FocusDirection, NativeComponent,
    objc2::{MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained, sel},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSTextField, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};

const COMPONENT: &str = "focus-test.box";

thread_local! {
    /// What the component heard, in order.
    static HEARD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static CONTEXT: RefCell<Option<ComponentContext>> = const { RefCell::new(None) };
    static INNER: RefCell<Option<Retained<NSTextField>>> = const { RefCell::new(None) };
}

struct FocusBox {
    view: Retained<NSView>,
    field: Retained<NSTextField>,
}

impl NativeComponent for FocusBox {
    fn view(&self) -> Retained<NSView> {
        self.view.clone()
    }

    fn set_prop(&mut self, _name: &str, _value: Option<&serde_json::Value>) {}

    fn focus(&mut self, direction: FocusDirection) -> bool {
        HEARD.with_borrow_mut(|h| h.push(format!("focus {direction:?}")));
        self.view
            .window()
            .is_some_and(|window| window.makeFirstResponder(Some(&self.field)))
    }

    fn blur(&mut self) {
        HEARD.with_borrow_mut(|h| h.push("blur".into()));
    }
}

#[component]
fn Page() -> impl IntoElement {
    let field = |id| input().test_id(id).w(px(200.0)).h(px(28.0)).p(px(6.0));
    view()
        .size_full()
        .p(px(12.0))
        .gap(px(6.0))
        .child(field("first"))
        .child(
            nsh_core::element::native(COMPONENT)
                .test_id("box")
                .focusable(true)
                .w(px(200.0))
                .h(px(28.0)),
        )
        .child(field("last"))
}

fn find(view: &NSView, matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    if matches(view) {
        return Some(view.retain());
    }
    view.subviews()
        .iter()
        .find_map(|child| find(&child, matches))
}

/// The field of the input whose test id is `id`.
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

/// Whether `field` edits now (its field editor is the first responder).
fn edits(window: &NSWindow, field: &NSTextField) -> bool {
    let Some(responder) = window.firstResponder() else {
        return false;
    };
    field.currentEditor().is_some_and(|editor| {
        std::ptr::eq(
            &*editor as *const _ as *const (),
            &*responder as *const _ as *const (),
        )
    })
}

/// Tab (or Shift+Tab) in the field editor, as AppKit sends it.
fn tab(window: &NSWindow, backward: bool) {
    let responder = window.firstResponder().expect("a field edits");
    let command = if backward {
        sel!(insertBacktab:)
    } else {
        sel!(insertTab:)
    };
    // SAFETY: the first responder is the field editor, an NSTextView.
    unsafe {
        let _: () = msg_send![&*responder, doCommandBySelector: command];
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

fn heard() -> Vec<String> {
    HEARD.with_borrow_mut(std::mem::take)
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("the checks run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.finishLaunching();
    // SAFETY: a plain titled window, released by its owner.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(320.0, 240.0)),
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
            size: (320, 240),
            ..Default::default()
        },
    );
    view.register_component(
        COMPONENT,
        Rc::new(
            move |context: ComponentContext| -> Box<dyn NativeComponent> {
                CONTEXT.set(Some(context));
                let view = NSView::new(mtm);
                let field = NSTextField::textFieldWithString(&NSString::from_str("inner"), mtm);
                field.setFrame(NSRect::new(
                    NSPoint::new(0.0, 0.0),
                    NSSize::new(120.0, 24.0),
                ));
                view.addSubview(&field);
                INNER.set(Some(field.clone()));
                Box::new(FocusBox { view, field })
            },
        ),
    );
    let root = view.view();
    window.setContentView(Some(&root));
    view.load(platform::App::Rust(platform::Root::of::<Page>()));
    window.makeKeyAndOrderFront(None);
    until("the inputs and the component mount", || {
        field(&root, "last").is_some() && INNER.with_borrow(Option::is_some)
    });
    let first = field(&root, "first").unwrap();
    let last = field(&root, "last").unwrap();
    let inner = INNER.with_borrow(Clone::clone).unwrap();

    assert!(window.makeFirstResponder(Some(&first)));
    until("the first field edits", || edits(&window, &first));
    heard();

    // Tab: the component's view, which focuses its own field.
    tab(&window, false);
    until("Tab reaches the component's field", || {
        edits(&window, &inner)
    });
    assert_eq!(heard(), ["focus Forward"]);

    // The component hands the focus on: past its own field, to `last`.
    CONTEXT.with_borrow(|c| c.as_ref().unwrap().focus_next());
    until("focus_next() reaches the last field", || {
        edits(&window, &last)
    });
    assert_eq!(heard(), ["blur"]);

    // Shift+Tab: back to the component's view, not to its field directly.
    tab(&window, true);
    until("Shift+Tab reaches the component's field", || {
        edits(&window, &inner)
    });
    assert_eq!(heard(), ["focus Backward"]);

    // And back before it.
    CONTEXT.with_borrow(|c| c.as_ref().unwrap().focus_previous());
    until("focus_previous() reaches the first field", || {
        edits(&window, &first)
    });
    assert_eq!(heard(), ["blur"]);

    window.close();
    CONTEXT.set(None);
    println!("component focus: ok");
}
