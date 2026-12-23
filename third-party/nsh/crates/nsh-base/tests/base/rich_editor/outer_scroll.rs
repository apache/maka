//! An editor without a height inside a scroll view keeps the caret in view
//! in that scroll view too, as the caret moves and typing grows the editor.

use super::*;

#[derive(Clone, PartialEq, Props)]
struct OuterScrollProps {
    session: Option<EditorSession>,
}

/// An auto-height editor in a 300 × 120 scroll view.
#[component]
fn OuterScroll(props: OuterScrollProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    view()
        .size_full()
        .child(
            scroll().test_id("outer").w(px(300.0)).h(px(120.0)).child(
                view()
                    .test_id("editor")
                    .w(px(300.0))
                    .child(rich_editor().editor(session)),
            ),
        )
        .child(text("Ready"))
}

fn start(doc: Value) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<OuterScroll>(move || {
            OuterScrollProps {
                session: Some(session(doc.clone())),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app
}

fn outer_bounds(app: &Headless) -> Bounds<Points> {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("outer"))
        .expect("the outer scroll view")
        .bounds
}

fn text_bounds(app: &Headless, label: &str) -> Bounds<Points> {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == label))
        .unwrap_or_else(|| panic!("no text {label}"))
        .bounds
}

fn wait_in_outer(app: &mut Headless, label: &str, outer: Bounds<Points>) -> Bounds<Points> {
    let top = outer.top() - px(0.5);
    let bottom = outer.bottom() + px(0.5);
    app.wait_until(
        &format!("{label} scrolled inside {outer:?}"),
        Duration::from_secs(5),
        |s| {
            s.layout_nodes().into_iter().any(|n| {
                n.text.as_ref().is_some_and(|t| t.text.text == label)
                    && n.bounds.top() >= top
                    && n.bounds.bottom() <= bottom
            })
        },
    )
    .unwrap_or_else(|err| panic!("{label} never entered {outer:?}: {err}"));
    text_bounds(app, label)
}

#[test]
fn moving_the_caret_to_the_end_reveals_it_in_the_scroll_view_around() {
    let lines: Vec<String> = (0..20).map(|i| format!("Row {i:02}")).collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let mut app = start(paragraphs(&refs));
    let outer = outer_bounds(&app);
    let below = text_bounds(&app, "Row 19");
    assert!(
        below.top() >= outer.bottom(),
        "the last row starts below the scroll view: {below:?} in {outer:?}"
    );

    app.type_text("id:editor", "").unwrap();
    keys(&mut app, &["ctrl+end"]);
    let last = wait_in_outer(&mut app, "Row 19", outer);
    assert!(
        last.top() >= outer.top() - px(0.5) && last.bottom() <= outer.bottom() + px(0.5),
        "{last:?} in {outer:?}"
    );
    assert!(
        text_bounds(&app, "Row 00").top() < outer.top(),
        "the outer scroll view moved to show the end"
    );
}

#[test]
fn typing_at_the_end_reveals_the_new_line_in_the_scroll_view_around() {
    let lines: Vec<String> = (0..10).map(|i| format!("Row {i:02}")).collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let mut app = start(paragraphs(&refs));
    let outer = outer_bounds(&app);

    app.type_text("id:editor", "").unwrap();
    keys(&mut app, &["ctrl+end"]);
    let _ = wait_in_outer(&mut app, "Row 09", outer);
    keys(&mut app, &["enter"]);
    app.type_text("id:editor", "Last").unwrap();
    let last = wait_in_outer(&mut app, "Last", outer);
    assert!(
        last.top() >= outer.top() - px(0.5) && last.bottom() <= outer.bottom() + px(0.5),
        "{last:?} in {outer:?}"
    );
}
