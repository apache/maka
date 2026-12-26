//! What AppKit's accessibility clients reach in a `RichEditor`: its text box
//! (the keyboard sink, whose value is the document, an inline image read as
//! its `alt`) and the controls the editor draws, but neither the box that
//! takes the pointer's presses, which AppKit would make a button named by the
//! text drawn in it, nor that drawn text, which the text box already reads.

use std::time::{Duration, Instant};

use nsh_base::rich_editor::{
    extensions::{
        ExtensionManager,
        kit::{details_kit, starter_kit},
        starter,
        suggestion::mention_node,
    },
    model::Schema,
    state::{EditorState, EditorStateConfig},
    view::{EditorSession, NodeViews, rich_editor},
};
use nsh_core::{element::Root, prelude::*};
use nsh_platform_macos::{
    AppOptions, AppView,
    objc2::{
        MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained, runtime::AnyObject,
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSArray, NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};
use serde_json::json;

/// A paragraph with a mention and an inline image, two tasks, a bulleted
/// item and an open `details` block.
fn session() -> EditorSession {
    let kit = starter_kit().configure(json!({ "image": { "inline": true } }));
    let manager = ExtensionManager::with_core(vec![kit, details_kit()]).expect("the kits resolve");
    let mut spec = ExtensionManager::schema_spec(manager.extensions());
    spec.nodes.push(mention_node("mention", "@"));
    let schema = Schema::new(spec).unwrap();
    let paragraph =
        |text: &str| json!({"type": "paragraph", "content": [{"type": "text", "text": text}]});
    let doc = json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [
            {"type": "text", "text": "Hi "},
            {"type": "mention", "attrs": {"id": "1", "label": "Alice"}},
            {"type": "text", "text": " "},
            {"type": "image", "attrs": {"src": "chart.png", "alt": "Q3 chart"}},
        ]},
        {"type": "taskList", "content": [
            {"type": "taskItem", "attrs": {"checked": true}, "content": [paragraph("Milk")]},
            {"type": "taskItem", "attrs": {"checked": false}, "content": [paragraph("Report")]},
        ]},
        {"type": "bulletList", "content": [{"type": "listItem", "content": [paragraph("Point")]}]},
        {"type": "details", "attrs": {"open": true}, "content": [
            {"type": "detailsSummary", "content": [{"type": "text", "text": "More"}]},
            {"type": "detailsContent", "content": [paragraph("Folded")]},
        ]},
    ]});
    let doc = schema.node_from_json(&doc).unwrap();
    let plugins = starter::plugins(&schema);
    let state =
        EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(plugins)).unwrap();
    EditorSession::new(state, NodeViews::new())
}

#[component]
fn Screen() -> impl IntoElement {
    view().flex_1().p(px(20.0)).child(
        view().test_id("notes").w(px(360.0)).h(px(240.0)).child(
            rich_editor()
                .editor(session())
                .size_full()
                .accessibility_label("Notes"),
        ),
    )
}

fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

fn view_with_id(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|i| i.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|c| view_with_id(&c, id))
}

fn string(object: Option<Retained<AnyObject>>) -> String {
    object
        .and_then(|o| o.downcast::<NSString>().ok())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// The elements under `object` as clients walk them (its
/// `accessibilityChildren`, depth first): each one's role and label, but
/// the scroll views', AppKit's own around the content and the sink.
fn elements(object: &AnyObject, out: &mut Vec<(String, String)>) {
    // SAFETY: NSAccessibility getters, on the main thread.
    let children: Option<Retained<NSArray<AnyObject>>> =
        unsafe { msg_send![object, accessibilityChildren] };
    for child in children.iter().flat_map(|c| c.iter()) {
        // SAFETY: as above; every accessibility child implements them.
        let (element, role, label) = unsafe {
            let element: bool = msg_send![&*child, isAccessibilityElement];
            let role: Option<Retained<AnyObject>> = msg_send![&*child, accessibilityRole];
            let label: Option<Retained<AnyObject>> = msg_send![&*child, accessibilityLabel];
            (element, role, label)
        };
        let role = string(role);
        if element && !matches!(role.as_str(), "AXScrollArea" | "AXScrollBar") {
            out.push((role, string(label)));
        }
        elements(&child, out);
    }
}

/// The value of the first text area under `object` (depth first): the
/// sink's, the document as it reads.
fn text_area_value(object: &AnyObject) -> Option<String> {
    // SAFETY: NSAccessibility getters, on the main thread.
    let children: Option<Retained<NSArray<AnyObject>>> =
        unsafe { msg_send![object, accessibilityChildren] };
    for child in children.iter().flat_map(|c| c.iter()) {
        // SAFETY: as above; every accessibility child implements them.
        let role: Option<Retained<AnyObject>> = unsafe { msg_send![&*child, accessibilityRole] };
        if string(role) == "AXTextArea" {
            // SAFETY: as above.
            let value: Option<Retained<AnyObject>> =
                unsafe { msg_send![&*child, accessibilityValue] };
            return Some(string(value));
        }
        if let Some(value) = text_area_value(&child) {
            return Some(value);
        }
    }
    None
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let _application = NSApplication::sharedApplication(mtm);
    // SAFETY: ordinary AppKit window, kept alive until the test ends.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100., 100.), NSSize::new(400., 300.)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: an AppKit setter on the main thread; `window` owns the
    // window, which closing must not release under it.
    unsafe { window.setReleasedWhenClosed(false) };
    let app = AppView::new(
        mtm,
        AppOptions {
            size: (400, 300),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    crate::test_window::show_background(&window);
    app.load(Root::of::<Screen>().into());
    let root = app.view();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut found = Vec::new();
    // Until the sink has its label and the editor has drawn its blocks.
    loop {
        found.clear();
        if let Some(editor) = view_with_id(&root, "notes") {
            elements(&editor, &mut found);
        }
        if found.iter().any(|(_, label)| label == "Notes") && found.len() > 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the editor never mounted: {found:?}"
        );
        pump(10);
    }
    pump(100);
    found.clear();
    elements(&view_with_id(&root, "notes").unwrap(), &mut found);
    let found: Vec<(&str, &str)> = found
        .iter()
        .map(|(role, label)| (role.as_str(), label.as_str()))
        .collect();
    // Not a button named by the text drawn, nor that text again.
    assert_eq!(
        found,
        [
            ("AXCheckBox", ""),
            ("AXCheckBox", ""),
            ("AXButton", "More"),
            ("AXTextArea", "Notes"),
        ],
        "the tasks' checkboxes, the details marker and the text box"
    );
    // The image is drawn in the paragraph's text, so it is no element of its
    // own: the text box reads its `alt` where it stands.
    assert_eq!(
        text_area_value(&view_with_id(&root, "notes").unwrap()).as_deref(),
        Some("Hi @Alice Q3 chart\nMilk\nReport\nPoint\nMore\nFolded"),
        "the text box's value"
    );
}
