//! Touch selection on a phone: a long press selects the word under the
//! finger and opens the system's edit menu, whose actions edit through the
//! editor's own transactions (undo takes them back); a long press on blank
//! space places the caret with the caret's menu. The menu leaves out what
//! cannot apply.

use nsh_testing::DragOptions;

use super::*;

/// One line, with `beta` at 6..10 (7..11 in the document).
const LINE: &str = "alpha beta gamma";

fn phone(doc: Value) -> Headless {
    start_with(doc, Os::Ios, true, Idiom::Phone)
}

/// The selection the app last heard (`from`, `to`).
fn selection(app: &Headless) -> (usize, usize) {
    let line = app
        .screen()
        .texts()
        .into_iter()
        .find_map(|t| t.strip_prefix("Sel ").map(str::to_owned))
        .expect("the selection's line");
    let (from, to) = line.split_once('-').unwrap();
    (from.parse().unwrap(), to.parse().unwrap())
}

fn labels(app: &Headless) -> Vec<String> {
    app.menu()
        .unwrap_or_default()
        .into_iter()
        .map(|e| e.label)
        .collect()
}

#[test]
fn a_long_press_selects_a_word_and_its_menu_copies_and_cuts_it() {
    let mut app = phone(paragraphs(&[LINE]));
    let at = char_point(&app, LINE, 7);
    app.long_press_at(&format!("text:{LINE}"), at).unwrap();
    assert_eq!(selection(&app), (7, 11));
    // Nothing on the clipboard: no Paste.
    assert_eq!(labels(&app), ["Cut", "Copy", "Select All"]);
    app.choose_menu_item("Copy").unwrap();
    assert_eq!(app.screen().clipboard(), Some("beta"));
    // With its HTML, as a keyboard copy writes it.
    assert_eq!(
        app.screen()
            .clipboard_item()
            .and_then(|item| item.html.as_deref()),
        Some(r#"<p data-pm-slice="1 1 []">beta</p>"#)
    );
    assert!(app.menu().is_none());
    // Cut, then undo: the word comes back.
    app.long_press_at(&format!("text:{LINE}"), at).unwrap();
    assert_eq!(labels(&app), ["Cut", "Copy", "Paste", "Select All"]);
    app.choose_menu_item("Cut").unwrap();
    see(&mut app, &doc("alpha  gamma"));
    keys(&mut app, &["cmd+z"]);
    see(&mut app, &doc(LINE));
}

#[test]
fn select_all_from_the_menu_selects_the_document() {
    let mut app = phone(paragraphs(&[LINE, "end"]));
    app.long_press(&format!("text:{LINE}")).unwrap();
    app.choose_menu_item("Select All").unwrap();
    see(&mut app, &format!("Sel 0-{}", LINE.len() + 2 + 5));
    // The menu opens again over everything, without Select All.
    assert_eq!(labels(&app), ["Cut", "Copy"]);
}

#[test]
fn a_long_press_on_blank_space_places_the_caret_with_its_menu() {
    // The middle of the line is in the spaces between its words.
    let line = "ab          cd";
    let mut app = phone(paragraphs(&[line]));
    let at = char_point(&app, line, 7);
    app.long_press_at(&format!("text:{line}"), at).unwrap();
    let (from, to) = selection(&app);
    assert!(
        from == to && from > 3 && from < 13,
        "the caret in the spaces: {from}-{to}"
    );
    // Nothing on the clipboard: no Paste.
    assert_eq!(labels(&app), ["Select All"]);
    app.choose_menu_item("Select All").unwrap();
    see(&mut app, &format!("Sel 0-{}", line.len() + 2));
    assert_eq!(labels(&app), ["Cut", "Copy"]);
}

/// A tap on the caret opens its menu and leaves the caret where it is, with
/// the marks set for the text typed there (a toolbar's bold).
#[test]
fn a_tap_on_the_caret_keeps_stored_marks() {
    let mut app = phone(paragraphs(&[""]));
    app.type_text("id:editor", "ab").unwrap();
    keys(&mut app, &["mod+b"]);
    // Past the line's end, on the caret.
    app.press_at("text:ab", char_point(&app, "ab", 2)).unwrap();
    see(&mut app, "Sel 3-3");
    // Nothing on the clipboard: no Paste.
    assert_eq!(labels(&app), ["Select All"]);
    app.type_text("id:editor", "c").unwrap();
    see(&mut app, r#"Tree doc(paragraph("ab", bold("c")))"#);
}

#[test]
fn a_long_press_selects_with_the_pointer_meta() {
    let (mut app, noted) =
        super::selection::start_noting_pointer(paragraphs(&[LINE]), Os::Ios, Idiom::Phone);
    let at = char_point(&app, LINE, 7);
    app.long_press_at(&format!("text:{LINE}"), at).unwrap();
    see(&mut app, "Sel 7-11");
    assert_eq!(noted.lock().unwrap().last(), Some(&true));
}

/// An editor on a phone whose selection handles' knobs have typed styles
/// (`StyleRefinement`, as a Rust app types them): 17 points square, the
/// start's 23 wide (`selectionHandleStart` comes after `selectionHandle`).
#[component]
fn TypedKnobs(props: HarnessProps) -> impl IntoElement {
    use nsh_base::{rich_editor::view::RichEditorStyles, text_view::PartStyle};
    use nsh_core::element::StyleRefinement;

    let mut styles = RichEditorStyles::default();
    styles.selection_handle = Some(PartStyle(
        StyleRefinement::default().w(px(17.0)).h(px(17.0)).into(),
    ));
    styles.selection_handle_start = Some(PartStyle(StyleRefinement::default().w(px(23.0)).into()));
    view()
        .child(
            view().test_id("editor").w(px(360.0)).h(px(400.0)).child(
                rich_editor()
                    .editor(props.session.clone().expect("a session"))
                    .styles(styles)
                    .size_full(),
            ),
        )
        .child(text("Ready"))
}

#[test]
fn typed_selection_handle_styles_merge_in_order_the_later_winning() {
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(800.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<TypedKnobs>(|| {
            HarnessProps {
                session: Some(session(paragraphs(&[LINE]))),
            }
        }))
    };
    config.environment.os = Os::Ios;
    config.environment.apple_keyboard = true;
    config.environment.idiom = Idiom::Phone;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, "Ready");
    let at = char_point(&app, LINE, 7);
    app.long_press_at(&format!("text:{LINE}"), at).unwrap();
    let sizes: Vec<(f32, f32)> = app
        .screen()
        .layout_nodes()
        .iter()
        .map(|n| (n.bounds.size.width.0, n.bounds.size.height.0))
        .collect();
    assert!(sizes.contains(&(23.0, 17.0)), "the start's knob: {sizes:?}");
    assert!(sizes.contains(&(17.0, 17.0)), "the end's knob: {sizes:?}");
    // The stems take the knobs' paint, not their size: each is still the
    // line's height.
    let plain = {
        let mut app = phone(paragraphs(&[LINE]));
        let at = char_point(&app, LINE, 7);
        app.long_press_at(&format!("text:{LINE}"), at).unwrap();
        stems(&app)
    };
    let stems = stems(&app);
    assert_eq!(stems.len(), 2, "{stems:?}");
    assert_eq!(
        stems.iter().map(|b| b.size).collect::<Vec<_>>(),
        plain.iter().map(|b| b.size).collect::<Vec<_>>()
    );
}

/// The stems of the selection handles on screen (their clipping boxes, 2
/// points wide), from left to right.
fn stems(app: &Headless) -> Vec<Bounds<Points>> {
    let mut stems: Vec<_> = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|n| n.clips && n.bounds.size.width == px(2.0))
        .map(|n| n.bounds)
        .collect();
    stems.sort_by(|a, b| a.origin.x.0.total_cmp(&b.origin.x.0));
    stems
}

#[test]
fn a_selection_handle_on_ios_has_a_stem_along_the_end_s_line() {
    let mut app = phone(paragraphs(&[LINE]));
    assert!(stems(&app).is_empty());
    let at = char_point(&app, LINE, 7);
    app.long_press_at(&format!("text:{LINE}"), at).unwrap();
    assert_eq!(selection(&app), (7, 11));
    let stems = stems(&app);
    assert_eq!(stems.len(), 2, "a stem at each end: {stems:?}");
    let (start, end) = (stems[0], stems[1]);
    // Both along the one line, the line's height, the start's before the
    // word and the end's after it.
    assert_eq!(start.origin.y, end.origin.y);
    assert_eq!(start.size.height, end.size.height);
    assert!(start.size.height > px(10.0), "{start:?}");
    assert!(
        start.origin.x < at.x && at.x < end.origin.x,
        "{stems:?} {at:?}"
    );
}

#[test]
fn a_selection_handle_on_android_is_a_knob_alone() {
    let mut app = start_with(paragraphs(&[LINE]), Os::Android, false, Idiom::Phone);
    let at = char_point(&app, LINE, 7);
    app.long_press_at(&format!("text:{LINE}"), at).unwrap();
    assert_eq!(selection(&app), (7, 11));
    assert_eq!(stems(&app), []);
}

/// The issue's editor (#4251): a phone's editor whose root has a little
/// padding (and a border), in a padded view.
#[component]
fn PaddedRoot(props: HarnessProps) -> impl IntoElement {
    use nsh_base::{rich_editor::view::RichEditorStyles, text_view::PartStyle};
    use nsh_core::element::StyleRefinement;

    let mut styles = RichEditorStyles::default();
    styles.root = Some(PartStyle(
        StyleRefinement::default()
            .min_h(px(96.0))
            .px(px(12.0))
            .py(px(8.0))
            .border_2()
            .into(),
    ));
    let session = props.session.clone().expect("a session");
    let sel = {
        let session = session.clone();
        move || {
            let state = session.state();
            let s = state.selection();
            format!("{}-{}", s.from(), s.to())
        }
    };
    let shown = signal(sel());
    view()
        .p(px(16.0))
        .child(
            view().test_id("editor").w(px(360.0)).child(
                rich_editor()
                    .editor(session)
                    .styles(styles)
                    .w_full()
                    .on_selection_change(move |_: &_| shown.set(sel())),
            ),
        )
        .child(text(move || format!("Sel {}", shown.get())))
        .child(text("Ready"))
}

fn padded_phone(doc: Value) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(800.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<PaddedRoot>(move || {
            HarnessProps {
                session: Some(session(doc.clone())),
            }
        }))
    };
    config.environment.os = Os::Ios;
    config.environment.apple_keyboard = true;
    config.environment.idiom = Idiom::Phone;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, "Ready");
    app
}

/// The knobs of the selection handles on screen (10 points square), from
/// top to bottom, each with the part of it that shows: its box cut by the
/// views around it that clip (`overflow: hidden`, scroll views).
fn knobs(app: &Headless) -> Vec<(Bounds<Points>, Option<Bounds<Points>>)> {
    let nodes = app.screen().layout_nodes();
    let by_id: std::collections::HashMap<_, _> = nodes.iter().map(|n| (n.id, n)).collect();
    let mut knobs: Vec<_> = nodes
        .iter()
        .filter(|n| n.bounds.size == Size::new(px(10.0), px(10.0)))
        .map(|n| {
            let mut shown = Some(n.bounds);
            let mut at = by_id.get(&n.parent);
            while let Some(p) = at {
                if p.clips || p.scroll.is_some() {
                    shown = shown.and_then(|s| {
                        let i = s.intersect(&p.bounds);
                        (i.size.width > px(0.0) && i.size.height > px(0.0)).then_some(i)
                    });
                }
                at = by_id.get(&p.parent);
            }
            (n.bounds, shown)
        })
        .collect();
    knobs.sort_by(|a, b| a.0.origin.y.0.total_cmp(&b.0.origin.y.0));
    knobs
}

/// A word on the first and only line selected: the start's knob above the
/// line and the end's below it show whole, past the content box (#4251).
#[test]
fn the_knobs_of_a_selection_on_the_first_and_last_lines_show_whole() {
    let mut app = padded_phone(paragraphs(&[LINE]));
    let at = char_point(&app, LINE, 7);
    app.long_press_at(&format!("text:{LINE}"), at).unwrap();
    let knobs = knobs(&app);
    assert_eq!(knobs.len(), 2, "{knobs:?}");
    let line = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == LINE))
        .unwrap()
        .bounds;
    let (start, end) = (knobs[0], knobs[1]);
    // Above the line and below it.
    assert!(
        start.0.origin.y + start.0.size.height <= line.origin.y + px(0.5),
        "{start:?} {line:?}"
    );
    assert!(
        end.0.origin.y >= line.origin.y + line.size.height - px(0.5),
        "{end:?} {line:?}"
    );
    for (knob, shown) in knobs {
        assert_eq!(shown, Some(knob), "the knob shows whole");
    }
    // The stems along the line, past the root's border and padding.
    for stem in stems(&app) {
        assert!(
            (stem.origin.y - line.origin.y).0.abs() < 0.5,
            "{stem:?} {line:?}"
        );
        assert!(
            (stem.size.height - line.size.height).0.abs() < 0.5,
            "{stem:?} {line:?}"
        );
    }
    let stems = stems(&app);
    assert!(
        stems[0].origin.x < at.x + line.origin.x && at.x + line.origin.x < stems[1].origin.x,
        "{stems:?}"
    );
}

/// The same with lines above and below: the start's knob on the second
/// line and the end's on the one before last show whole too, and over a
/// multi-line selection the two are on different lines.
#[test]
fn the_knobs_of_a_selection_across_lines_show_whole() {
    let lines = ["first line", LINE, "third line"];
    let mut app = padded_phone(paragraphs(&lines));
    let at = char_point(&app, LINE, 7);
    app.long_press_at(&format!("text:{LINE}"), at).unwrap();
    app.choose_menu_item("Select All").unwrap();
    let knobs = knobs(&app);
    assert_eq!(knobs.len(), 2, "{knobs:?}");
    assert!(
        knobs[1].0.origin.y - knobs[0].0.origin.y > px(30.0),
        "{knobs:?}"
    );
    for (knob, shown) in knobs {
        assert_eq!(shown, Some(knob), "the knob shows whole");
    }
}

/// A finger on the start's knob, hanging above the first line outside the
/// content box, takes the handle: dragging it to the line's start grows the
/// selection to the start of the text.
#[test]
fn the_start_s_knob_above_the_first_line_drags_its_end() {
    use nsh_testing::{TouchAction, TouchPointer};

    let mut app = padded_phone(paragraphs(&[LINE]));
    let at = char_point(&app, LINE, 7);
    app.long_press_at(&format!("text:{LINE}"), at).unwrap();
    assert_eq!(selection(&app), (7, 11));
    let nodes = app.screen().layout_nodes();
    let knob = knobs(&app)[0].0;
    let knob = nodes.iter().find(|n| n.bounds == knob).unwrap();
    // The knob's slot, in the handle: the view the finger lands on.
    let slot = nodes.iter().find(|n| n.id == knob.parent).unwrap();
    let handle = nodes.iter().find(|n| n.id == slot.parent).unwrap();
    let down = Point::new(
        knob.bounds.origin.x - handle.bounds.origin.x + knob.bounds.size.width / 2.0,
        knob.bounds.origin.y - handle.bounds.origin.y + knob.bounds.size.height / 2.0,
    );
    let to = |dx: f32| Point::new(down.x + px(dx), down.y);
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: format!("view:{}", handle.id),
                position: Some(down),
            },
            TouchAction::Move {
                position: to(-10.0),
            },
            TouchAction::Move {
                position: to(-30.0),
            },
            TouchAction::Move {
                position: to(-60.0),
            },
            TouchAction::Move {
                position: to(-200.0),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    assert_eq!(selection(&app), (1, 11));
}

/// A handle whose line scrolled out of the editor goes with it rather than
/// being drawn over what is around the editor.
#[test]
fn a_handle_goes_when_its_line_scrolls_out_of_view() {
    let mut lines = vec![LINE];
    let filler: Vec<String> = (0..60).map(|i| format!("line {i}")).collect();
    lines.extend(filler.iter().map(String::as_str));
    let mut app = phone(paragraphs(&lines));
    let at = char_point(&app, LINE, 7);
    app.long_press_at(&format!("text:{LINE}"), at).unwrap();
    assert_eq!(selection(&app), (7, 11));
    let tall = |app: &Headless| {
        stems(app)
            .into_iter()
            .filter(|b| b.size.height > px(0.0))
            .count()
    };
    assert_eq!(tall(&app), 2);
    app.scroll("editor", px(200.0)).unwrap();
    assert_eq!(selection(&app), (7, 11));
    assert_eq!(tall(&app), 0, "{:?}", stems(&app));
}

/// A phone's editor whose root is rounded and bordered, with no padding:
/// the root does not clip on a touch screen (the knobs hang out of it).
#[component]
fn RoundRoot(props: HarnessProps) -> impl IntoElement {
    use nsh_base::{rich_editor::view::RichEditorStyles, text_view::PartStyle};
    use nsh_core::element::StyleRefinement;

    let mut styles = RichEditorStyles::default();
    styles.root = Some(PartStyle(
        StyleRefinement::default()
            .min_h(px(96.0))
            .rounded(px(24.0))
            .border_1()
            .into(),
    ));
    let session = props.session.clone().expect("a session");
    let sel = {
        let session = session.clone();
        move || {
            let state = session.state();
            let s = state.selection();
            format!("{}-{}", s.from(), s.to())
        }
    };
    let shown = signal(sel());
    view()
        .p(px(16.0))
        .child(
            view().test_id("editor").w(px(360.0)).child(
                rich_editor()
                    .editor(session)
                    .styles(styles)
                    .w_full()
                    .on_selection_change(move |_: &_| shown.set(sel())),
            ),
        )
        .child(text(move || format!("Sel {}", shown.get())))
        .child(text("Ready"))
}

/// A rounded root with no padding: the text clips to the root's rounded
/// corners inside its border, as a root that clipped did, and the knobs
/// of a selection on the first line still show whole (#4258).
#[test]
fn a_rounded_root_clips_the_text_to_its_corners() {
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(800.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<RoundRoot>(move || {
            HarnessProps {
                session: Some(session(paragraphs(&[LINE]))),
            }
        }))
    };
    config.environment.os = Os::Ios;
    config.environment.apple_keyboard = true;
    config.environment.idiom = Idiom::Phone;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, "Ready");
    let nodes = app.screen().layout_nodes();
    let by_id: std::collections::HashMap<_, _> = nodes.iter().map(|n| (n.id, n)).collect();
    let line = nodes
        .iter()
        .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == LINE))
        .unwrap();
    // The views around the text that clip: the innermost of them that is
    // not a scroll view (the viewport) has the root's corners less its
    // border.
    let mut clipping = Vec::new();
    let mut at = by_id.get(&line.parent);
    while let Some(p) = at {
        if p.clips && p.scroll.is_none() {
            clipping.push(*p);
        }
        at = by_id.get(&p.parent);
    }
    let viewport = clipping.first().expect("a view clipping the text");
    assert_eq!(viewport.corners, [px(23.0); 4], "{viewport:?}");

    let at = char_point(&app, LINE, 7);
    app.long_press_at(&format!("text:{LINE}"), at).unwrap();
    let knobs = knobs(&app);
    assert_eq!(knobs.len(), 2, "{knobs:?}");
    for (knob, shown) in knobs {
        assert_eq!(shown, Some(knob), "the knob shows whole");
    }
}

/// Mac Catalyst (UIKit's Mac idiom) runs the iOS backend, which reports the
/// mouse as a finger: a drag across the text still selects what it swept,
/// as the mouse does on macOS (#4414).
#[test]
fn a_mouse_drag_selects_under_mac_catalyst() {
    let mut app = start_with(paragraphs(&[LINE]), Os::Ios, true, Idiom::Mac);
    // From the middle of the line's view (past the text's end) back past
    // its start: the whole line.
    app.drag(
        &format!("text:{LINE}"),
        Point::new(px(-400.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    assert_eq!(selection(&app), (1, LINE.len() + 1));
    // A mouse drag opens no touch edit menu.
    assert!(app.menu().is_none());
}

/// Under Mac Catalyst a click that wobbles less than a press's slop stays
/// a click: it selects nothing.
#[test]
fn a_click_that_wobbles_under_mac_catalyst_selects_nothing() {
    let mut app = start_with(paragraphs(&[LINE]), Os::Ios, true, Idiom::Mac);
    app.drag(
        &format!("text:{LINE}"),
        Point::new(px(-5.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    let (from, to) = selection(&app);
    assert_eq!(from, to, "nothing selected: {from}-{to}");
}

/// On a phone a finger's drag across the text scrolls rather than
/// selecting (a long press selects).
#[test]
fn a_finger_drag_on_a_phone_selects_nothing() {
    let mut app = phone(paragraphs(&[LINE]));
    app.drag(
        &format!("text:{LINE}"),
        Point::new(px(-400.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    let (from, to) = selection(&app);
    assert_eq!(from, to, "nothing selected: {from}-{to}");
}

/// The insertion handle's knob on screen (Android), with the view a finger
/// takes it by: the hit area holding the knob's slot.
fn caret_handle(app: &Headless) -> Option<(Bounds<Points>, nsh_testing::LayoutNode)> {
    let nodes = app.screen().layout_nodes();
    let knob = knobs(app).into_iter().next()?.0;
    let knob = nodes.iter().find(|n| n.bounds == knob)?;
    let slot = nodes.iter().find(|n| n.id == knob.parent)?;
    let handle = nodes.iter().find(|n| n.id == slot.parent)?;
    Some((knob.bounds, handle.clone()))
}

/// A tap on Android shows the insertion handle; a finger drags it along
/// the line and lifts: the handle stays under the new caret, and goes once
/// it was left untouched for its timeout (4 seconds), as Android's own
/// text views keep it.
#[test]
fn the_insertion_handle_stays_after_a_drag_until_its_timeout() {
    use nsh_testing::{TouchAction, TouchPointer};

    let mut app = start_with(paragraphs(&[LINE]), Os::Android, false, Idiom::Phone);
    let at = char_point(&app, LINE, 2);
    app.press_at(&format!("text:{LINE}"), at).unwrap();
    let (knob, handle) = caret_handle(&app).expect("a tap shows the insertion handle");
    let caret = selection(&app);
    assert_eq!(caret.0, caret.1);
    let down = Point::new(
        knob.origin.x - handle.bounds.origin.x + knob.size.width / 2.0,
        knob.origin.y - handle.bounds.origin.y + knob.size.height / 2.0,
    );
    let advance = (char_point(&app, LINE, 1).x - char_point(&app, LINE, 0).x).0;
    let to = |chars: f32| Point::new(down.x + px(advance * chars), down.y);
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: format!("view:{}", handle.id),
                position: Some(down),
            },
            TouchAction::Move { position: to(1.0) },
            TouchAction::Move { position: to(3.0) },
            TouchAction::Move { position: to(6.0) },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    let moved = selection(&app);
    assert_eq!(moved.0, moved.1);
    assert!(
        moved.0 > caret.0 + 3,
        "the caret followed: {caret:?} → {moved:?}"
    );
    let (after, _) = caret_handle(&app).expect("the handle stays after the drag");
    assert!(after.origin.x > knob.origin.x, "{knob:?} → {after:?}");
    // Android reports where the sink's caret lands after each value the
    // editor sets it to (the text before the caret); the report of the
    // tap's value, come after the drag's, is no move of the caret back.
    sink_caret(&mut app, (caret.0 - 1) as u32);
    // Past the wait a move of the sink's caret may take (`SINK_TEXT_WAIT`).
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(selection(&app), moved, "a late report of an old value");
    assert!(
        caret_handle(&app).is_some(),
        "the handle stays after a late report"
    );
    app.wait(Duration::from_millis(3300)).unwrap();
    assert!(
        caret_handle(&app).is_some(),
        "the handle stays until its timeout"
    );
    app.wait(Duration::from_millis(1000)).unwrap();
    assert!(
        caret_handle(&app).is_none(),
        "the handle goes after its timeout"
    );
    assert_eq!(selection(&app), moved);
}

/// Taps the insertion handle with a finger, `at` (a point in the line's
/// text): the handle covers the caret's line, so on a device a second tap
/// where the first one placed the caret lands on it.
fn tap_caret_handle(app: &mut Headless, at: Point<Points>) {
    use nsh_testing::{TouchAction, TouchPointer};

    let (_, handle) = caret_handle(app).expect("the insertion handle");
    let text = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.text.as_ref().is_some_and(|t| t.text.text == LINE))
        .expect("the line's text");
    let page = text.bounds.origin + at;
    assert!(
        handle.bounds.contains(&page),
        "the handle covers the tap: {:?} {page:?}",
        handle.bounds
    );
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: format!("view:{}", handle.id),
                position: Some(page - handle.bounds.origin),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
}

/// The second tap of a double tap lands on the insertion handle the first
/// one showed (Android): it still selects the word and opens its menu.
#[test]
fn a_double_tap_whose_second_tap_is_on_the_insertion_handle_selects_the_word() {
    let mut app = start_with(paragraphs(&[LINE]), Os::Android, false, Idiom::Phone);
    let at = char_point(&app, LINE, 8);
    app.press_at(&format!("text:{LINE}"), at).unwrap();
    app.wait(Duration::from_millis(150)).unwrap();
    tap_caret_handle(&mut app, at);
    assert_eq!(selection(&app), (7, 11));
    assert_eq!(labels(&app), ["Cut", "Copy", "Select all"]);
    assert_eq!(knobs(&app).len(), 2, "the word's handles, not the caret's");
}

/// The insertion handle an earlier tap showed still covers the line: both
/// taps of a double tap land on it, and select the word too. Apart, they
/// open and close the menu at the caret.
#[test]
fn a_double_tap_on_the_insertion_handles_line_selects_the_word() {
    let mut app = start_with(paragraphs(&[LINE]), Os::Android, false, Idiom::Phone);
    let at = char_point(&app, LINE, 8);
    app.press_at(&format!("text:{LINE}"), at).unwrap();
    let caret = selection(&app);
    for menu in [vec!["Select all"], vec![]] {
        app.wait(Duration::from_millis(400)).unwrap();
        tap_caret_handle(&mut app, at);
        assert_eq!(selection(&app), caret);
        assert_eq!(labels(&app), menu);
    }
    app.wait(Duration::from_millis(400)).unwrap();
    tap_caret_handle(&mut app, at);
    tap_caret_handle(&mut app, at);
    assert_eq!(selection(&app), (7, 11));
    assert_eq!(labels(&app), ["Cut", "Copy", "Select all"]);
}

/// The insertion handle's knob hangs over the next line. A double tap's
/// second tap on it selects the word on the caret's line; taps on the knob
/// alone open and close the menu, however soon they come.
#[test]
fn a_tap_on_the_insertion_handles_knob_is_never_the_next_lines() {
    let start = || {
        let mut app = start_with(
            paragraphs(&[LINE, "delta epsilon"]),
            Os::Android,
            false,
            Idiom::Phone,
        );
        let at = char_point(&app, LINE, 8);
        app.press_at(&format!("text:{LINE}"), at).unwrap();
        // The knob's middle, in the line's text.
        let (knob, handle) = caret_handle(&app).expect("the insertion handle");
        let y = knob.center().y - handle.bounds.origin.y;
        (app, Point::new(at.x, y))
    };
    let (mut app, on_knob) = start();
    tap_caret_handle(&mut app, on_knob);
    assert_eq!(selection(&app), (7, 11));

    let (mut app, on_knob) = start();
    let caret = selection(&app);
    app.wait(Duration::from_millis(400)).unwrap();
    tap_caret_handle(&mut app, on_knob);
    assert_eq!(labels(&app), ["Select all"]);
    tap_caret_handle(&mut app, on_knob);
    assert!(app.menu().is_none());
    assert_eq!(selection(&app), caret);
}
