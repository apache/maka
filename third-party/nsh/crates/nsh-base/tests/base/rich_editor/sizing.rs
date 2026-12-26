//! An editor without a height is as tall as its document, as a block with
//! `height: auto`: it grows with each line, stops at its `max-height` and
//! scrolls past it, holds its `min-height`; a set height stays.

use nsh_base::rich_editor::state::Selection;
use nsh_testing::LayoutNode;

use super::*;

#[derive(Clone, PartialEq, Props)]
struct SizedProps {
    sessions: Vec<EditorSession>,
}

/// Four editors in a column 300 points wide: `auto` without a height,
/// `capped` at 60 points at most, `held` at 50 points at least, `fixed` 120
/// points tall.
#[component]
fn Sized(props: SizedProps) -> impl IntoElement {
    let Ok([auto, capped, held, fixed]) = <[EditorSession; 4]>::try_from(props.sessions.clone())
    else {
        panic!("four sessions");
    };
    view()
        .w(px(300.0))
        .child(view().test_id("auto").child(rich_editor().editor(auto)))
        .child(
            view()
                .test_id("capped")
                .child(rich_editor().editor(capped).max_h(px(60.0))),
        )
        .child(
            view()
                .test_id("held")
                .child(rich_editor().editor(held).min_h(px(50.0))),
        )
        .child(
            view()
                .test_id("fixed")
                .child(rich_editor().editor(fixed).h(px(120.0))),
        )
        .child(text("Ready"))
}

fn start_sized() -> Headless {
    let config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Sized>(|| SizedProps {
            sessions: (0..4).map(|_| session(paragraphs(&["one"]))).collect(),
        }))
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app
}

fn node(app: &Headless, test_id: &str) -> LayoutNode {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some(test_id))
        .unwrap_or_else(|| panic!("no view {test_id}"))
}

/// Whether `height` is `lines` lines of `line`. `line` is one line's
/// pixel-snapped box, so a fractional line height (16.67) reads as 17 and
/// the error grows with each line; the stacked lines snap once more.
fn is_lines_tall(height: f32, lines: f32, line: f32) -> bool {
    (height - lines * line).abs() <= 0.5 * lines + 0.5
}

fn height(app: &Headless, test_id: &str) -> f32 {
    node(app, test_id).bounds.size.height.0
}

/// The bounds of the text view `text`.
fn text_bounds(app: &Headless, text: &str) -> Bounds<Points> {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == text))
        .unwrap_or_else(|| panic!("no text {text}"))
        .bounds
}

/// Types `lines` new lines at the end of editor `test_id`.
fn add_lines(app: &mut Headless, test_id: &str, lines: &[&str]) {
    app.type_text(&format!("id:{test_id}"), "").unwrap();
    keys(app, &["ctrl+end"]);
    for line in lines {
        keys(app, &["enter"]);
        app.type_text(&format!("id:{test_id}"), line).unwrap();
    }
    // Laid out with its last line, not after a fixed time.
    if let Some(last) = lines.last() {
        app.wait_for(&format!("text:{last}")).unwrap();
    }
}

#[test]
fn an_editor_without_a_height_is_as_tall_as_its_document() {
    let mut app = start_sized();
    let line = height(&app, "auto");
    assert!(line > 0.0, "one line shows");
    add_lines(&mut app, "auto", &["two", "three"]);
    let grown = height(&app, "auto");
    assert!(
        is_lines_tall(grown, 3.0, line),
        "three lines: {grown} for lines of {line}"
    );
    keys(
        &mut app,
        &[
            "backspace",
            "backspace",
            "backspace",
            "backspace",
            "backspace",
            "backspace",
        ],
    );
    see(&mut app, "two");
    app.wait_for_gone("text:three", Duration::from_secs(5))
        .unwrap();
    let shrunk = height(&app, "auto");
    assert!(
        is_lines_tall(shrunk, 2.0, line),
        "back to two lines: {shrunk}"
    );
}

#[test]
fn past_its_max_height_an_editor_scrolls() {
    let mut app = start_sized();
    let line = height(&app, "auto");
    add_lines(&mut app, "capped", &["two", "three", "four", "five", "six"]);
    let editor = node(&app, "capped").bounds;
    assert_eq!(editor.size.height.0, 60.0);
    let content = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|n| n.bounds.origin == editor.origin)
        .find_map(|n| n.scroll)
        .and_then(|s| s.content_size)
        .expect("the editor's scroll view");
    assert!(content.height.0 >= 6.0 * line - 1.0, "{content:?}");
    // Scrolled to the caret: the last line inside, the first above. The
    // scroll lands after the line it brings into view.
    let bottom = editor.bottom() + px(0.5);
    let _ = app.wait_until(
        "the caret's line scrolled into view",
        Duration::from_secs(5),
        |s| {
            s.layout_nodes().into_iter().any(|n| {
                n.text.as_ref().is_some_and(|t| t.text.text == "six") && n.bounds.bottom() <= bottom
            })
        },
    );
    let last = text_bounds(&app, "six");
    assert!(
        last.bottom() <= editor.bottom() + px(0.5),
        "{last:?} in {editor:?}"
    );
    assert!(text_bounds(&app, "one").top() < editor.top());
}

/// A full editor scrolled to its end, six lines in a box of 60 points. (A
/// line that wraps there is not covered: the headless text reports one line
/// for it.)
fn start_full() -> (Headless, f32, Bounds<Points>) {
    let mut app = start_sized();
    let line = height(&app, "auto");
    add_lines(
        &mut app,
        "capped",
        &["two", "three", "four", "five", "sixty"],
    );
    let editor = node(&app, "capped").bounds;
    (app, line, editor)
}

fn wait_in_view(
    app: &mut Headless,
    label: &str,
    editor: Bounds<Points>,
    extra_below: f32,
) -> Bounds<Points> {
    let top = editor.top() - px(0.5);
    // `extra_below` is usually a measured line, snapped by up to half a
    // pixel itself.
    let slack = if extra_below > 0.0 { 1.0 } else { 0.5 };
    let bottom = editor.bottom() - px(extra_below) + px(slack);
    app.wait_until(
        &format!("{label} scrolled inside {editor:?}"),
        Duration::from_secs(5),
        |s| {
            s.layout_nodes().into_iter().any(|n| {
                n.text.as_ref().is_some_and(|t| t.text.text == label)
                    && n.bounds.top() >= top
                    && n.bounds.bottom() <= bottom
            })
        },
    )
    .unwrap_or_else(|err| panic!("{label} never entered {editor:?}: {err}"));
    text_bounds(app, label)
}

#[test]
fn a_line_broken_off_at_the_end_of_a_full_editor_comes_into_view() {
    let (mut app, line, editor) = start_full();
    // No text follows the break: the caret alone is on the new line.
    keys(&mut app, &["enter"]);
    let last = wait_in_view(&mut app, "sixty", editor, line);
    assert!(
        last.top() >= editor.top() - px(0.5)
            && last.bottom() <= editor.bottom() - px(line) + px(1.0),
        "the empty line is outside {last:?} in {editor:?}"
    );
}

#[test]
fn a_line_broken_in_two_at_the_end_of_a_full_editor_shows_its_second_half() {
    let (mut app, _, editor) = start_full();
    keys(&mut app, &["left", "left", "enter"]);
    let rest = wait_in_view(&mut app, "ty", editor, 0.0);
    assert!(
        rest.top() >= editor.top() - px(0.5) && rest.bottom() <= editor.bottom() + px(0.5),
        "{rest:?} in {editor:?}"
    );
}

#[test]
fn an_editor_holds_its_min_height_and_keeps_a_set_height() {
    let mut app = start_sized();
    let line = height(&app, "auto");
    assert_eq!(height(&app, "held"), 50.0);
    assert_eq!(height(&app, "fixed"), 120.0);
    add_lines(&mut app, "held", &["two", "three", "four", "five"]);
    assert!(is_lines_tall(height(&app, "held"), 5.0, line));
    add_lines(
        &mut app,
        "fixed",
        &["two", "three", "four", "five", "six", "seven", "eight"],
    );
    assert_eq!(height(&app, "fixed"), 120.0);
}

/// An editor without a height on a phone, in a column that fills the screen
/// (the compat case's `rich-auto`): as tall as its two lines too, the touch
/// selection's handle layer over its text adding nothing to its height.
#[component]
fn TouchSized(props: SizedProps) -> impl IntoElement {
    let Ok([auto]) = <[EditorSession; 1]>::try_from(props.sessions.clone()) else {
        panic!("one session");
    };
    view()
        .flex_1()
        .flex_col()
        .child(rich_editor().test_id("auto").editor(auto))
        .child(text("Ready"))
}

#[test]
fn a_touch_editor_without_a_height_is_as_tall_as_its_document() {
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(800.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<TouchSized>(|| {
            SizedProps {
                sessions: vec![session(paragraphs(&["one", "two"]))],
            }
        }))
    };
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    let editor = node(&app, "auto").bounds;
    let two = text_bounds(&app, "two");
    assert!(
        editor.size.height.0 < 100.0 && (editor.bottom() - two.bottom()).0.abs() < 1.0,
        "{editor:?} ends with its last line {two:?}"
    );
}

#[test]
fn collapsing_a_selection_to_its_end_scrolls_the_caret_into_view() {
    let (mut app, _, editor) = start_full();
    keys(&mut app, &["ctrl+home"]);
    let _ = app.wait_until("scrolled back to top", Duration::from_secs(5), |s| {
        s.layout_nodes().into_iter().any(|n| {
            n.text.as_ref().is_some_and(|t| t.text.text == "sixty")
                && n.bounds.bottom() > editor.bottom() + px(1.0)
        })
    });
    assert!(text_bounds(&app, "sixty").bottom() > editor.bottom() + px(1.0));

    keys(&mut app, &["mod+a", "right"]);
    let last = wait_in_view(&mut app, "sixty", editor, 0.0);
    assert!(
        last.top() >= editor.top() - px(0.5) && last.bottom() <= editor.bottom() + px(0.5),
        "{last:?} in {editor:?}"
    );
}

#[derive(Clone, PartialEq, Props)]
struct SingleCappedProps {
    session: Option<EditorSession>,
}

#[component]
fn SingleCapped(props: SingleCappedProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let mut classes = nsh_base::rich_editor::view::RichEditorClasses::default();
    classes.marks = Some(
        [
            ("bold".to_owned(), "font-bold".to_owned()),
            (
                "textStyle[color=#e11d48]".to_owned(),
                "text-red-500".to_owned(),
            ),
        ]
        .into_iter()
        .collect(),
    );
    view()
        .w(px(300.0))
        .child(
            view().test_id("capped").child(
                rich_editor()
                    .editor(session)
                    .classes(classes)
                    .max_h(px(60.0)),
            ),
        )
        .child(text("Ready"))
}

pub(crate) struct ProportionalWrapEngine;

pub(crate) struct WrapPrepared {
    text: String,
    bold: bool,
}

struct WrapLayout {
    lines: Vec<nsh_core::TextLine>,
    advances: Vec<(u32, f32, f32)>,
}

impl ProportionalWrapEngine {
    fn advance(ch: char, bold: bool) -> f32 {
        if bold {
            30.0
        } else {
            match ch {
                'W' => 120.0,
                _ => 20.0,
            }
        }
    }

    fn break_lines(
        text: &str,
        bold: bool,
        max_width: Option<Points>,
    ) -> (Vec<nsh_core::TextLine>, Vec<(u32, f32, f32)>) {
        let limit = max_width.map(|w| w.0).unwrap_or(f32::INFINITY);
        let line_h = 20.0f32;
        let mut lines = Vec::new();
        let mut advances = Vec::new();
        let mut start = 0u32;
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        let mut unit = 0u32;

        for ch in text.chars() {
            let w = Self::advance(ch, bold);
            if x > 0.0 && x + w > limit {
                lines.push(nsh_core::TextLine {
                    start,
                    end: unit,
                    x: px(0.0),
                    y: px(y),
                    width: px(x),
                    height: px(line_h),
                    ascender: px(16.0),
                    descender: px(4.0),
                    ..nsh_core::TextLine::default()
                });
                start = unit;
                x = 0.0;
                y += line_h;
            }
            advances.push((unit, x, y));
            x += w;
            unit += ch.len_utf16() as u32;
        }
        lines.push(nsh_core::TextLine {
            start,
            end: unit,
            x: px(0.0),
            y: px(y),
            width: px(x),
            height: px(line_h),
            ascender: px(16.0),
            descender: px(4.0),
            ..nsh_core::TextLine::default()
        });
        (lines, advances)
    }
}

impl nsh_core::TextEngine for ProportionalWrapEngine {
    type Prepared = WrapPrepared;

    fn draws_colors_from_text(&self) -> bool {
        true
    }

    fn prepare(&self, text: &nsh_core::AttributedText) -> Self::Prepared {
        let bold = text.spans.iter().any(|s| s.style.font_weight >= 700);
        WrapPrepared {
            text: text.text.clone(),
            bold,
        }
    }

    fn measure(&self, prepared: &Self::Prepared, max_width: Option<Points>) -> Size<Points> {
        let (lines, _) = Self::break_lines(&prepared.text, prepared.bold, max_width);
        let width = lines.iter().fold(0.0f32, |w, l| w.max(l.width.0));
        Size::new(px(width), px(lines.len() as f32 * 20.0))
    }

    fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> nsh_core::TextLayout {
        let (lines, advances) = Self::break_lines(&prepared.text, prepared.bold, Some(size.width));
        nsh_core::TextLayout(Arc::new(WrapLayout { lines, advances }))
    }

    fn lines(&self, layout: &nsh_core::TextLayout) -> Vec<nsh_core::TextLine> {
        layout
            .downcast::<WrapLayout>()
            .map_or_else(Vec::new, |l| l.lines.clone())
    }

    fn caret_rect(
        &self,
        layout: &nsh_core::TextLayout,
        position: nsh_core::TextPosition,
    ) -> Option<Bounds<Points>> {
        let l = layout.downcast::<WrapLayout>()?;
        for line in &l.lines {
            if position.offset < line.end
                || (position.offset == line.end
                    && (position.affinity == nsh_core::Affinity::Upstream
                        || l.lines.last().is_some_and(|last| last.end == line.end)))
            {
                let x = l
                    .advances
                    .iter()
                    // At its end, not where the next line's first character is.
                    .find(|&&(u, _, _)| u == position.offset && u < line.end)
                    .map_or(line.width.0, |&(_, x, _)| x);
                return Some(Bounds::new(
                    Point::new(px(x), line.y),
                    Size::new(px(0.0), line.height),
                ));
            }
        }
        let last = l.lines.last()?;
        Some(Bounds::new(
            Point::new(last.width, last.y),
            Size::new(px(0.0), last.height),
        ))
    }

    fn register_font(&self, _: &[u8]) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn equal_length_replacement_that_wraps_scrolls_the_caret_into_view() {
    // 14 narrow chars fit in 300pt (280pt); replacing the final 'i' with a wide
    // 'W' keeps both document size and UTF-16 length at 14 while wrapping onto
    // a second line below the 60pt viewport.
    let doc = paragraphs(&["one", "two", "three", "aaaaaaaaaaaaai"]);
    let captured = Arc::new(std::sync::Mutex::new(None));
    let capture = captured.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<SingleCapped>(move || {
            let ed = session(doc.clone());
            *capture.lock().unwrap() = Some(ed.clone());
            SingleCappedProps { session: Some(ed) }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start_with_text_engine(config, || ProportionalWrapEngine)
        .expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    let ed = captured.lock().unwrap().clone().expect("session mounted");
    let editor = node(&app, "capped").bounds;

    app.type_text("id:capped", "").unwrap();
    keys(&mut app, &["ctrl+end"]);
    let before = wait_in_view(&mut app, "aaaaaaaaaaaaai", editor, 0.0);
    assert!(
        (before.size.height.0 - 20.0).abs() < 0.5,
        "fits on one line before replacement: {before:?}"
    );

    keys(&mut app, &["shift+left"]);
    app.type_text("id:capped", "W").unwrap();
    assert_eq!(ed.state().selection().head(), 32);
    let wrapped = wait_in_view(&mut app, "aaaaaaaaaaaaaW", editor, 0.0);
    assert!(
        wrapped.size.height.0 >= 39.5,
        "replacement wrapped onto two lines: {wrapped:?}"
    );
    assert!(
        wrapped.top() >= editor.top() - px(0.5) && wrapped.bottom() <= editor.bottom() + px(0.5),
        "wrapped caret line stayed outside viewport: {wrapped:?} in {editor:?}"
    );
}

#[test]
fn collapsing_all_selection_in_a_windowed_document_mounts_and_shows_the_end() {
    let lines: Vec<String> = (0..400).map(|i| format!("p{i:03}")).collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let doc = paragraphs(&refs);
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<SingleCapped>(move || {
            SingleCappedProps {
                session: Some(session(doc.clone())),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.wait_for("text:p000").unwrap();
    assert!(
        !app.shows("p399"),
        "windowed 400-paragraph document should not mount p399 at scroll top"
    );

    let editor = node(&app, "capped").bounds;
    app.type_text("id:capped", "").unwrap();
    keys(&mut app, &["mod+a", "right"]);
    let last = wait_in_view(&mut app, "p399", editor, 0.0);
    assert!(
        last.top() >= editor.top() - px(0.5) && last.bottom() <= editor.bottom() + px(0.5),
        "p399 should mount and scroll inside viewport: {last:?} in {editor:?}"
    );
}

#[test]
fn metric_changing_mark_that_wraps_scrolls_the_caret_into_view() {
    // 11 regular chars fit in 300pt (220pt); bolding the entire single text
    // run keeps characters and run count identical while expanding to 330pt
    // and wrapping onto a second line below the 60pt viewport.
    let doc = paragraphs(&["one", "two", "three", "aaaaaaaaaaa"]);
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<SingleCapped>(move || {
            SingleCappedProps {
                session: Some(session(doc.clone())),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start_with_text_engine(config, || ProportionalWrapEngine)
        .expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    let editor = node(&app, "capped").bounds;

    app.type_text("id:capped", "").unwrap();
    keys(&mut app, &["ctrl+end"]);
    let before = wait_in_view(&mut app, "aaaaaaaaaaa", editor, 0.0);
    assert!(
        (before.size.height.0 - 20.0).abs() < 0.5,
        "fits on one line before bold: {before:?}"
    );

    keys(&mut app, &["home", "shift+end", "mod+b"]);
    let _ = app.wait_until(
        "bold mark wrapped and scrolled inside viewport",
        Duration::from_secs(5),
        |s| {
            s.layout_nodes().into_iter().any(|n| {
                n.text
                    .as_ref()
                    .is_some_and(|t| t.text.text == "aaaaaaaaaaa")
                    && n.bounds.size.height.0 >= 39.5
                    && n.bounds.top() >= editor.top() - px(0.5)
                    && n.bounds.bottom() <= editor.bottom() + px(0.5)
            })
        },
    );
    let wrapped = text_bounds(&app, "aaaaaaaaaaa");
    assert!(
        wrapped.size.height.0 >= 39.5,
        "bold mark wrapped onto two lines: {wrapped:?}"
    );
    assert!(
        wrapped.top() >= editor.top() - px(0.5) && wrapped.bottom() <= editor.bottom() + px(0.5),
        "bold wrapped line stayed outside viewport: {wrapped:?} in {editor:?}"
    );
}

#[test]
fn color_only_mark_on_subrange_does_not_stall_caret_scrolling() {
    // ProportionalWrapEngine reports draws_colors_from_text() == true, so
    // adding a foreground color to "cd" in "abcd" splits the text node into
    // two runs while Core reuses the existing layout without emitting
    // TextLayout. Caret scrolling in that paragraph must still succeed.
    let doc = paragraphs(&["one", "two", "three", "four", "abcd"]);
    let captured = Arc::new(std::sync::Mutex::new(None));
    let capture = captured.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<SingleCapped>(move || {
            let sess = session(doc.clone());
            *capture.lock().unwrap() = Some(sess.clone());
            SingleCappedProps {
                session: Some(sess),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start_with_text_engine(config, || ProportionalWrapEngine)
        .expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    let ed = captured.lock().unwrap().clone().expect("session mounted");
    let editor = node(&app, "capped").bounds;

    app.type_text("id:capped", "").unwrap();
    // Apply a color-only textStyle mark to "cd" (last two chars of "abcd")
    // while scrolled at the top, then jump to the end of "abcd".
    {
        let st = ed.state();
        let end = st.doc().content().size() - 1;
        let mark = st
            .schema()
            .mark(
                "textStyle",
                Some(
                    [("color".to_owned(), json!("#e11d48"))]
                        .into_iter()
                        .collect(),
                ),
            )
            .unwrap();
        let mut tr = st.tr();
        tr.add_mark(end - 2, end, mark).unwrap();
        tr.scroll_into_view();
        ed.dispatch(tr).unwrap();
    }

    // Verify that the mark actually changed the rendered foreground color on "cd"
    // so the engine takes the color-only reuse path rather than a no-op repaint.
    app.wait_until(
        "distinct foreground color on cd",
        Duration::from_secs(5),
        |s| {
            s.layout_nodes().into_iter().any(|n| {
                let Some(t) = n.text.as_ref() else {
                    return false;
                };
                t.text.text == "abcd"
                    && t.text.spans.len() >= 2
                    && t.text.spans[0].style.color != t.text.spans[1].style.color
            })
        },
    )
    .expect("textStyle mark must render a distinct foreground color on 'cd'");

    keys(&mut app, &["ctrl+end"]);
    let last = wait_in_view(&mut app, "abcd", editor, 0.0);
    assert!(
        last.top() >= editor.top() - px(0.5) && last.bottom() <= editor.bottom() + px(0.5),
        "color-marked paragraph stayed outside viewport: {last:?} in {editor:?}"
    );
    // Moving within that colored paragraph after scrolling back up still
    // scrolls it into view without needing a relayout.
    keys(&mut app, &["ctrl+home"]);
    let _ = app.wait_until("scrolled back to top", Duration::from_secs(5), |s| {
        s.layout_nodes().into_iter().any(|n| {
            n.text.as_ref().is_some_and(|t| t.text.text == "abcd")
                && n.bounds.bottom() > editor.bottom() + px(1.0)
        })
    });
    keys(&mut app, &["ctrl+end", "left"]);
    let again = wait_in_view(&mut app, "abcd", editor, 0.0);
    assert!(
        again.top() >= editor.top() - px(0.5) && again.bottom() <= editor.bottom() + px(0.5),
        "subsequent move into color-marked paragraph stalled: {again:?} in {editor:?}"
    );
}

#[derive(Clone, PartialEq, Props)]
struct ResizableEditorProps {
    session: Option<EditorSession>,
}

#[component]
fn ResizableEditor(props: ResizableEditorProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    view()
        .size_full()
        .child(
            view()
                .test_id("resizable")
                .flex_1()
                .min_h(px(0.0))
                .child(rich_editor().editor(session).size_full()),
        )
        .child(text("Ready"))
}

/// Live viewport resizes must not jump the scroll position back to an
/// off-screen caret once the previous scroll request has settled.
#[test]
fn resizing_viewport_after_scroll_settled_does_not_jump_scroll() {
    let labels: Vec<String> = (0..20).map(|i| format!("row{i:02}")).collect();
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let doc = paragraphs(&refs);
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(120.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<ResizableEditor>(
            move || ResizableEditorProps {
                session: Some(session(doc.clone())),
            },
        ))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();

    // Move caret to the bottom row and wait for scroll-into-view to settle.
    app.type_text("id:resizable", "").unwrap();
    keys(&mut app, &["ctrl+end"]);
    let editor = node(&app, "resizable").bounds;
    let last = wait_in_view(&mut app, "row19", editor, 0.0);
    assert!(
        last.top() >= editor.top() - px(0.5) && last.bottom() <= editor.bottom() + px(0.5),
        "row19 should start inside viewport before manual scroll: {last:?} vs {editor:?}"
    );

    // Manually scroll back up so row00 is at the top while caret stays at row19.
    app.scroll("id:resizable", px(-1000.0)).unwrap();
    app.wait_until(
        "row00 visible after manual scroll",
        Duration::from_secs(5),
        |s| {
            s.layout_nodes().into_iter().any(|n| {
                n.text.as_ref().is_some_and(|t| t.text.text == "row00")
                    && n.bounds.top() >= px(-0.5)
                    && n.bounds.bottom() <= px(120.5)
            })
        },
    )
    .expect("manual scroll should return to top");
    let before_top = text_bounds(&app, "row00").top();
    let mut prev_height = node(&app, "resizable").bounds.size.height;

    // Repeated live viewport resizes must actually resize the editor and keep
    // row00 anchored at the top without jumping back to row19.
    for h in [150.0, 100.0, 140.0, 120.0] {
        app.set_viewport(Size::new(px(400.0), px(h))).unwrap();
        app.wait(Duration::from_millis(20)).unwrap();
        let now_height = node(&app, "resizable").bounds.size.height;
        assert!(
            (now_height - prev_height).0.abs() > 5.0,
            "editor height did not follow viewport resize to {h}: stayed at {now_height:?}"
        );
        prev_height = now_height;
        let now_top = text_bounds(&app, "row00").top();
        assert!(
            (now_top - before_top).0.abs() < 1.0,
            "live resize to height {h} jumped scroll position: row00 moved from {before_top:?} to {now_top:?}"
        );
    }
}

/// Moving into a gap cursor between block atoms clears the pending scroll
/// request so later manual scrolling and relayout in a windowed document cannot
/// yank the viewport back to the unmounted gap.
#[test]
fn gap_cursor_clears_pending_scroll_in_windowed_document() {
    let mut content = vec![
        json!({"type": "paragraph", "content": [{"type": "text", "text": "top"}]}),
        json!({"type": "horizontalRule"}),
        json!({"type": "horizontalRule"}),
    ];
    for i in 0..350 {
        content.push(
            json!({"type": "paragraph", "content": [{"type": "text", "text": format!("g{i:03}")}]}),
        );
    }
    let doc = json!({"type": "doc", "content": content});
    let captured = Arc::new(std::sync::Mutex::new(None));
    let capture = captured.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(120.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<ResizableEditor>(
            move || {
                let sess = session(doc.clone());
                *capture.lock().unwrap() = Some(sess.clone());
                ResizableEditorProps {
                    session: Some(sess),
                }
            },
        ))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    let ed = captured.lock().unwrap().clone().expect("session mounted");

    // Enter the gap cursor between the two horizontalRule block atoms.
    app.type_text("id:resizable", "").unwrap();
    keys(&mut app, &["end", "right", "right"]);
    assert!(
        ed.state().selection().is_gap_cursor(),
        "expected gap cursor, got {:?}",
        ed.state().selection()
    );
    app.wait(Duration::from_millis(30)).unwrap();

    // Manually scroll far enough down that the top gap leaves the mounted window.
    app.scroll("id:resizable", px(4000.0)).unwrap();
    app.wait_until("top unmounted after scroll", Duration::from_secs(5), |s| {
        !s.layout_nodes()
            .into_iter()
            .any(|n| n.text.as_ref().is_some_and(|t| t.text.text == "top"))
    })
    .expect("manual scroll should move past the initial mounted window");

    // Trigger a viewport relayout: if the gap cursor had left scroll_pending
    // set, unmounted_block_span would snap the viewport back to the top.
    app.set_viewport(Size::new(px(400.0), px(150.0))).unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(
        !app.shows("top"),
        "viewport relayout yanked scroll back to the gap cursor at the top"
    );
}

/// `AllSelection` with `scroll_into_view()` must consume the pending scroll
/// request once the document end mounts so later manual scrolling back to the
/// top and viewport resizing cannot yank the user back to the bottom.
#[test]
fn all_selection_scroll_into_view_clears_pending_in_windowed_document() {
    let labels: Vec<String> = (0..400).map(|i| format!("a{i:03}")).collect();
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let doc = paragraphs(&refs);
    let captured = Arc::new(std::sync::Mutex::new(None));
    let capture = captured.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(120.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<ResizableEditor>(
            move || {
                let sess = session(doc.clone());
                *capture.lock().unwrap() = Some(sess.clone());
                ResizableEditorProps {
                    session: Some(sess),
                }
            },
        ))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.wait_for("text:a000").unwrap();
    let ed = captured.lock().unwrap().clone().expect("session mounted");

    // Select all and explicitly request scroll_into_view() on the AllSelection.
    {
        let st = ed.state();
        let mut tr = st.tr();
        tr.set_selection(nsh_base::rich_editor::state::AllSelection::new(st.doc()).into());
        tr.scroll_into_view();
        ed.dispatch(tr).unwrap();
    }
    let editor = node(&app, "resizable").bounds;
    let _ = wait_in_view(&mut app, "a399", editor, 0.0);

    // Manually scroll back to the top so a399 leaves the mounted window.
    app.scroll("id:resizable", px(-12000.0)).unwrap();
    app.wait_until(
        "a000 visible after manual scroll",
        Duration::from_secs(5),
        |s| {
            s.layout_nodes().into_iter().any(|n| {
                n.text.as_ref().is_some_and(|t| t.text.text == "a000")
                    && n.bounds.top() >= px(-0.5)
                    && n.bounds.bottom() <= px(120.5)
            })
        },
    )
    .expect("manual scroll should return to top");
    assert!(
        !app.shows("a399"),
        "a399 should unmount after scrolling back to top"
    );

    // Trigger a viewport relayout: a000 must stay visible (not yanked to a399).
    app.set_viewport(Size::new(px(400.0), px(150.0))).unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(
        app.shows("a000") && !app.shows("a399"),
        "viewport relayout yanked scroll back to AllSelection end"
    );
}

/// A reverse `CellSelection` (anchor far below, head at the top row) must keep
/// the head cell in view rather than scrolling down to the selection's bounding
/// box bottom.
#[test]
fn reverse_cell_selection_scrolls_to_head_cell() {
    let rows: Vec<Value> = (0..10)
        .map(|i| {
            json!({
                "type": "tableRow",
                "content": [{
                    "type": "tableCell",
                    "content": [{"type": "paragraph", "content": [{"type": "text", "text": format!("r{i:02}")}]}]
                }]
            })
        })
        .collect();
    let doc = json!({"type": "doc", "content": [{"type": "table", "content": rows}]});
    let captured = Arc::new(std::sync::Mutex::new(None));
    let capture = captured.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(90.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<ResizableEditor>(
            move || {
                let manager = nsh_base::rich_editor::extensions::ExtensionManager::with_core(vec![
                    nsh_base::rich_editor::extensions::kit::starter_kit(),
                    nsh_base::rich_editor::extensions::kit::table_kit(),
                ])
                .unwrap();
                let schema = manager.schema().clone();
                let parsed = schema.node_from_json(&doc).unwrap();
                let state = EditorState::create(
                    EditorStateConfig::new(schema)
                        .doc(parsed)
                        .plugins(manager.plugins()),
                )
                .unwrap();
                let sess = EditorSession::new(state, NodeViews::new());
                *capture.lock().unwrap() = Some(sess.clone());
                ResizableEditorProps {
                    session: Some(sess),
                }
            },
        ))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.wait_for("text:r00").unwrap();
    let ed = captured.lock().unwrap().clone().expect("session mounted");
    let editor = node(&app, "resizable").bounds;
    let initial_r00 = text_bounds(&app, "r00");
    assert!(
        initial_r00.top() >= editor.top() - px(0.5)
            && initial_r00.bottom() <= editor.bottom() + px(0.5),
        "r00 should start inside viewport: {initial_r00:?} vs {editor:?}"
    );

    // Build a reverse CellSelection: anchor on last row (r09), head on first row (r00).
    {
        let st = ed.state();
        let doc_node = st.doc();
        let table = doc_node.child(0);
        let mut cell_positions = Vec::new();
        let mut pos = 1; // inside table, before row 0
        for row_idx in 0..table.child_count() {
            let row = table.child(row_idx);
            cell_positions.push(pos + 1); // before cell 0 in this row
            pos += row.node_size();
        }
        let anchor_cell = doc_node.resolve(cell_positions[9]).unwrap();
        let head_cell = doc_node.resolve(cell_positions[0]).unwrap();
        let sel =
            nsh_base::rich_editor::tables::CellSelection::new(anchor_cell, head_cell).unwrap();
        let mut tr = st.tr();
        tr.set_selection(sel.into());
        tr.scroll_into_view();
        ed.dispatch(tr).unwrap();
    }

    app.wait(Duration::from_millis(60)).unwrap();
    let after_r00 = text_bounds(&app, "r00");
    assert!(
        after_r00.top() >= editor.top() - px(0.5)
            && after_r00.bottom() <= editor.bottom() + px(0.5),
        "reverse CellSelection must keep head cell r00 in view: {after_r00:?} vs {editor:?}"
    );
}

/// When a scroll-into-view request cannot resolve a target rect (for example,
/// a custom NodeView omits its editable content slot), `pending` must be
/// cleared so a later manual scroll, reveal, and live viewport resize do not
/// yank the scroll view back to the old caret.
#[test]
fn unresolvable_scroll_target_clears_pending_before_manual_scroll_and_resize() {
    unresolvable_scroll_target_clears_pending(true);
}

/// The same with the block out of view: its text never gets a layout, so the
/// request has to end without one.
#[test]
fn a_scroll_to_text_that_never_gets_a_layout_does_not_come_back() {
    unresolvable_scroll_target_clears_pending(false);
}

fn unresolvable_scroll_target_clears_pending(target_in_view: bool) {
    use nsh_base::rich_editor::state::{Decoration, Selection};

    struct ConditionalSlot;

    impl NodeView for ConditionalSlot {
        fn create(&self, cx: &NodeViewCx, node: &Node) -> AnyElement {
            if node.text_content() == "hidden19" {
                // Deliberately omit `cx.take_content()` so `scroll_target_rect`
                // returns `None` while this block is collapsed.
                view().h(px(24.0)).into_element()
            } else {
                view().children(cx.take_content()).into_element()
            }
        }

        fn update(&self, _node: &Node, _decorations: &[Decoration]) -> bool {
            false
        }

        fn editable_content_slot(&self) -> bool {
            true
        }
    }

    let mut labels: Vec<String> = (0..19).map(|i| format!("row{i:02}")).collect();
    labels.push("hidden19".to_owned());
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let doc = paragraphs(&refs);

    let captured: Arc<std::sync::Mutex<Option<EditorSession>>> =
        Arc::new(std::sync::Mutex::new(None));
    let capture = captured.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(120.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<ResizableEditor>(
            move || {
                let schema = schema();
                let parsed = schema.node_from_json(&doc).unwrap();
                let state = EditorState::create(
                    EditorStateConfig::new(schema.clone())
                        .doc(parsed)
                        .plugins(starter::plugins(&schema)),
                )
                .unwrap();
                let sess = EditorSession::new(
                    state,
                    NodeViews::new().with("paragraph", Arc::new(ConditionalSlot)),
                );
                *capture.lock().unwrap() = Some(sess.clone());
                ResizableEditorProps {
                    session: Some(sess),
                }
            },
        ))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.wait_for("text:row00").unwrap();
    let ed = captured.lock().unwrap().clone().expect("session mounted");

    // 1. Scroll down first, then request scroll_into_view on a selection inside
    // the collapsed block whose `scroll_target_rect` is `None`.
    if target_in_view {
        app.scroll("id:resizable", px(1000.0)).unwrap();
        app.wait(Duration::from_millis(40)).unwrap();
    }
    let last_pos = {
        let st = ed.state();
        let doc_node = st.doc();
        let mut pos = 0;
        for i in 0..19 {
            pos += doc_node.child(i).node_size();
        }
        pos + 1 // inside paragraph 19 ("hidden19")
    };
    {
        let st = ed.state();
        let mut tr = st.tr();
        let rp = tr.doc().resolve(last_pos).unwrap();
        tr.set_selection(Selection::near(&rp, 1));
        tr.scroll_into_view();
        ed.dispatch(tr).unwrap();
    }
    app.wait(Duration::from_millis(60)).unwrap();

    // 2. User manually scrolls back to row00 at the top.
    app.scroll("id:resizable", px(-1000.0)).unwrap();
    app.wait_until(
        "row00 visible after manual scroll",
        Duration::from_secs(5),
        |s| {
            s.layout_nodes().into_iter().any(|n| {
                n.text.as_ref().is_some_and(|t| t.text.text == "row00")
                    && n.bounds.top() >= px(-0.5)
                    && n.bounds.bottom() <= px(120.5)
            })
        },
    )
    .expect("manual scroll should return to top");
    let before_top = text_bounds(&app, "row00").top();

    // 3. Reveal paragraph 19's slot without requesting a scroll (its text now
    // lays out so `caret_rect` becomes `Some`, which would snap down if
    // `pending` had lingered).
    {
        let st = ed.state();
        let mut tr = st.tr();
        tr.insert_text("shown19", Some(last_pos), Some(last_pos + "hidden19".len()));
        ed.dispatch(tr).unwrap();
    }
    app.wait(Duration::from_millis(60)).unwrap();

    // 4. Repeated live viewport resizes must keep row00 anchored at the top.
    let mut prev_height = node(&app, "resizable").bounds.size.height;
    for h in [150.0, 100.0, 140.0, 120.0] {
        app.set_viewport(Size::new(px(400.0), px(h))).unwrap();
        app.wait(Duration::from_millis(20)).unwrap();
        let now_height = node(&app, "resizable").bounds.size.height;
        assert!(
            (now_height - prev_height).0.abs() > 5.0,
            "editor height did not follow viewport resize to {h}: stayed at {now_height:?}"
        );
        prev_height = now_height;
        let now_top = text_bounds(&app, "row00").top();
        assert!(
            (now_top - before_top).0.abs() < 1.0,
            "live resize to height {h} snapped away from row00 after unresolvable target: {before_top:?} -> {now_top:?}"
        );
    }
}

/// The labels of the paragraphs a long document has mounted.
fn mounted_rows(app: &Headless) -> usize {
    app.screen()
        .layout_nodes()
        .into_iter()
        .filter(|n| {
            n.text
                .as_ref()
                .is_some_and(|t| t.text.text.starts_with("row"))
        })
        .count()
}

/// While a long document's viewport is being resized (a zoom, a live
/// resize), its window mounts no more blocks: each step re-wraps those
/// already mounted. Once the size stays put, the window takes the new
/// viewport's (#4353).
#[test]
fn long_document_window_grows_only_after_resize_settles() {
    let labels: Vec<String> = (0..400).map(|i| format!("row{i:03}")).collect();
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let doc = paragraphs(&refs);
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(300.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<ResizableEditor>(
            move || ResizableEditorProps {
                session: Some(session(doc.clone())),
            },
        ))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    let before = mounted_rows(&app);
    assert!(before > 0 && before < 400, "a window of rows, got {before}");

    // A little taller (the height alone, so the blocks keep their
    // heights): the blocks mounted for 300pt still cover 400pt.
    app.set_viewport(Size::new(px(400.0), px(400.0))).unwrap();
    let resizing = mounted_rows(&app);
    assert!(
        resizing <= before,
        "the window grew during the resize: {before} -> {resizing}"
    );
    // The visible part stays mounted all the same.
    assert!(app.shows("row000"));

    app.wait_until(
        "the window grows once settled",
        Duration::from_secs(5),
        |s| {
            s.layout_nodes()
                .into_iter()
                .filter(|n| {
                    n.text
                        .as_ref()
                        .is_some_and(|t| t.text.text.starts_with("row"))
                })
                .count()
                > before
        },
    )
    .expect("the window should take the taller viewport's blocks after the resize");
}

/// An editor, and `jump`: a button centering the text numbered 45.
#[component]
fn JumpingEditor(props: ResizableEditorProps) -> impl IntoElement {
    let r = component_ref::<nsh_base::rich_editor::view::RichEditor>();
    let session = props.session.clone().expect("a session");
    let read = session.clone();
    view()
        .size_full()
        .child(
            view()
                .test_id("resizable")
                .flex_1()
                .min_h(px(0.0))
                .child(rich_editor().editor(session).size_full().component_ref(&r)),
        )
        .child(
            view()
                .test_id("jump")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    let mut target = None;
                    read.state().doc().descendants(&mut |node, pos, _, _| {
                        if node.is_text() && node.text_content().starts_with("row045") {
                            target = Some(pos);
                        }
                        true
                    });
                    let mut options =
                        nsh_base::rich_editor::view::RichEditorScrollOptions::default();
                    options.block = Some(nsh_core::ScrollAlignment::Center);
                    options.animated = Some(false);
                    r.api::<nsh_base::rich_editor::view::RichEditorApi>()
                        .unwrap()
                        .scroll_to_position(target.unwrap() as u32, Some(options));
                }),
        )
        .child(text("Ready"))
}

/// The text numbered `i`: its wide glyphs take several times the lines the
/// core estimates before it lays the text out.
fn long_row(i: usize) -> String {
    format!("row{i:03}{}", "W".repeat(40))
}

/// Opens `doc` the way apps run: the scroll view culls its content, so only
/// what is near the viewport is rendered and laid out (test drivers lay out
/// everything otherwise).
fn start_culled(doc: Value) -> (Headless, EditorSession) {
    let (mut app, ed) = start_culled_in::<JumpingEditor>(doc);
    app.type_text("id:resizable", "").unwrap();
    (app, ed)
}

/// [`start_culled`] in the view `C` puts the editor in.
fn start_culled_in<C: Component<Props = ResizableEditorProps>>(
    doc: Value,
) -> (Headless, EditorSession) {
    let captured = Arc::new(std::sync::Mutex::new(None));
    let capture = captured.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(600.0), px(300.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<C>(move || {
            let sess = session(paragraphs(&["first"]));
            *capture.lock().unwrap() = Some(sess.clone());
            ResizableEditorProps {
                session: Some(sess),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start_with_text_engine(config, || ProportionalWrapEngine)
        .expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.engine().control().set_content_culling(true);
    let ed = captured.lock().unwrap().clone().expect("session mounted");

    let state = ed.state();
    let doc = state.schema().node_from_json(&doc).unwrap();
    let mut tr = state.tr();
    tr.replace_with(0, state.doc().content().size(), doc.content().clone())
        .unwrap();
    let start = Selection::at_start(tr.doc());
    tr.set_selection(start);
    ed.dispatch(tr).unwrap();
    app.wait(Duration::from_millis(200)).unwrap();
    assert!(
        !app.shows(&long_row(45)),
        "the text to scroll to is not laid out yet"
    );
    (app, ed)
}

/// Documents of long texts: every block mounted, windowed, and all of the
/// texts in one list.
fn culled_documents() -> [(&'static str, usize, Value); 3] {
    let row = |i| json!({"type": "paragraph", "content": [{"type": "text", "text": long_row(i)}]});
    let doc = |content: Vec<Value>| json!({"type": "doc", "content": content});
    let items = (0..60).map(|i| json!({"type": "listItem", "content": [row(i)]}));
    let list = json!({"type": "bulletList", "content": items.collect::<Vec<_>>()});
    [
        ("mounted", 60, doc((0..60).map(row).collect())),
        ("windowed", 400, doc((0..400).map(row).collect())),
        ("one list", 60, doc(vec![list])),
    ]
}

/// Ctrl+End brings the caret into view where the end of the document was
/// never near the viewport, so it has no layout to scroll to (#7603).
#[test]
fn ctrl_end_shows_the_caret_in_a_text_not_laid_out_yet() {
    // A list gets an empty paragraph after it, which holds the caret.
    for (name, count, doc) in culled_documents().into_iter().take(2) {
        let (mut app, _) = start_culled(doc);
        keys(&mut app, &["ctrl+end"]);
        app.wait(Duration::from_millis(300)).unwrap();
        let editor = node(&app, "resizable").bounds;
        let last = long_row(count - 1);
        assert!(app.shows(&last), "{name}: the end of the document shows");
        let end = text_bounds(&app, &last);
        assert!(
            end.bottom() <= editor.bottom() + px(0.5) && end.bottom() >= editor.top() + px(20.0),
            "{name}: the last line, at the bottom of {end:?}, is not in {editor:?}"
        );
        let (off, _) = view_features::sink_off(&app, &last);
        assert!(off < 2.0, "{name}: the caret is {off} off the last line");

        // The request is over: a scroll away and back stays where it is put.
        app.scroll("id:resizable", px(-2000.0)).unwrap();
        app.wait(Duration::from_millis(100)).unwrap();
        app.scroll("id:resizable", px(1700.0)).unwrap();
        app.wait(Duration::from_millis(100)).unwrap();
        let moved = text_bounds(&app, &last);
        assert!(
            moved.bottom() > editor.bottom() + px(100.0),
            "{name}: scrolled back to the caret by itself: {moved:?}"
        );
    }
}

/// `scroll_to_position` reaches a text not laid out yet too, and aligns it
/// by its real place.
#[test]
fn scroll_to_position_reaches_a_text_not_laid_out_yet() {
    for (name, _, doc) in culled_documents() {
        let (mut app, _) = start_culled(doc);
        app.press("id:jump").unwrap();
        app.wait(Duration::from_millis(300)).unwrap();
        let editor = node(&app, "resizable").bounds;
        assert!(app.shows(&long_row(45)), "{name}: the text shows");
        // Its first line, where the position is, is centered.
        let line = text_bounds(&app, &long_row(45)).top() + px(10.0);
        let middle = (editor.top() + editor.bottom()) * 0.5;
        assert!(
            (line - middle).0.abs() < 2.0,
            "{name}: the line at {line:?}, the middle at {middle:?}"
        );
    }
}

/// Moves the caret into the text that starts with `label`, from the app.
fn reveal_text(session: &EditorSession, label: &str) {
    let state = session.state();
    let mut target = None;
    state.doc().descendants(&mut |node, pos, _, _| {
        if node.is_text() && node.text_content().starts_with(label) {
            target = Some(pos);
        }
        true
    });
    let mut tr = state.tr();
    let at = tr.doc().resolve(target.expect("the text")).unwrap();
    tr.set_selection(Selection::near(&at, 1));
    tr.scroll_into_view();
    session.dispatch(tr).unwrap();
}

/// The items not rendered yet are placed by the average height of those that
/// are, however long their texts turn out to be.
#[test]
fn a_caret_in_a_list_of_uneven_items_is_revealed() {
    let label = |i: usize| format!("row{i:03}{}", "W".repeat(if i < 32 { 0 } else { 90 }));
    let items: Vec<Value> = (0..100)
        .map(|i| {
            json!({"type": "listItem", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": label(i)}]}
            ]})
        })
        .collect();
    let (mut app, ed) = start_culled(json!({"type": "doc", "content": [
        {"type": "bulletList", "content": items}
    ]}));
    for i in [41, 90] {
        reveal_text(&ed, &label(i));
        app.wait(Duration::from_millis(300)).unwrap();
        assert!(app.shows(&label(i)), "item {i} shows");
        let editor = node(&app, "resizable").bounds;
        let top = text_bounds(&app, &label(i)).top();
        assert!(
            top >= editor.top() - px(0.5) && top + px(20.0) <= editor.bottom() + px(0.5),
            "item {i}: the caret's line at {top:?} is not in {editor:?}"
        );
    }
}

/// An editor as tall as its document, far down a scroll view of the app's,
/// where `open` puts it.
#[component]
fn EditorBelowTheFold(props: ResizableEditorProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let opened = signal(false);
    view()
        .size_full()
        .child(
            view()
                .test_id("open")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || opened.set(true)),
        )
        .child(
            scroll()
                .test_id("outer")
                .flex_1()
                .min_h(px(0.0))
                .child(view().h(px(2000.0)).flex_shrink_0())
                .child(dynamic(move || {
                    opened.get().then(|| {
                        view()
                            .flex_shrink_0()
                            .child(rich_editor().editor(session.clone()))
                            .into_element()
                    })
                })),
        )
        .child(text("Ready"))
}

/// The scroll views around the editor are what bring its text near, so they
/// go to its estimated place first.
#[test]
fn a_caret_not_laid_out_yet_is_revealed_in_the_scroll_view_around() {
    let [(_, _, doc), ..] = culled_documents();
    let (mut app, ed) = start_culled_in::<EditorBelowTheFold>(doc);
    app.press("id:open").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(!app.shows(&long_row(0)), "the editor is not laid out yet");
    reveal_text(&ed, "row045");
    app.wait(Duration::from_millis(300)).unwrap();
    assert!(app.shows(&long_row(45)), "the text shows");
    let outer = node(&app, "outer").bounds;
    let top = text_bounds(&app, &long_row(45)).top();
    assert!(
        top >= outer.top() - px(0.5) && top + px(20.0) <= outer.bottom() + px(0.5),
        "the caret's line at {top:?} is not in {outer:?}"
    );
}
