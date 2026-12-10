//! The keyboard's trackpad on iOS (the space bar held, two fingers on an
//! iPad's keyboard): the caret moves as the finger does, across the line
//! and from line to line, as in a text view, rather than through the text
//! the sink holds; it is drawn steady meanwhile, and the sink holds the
//! text before the caret once the trackpad lets go.

use nsh_base::rich_editor::extensions::{ExtensionManager, kit};
use nsh_testing::Screen;

use super::*;

/// Focuses the editor without typing.
fn focus(app: &mut Headless) {
    app.type_text("id:editor", "").unwrap();
}

/// What the editor's sink holds.
fn sink(app: &Headless) -> Option<String> {
    app.screen()
        .input_field_text("id:editor")
        .unwrap()
        .map(str::to_owned)
}

/// The editor's sink: the native input UIKit reports the trackpad and the
/// focus to.
fn sink_id(app: &Headless) -> nsh_core::NodeId {
    app.screen().id("id:editor >> role:textbox").unwrap()
}

/// The keyboard's trackpad on the sink as iOS reports it: `phase`, with
/// its point in the sink but at the end.
fn trackpad(app: &mut Headless, phase: &str, at: Option<Point<Points>>) {
    let mut fields = vec![("phase", PayloadValue::Str(phase.to_owned()))];
    if let Some(at) = at {
        fields.push(("position", PayloadValue::Point(at)));
    }
    let sink = sink_id(app);
    app.engine().control().dispatch_event(
        sink,
        EventKind::FloatingCursor,
        EventPayload::Map(fields),
    );
    app.wait(Duration::from_millis(50)).unwrap();
}

/// The box of the text of the paragraph showing `line`, in the root.
fn text_box(app: &Headless, line: &str) -> Bounds<Points> {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find_map(|node| node.text.filter(|text| text.text.text == line))
        .unwrap()
        .content
}

/// How wide each character of the paragraph showing `line` is.
fn advance(app: &Headless, line: &str) -> f32 {
    let paragraph = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find_map(|node| node.text.filter(|text| text.text.text == line))
        .unwrap();
    char_advance(&paragraph.text)
}

/// The editor's scroll view, in the root: as wide as the content box the
/// caret moves in.
fn viewport(app: &Headless) -> Bounds<Points> {
    use nsh_core::ViewKind;

    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.kind == ViewKind::Scroll)
        .expect("the editor's scroll view")
        .bounds
}

/// `at` moved `x` points right and `y` down.
fn moved(at: Point<Points>, x: f32, y: f32) -> Point<Points> {
    point(at.x + px(x), at.y + px(y))
}

/// Where the trackpad starts: UIKit's point in the sink, which says
/// nothing of where the caret is; only its moves count.
const START: Point<Points> = point(px(40.0), px(30.0));

/// The caret follows the finger along the line, past the text the sink
/// holds ("he") and back past where it started.
#[test]
fn on_ios_the_trackpad_moves_the_caret_right_and_left() {
    let mut app = start_on(paragraphs(&["hello world"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 2]);
    see(&mut app, "Sel 3-3");
    let advance = advance(&app, "hello world");
    trackpad(&mut app, "start", Some(START));
    trackpad(&mut app, "move", Some(moved(START, advance * 3.25, 0.0)));
    see(&mut app, "Sel 6-6");
    trackpad(&mut app, "move", Some(moved(START, advance * 6.25, 0.0)));
    see(&mut app, "Sel 9-9");
    trackpad(&mut app, "move", Some(moved(START, -advance * 1.25, 0.0)));
    see(&mut app, "Sel 2-2");
    trackpad(&mut app, "end", None);
    see(&mut app, "Sel 2-2");
}

/// The caret goes to the next line and back to the one before, at the x
/// it moved from, each in a gesture of its own.
#[test]
fn on_ios_the_trackpad_moves_the_caret_to_the_next_and_previous_line() {
    let mut app = start_on(paragraphs(&["hello", "world"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 2]);
    see(&mut app, "Sel 3-3");
    let line = (text_box(&app, "world").origin.y - text_box(&app, "hello").origin.y).0;
    assert!(line > 0.0, "{line}");
    trackpad(&mut app, "start", Some(START));
    trackpad(&mut app, "move", Some(moved(START, 0.0, line)));
    see(&mut app, "Sel 10-10");
    trackpad(&mut app, "end", None);
    trackpad(&mut app, "start", Some(START));
    trackpad(&mut app, "move", Some(moved(START, 0.0, -line)));
    see(&mut app, "Sel 3-3");
    trackpad(&mut app, "end", None);
}

/// The sink keeps the text the trackpad started on while it moves the
/// caret, and holds the text before the caret once it lets go: what the
/// keyboard deletes next is read there.
#[test]
fn on_ios_the_sink_holds_the_text_before_the_caret_once_the_trackpad_lets_go() {
    let mut app = start_on(paragraphs(&["hello", "world"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 2]);
    see(&mut app, "Sel 3-3");
    assert_eq!(sink(&app).as_deref(), Some("he"));
    let line = (text_box(&app, "world").origin.y - text_box(&app, "hello").origin.y).0;
    let advance = advance(&app, "hello");
    trackpad(&mut app, "start", Some(START));
    trackpad(&mut app, "move", Some(moved(START, advance * 2.25, line)));
    see(&mut app, "Sel 12-12");
    assert_eq!(sink(&app).as_deref(), Some("he"));
    trackpad(&mut app, "end", None);
    assert_eq!(sink(&app).as_deref(), Some("worl"));
}

/// Past the editor's edge the finger's move goes nowhere: turning back
/// moves the caret at once, as UIKit's floating cursor does at a text
/// view's edge.
#[test]
fn on_ios_the_trackpad_turns_back_at_once_past_the_editors_edge() {
    let mut app = start_on(paragraphs(&["hello"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 2]);
    see(&mut app, "Sel 3-3");
    let viewport = viewport(&app);
    let text = text_box(&app, "hello");
    let advance = advance(&app, "hello");
    trackpad(&mut app, "start", Some(START));
    trackpad(&mut app, "move", Some(moved(START, 1000.0, 0.0)));
    see(&mut app, "Sel 6-6");
    // Back from the content box's right edge to just past "hel|lo".
    let back = (viewport.origin.x + viewport.size.width - text.origin.x).0 - advance * 3.25;
    trackpad(&mut app, "move", Some(moved(START, 1000.0 - back, 0.0)));
    see(&mut app, "Sel 4-4");
    trackpad(&mut app, "end", None);
}

/// A one-row table of `c1` to `c6`, each column 200 points wide: twice
/// as wide as the editor, so it scrolls sideways.
fn wide_table() -> EditorSession {
    let cells: Vec<Value> = (1..=6)
        .map(|i| {
            json!({"type": "tableCell", "attrs": {"colwidth": [200]}, "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": format!("c{i}")}]}
            ]})
        })
        .collect();
    let manager = ExtensionManager::with_core(vec![kit::starter_kit(), kit::table_kit()]).unwrap();
    let schema = manager.schema().clone();
    let doc = schema
        .node_from_json(&json!({"type": "doc", "content": [
            {"type": "table", "content": [{"type": "tableRow", "content": cells}]}
        ]}))
        .unwrap();
    let state = EditorState::create(
        EditorStateConfig::new(schema)
            .doc(doc)
            .plugins(manager.plugins()),
    )
    .unwrap();
    EditorSession::new(state, NodeViews::new())
}

/// The editor showing [`wide_table`] on iOS, its caret at the start of
/// `c1`.
fn start_wide_table() -> Headless {
    let mut app = start_session(wide_table, Os::Ios, true, Idiom::Desktop);
    app.wait_for("text:c6").unwrap();
    focus(&mut app);
    see(&mut app, "Sel 4-4");
    app
}

/// Where the text reading `text` is across the table's scroll view: from
/// its left edge to its right, as a share of the view's width (0 to 1
/// when the view shows it whole).
fn across_table(screen: &Screen, text: &str) -> (f32, f32) {
    let view = screen
        .layout("id:rich-editor-table-scroll")
        .unwrap()
        .unwrap()
        .bounds;
    let text = screen
        .layout(&format!("text:{text}"))
        .unwrap()
        .unwrap()
        .bounds;
    let at = |x: Points| (x - view.left()).0 / view.size.width.0;
    (at(text.left()), at(text.right()))
}

/// Whether the table's scroll view shows the text reading `text` whole.
fn table_shows(screen: &Screen, text: &str) -> bool {
    let (left, right) = across_table(screen, text);
    left >= 0.0 && right <= 1.0
}

/// Along a table wider than the editor, the caret goes on past the
/// editor's edge as far as the finger goes, and the table scrolls to show
/// it; while the finger stays, the caret stays where the table shows it.
#[test]
fn on_ios_the_trackpad_moves_the_caret_across_a_table_wider_than_the_editor() {
    let mut app = start_wide_table();
    let c1 = text_box(&app, "c1").origin.x;
    let c2 = (text_box(&app, "c2").origin.x - c1).0;
    let c5 = (text_box(&app, "c5").origin.x - c1).0;
    assert!(!table_shows(app.screen(), "c5"));
    trackpad(&mut app, "start", Some(START));
    trackpad(&mut app, "move", Some(moved(START, c5, 0.0)));
    see(&mut app, "Sel 28-28");
    app.wait_until("the table shows c5", Duration::from_secs(2), |s| {
        table_shows(s, "c5")
    })
    .unwrap();
    trackpad(&mut app, "move", Some(moved(START, c5, 0.0)));
    assert!(app.screen().shows("Sel 28-28"));
    trackpad(&mut app, "move", Some(moved(START, c2, 0.0)));
    see(&mut app, "Sel 10-10");
    app.wait_until("the table shows c2", Duration::from_secs(2), |s| {
        table_shows(s, "c2")
    })
    .unwrap();
    trackpad(&mut app, "end", None);
}

/// With the caret in a column the table has scrolled away from, the
/// trackpad moves it from there, not from the editor's edge, and the
/// table scrolls back to show it.
#[test]
fn on_ios_the_trackpad_moves_the_caret_from_a_column_scrolled_out_of_view() {
    let mut app = start_wide_table();
    let advance = advance(&app, "c1");
    app.scroll("id:rich-editor-table-scroll", px(10_000.0))
        .unwrap();
    app.wait_until("c1 scrolls out of view", Duration::from_secs(2), |s| {
        across_table(s, "c1").1 < 0.0
    })
    .unwrap();
    trackpad(&mut app, "start", Some(START));
    trackpad(&mut app, "move", Some(moved(START, advance * 1.25, 0.0)));
    see(&mut app, "Sel 5-5");
    app.wait_until("the table shows c1", Duration::from_secs(2), |s| {
        table_shows(s, "c1")
    })
    .unwrap();
    trackpad(&mut app, "end", None);
}

/// The caret's opacity as drawn.
fn caret_opacity(app: &Headless) -> f32 {
    app.screen()
        .view_style("id:rich-editor-caret")
        .unwrap()
        .expect("the caret")
        .opacity
}

/// The caret does not blink while the trackpad holds it, as UIKit's, and
/// blinks again once it lets go.
#[test]
fn on_ios_the_caret_holds_still_while_the_trackpad_moves_it() {
    let mut app = start_on(paragraphs(&["hello"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 2]);
    see(&mut app, "Sel 3-3");
    trackpad(&mut app, "start", Some(START));
    // Longer than a blink: 530 ms shown, as long hidden.
    for _ in 0..12 {
        assert_eq!(caret_opacity(&app), 1.0);
        app.wait(Duration::from_millis(100)).unwrap();
    }
    trackpad(&mut app, "end", None);
    app.wait_until("the caret blinks", Duration::from_secs(2), |s| {
        s.view_style("id:rich-editor-caret")
            .ok()
            .flatten()
            .is_some_and(|style| style.opacity == 0.0)
    })
    .unwrap();
}

/// The focus leaving the editor ends the gesture, whose end UIKit reports
/// to the input that has the focus then: the sink holds the text before
/// the caret, as after any other move.
#[test]
fn on_ios_a_blur_ends_the_trackpads_gesture() {
    let mut app = start_on(paragraphs(&["hello world"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 2]);
    see(&mut app, "Sel 3-3");
    let advance = advance(&app, "hello world");
    trackpad(&mut app, "start", Some(START));
    trackpad(&mut app, "move", Some(moved(START, advance * 3.25, 0.0)));
    see(&mut app, "Sel 6-6");
    let id = sink_id(&app);
    app.engine()
        .control()
        .dispatch_event(id, EventKind::Blur, EventPayload::None);
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(sink(&app).as_deref(), Some("hello"));
}

/// While an input method composes, its caret is the composition's: the
/// trackpad leaves the editor's caret where it is.
#[test]
fn on_ios_the_trackpad_leaves_a_composition_alone() {
    let mut app = start_on(paragraphs(&["hello"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 2]);
    see(&mut app, "Sel 3-3");
    let advance = advance(&app, "hello");
    compose(&mut app, true, "に");
    trackpad(&mut app, "start", Some(START));
    trackpad(&mut app, "move", Some(moved(START, advance * 2.25, 0.0)));
    trackpad(&mut app, "end", None);
    assert!(app.screen().shows("Sel 3-3"));
}
