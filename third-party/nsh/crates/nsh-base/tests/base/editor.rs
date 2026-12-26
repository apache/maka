//! `Editor`: the rows in view show their text and line numbers; typing
//! into the editor's input inserts at the caret and reports the text; the
//! keys of code editors move, select and edit; a controlled value replaces
//! the text; the ref searches, replaces and folds; a read-only editor
//! moves but never edits; a long text makes only the rows in view; a
//! decoration's label shows in place of its range until the caret comes;
//! and a block holds the app's content between two lines.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_base::editor::{
    Editor, EditorApi, EditorChange, EditorCommand, EditorEdit, EditorEvent, EditorFoldRange,
    EditorPosition, EditorSearch, EditorSearchResult, EditorSelection, editor,
};
use nsh_core::{
    AccessibilityValue, MountItem, NodeId, PayloadValue, PointerEvents, Size,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::{Headless, Screen};

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    /// The first text (`defaultValue`, or the parent's first `value`).
    text: String,
    /// The editor's `language`.
    language: Option<String>,
    /// The parent controls the text (`value`, set again from `onChange`).
    controlled: bool,
    /// The editor's `readOnly`.
    read_only: bool,
}

fn props(text: &str) -> HarnessProps {
    HarnessProps {
        text: text.into(),
        language: None,
        controlled: false,
        read_only: false,
    }
}

/// Selections as text: `line:column` for a caret, `anchor-head` for a
/// range, the primary last.
fn selections_text(selections: &[EditorSelection]) -> String {
    let at = |p: nsh_base::editor::EditorPosition| format!("{}:{}", p.line, p.column);
    selections
        .iter()
        .map(|s| match s.anchor == s.head {
            true => at(s.head),
            false => format!("{}-{}", at(s.anchor), at(s.head)),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// An editor of 600 × 400 at the top left (in a view `editor`), and what
/// the app heard from it: the text (`Value "…"`), how many changes, the
/// selections, the search's result, where it scrolled (`Scrolled x y
/// content-width content-height width height`) and how many times; buttons
/// run the ref's methods.
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let value = signal(props.text.clone());
    let changes = signal(0u32);
    let selections = signal(String::from("0:0"));
    let matches = signal(String::from("-"));
    let replaced = signal(0u32);
    let from_api = signal(String::new());
    let search = signal(None::<EditorSearch>);
    let scrolled = signal(String::from("-"));
    let scrolls = signal(0u32);
    let wrap = signal(false);
    let ed = component_ref::<Editor>();
    let api = move |f: &dyn Fn(&EditorApi)| {
        if let Some(api) = ed.api::<EditorApi>() {
            f(&api);
        }
    };
    let button = move |id: &str, f: Box<dyn Fn(&EditorApi)>| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .on_press(move || api(&*f))
    };
    let mut el = editor()
        .language(props.language.clone().map(SharedString::from))
        .read_only(props.read_only)
        .tab_size(4u32)
        .search(move || search.get())
        .soft_wrap(move || wrap.get())
        .on_scroll(move |e: &EditorEvent| {
            if let EditorEvent::Scroll(offset, content, size) = e {
                scrolled.set(format!(
                    "{} {} {} {} {} {}",
                    offset.x.0,
                    offset.y.0,
                    content.width.0,
                    content.height.0,
                    size.width.0,
                    size.height.0
                ));
                scrolls.update(|n| *n += 1);
            }
        })
        .on_change(move |e: &EditorChange| {
            value.set(e.value.to_string());
            changes.update(|n| *n += 1);
        })
        .on_selection_change(move |all: &Vec<EditorSelection>| selections.set(selections_text(all)))
        .on_search_change(move |r: &EditorSearchResult| {
            let current = r.current.map_or("-".to_string(), |c| c.to_string());
            matches.set(format!("{} {current}", r.count));
        })
        .component_ref(&ed)
        .size_full();
    el = match props.controlled {
        true => el.value(move || SharedString::from(value.get())),
        false => el.default_value(props.text.clone()),
    };
    view()
        .child(view().test_id("editor").w(px(600.0)).h(px(400.0)).child(el))
        // A long text would push what follows off screen: only short ones
        // show.
        .child(text(move || {
            let value = value.get();
            match value.len() < 2000 {
                true => format!("Value {value:?}"),
                false => "Value …".into(),
            }
        }))
        .child(text(move || format!("Changes {}", changes.get())))
        .child(text(move || format!("Sel {}", selections.get())))
        .child(text(move || format!("Matches {}", matches.get())))
        .child(text(move || format!("Replaced {}", replaced.get())))
        .child(text(move || format!("Api {:?}", from_api.get())))
        .child(text(move || format!("Scrolled {}", scrolled.get())))
        .child(text(move || format!("Scrolls {}", scrolls.get())))
        .child(
            view()
                .flex_row()
                .child(button(
                    "read-api",
                    Box::new(move |a| from_api.set(a.value())),
                ))
                .child(
                    view()
                        .test_id("set-parent")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || value.set("from parent\nsecond".into())),
                )
                .child(
                    view()
                        .test_id("search")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || search.set(Some(EditorSearch::new("foo")))),
                )
                .child(button(
                    "find-next",
                    Box::new(|a| a.run(EditorCommand::FindNext)),
                ))
                .child(button(
                    "replace-all",
                    Box::new(move |a| replaced.set(a.replace_all("baz".into()).count)),
                ))
                .child(button("fold-0", Box::new(|a| a.fold(0))))
                .child(button("unfold-0", Box::new(|a| a.unfold(0))))
                .child(button("to-4000", Box::new(|a| a.scroll_to_line(4000))))
                .child(button("to-2000", Box::new(|a| a.scroll_to_line(2000))))
                .child(button(
                    "to-offset",
                    Box::new(|a| a.set_scroll_offset(point(px(40.0), px(200.0)))),
                ))
                .child(
                    view()
                        .test_id("wrap")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || wrap.update(|w| *w = !*w)),
                )
                .child(button("set-bar", Box::new(|a| a.set_value("bar".into()))))
                .child(
                    view()
                        .test_id("parent-bar")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || value.set("bar".into())),
                )
                .child(button(
                    "undo-sel",
                    Box::new(|a| a.run(EditorCommand::UndoSelection)),
                )),
        )
}

/// The harness of `props` on a Linux desktop's headless surface (`mod` is
/// Control), shown.
fn start(props: HarnessProps) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props.clone()
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Changes 0").unwrap();
    app
}

/// The app's bar theme belongs to the editor's scroll view, not its
/// one-point input sink, even when typing fills that sink.
#[test]
fn the_caret_sink_has_no_built_in_scrollbar() {
    use nsh_base::{ScrollbarLook, ScrollbarMode, ScrollbarTheme, set_scrollbar_theme};

    #[component]
    fn ThemedEditor() -> impl IntoElement {
        let mut look = ScrollbarLook::default();
        look.class = Some("absolute inset-y-0 right-0 w-[10px]".into());
        look.thumb_class = Some("w-full".into());
        look.accessibility_label = Some("Editor scroll bar".into());
        let mut theme = ScrollbarTheme::default();
        theme.mode = ScrollbarMode::Always;
        theme.vertical = Some(look);
        set_scrollbar_theme(Some(theme));
        view().w(px(600.0)).h(px(200.0)).child(
            editor()
                .accessibility_label("Code")
                .default_value("a line\n".repeat(40))
                .size_full(),
        )
    }

    #[derive(Default)]
    struct Seen {
        bars: std::collections::HashSet<NodeId>,
        scrolls: std::collections::HashSet<NodeId>,
        parents: HashMap<NodeId, NodeId>,
    }
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<ThemedEditor>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let seen = Arc::new(Mutex::new(Seen::default()));
    let into = seen.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some("Editor scroll bar") =>
                {
                    seen.bars.insert(*id);
                }
                MountItem::ScrollConfig { id, .. } => {
                    seen.scrolls.insert(*id);
                }
                MountItem::Insert { parent, child, .. } => {
                    seen.parents.insert(*child, *parent);
                }
                _ => {}
            }
        }
    });
    app.first_render().unwrap();
    app.type_text("label:Code", "typed into the caret sink")
        .unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.bars.len(),
        1,
        "only the text area's vertical bar is made"
    );
    let mut at = *seen.bars.iter().next().unwrap();
    let mut in_scroll = false;
    // Component hosts can sit between the track and its scroll view.
    for _ in 0..seen.parents.len() {
        let Some(&parent) = seen.parents.get(&at) else {
            break;
        };
        if seen.scrolls.contains(&parent) {
            in_scroll = true;
            break;
        }
        at = parent;
    }
    assert!(
        in_scroll,
        "the remaining bar belongs to the editor's scroll view"
    );
}

/// `scrollbarInset` keeps the editor's bars within it, as a scroll view's:
/// the vertical scroll view takes it whole; the horizontal one (no soft
/// wrap) its left, right and bottom, the left less the gutter's width,
/// which already keeps its bar that far from the editor's left.
#[test]
fn the_scroll_bars_keep_within_the_scrollbar_inset() {
    const INSET: EdgeInsets = EdgeInsets {
        top: Points(8.0),
        right: Points(4.0),
        bottom: Points(6.0),
        left: Points(12.0),
    };

    #[component]
    fn InsetEditor() -> impl IntoElement {
        let inset = signal(INSET);
        let gutter = signal(true);
        let button =
            |id: &str, f: Box<dyn Fn()>| view().test_id(id).w(px(20.0)).h(px(20.0)).on_press(f);
        view()
            .child(
                view().w(px(600.0)).h(px(200.0)).child(
                    editor()
                        .default_value("a long line ".repeat(200))
                        .line_numbers(move || gutter.get())
                        .folding(move || gutter.get())
                        .scrollbar_inset(move || inset.get())
                        .size_full(),
                ),
            )
            .child(button("no-gutter", Box::new(move || gutter.set(false))))
            .child(button(
                "clear",
                Box::new(move || inset.set(EdgeInsets::default())),
            ))
    }

    #[derive(Default)]
    struct Seen {
        horizontal: HashMap<NodeId, bool>,
        insets: HashMap<NodeId, EdgeInsets>,
    }
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root::<InsetEditor>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let seen = Arc::new(Mutex::new(Seen::default()));
    let into = seen.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::ScrollConfig { id, horizontal, .. } => {
                    seen.horizontal.insert(*id, *horizontal);
                }
                MountItem::ScrollBehavior { id, behavior } => {
                    seen.insets.insert(*id, behavior.scrollbar_inset);
                }
                _ => {}
            }
        }
    });
    app.first_render().unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    // The editor's scroll view along each axis: the one sent an inset.
    let (vertical_id, horizontal_id) = {
        let seen = seen.lock().unwrap();
        let of = |horizontal: bool| {
            let mut found = seen.insets.iter().filter(|(id, inset)| {
                seen.horizontal.get(id) == Some(&horizontal) && **inset != EdgeInsets::default()
            });
            let (id, _) = found.next().expect("the scroll view's inset");
            assert!(found.next().is_none(), "one scroll view per axis");
            *id
        };
        (of(false), of(true))
    };
    // The last inset each of them was sent.
    let insets = |app: &mut Headless| {
        app.run_for(Duration::from_millis(50)).unwrap();
        let seen = seen.lock().unwrap();
        (seen.insets[&vertical_id], seen.insets[&horizontal_id])
    };
    let along_the_bottom = |left: f32| EdgeInsets {
        top: px(0.0),
        left: px(left),
        ..INSET
    };

    let (vertical, horizontal) = insets(&mut app);
    assert_eq!(vertical, INSET, "the vertical bar takes the inset whole");
    assert_eq!(
        horizontal,
        along_the_bottom(0.0),
        "the gutter is wider than the left inset"
    );

    // Without a gutter the text area starts at the editor's left.
    app.press("id:no-gutter").unwrap();
    let (vertical, horizontal) = insets(&mut app);
    assert_eq!(vertical, INSET);
    assert_eq!(horizontal, along_the_bottom(12.0));

    app.press("id:clear").unwrap();
    assert_eq!(
        insets(&mut app),
        (EdgeInsets::default(), EdgeInsets::default())
    );
}

/// Waits until a text on screen reads `text`.
fn see(app: &mut Headless, text: &str) {
    app.wait_for(&format!("text:{text}")).unwrap();
}

/// What the harness shows of text `text`.
fn value(text: &str) -> String {
    format!("Value {text:?}")
}

/// Focuses the editor, as a press into its input does (its keys are bound
/// while it has the focus).
fn focus(app: &mut Headless) {
    app.type_text("id:editor", "").unwrap();
}

fn keys(app: &mut Headless, list: &[&str]) {
    for k in list {
        app.press_key(k).unwrap();
    }
}

/// The texts on screen that start with `prefix`.
fn count_texts(app: &Headless, prefix: &str) -> usize {
    app.screen()
        .texts()
        .iter()
        .filter(|t| t.trim_start().starts_with(prefix))
        .count()
}

/// The line numbers on screen.
fn count_numbers(app: &Headless) -> usize {
    app.screen()
        .texts()
        .iter()
        .filter(|t| !t.trim().is_empty() && t.trim().parse::<u32>().is_ok())
        .count()
}

#[test]
fn a_default_value_shows_its_rows_and_line_numbers() {
    let mut app = start(props("alpha\nbeta\ngamma"));
    for shown in ["alpha", "beta", "gamma", "1", "2", "3"] {
        see(&mut app, shown);
    }
    assert!(!app.shows("4"));
    assert_eq!(count_numbers(&app), 3);
}

#[test]
fn testing_value_reads_the_document_instead_of_the_keyboard_sink() {
    let mut p = props("Hallo\nworld");
    p.controlled = true;
    let mut app = start(p);
    assert_eq!(
        app.screen().input_text("id:editor"),
        Ok(Some("Hallo\nworld"))
    );
    app.type_text("id:editor", "A").unwrap();
    assert_eq!(
        app.screen().input_text("id:editor"),
        Ok(Some("AHallo\nworld"))
    );
    app.press("id:set-parent").unwrap();
    assert_eq!(
        app.screen().input_text("id:editor"),
        Ok(Some("from parent\nsecond"))
    );
}

#[test]
fn typing_inserts_at_the_caret_and_reports_the_text() {
    let mut app = start(props("hello"));
    app.type_text("id:editor", "Hi ").unwrap();
    see(&mut app, &value("Hi hello"));
    see(&mut app, "Sel 0:3");
    see(&mut app, "Hi hello");
    // One report per character typed.
    see(&mut app, "Changes 3");
    // After a move the input starts again from nothing: still at the caret.
    keys(&mut app, &["end"]);
    app.type_text("id:editor", "!").unwrap();
    see(&mut app, &value("Hi hello!"));
}

#[test]
fn typing_an_auto_closed_bracket_reports_the_caret_move() {
    let mut app = start(props(""));
    app.type_text("id:editor", "[").unwrap();
    see(&mut app, &value("[]"));
    see(&mut app, "Sel 0:1");

    // Typing the existing closer moves the caret without editing the text.
    app.type_text("id:editor", "]").unwrap();
    see(&mut app, "Sel 0:2");
    see(&mut app, &value("[]"));
    see(&mut app, "Changes 1");
}

#[test]
fn typing_the_same_text_after_moving_the_caret_inserts_it() {
    let mut app = start(props(""));
    app.type_text("id:editor", "a").unwrap();
    see(&mut app, &value("a"));
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 0:0");
    app.type_text("id:editor", "a").unwrap();
    see(&mut app, &value("aa"));
}

/// The sink's text changed to `text`, as a platform reports it. The
/// headless driver does not expose an input's node id, so the event goes to
/// every node; only the sink listens to it.
fn sink_text(app: &mut Headless, text: &str) {
    for id in 1..4096 {
        app.engine().control().dispatch_event(
            id,
            EventKind::ChangeText,
            EventPayload::Text {
                text: text.to_owned(),
                count: 0,
            },
        );
    }
    app.wait(Duration::from_millis(50)).unwrap();
}

/// The platform moved the sink's own caret to UTF-16 offset `at` of its
/// text, without a key (an input method that types a pair of brackets and
/// puts its caret between them). Sent to every node, as [`sink_text`] is.
fn sink_caret(app: &mut Headless, at: u32) {
    for id in 1..4096 {
        app.engine().control().dispatch_event(
            id,
            EventKind::SelectionChange,
            EventPayload::Map(vec![
                ("start", PayloadValue::Number(f64::from(at))),
                ("end", PayloadValue::Number(f64::from(at))),
            ]),
        );
    }
    app.wait(Duration::from_millis(50)).unwrap();
}

#[test]
fn the_caret_follows_an_input_method_that_moves_it_between_a_pair() {
    let mut app = start(props("f"));
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 0:1");
    // The input method types both halves, then puts its caret between them.
    sink_text(&mut app, "()");
    see(&mut app, &value("f()"));
    see(&mut app, "Sel 0:3");
    sink_caret(&mut app, 1);
    see(&mut app, "Sel 0:2");
    // What it types next goes in there, with the caret after it.
    sink_text(&mut app, "(x)");
    see(&mut app, &value("f(x)"));
    see(&mut app, "Sel 0:3");
    sink_caret(&mut app, 2);
    sink_text(&mut app, "(xy)");
    see(&mut app, &value("f(xy)"));
    see(&mut app, "Sel 0:4");
}

#[test]
fn arrows_move_and_shift_arrows_select() {
    let mut app = start(props("abc\ndef"));
    focus(&mut app);
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 0:1");
    keys(&mut app, &["down"]);
    see(&mut app, "Sel 1:1");
    keys(&mut app, &["shift+right"]);
    see(&mut app, "Sel 1:1-1:2");
    // Backspace deletes the selection.
    keys(&mut app, &["backspace"]);
    see(&mut app, &value("abc\ndf"));
    see(&mut app, "Sel 1:1");
    keys(&mut app, &["backspace"]);
    see(&mut app, &value("abc\nf"));
    keys(&mut app, &["up", "end"]);
    see(&mut app, "Sel 0:3");
}

#[test]
fn enter_indents_after_an_opening_bracket() {
    let mut app = start(HarnessProps {
        language: Some("rust".into()),
        ..props("fn main() {}")
    });
    focus(&mut app);
    keys(&mut app, &["end", "left", "enter"]);
    see(&mut app, &value("fn main() {\n    \n}"));
    see(&mut app, "Sel 1:4");
    // The new rows show.
    see(&mut app, "}");
    see(&mut app, "3");
}

#[test]
fn tab_indents_at_the_caret() {
    let mut app = start(props("a"));
    focus(&mut app);
    keys(&mut app, &["tab"]);
    see(&mut app, &value("    a"));
    see(&mut app, "Sel 0:4");
    keys(&mut app, &["shift+tab"]);
    see(&mut app, &value("a"));
}

#[test]
fn undo_takes_back_typing_and_redo_does_it_again() {
    let mut app = start(props("x"));
    app.type_text("id:editor", "abc").unwrap();
    see(&mut app, &value("abcx"));
    keys(&mut app, &["mod+z"]);
    see(&mut app, &value("x"));
    see(&mut app, "Sel 0:0");
    keys(&mut app, &["mod+shift+z"]);
    see(&mut app, &value("abcx"));
}

#[test]
fn mod_d_adds_the_next_occurrence_and_typing_replaces_each() {
    let mut app = start(props("foo bar foo"));
    focus(&mut app);
    keys(&mut app, &["mod+d"]);
    see(&mut app, "Sel 0:0-0:3");
    keys(&mut app, &["mod+d"]);
    see(&mut app, "Sel 0:0-0:3 0:8-0:11");
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, &value("x bar x"));
    see(&mut app, "Sel 0:1 0:7");
}

#[test]
fn alt_up_moves_the_caret_s_line_up() {
    let mut app = start(props("a\nb\nc"));
    focus(&mut app);
    keys(&mut app, &["down", "down"]);
    see(&mut app, "Sel 2:0");
    keys(&mut app, &["alt+up"]);
    see(&mut app, &value("a\nc\nb"));
    see(&mut app, "Sel 1:0");
    keys(&mut app, &["alt+down"]);
    see(&mut app, &value("a\nb\nc"));
}

#[test]
fn mod_slash_comments_the_line_out_and_back_in() {
    let mut app = start(HarnessProps {
        language: Some("rust".into()),
        ..props("let a = 1;")
    });
    focus(&mut app);
    keys(&mut app, &["mod+/"]);
    see(&mut app, &value("// let a = 1;"));
    // The row reads it too (a `text:` selector starting with `/` is a
    // regular expression's).
    assert!(app.shows("// let a = 1;"));
    keys(&mut app, &["mod+/"]);
    see(&mut app, &value("let a = 1;"));
}

#[test]
fn a_controlled_value_from_the_parent_replaces_the_text() {
    let mut app = start(HarnessProps {
        controlled: true,
        ..props("first")
    });
    see(&mut app, "first");
    app.press("id:set-parent").unwrap();
    see(&mut app, "from parent");
    see(&mut app, "second");
    see(&mut app, "2");
    app.press("id:read-api").unwrap();
    see(&mut app, "Api \"from parent\\nsecond\"");
    // The parent's own value is not reported back to it.
    assert!(app.shows("Changes 0"));
    // The parent's value was an edit undo takes back, which is reported.
    focus(&mut app);
    keys(&mut app, &["mod+z"]);
    see(&mut app, &value("first"));
    see(&mut app, "Changes 1");
    keys(&mut app, &["mod+shift+z"]);
    see(&mut app, &value("from parent\nsecond"));
    // Typing goes through the parent, which sets it again.
    keys(&mut app, &["ctrl+home"]);
    see(&mut app, "Sel 0:0");
    app.type_text("id:editor", "> ").unwrap();
    see(&mut app, &value("> from parent\nsecond"));
    see(&mut app, "> from parent");
    app.press("id:read-api").unwrap();
    see(&mut app, "Api \"> from parent\\nsecond\"");
}

/// A parent that passes `onChange` back late: the reports wait in a queue
/// until `echo` passes the oldest back as `value`, one per press.
#[component]
fn LaggingParent() -> impl IntoElement {
    let value = signal(String::new());
    let queue = signal(std::collections::VecDeque::<String>::new());
    let last = signal(String::new());
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(400.0)).child(
                editor()
                    .value(move || SharedString::from(value.get()))
                    .on_change(move |e: &EditorChange| {
                        last.set(e.value.to_string());
                        queue.update(|q| q.push_back(e.value.to_string()));
                    })
                    .size_full(),
            ),
        )
        .child(text(move || format!("Value {:?}", last.get())))
        .child(text(move || format!("Queued {}", queue.get().len())))
        .child(
            view()
                .test_id("echo")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    let mut popped = None;
                    queue.update(|q| popped = q.pop_front());
                    if let Some(t) = popped {
                        value.set(t);
                    }
                }),
        )
}

/// More keystrokes than any small bound arrive before the parent passes
/// the first of them back; the late echoes are not taken as new texts
/// (#5319).
#[test]
fn late_echoes_of_a_long_burst_of_typing_keep_it_in_order() {
    let mut app = start_component::<LaggingParent>("Queued 0");
    // The first echo makes the editor controlled.
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, "Queued 1");
    app.press("id:echo").unwrap();
    see(&mut app, "Queued 0");
    let long = "the quick brown fox jumps over the lazy dog, ".repeat(4);
    app.type_text("id:editor", &long).unwrap();
    let n = long.chars().count();
    see(&mut app, &format!("Queued {n}"));
    for _ in 0..n {
        app.press("id:echo").unwrap();
    }
    see(&mut app, "Queued 0");
    app.type_text("id:editor", "!").unwrap();
    see(&mut app, &value(&format!("x{long}!")));
}

/// Typing two or more keys before the very first `onChange` report comes
/// back still recognizes that oldest report as an echo rather than
/// replacing the text and moving the caret back.
#[test]
fn late_echoes_of_initial_typing_keep_the_caret_at_the_end() {
    let mut app = start_component::<LaggingParent>("Queued 0");
    app.type_text("id:editor", "ab").unwrap();
    see(&mut app, "Queued 2");
    app.press("id:echo").unwrap();
    see(&mut app, "Queued 1");
    see(&mut app, "ab");
    app.press("id:echo").unwrap();
    see(&mut app, "Queued 0");
    see(&mut app, "ab");
    app.type_text("id:editor", "g").unwrap();
    see(&mut app, &value("abg"));
    see(&mut app, "abg");

    // Typing again after only the first report echoed (while the second is
    // still in flight) keeps every keystroke in order once the queue drains.
    let mut app = start_component::<LaggingParent>("Queued 0");
    app.type_text("id:editor", "ab").unwrap();
    see(&mut app, "Queued 2");
    app.press("id:echo").unwrap();
    see(&mut app, "Queued 1");
    app.type_text("id:editor", "g").unwrap();
    see(&mut app, &value("abg"));
    see(&mut app, "Queued 2");
    app.press("id:echo").unwrap();
    app.press("id:echo").unwrap();
    see(&mut app, "Queued 0");
    see(&mut app, "abg");
}

/// A long burst typed right after mount (with no prior warm-up echo) keeps
/// every keystroke in order as the late echoes replay.
#[test]
fn late_echoes_of_an_initial_long_burst_keep_it_in_order() {
    let mut app = start_component::<LaggingParent>("Queued 0");
    let long = "the quick brown fox jumps over the lazy dog, ".repeat(4);
    app.type_text("id:editor", &long).unwrap();
    let n = long.chars().count();
    see(&mut app, &format!("Queued {n}"));
    for _ in 0..n {
        app.press("id:echo").unwrap();
    }
    see(&mut app, "Queued 0");
    app.type_text("id:editor", "!").unwrap();
    see(&mut app, &value(&format!("{long}!")));
}

/// An app that binds `value` to its own draft signal (never echoing `onChange`
/// back) can still write an earlier typed text such as a revert/history state.
#[component]
fn NonEchoingDraftParent() -> impl IntoElement {
    let draft = signal(String::new());
    let last = signal(String::new());
    let ed = component_ref::<Editor>();
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(400.0)).child(
                editor()
                    .value(move || SharedString::from(draft.get()))
                    .on_change(move |e: &EditorChange| last.set(e.value.to_string()))
                    .component_ref(&ed)
                    .size_full(),
            ),
        )
        .child(text(move || format!("Value {:?}", last.get())))
        .child(
            view()
                .test_id("revert-ab")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || draft.set("ab".into())),
        )
        .child(
            view()
                .test_id("read-api")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = ed.api::<EditorApi>() {
                        last.set(api.value());
                    }
                }),
        )
}

#[test]
fn non_echoing_app_can_write_back_an_earlier_typed_text() {
    let mut app = start_component::<NonEchoingDraftParent>("Value \"\"");
    app.type_text("id:editor", "abc").unwrap();
    see(&mut app, &value("abc"));
    app.press("id:revert-ab").unwrap();
    app.press("id:read-api").unwrap();
    see(&mut app, &value("ab"));
}

#[component]
fn NonEchoingInitialDraftParent() -> impl IntoElement {
    let draft = signal(String::from("init"));
    let last = signal(String::from("init"));
    let ed = component_ref::<Editor>();
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(400.0)).child(
                editor()
                    .value(move || SharedString::from(draft.get()))
                    .on_change(move |e: &EditorChange| last.set(e.value.to_string()))
                    .component_ref(&ed)
                    .size_full(),
            ),
        )
        .child(text(move || format!("Value {:?}", last.get())))
        .child(
            view()
                .test_id("revert-initxy")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || draft.set("initxy".into())),
        )
        .child(
            view()
                .test_id("reset-init")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || draft.set("init".into())),
        )
        .child(
            view()
                .test_id("read-api")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = ed.api::<EditorApi>() {
                        last.set(api.value());
                    }
                }),
        )
}

#[test]
fn non_echoing_app_can_reset_to_its_initial_value() {
    let mut app = start_component::<NonEchoingInitialDraftParent>("Value \"init\"");
    focus(&mut app);
    keys(&mut app, &["end"]);
    app.type_text("id:editor", "xyz").unwrap();
    see(&mut app, &value("initxyz"));
    app.press("id:revert-initxy").unwrap();
    app.press("id:read-api").unwrap();
    see(&mut app, &value("initxy"));

    focus(&mut app);
    keys(&mut app, &["backspace", "backspace"]);
    app.type_text("id:editor", "!").unwrap();
    see(&mut app, &value("init!"));
    app.press("id:reset-init").unwrap();
    app.press("id:read-api").unwrap();
    see(&mut app, &value("init"));
    see(&mut app, "init");
}

/// Imperative `set_value` clears pending unechoed history on a controlled
/// editor so a subsequent `value` update back to an earlier text is applied
/// rather than swallowed as a stale echo.
#[component]
fn ResetAfterBurstParent() -> impl IntoElement {
    let value = signal(String::new());
    let last = signal(String::new());
    let ed = component_ref::<Editor>();
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(400.0)).child(
                editor()
                    .value(move || SharedString::from(value.get()))
                    .on_change(move |e: &EditorChange| last.set(e.value.to_string()))
                    .component_ref(&ed)
                    .size_full(),
            ),
        )
        .child(text(move || format!("Value {:?}", last.get())))
        .child(
            view()
                .test_id("echo-last")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || value.set(last.get_untracked())),
        )
        .child(
            view()
                .test_id("reset")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = ed.api::<EditorApi>() {
                        api.set_value("reset".into());
                    }
                }),
        )
        .child(
            view()
                .test_id("sync-same")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = ed.api::<EditorApi>() {
                        let current = api.value();
                        api.set_value(current);
                    }
                }),
        )
        .child(
            view()
                .test_id("restore-xa")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || value.set("xa".into())),
        )
        .child(
            view()
                .test_id("read-api")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = ed.api::<EditorApi>() {
                        last.set(api.value());
                    }
                }),
        )
}

#[test]
fn set_value_clears_pending_unechoed_reports() {
    let mut app = start_component::<ResetAfterBurstParent>("Value \"\"");
    // The first echo makes the editor controlled (`State::echoes = true`).
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, &value("x"));
    app.press("id:echo-last").unwrap();
    app.type_text("id:editor", "a").unwrap();
    see(&mut app, &value("xa"));
    app.press("id:reset").unwrap();
    see(&mut app, &value("reset"));
    app.press("id:restore-xa").unwrap();
    app.press("id:read-api").unwrap();
    see(&mut app, &value("xa"));
}

#[test]
fn set_value_with_same_text_clears_pending_unechoed_reports() {
    let mut app = start_component::<ResetAfterBurstParent>("Value \"\"");
    // The first echo makes the editor controlled (`State::echoes = true`).
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, &value("x"));
    app.press("id:echo-last").unwrap();
    app.type_text("id:editor", "ab").unwrap();
    see(&mut app, &value("xab"));
    app.press("id:sync-same").unwrap();
    app.press("id:restore-xa").unwrap();
    app.press("id:read-api").unwrap();
    see(&mut app, &value("xa"));
}

#[test]
fn a_search_finds_its_matches_and_replace_all_replaces_them() {
    let mut app = start(props("foo bar foo\nfoo"));
    app.press("id:search").unwrap();
    see(&mut app, "Matches 3 -");
    app.press("id:find-next").unwrap();
    see(&mut app, "Matches 3 0");
    see(&mut app, "Sel 0:0-0:3");
    app.press("id:find-next").unwrap();
    see(&mut app, "Matches 3 1");
    see(&mut app, "Sel 0:8-0:11");
    app.press("id:replace-all").unwrap();
    see(&mut app, "Replaced 3");
    see(&mut app, &value("baz bar baz\nbaz"));
    see(&mut app, "Matches 0 -");
    see(&mut app, "baz bar baz");
}

#[derive(Clone, PartialEq, Props)]
struct RegexSearchProps {
    text: String,
    query: String,
}

#[component]
fn RegexSearchHarness(props: RegexSearchProps) -> impl IntoElement {
    let selections = signal(String::from("0:0"));
    let matches = signal(String::from("-"));
    let search = signal(None::<EditorSearch>);
    let ed = component_ref::<Editor>();
    let api = move |f: &dyn Fn(&EditorApi)| {
        if let Some(api) = ed.api::<EditorApi>() {
            f(&api);
        }
    };
    let button = move |id: &str, f: Box<dyn Fn(&EditorApi)>| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .on_press(move || api(&*f))
    };
    let query = props.query;
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
                editor()
                    .default_value(props.text)
                    .search(move || search.get())
                    .on_selection_change(move |all: &Vec<EditorSelection>| {
                        selections.set(selections_text(all));
                    })
                    .on_search_change(move |r: &EditorSearchResult| {
                        let current = r.current.map_or("-".to_string(), |c| c.to_string());
                        matches.set(format!("{} {current}", r.count));
                    })
                    .component_ref(&ed)
                    .size_full(),
            ),
        )
        .child(text(move || format!("Sel {}", selections.get())))
        .child(text(move || format!("Matches {}", matches.get())))
        .child(
            view()
                .flex_row()
                .child(
                    view()
                        .test_id("search")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || {
                            let mut s = EditorSearch::new(query.clone());
                            s.regex = true;
                            search.set(Some(s));
                        }),
                )
                .child(button(
                    "find-next",
                    Box::new(|a| a.run(EditorCommand::FindNext)),
                ))
                .child(button(
                    "find-prev",
                    Box::new(|a| a.run(EditorCommand::FindPrevious)),
                )),
        )
}

fn start_regex_search(text: &str, query: &str) -> Headless {
    let props = RegexSearchProps {
        text: text.into(),
        query: query.into(),
    };
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<RegexSearchHarness>(
            move || props.clone(),
        ))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Matches 0 -").unwrap();
    app
}

#[test]
fn find_next_and_previous_step_through_zero_length_regex_matches() {
    let mut app = start_regex_search("one\ntwo\nthree", "^");
    app.press("id:search").unwrap();
    see(&mut app, "Matches 3 0");
    see(&mut app, "Sel 0:0");
    for (expected_matches, expected_sel) in [
        ("Matches 3 1", "Sel 1:0"),
        ("Matches 3 2", "Sel 2:0"),
        ("Matches 3 0", "Sel 0:0"),
    ] {
        app.press("id:find-next").unwrap();
        see(&mut app, expected_matches);
        see(&mut app, expected_sel);
    }
    for (expected_matches, expected_sel) in [
        ("Matches 3 2", "Sel 2:0"),
        ("Matches 3 1", "Sel 1:0"),
        ("Matches 3 0", "Sel 0:0"),
    ] {
        app.press("id:find-prev").unwrap();
        see(&mut app, expected_matches);
        see(&mut app, expected_sel);
    }

    let mut app = start_regex_search("one\ntwo\nthree", "$");
    app.press("id:search").unwrap();
    see(&mut app, "Matches 3 -");
    for (expected_matches, expected_sel) in [
        ("Matches 3 0", "Sel 0:3"),
        ("Matches 3 1", "Sel 1:3"),
        ("Matches 3 2", "Sel 2:5"),
        ("Matches 3 0", "Sel 0:3"),
    ] {
        app.press("id:find-next").unwrap();
        see(&mut app, expected_matches);
        see(&mut app, expected_sel);
    }
    for (expected_matches, expected_sel) in [
        ("Matches 3 2", "Sel 2:5"),
        ("Matches 3 1", "Sel 1:3"),
        ("Matches 3 0", "Sel 0:3"),
    ] {
        app.press("id:find-prev").unwrap();
        see(&mut app, expected_matches);
        see(&mut app, expected_sel);
    }

    let mut app = start_regex_search("一\n二三\n四五六", "^");
    app.press("id:search").unwrap();
    see(&mut app, "Matches 3 0");
    see(&mut app, "Sel 0:0");
    for (expected_matches, expected_sel) in [
        ("Matches 3 1", "Sel 1:0"),
        ("Matches 3 2", "Sel 2:0"),
        ("Matches 3 0", "Sel 0:0"),
    ] {
        app.press("id:find-next").unwrap();
        see(&mut app, expected_matches);
        see(&mut app, expected_sel);
    }
    for (expected_matches, expected_sel) in [
        ("Matches 3 2", "Sel 2:0"),
        ("Matches 3 1", "Sel 1:0"),
        ("Matches 3 0", "Sel 0:0"),
    ] {
        app.press("id:find-prev").unwrap();
        see(&mut app, expected_matches);
        see(&mut app, expected_sel);
    }

    let mut app = start_regex_search("一\n二三\n四五六", "$");
    app.press("id:search").unwrap();
    see(&mut app, "Matches 3 -");
    for (expected_matches, expected_sel) in [
        ("Matches 3 0", "Sel 0:1"),
        ("Matches 3 1", "Sel 1:2"),
        ("Matches 3 2", "Sel 2:3"),
        ("Matches 3 0", "Sel 0:1"),
    ] {
        app.press("id:find-next").unwrap();
        see(&mut app, expected_matches);
        see(&mut app, expected_sel);
    }
    for (expected_matches, expected_sel) in [
        ("Matches 3 2", "Sel 2:3"),
        ("Matches 3 1", "Sel 1:2"),
        ("Matches 3 0", "Sel 0:1"),
    ] {
        app.press("id:find-prev").unwrap();
        see(&mut app, expected_matches);
        see(&mut app, expected_sel);
    }

    // Consecutive multibyte zero-length matches on one Chinese line.
    let mut app = start_regex_search("中文", "x*");
    app.press("id:search").unwrap();
    see(&mut app, "Matches 3 0");
    see(&mut app, "Sel 0:0");
    for (expected_matches, expected_sel) in [
        ("Matches 3 1", "Sel 0:1"),
        ("Matches 3 2", "Sel 0:2"),
        ("Matches 3 0", "Sel 0:0"),
    ] {
        app.press("id:find-next").unwrap();
        see(&mut app, expected_matches);
        see(&mut app, expected_sel);
    }
    for (expected_matches, expected_sel) in [
        ("Matches 3 2", "Sel 0:2"),
        ("Matches 3 1", "Sel 0:1"),
        ("Matches 3 0", "Sel 0:0"),
    ] {
        app.press("id:find-prev").unwrap();
        see(&mut app, expected_matches);
        see(&mut app, expected_sel);
    }

    // Mixed non-empty and zero-length matches.
    let mut app = start_regex_search("aab", "a*");
    app.press("id:search").unwrap();
    see(&mut app, "Matches 2 -");
    for (expected_matches, expected_sel) in [
        ("Matches 2 0", "Sel 0:0-0:2"),
        ("Matches 2 1", "Sel 0:3"),
        ("Matches 2 0", "Sel 0:0-0:2"),
    ] {
        app.press("id:find-next").unwrap();
        see(&mut app, expected_matches);
        see(&mut app, expected_sel);
    }
    for (expected_matches, expected_sel) in
        [("Matches 2 1", "Sel 0:3"), ("Matches 2 0", "Sel 0:0-0:2")]
    {
        app.press("id:find-prev").unwrap();
        see(&mut app, expected_matches);
        see(&mut app, expected_sel);
    }
}

#[component]
fn ScopedSearchLimitHarness() -> impl IntoElement {
    let lines = 12_000u32;
    let source = "x\n".repeat(lines as usize);
    let expected = format!("{}{}", "x\n".repeat(11_000), "y\n".repeat(1_000));
    let selections = signal(String::from("0:0"));
    let matches = signal(String::from("-"));
    let replaced = signal(String::from("-"));
    let verified = signal(String::from("-"));
    let search = signal(None::<EditorSearch>);
    let ed = component_ref::<Editor>();
    let api = move |f: &dyn Fn(&EditorApi)| {
        if let Some(api) = ed.api::<EditorApi>() {
            f(&api);
        }
    };
    let button = move |id: &str, f: Box<dyn Fn(&EditorApi)>| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .on_press(move || api(&*f))
    };
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
                editor()
                    .default_value(source)
                    .search(move || search.get())
                    .on_selection_change(move |all: &Vec<EditorSelection>| {
                        selections.set(selections_text(all));
                    })
                    .on_search_change(move |r: &EditorSearchResult| {
                        let current = r.current.map_or("-".to_string(), |c| c.to_string());
                        matches.set(format!("{} {current}", r.count));
                    })
                    .component_ref(&ed)
                    .size_full(),
            ),
        )
        .child(text(move || format!("Sel {}", selections.get())))
        .child(text(move || format!("Matches {}", matches.get())))
        .child(text(move || format!("Replaced {}", replaced.get())))
        .child(text(move || format!("Verified {}", verified.get())))
        .child(
            view()
                .flex_row()
                .child(
                    view()
                        .test_id("search-all")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || search.set(Some(EditorSearch::new("x")))),
                )
                .child(button(
                    "select-last-1000",
                    Box::new(move |a| {
                        a.set_selections(vec![EditorSelection::new(
                            EditorPosition::new(11_000, 0),
                            EditorPosition::new(lines, 0),
                        )]);
                    }),
                ))
                .child(
                    view()
                        .test_id("search-selection")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || {
                            let mut s = EditorSearch::new("x");
                            s.in_selection = true;
                            search.set(Some(s));
                        }),
                )
                .child(button(
                    "find-next",
                    Box::new(|a| a.run(EditorCommand::FindNext)),
                ))
                .child(button(
                    "find-prev",
                    Box::new(|a| a.run(EditorCommand::FindPrevious)),
                ))
                .child(button(
                    "replace-all",
                    Box::new(move |a| {
                        let count = a.replace_all("y".into()).count;
                        replaced.set(count.to_string());
                        verified.set(if a.value() == expected { "ok" } else { "bad" }.into());
                    }),
                )),
        )
}

#[test]
fn search_in_selection_applies_match_limit_inside_the_selection() {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<ScopedSearchLimitHarness>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Matches 0 -").unwrap();

    // Unscoped search still stops at the 10,000-match cap.
    app.press("id:search-all").unwrap();
    see(&mut app, "Matches 10000 -");

    // Selecting only the last 1,000 lines counts, finds, wraps, and replaces
    // all 1,000 matches while leaving lines outside the selection unchanged.
    app.press("id:select-last-1000").unwrap();
    see(&mut app, "Sel 11000:0-12000:0");
    app.press("id:search-selection").unwrap();
    see(&mut app, "Matches 1000 -");

    app.press("id:find-next").unwrap();
    see(&mut app, "Matches 1000 0");
    see(&mut app, "Sel 11000:0-11000:1");
    app.press("id:find-next").unwrap();
    see(&mut app, "Matches 1000 1");
    see(&mut app, "Sel 11001:0-11001:1");

    app.press("id:find-prev").unwrap();
    see(&mut app, "Matches 1000 0");
    see(&mut app, "Sel 11000:0-11000:1");
    app.press("id:find-prev").unwrap();
    see(&mut app, "Matches 1000 999");
    see(&mut app, "Sel 11999:0-11999:1");

    app.press("id:replace-all").unwrap();
    see(&mut app, "Replaced 1000");
    see(&mut app, "Verified ok");
    see(&mut app, "Matches 0 -");
}

#[derive(Clone, PartialEq, Props)]
struct ReplaceProps {
    text: String,
    query: String,
    replacement: String,
    read_only: bool,
}

#[component]
fn ReplaceHarness(props: ReplaceProps) -> impl IntoElement {
    let value = signal(props.text.clone());
    let changes = signal(0u32);
    let selections = signal(String::from("0:0"));
    let matches = signal(String::from("-"));
    let replaced = signal(None::<u32>);
    let calls = signal(0u32);
    let reads = signal(0u32);
    let api_state = signal(String::new());
    let search = signal(None::<EditorSearch>);
    let ed = component_ref::<Editor>();
    let api = move |f: &dyn Fn(&EditorApi)| {
        if let Some(api) = ed.api::<EditorApi>() {
            f(&api);
        }
    };
    let button = move |id: &str, f: Box<dyn Fn(&EditorApi)>| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .on_press(move || api(&*f))
    };
    let read_only = props.read_only;
    let query = props.query;
    let replacement_all = props.replacement.clone();
    let replacement = props.replacement;
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
                editor()
                    .default_value(props.text)
                    .read_only(read_only)
                    .search(move || search.get())
                    .on_change(move |e: &EditorChange| {
                        value.set(e.value.to_string());
                        changes.update(|n| *n += 1);
                    })
                    .on_selection_change(move |all: &Vec<EditorSelection>| {
                        selections.set(selections_text(all));
                    })
                    .on_search_change(move |r: &EditorSearchResult| {
                        let current = r.current.map_or("-".to_string(), |c| c.to_string());
                        matches.set(format!("{} {current}", r.count));
                    })
                    .component_ref(&ed)
                    .size_full(),
            ),
        )
        .child(text(move || format!("Value {:?}", value.get())))
        .child(text(move || format!("Changes {}", changes.get())))
        .child(text(move || format!("Sel {}", selections.get())))
        .child(text(move || format!("Matches {}", matches.get())))
        .child(text(move || match replaced.get() {
            Some(n) => format!("Replaced {n}"),
            None => "Replaced -".into(),
        }))
        .child(text(move || format!("Calls {}", calls.get())))
        .child(text(move || format!("Api {}", api_state.get())))
        .child(
            view()
                .flex_row()
                .child(
                    view()
                        .test_id("search")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || search.set(Some(EditorSearch::new(query.clone())))),
                )
                .child(button(
                    "find-next",
                    Box::new(|a| a.run(EditorCommand::FindNext)),
                ))
                .child(button(
                    "replace",
                    Box::new(move |a| {
                        a.replace(replacement.clone());
                        calls.update(|n| *n += 1);
                    }),
                ))
                .child(button(
                    "replace-all",
                    Box::new(move |a| {
                        let count = a.replace_all(replacement_all.clone()).count;
                        replaced.set(Some(count));
                    }),
                ))
                .child(button(
                    "read-api",
                    Box::new(move |a| {
                        let n = reads.get_untracked() + 1;
                        reads.set(n);
                        api_state.set(format!(
                            "{n} {:?} {}",
                            a.value(),
                            selections_text(&a.selections())
                        ));
                    }),
                )),
        )
}

fn start_replace(props: ReplaceProps) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<ReplaceHarness>(
            move || props.clone(),
        ))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Changes 0").unwrap();
    app
}

#[test]
fn replace_advances_past_matches_inside_the_replacement() {
    // Match at the start of the replacement ("foo" -> "foobar"): advancing
    // past the replaced range selects the second match instead of re-selecting
    // the new prefix.
    let mut app = start_replace(ReplaceProps {
        text: "foo bar foo".into(),
        query: "foo".into(),
        replacement: "foobar".into(),
        read_only: false,
    });
    app.press("id:search").unwrap();
    see(&mut app, "Matches 2 -");
    app.press("id:find-next").unwrap();
    see(&mut app, "Matches 2 0");
    see(&mut app, "Sel 0:0-0:3");
    app.press("id:replace").unwrap();
    see(&mut app, &value("foobar bar foo"));
    see(&mut app, "Matches 2 1");
    see(&mut app, "Sel 0:11-0:14");
    app.press("id:replace").unwrap();
    see(&mut app, &value("foobar bar foobar"));
    see(&mut app, "Matches 2 0");
    see(&mut app, "Sel 0:0-0:3");

    // Match at the end of the replacement ("foo" -> "my_foo", as in
    // "log" -> "console.log").
    let mut app = start_replace(ReplaceProps {
        text: "foo bar foo".into(),
        query: "foo".into(),
        replacement: "my_foo".into(),
        read_only: false,
    });
    app.press("id:search").unwrap();
    see(&mut app, "Matches 2 -");
    app.press("id:find-next").unwrap();
    see(&mut app, "Sel 0:0-0:3");
    app.press("id:replace").unwrap();
    see(&mut app, &value("my_foo bar foo"));
    see(&mut app, "Matches 2 1");
    see(&mut app, "Sel 0:11-0:14");
    app.press("id:replace").unwrap();
    see(&mut app, &value("my_foo bar my_foo"));
    see(&mut app, "Matches 2 0");
    see(&mut app, "Sel 0:3-0:6");

    // Replacement with "\r\n" normalized to "\n": the next match starts
    // immediately after the normalized replacement ("foofoo" -> "foo\nbarfoo"),
    // so using the unnormalized byte length would skip it.
    let mut app = start_replace(ReplaceProps {
        text: "foofoo".into(),
        query: "foo".into(),
        replacement: "foo\r\nbar".into(),
        read_only: false,
    });
    app.press("id:search").unwrap();
    see(&mut app, "Matches 2 -");
    app.press("id:find-next").unwrap();
    see(&mut app, "Sel 0:0-0:3");
    app.press("id:replace").unwrap();
    see(&mut app, &value("foo\nbarfoo"));
    see(&mut app, "Matches 2 1");
    see(&mut app, "Sel 1:3-1:6");
    app.press("id:replace").unwrap();
    see(&mut app, &value("foo\nbarfoo\nbar"));
    see(&mut app, "Matches 2 0");
    see(&mut app, "Sel 0:0-0:3");

    // No-op replacement ("foo" -> "foo" in a case-insensitive search over
    // "foo bar FOO"): the first replace emits no change yet still advances to
    // "FOO", which the second replace edits.
    let mut app = start_replace(ReplaceProps {
        text: "foo bar FOO".into(),
        query: "foo".into(),
        replacement: "foo".into(),
        read_only: false,
    });
    app.press("id:search").unwrap();
    see(&mut app, "Matches 2 -");
    app.press("id:find-next").unwrap();
    see(&mut app, "Matches 2 0");
    see(&mut app, "Sel 0:0-0:3");
    app.press("id:replace").unwrap();
    see(&mut app, "Matches 2 1");
    see(&mut app, "Sel 0:8-0:11");
    assert!(app.shows("Changes 0"));
    assert!(app.shows(&value("foo bar FOO")));
    app.press("id:replace").unwrap();
    see(&mut app, &value("foo bar foo"));
    see(&mut app, "Changes 1");
    see(&mut app, "Matches 2 0");
    see(&mut app, "Sel 0:0-0:3");
}

#[test]
fn replace_all_counts_only_actual_edits() {
    let mut app = start_replace(ReplaceProps {
        text: "foo bar FOO".into(),
        query: "foo".into(),
        replacement: "foo".into(),
        read_only: false,
    });
    app.press("id:search").unwrap();
    see(&mut app, "Matches 2 -");

    // Only "FOO" changes; the already-matching "foo" is skipped.
    app.press("id:replace-all").unwrap();
    see(&mut app, "Replaced 1");
    see(&mut app, &value("foo bar foo"));
    see(&mut app, "Changes 1");
    see(&mut app, "Matches 2 -");

    // A second pass changes nothing and returns 0 without emitting a change.
    app.press("id:replace-all").unwrap();
    see(&mut app, "Replaced 0");
    assert!(app.shows("Changes 1"));
    assert!(app.shows(&value("foo bar foo")));
}

#[test]
fn a_read_only_editor_ignores_replace_and_replace_all() {
    let mut app = start_replace(ReplaceProps {
        text: "foo bar foo".into(),
        query: "foo".into(),
        replacement: "baz".into(),
        read_only: true,
    });
    app.press("id:search").unwrap();
    see(&mut app, "Matches 2 -");

    // Calling replace off a match does not move the selection or edit.
    app.press("id:replace").unwrap();
    see(&mut app, "Calls 1");
    app.press("id:read-api").unwrap();
    see(&mut app, "Api 1 \"foo bar foo\" 0:0");
    assert!(app.shows(&value("foo bar foo")));
    assert!(app.shows("Changes 0"));
    assert!(app.shows("Sel 0:0"));
    assert!(app.shows("Matches 2 -"));

    // Selecting a match still works, and replace on it leaves text and
    // selection unchanged.
    app.press("id:find-next").unwrap();
    see(&mut app, "Matches 2 0");
    see(&mut app, "Sel 0:0-0:3");
    app.press("id:replace").unwrap();
    see(&mut app, "Calls 2");
    app.press("id:read-api").unwrap();
    see(&mut app, "Api 2 \"foo bar foo\" 0:0-0:3");
    assert!(app.shows(&value("foo bar foo")));
    assert!(app.shows("Changes 0"));
    assert!(app.shows("Sel 0:0-0:3"));
    assert!(app.shows("Matches 2 0"));

    // replace_all returns 0 and leaves text and selection unchanged.
    app.press("id:replace-all").unwrap();
    see(&mut app, "Replaced 0");
    app.press("id:read-api").unwrap();
    see(&mut app, "Api 3 \"foo bar foo\" 0:0-0:3");
    assert!(app.shows(&value("foo bar foo")));
    assert!(app.shows("Changes 0"));
    assert!(app.shows("Sel 0:0-0:3"));
    assert!(app.shows("Matches 2 0"));
}

#[test]
fn folding_through_the_ref_hides_the_rows_under_a_line() {
    let mut app = start(props("fn a() {\n    one\n    two\n}\nend"));
    see(&mut app, "one");
    app.press("id:fold-0").unwrap();
    app.wait_for_gone("text:one", Duration::from_secs(5))
        .unwrap();
    assert!(!app.shows("two"));
    // The line that closes the block and those after it stay, and the
    // gutter numbers them as they are.
    assert!(app.shows("}"));
    assert!(app.shows("end"));
    assert!(!app.shows("2") && !app.shows("3"));
    assert!(app.shows("4") && app.shows("5"));
    app.press("id:unfold-0").unwrap();
    see(&mut app, "one");
    see(&mut app, "two");
    see(&mut app, "2");
}

#[test]
fn a_read_only_editor_moves_but_does_not_edit() {
    let mut app = start(HarnessProps {
        read_only: true,
        ..props("locked")
    });
    // Its sink is a read-only input: nothing can be typed into it.
    assert!(app.type_text("id:editor", "x").is_err());
    keys(&mut app, &["tab"]);
    keys(&mut app, &["backspace", "enter", "tab", "mod+/", "right"]);
    see(&mut app, "Sel 0:1");
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(app.shows(&value("locked")));
    assert!(app.shows("Changes 0"));
    assert!(app.shows("locked"));
}

/// A read-only editor's caret sink is a read-only input, so a phone raises
/// no soft keyboard for it (nsh#5492), and an editable one's stays
/// editable; read-only, it is still a stop of Tab whose keys move the
/// caret.
#[test]
fn a_read_only_editor_s_sink_is_a_read_only_input_that_takes_the_focus() {
    for read_only in [true, false] {
        let mut config = EngineConfig {
            viewport: Size::new(px(800.0), px(900.0)),
            ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
                HarnessProps {
                    read_only,
                    ..props("locked")
                }
            }))
        };
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Phone;
        let mut app = Headless::start(config).expect("the engine starts");
        let editable = Arc::new(Mutex::new(Vec::new()));
        let into = editable.clone();
        app.observe(move |_, batch| {
            for item in &batch.items {
                if let MountItem::Input { config, .. } = item
                    && config.multiline
                {
                    into.lock().unwrap().push(config.editable);
                }
            }
        });
        app.wait_for("text:Changes 0").unwrap();
        assert_eq!(
            editable.lock().unwrap().last().copied(),
            Some(!read_only),
            "the sink is editable exactly when the editor is (read_only {read_only})"
        );
    }
    let mut app = start(HarnessProps {
        read_only: true,
        ..props("locked")
    });
    keys(&mut app, &["tab", "right"]);
    see(&mut app, "Sel 0:1");
    assert!(app.shows(&value("locked")));
}

/// Scrolling far moves the rows already made to the lines it shows (their
/// text and place), rather than making the views of new rows and deleting
/// the old ones: a window of rows moves by a screen or more at a time, and
/// hundreds of views made and deleted in one frame dropped it.
#[test]
fn scrolling_far_shows_the_new_rows_in_the_views_already_made() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let text: Vec<String> = (0..5000).map(|i| format!("line {i}")).collect();
    let mut app = start(props(&text.join("\n")));
    see(&mut app, "line 0");
    // The first move into the text makes the rows above the viewport,
    // which the top has none of.
    app.press("id:to-4000").unwrap();
    see(&mut app, "line 4000");
    let made = Arc::new(AtomicUsize::new(0));
    let counter = made.clone();
    app.observe(move |_, batch| {
        let creates = batch
            .items
            .iter()
            .filter(|item| matches!(item, nsh_core::MountItem::Create { .. }))
            .count();
        counter.fetch_add(creates, Ordering::Relaxed);
    });
    app.press("id:to-2000").unwrap();
    see(&mut app, "line 2000");
    see(&mut app, "2001");
    assert!(!app.shows("line 4000"));
    let made = made.load(Ordering::Relaxed);
    assert!(made < 10, "{made} views made to scroll");
}

#[test]
fn a_long_text_makes_only_the_rows_in_view() {
    let text: Vec<String> = (0..5000).map(|i| format!("line {i}")).collect();
    let mut app = start(props(&text.join("\n")));
    see(&mut app, "line 0");
    // 400 points of 20-point rows (40 before the viewport is known) and a
    // viewport and a half ahead.
    let rows = count_texts(&app, "line ");
    assert!((20..150).contains(&rows), "{rows} rows made");
    let numbers = count_numbers(&app);
    assert!((20..150).contains(&numbers), "{numbers} line numbers made");
    assert!(!app.shows("line 4999"));
    app.press("id:to-4000").unwrap();
    see(&mut app, "line 4000");
    see(&mut app, "4001");
    assert!(!app.shows("line 0"));
    let rows = count_texts(&app, "line ");
    assert!(
        (20..150).contains(&rows),
        "{rows} rows made after scrolling"
    );
}

#[test]
fn a_very_long_line_shows_its_start_and_stays_whole() {
    // A minified file's one line (nsh#7749).
    let line = "const value = compute(1, 2);".repeat(48_571);
    for wrap in [false, true] {
        let mut app = start(props(&line));
        if wrap {
            app.press("id:wrap").unwrap();
        }
        // The characters the rows hand the platform to lay out.
        let drawn = |s: &Screen| s.texts().iter().map(|t| t.chars().count()).sum::<usize>();
        app.wait_until("the rows' texts", Duration::from_secs(20), |s| {
            drawn(s) > 1_000 && s.texts().iter().any(|t| t.contains('⋯')) != wrap
        })
        .unwrap();
        let shown = drawn(app.screen());
        assert!(shown < 12_000, "{shown} characters");
        // Typing at the line's end adds to the whole text.
        focus(&mut app);
        keys(&mut app, &["ctrl+end"]);
        app.type_text("id:editor", "!").unwrap();
        let text = app
            .screen()
            .input_text("id:editor")
            .unwrap()
            .unwrap()
            .to_owned();
        assert_eq!(text.len(), line.len() + 1);
        assert!(text.starts_with(&line) && text.ends_with('!'));
        let shown = drawn(app.screen());
        assert!(shown < 12_000, "{shown} characters");
    }
}

/// What the editor reported last (`onScroll`): `[x, y, content width,
/// content height, width, height]`, `None` before it reported.
fn scrolled(screen: &Screen) -> Option<[f32; 6]> {
    let line = screen
        .texts()
        .iter()
        .find_map(|t| t.trim().strip_prefix("Scrolled ").map(str::to_string))
        .filter(|s| s != "-")?;
    let values: Vec<f32> = line.split(' ').map(|v| v.parse().unwrap()).collect();
    values.try_into().ok()
}

/// How many times the editor reported where it scrolled.
fn scrolls(app: &Headless) -> u32 {
    app.screen()
        .texts()
        .iter()
        .find_map(|t| t.trim().strip_prefix("Scrolls "))
        .expect("the count shows")
        .parse()
        .unwrap()
}

/// Waits for a report `done` accepts and gives it: a report follows the
/// layout or the scroll it tells of, not a fixed time.
fn wait_scrolled(app: &mut Headless, what: &str, done: impl Fn(&[f32; 6]) -> bool) -> [f32; 6] {
    app.wait_until(what, Duration::from_secs(5), |s| {
        scrolled(s).is_some_and(|r| done(&r))
    })
    .unwrap_or_else(|e| panic!("{e}; reported: {:?}", scrolled(app.screen())));
    scrolled(app.screen()).unwrap()
}

/// The editor reports where its text is scrolled, the content's size and
/// the viewport's (`onScroll`): once laid out, on a scroll, on the ref's
/// `setScrollOffset`, and when soft wrap stops the sideways scrolling;
/// nothing when nothing moved. An app draws a line or a fade at an edge
/// the text scrolls under from it.
#[test]
fn the_editor_reports_where_its_text_is_scrolled() {
    let mut lines: Vec<String> = (0..100).map(|i| format!("line {i}")).collect();
    lines[0] = format!("wide {}", "word ".repeat(60));
    let mut app = start(props(&lines.join("\n")));
    see(&mut app, "line 1");
    // Once laid out: at the top left, the viewport the editor's box, the
    // content taller (100 rows) and wider (the long line) than it.
    let first = wait_scrolled(&mut app, "the first layout", |r| {
        r[2] > 640.0 && r[3] >= 2000.0
    });
    let content_h = first[3];
    assert_eq!(
        [first[0], first[1], first[4], first[5]],
        [0.0, 0.0, 600.0, 400.0],
        "{first:?}"
    );
    // The user scrolls down.
    app.scroll("id:editor", px(100.0)).unwrap();
    wait_scrolled(&mut app, "the scroll down", |r| {
        r[0] == 0.0 && r[1] == 100.0
    });
    // The ref scrolls both ways at once.
    app.press("id:to-offset").unwrap();
    let moved = wait_scrolled(&mut app, "the ref's offset", |r| {
        r[0] == 40.0 && r[1] == 200.0
    });
    assert_eq!(&moved[2..], &first[2..], "the sizes stay");
    // Nothing moved (a search that matches nothing; the text read back
    // would take the screen's height and push the buttons off it):
    // nothing more is reported.
    let before = scrolls(&app);
    app.press("id:search").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(scrolls(&app), before);
    // Wrapped, the text no longer scrolls sideways: the content is as wide
    // as the viewport, and taller (the long line takes several rows).
    app.press("id:wrap").unwrap();
    let wrapped = wait_scrolled(&mut app, "the wrapped content", |r| {
        r[0] == 0.0 && r[2] == 600.0 && r[3] > content_h
    });
    assert_eq!(wrapped[4..], [600.0, 400.0], "{wrapped:?}");
}

/// The top of the row reading `text`, as laid out.
fn row_top(app: &Headless, text: &str) -> f32 {
    app.screen()
        .layout_nodes()
        .iter()
        .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == text))
        .map(|n| n.bounds.origin.y.0)
        .unwrap_or_else(|| panic!("no row reads {text:?}"))
}

/// The left of the row drawn as `text`, in the root view.
fn row_left(app: &Headless, text: &str) -> f32 {
    app.screen()
        .layout_nodes()
        .iter()
        .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == text))
        .map(|n| n.bounds.origin.x.0)
        .unwrap_or_else(|| panic!("no row reads {text:?}"))
}

/// The rows grow with the user's text size, as the texts drawn in them do:
/// measured in the app's font alone, a row drawn larger would run over the
/// next one.
#[test]
fn rows_follow_the_user_s_text_size() {
    let mut app = start(props("alpha\nbeta\ngamma"));
    see(&mut app, "gamma");
    let pitch = row_top(&app, "beta") - row_top(&app, "alpha");
    assert_eq!(pitch, 20.0);
    app.set_environment("fontScale", |env| env.font_scale = 1.25)
        .unwrap();
    app.wait(std::time::Duration::from_millis(200)).unwrap();
    let pitch = row_top(&app, "beta") - row_top(&app, "alpha");
    assert_eq!(pitch, 25.0);
}

#[test]
fn the_rows_text_lets_the_pointer_through_to_the_scroll_views() {
    // The rows are drawn over the rows' box that takes the pointer: a
    // finger or a wheel on a row's glyphs reaches it and the scroll views
    // around it, as on blank space, so a view from the row's text up takes
    // no pointer.
    #[derive(Default)]
    struct Seen {
        texts: HashMap<NodeId, String>,
        pointer: HashMap<NodeId, PointerEvents>,
        parents: HashMap<NodeId, NodeId>,
    }
    let text = props("alpha\nbeta\ngamma");
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            text.clone()
        }))
    };
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    let mut app = Headless::start(config).expect("the engine starts");
    let seen = Arc::new(Mutex::new(Seen::default()));
    let into = seen.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::Text { id, text, .. } => {
                    seen.texts.insert(*id, text.text.clone());
                }
                MountItem::ViewProps { id, props } => {
                    seen.pointer.insert(*id, props.pointer_events);
                }
                MountItem::Insert { parent, child, .. } => {
                    seen.parents.insert(*child, *parent);
                }
                _ => {}
            }
        }
    });
    app.first_render().unwrap();
    see(&mut app, "beta");
    let seen = seen.lock().unwrap();
    let (&row, _) = seen
        .texts
        .iter()
        .find(|(_, t)| t.as_str() == "beta")
        .expect("the row's text was made");
    let mut at = Some(row);
    let mut blocked = false;
    while let Some(id) = at {
        if seen.pointer.get(&id) == Some(&PointerEvents::None) {
            blocked = true;
            break;
        }
        at = seen.parents.get(&id).copied();
    }
    assert!(blocked, "the row's text takes the pointer");
}

/// The harness on `os` with a manual clock, the editor focused, and a
/// count of the mount items it sends from then on.
fn start_idle(os: Os) -> (Headless, Arc<Mutex<usize>>) {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props("abc")
        }))
    };
    config.environment.os = os;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Changes 0").unwrap();
    focus(&mut app);
    app.run_for(Duration::from_millis(100)).unwrap();
    let items = Arc::new(Mutex::new(0usize));
    let seen = items.clone();
    app.observe(move |_, batch| *seen.lock().unwrap() += batch.items.len());
    (app, items)
}

/// The mount items sent while the clock runs `secs` seconds.
fn items_over(app: &mut Headless, items: &Mutex<usize>, secs: u64) -> usize {
    *items.lock().unwrap() = 0;
    app.run_for(Duration::from_secs(secs)).unwrap();
    *items.lock().unwrap()
}

#[test]
fn the_carets_stop_blinking_after_ten_idle_seconds_on_linux() {
    let (mut app, items) = start_idle(Os::Linux);
    assert!(items_over(&mut app, &items, 2) > 0, "the carets blink");
    app.run_for(Duration::from_secs(9)).unwrap();
    assert_eq!(items_over(&mut app, &items, 3), 0, "still blinking");
    // A key shows them blinking again.
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, &value("xabc"));
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(
        items_over(&mut app, &items, 2) > 0,
        "the carets blink again"
    );
}

#[test]
fn the_carets_blink_for_good_on_macos() {
    let (mut app, items) = start_idle(Os::MacOs);
    app.run_for(Duration::from_secs(11)).unwrap();
    assert!(items_over(&mut app, &items, 3) > 0);
}

#[test]
fn auto_focus_focuses_the_caret_sink_on_mount() {
    #[component]
    fn AutoFocused() -> impl IntoElement {
        let value = signal(String::new());
        let focused = signal(0u32);
        view()
            .w(px(400.0))
            .h(px(200.0))
            .child(
                editor()
                    .auto_focus(true)
                    .default_value("")
                    .on_focus(move || focused.update(|n| *n += 1))
                    .on_change(move |e: &EditorChange| value.set(e.value.to_string()))
                    .size_full(),
            )
            .child(text(move || format!("Focused {}", focused.get())))
            .child(text(move || format!("Value {:?}", value.get())))
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(250.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root::<AutoFocused>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let auto_focused_inputs = Arc::new(Mutex::new(0usize));
    let seen = auto_focused_inputs.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::Input { config, .. } = item
                && config.auto_focus
            {
                *seen.lock().unwrap() += 1;
            }
        }
    });
    app.first_render().unwrap();
    assert_eq!(
        *auto_focused_inputs.lock().unwrap(),
        1,
        "autoFocus should configure the caret sink input on first mount"
    );
    app.press_key("a").unwrap();
    see(&mut app, &value("a"));
    see(&mut app, "Focused 1");
}

#[test]
fn auto_focus_cancelled_before_mount_does_not_focus() {
    #[component]
    fn ToggledBeforeMount() -> impl IntoElement {
        let auto = signal(true);
        let value = signal(String::new());
        let ed = editor()
            .auto_focus(move || auto.get())
            .default_value("")
            .on_change(move |e: &EditorChange| value.set(e.value.to_string()))
            .size_full();
        auto.set(false);
        view()
            .w(px(400.0))
            .h(px(200.0))
            .child(ed)
            .child(text(move || format!("Value {:?}", value.get())))
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(250.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root::<ToggledBeforeMount>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let auto_focused_inputs = Arc::new(Mutex::new(0usize));
    let seen = auto_focused_inputs.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::Input { config, .. } = item
                && config.auto_focus
            {
                *seen.lock().unwrap() += 1;
            }
        }
    });
    app.first_render().unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert_eq!(*auto_focused_inputs.lock().unwrap(), 0);
    app.press_key("a").unwrap();
    see(&mut app, &value(""));
}

/// A replacing decoration shows its label in place of its range's text;
/// the text comes back while the caret touches the range, and the label
/// when the caret leaves it. The document keeps the text throughout.
#[test]
fn a_label_shows_in_place_of_its_range_until_the_caret_touches_it() {
    use nsh_base::editor::{EditorDecoration, EditorPosition, EditorRange};

    #[component]
    fn Labeled() -> impl IntoElement {
        let mut due = EditorDecoration::default();
        due.range = EditorRange::new(EditorPosition::new(0, 4), EditorPosition::new(0, 15));
        due.label = Some("Tomorrow".into());
        due.label_class = Some("px-1 rounded bg-muted".into());
        view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
            editor()
                .default_value("due @2026-11-25 ok\nnext")
                .decorations(vec![due])
                .size_full(),
        )
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Labeled>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, "Tomorrow");
    let source = |app: &Headless| {
        app.screen()
            .texts()
            .iter()
            .any(|t| t.contains("2026-11-25"))
    };
    assert!(!source(&app), "the range's text is not drawn");
    focus(&mut app);
    // At the range's start the caret touches it: its text shows.
    keys(&mut app, &["right", "right", "right", "right"]);
    see(&mut app, "due @2026-11-25 ok");
    assert!(!app.shows("Tomorrow"));
    // On the next line, the label again.
    keys(&mut app, &["down"]);
    see(&mut app, "Tomorrow");
    assert!(!source(&app));
    assert_eq!(
        app.screen().input_text("id:editor"),
        Ok(Some("due @2026-11-25 ok\nnext"))
    );
}

/// A row made again keeps a label's box only for the same label: a kept
/// box first hears the frame it was last laid out at, which for another
/// label's box would report that label's width as this one's. A new label
/// for the same range is a new box, and shows.
#[test]
fn a_label_box_is_kept_only_for_the_same_label() {
    use nsh_base::editor::{EditorDecoration, EditorPosition, EditorRange};

    #[component]
    fn Relabeled() -> impl IntoElement {
        let later = signal(false);
        let decorations = move || {
            let mut due = EditorDecoration::default();
            due.range = EditorRange::new(EditorPosition::new(0, 4), EditorPosition::new(0, 15));
            due.label = Some(if later.get() { "Next week" } else { "Tomorrow" }.into());
            vec![due]
        };
        view()
            .child(
                view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
                    editor()
                        .default_value("due @2026-11-25 ok\nnext")
                        .decorations(decorations)
                        .size_full(),
                ),
            )
            .child(
                view()
                    .test_id("later")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || later.set(true)),
            )
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root::<Relabeled>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, "Tomorrow");
    let source = "label:@2026-11-25";
    let first = app.screen().id(source).unwrap();
    // Typing at the line's end, away from the range (which the app's
    // decorations keep), makes the row again with the same label: the same
    // box.
    focus(&mut app);
    keys(&mut app, &["end"]);
    app.type_text("id:editor", "!").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert_eq!(
        app.screen().input_text("id:editor"),
        Ok(Some("due @2026-11-25 ok!\nnext"))
    );
    assert!(app.shows("Tomorrow"));
    assert_eq!(app.screen().id(source), Ok(first));
    // Another label over the range: shown, in a box of its own.
    app.press("id:later").unwrap();
    see(&mut app, "Next week");
    assert!(!app.shows("Tomorrow"));
    let now = app.screen().id(source).expect("the new label's box");
    assert_ne!(now, first);
}

#[test]
fn an_empty_range_label_inserts_inline_and_stays_under_the_caret() {
    use nsh_base::editor::{EditorDecoration, EditorPosition, EditorRange};

    #[component]
    fn InlineHints() -> impl IntoElement {
        let mut hint = EditorDecoration::default();
        hint.range = EditorRange::new(EditorPosition::new(0, 4), EditorPosition::new(0, 4));
        hint.label = Some("x: ".into());
        hint.label_class = Some("text-muted-foreground".into());
        let mut eol = EditorDecoration::default();
        eol.range = EditorRange::new(EditorPosition::new(0, 13), EditorPosition::new(0, 13));
        eol.label = Some("  unknown".into());
        view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
            editor()
                .default_value("arc(0.0, 1.5)")
                .decorations(vec![hint, eol])
                .size_full(),
        )
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<InlineHints>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, "x: ");
    see(&mut app, "  unknown");
    assert!(
        app.screen().texts().iter().any(|t| t.contains("0.0, 1.5)")),
        "inline labels do not hide buffer text"
    );
    focus(&mut app);
    // Moving the caret onto the empty range keeps the inline label shown.
    keys(&mut app, &["right", "right", "right", "right"]);
    assert!(app.shows("x:"));
    // Moving to EOL keeps the end-of-line label shown.
    keys(&mut app, &["end"]);
    assert!(app.shows("unknown"));
    assert_eq!(
        app.screen().input_text("id:editor"),
        Ok(Some("arc(0.0, 1.5)"))
    );
}

#[test]
fn a_deleted_replacing_label_does_not_become_an_inline_label() {
    use nsh_base::editor::{EditorDecoration, EditorPosition, EditorRange};

    #[component]
    fn DeletableLabel() -> impl IntoElement {
        let mut due = EditorDecoration::default();
        due.range = EditorRange::new(EditorPosition::new(0, 4), EditorPosition::new(0, 15));
        due.label = Some("Tomorrow".into());
        view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
            editor()
                .default_value("due @2026-11-25 ok\nnext")
                .decorations(vec![due])
                .size_full(),
        )
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<DeletableLabel>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, "Tomorrow");
    focus(&mut app);
    // Select the first line and delete it, collapsing 4..15 to 0..0.
    keys(&mut app, &["shift+end", "backspace", "down"]);
    assert!(!app.shows("Tomorrow"));
}

/// A block stands between its line and the next, holding what
/// `renderBlock` renders for it: the next line's row is lower by its
/// height, a press on its content is the content's (the caret stays), and
/// the caret moves down past it as past no row.
#[test]
fn a_block_holds_the_apps_content_between_two_lines() {
    use nsh_base::editor::EditorBlock;

    #[component]
    fn Blocked() -> impl IntoElement {
        let pressed = signal(0u32);
        let selections = signal(String::from("-"));
        view()
            .child(
                view().test_id("editor").w(px(600.0)).h(px(300.0)).child(
                    editor()
                        .default_value("alpha\nbeta\ngamma")
                        .line_height(px(20.0))
                        .blocks(vec![EditorBlock::new("figure", 0, px(60.0))])
                        .render_block(move |b: &EditorBlock| {
                            view()
                                .test_id("figure")
                                .size_full()
                                .on_press(move || pressed.update(|n| *n += 1))
                                .child(text(format!("Figure {}", b.id)))
                        })
                        .on_selection_change(move |all: &Vec<EditorSelection>| {
                            selections.set(selections_text(all))
                        })
                        .size_full(),
                ),
            )
            .child(text(move || format!("Pressed {}", pressed.get())))
            .child(text(move || format!("Sel {}", selections.get())))
    }

    let mut app = start_component::<Blocked>("Figure figure");
    let top = |app: &Headless, selector: &str| {
        let layout = app.screen().layout(selector).unwrap();
        layout.expect(selector).bounds.origin.y.0
    };
    let alpha = top(&app, "text:alpha");
    assert_eq!(top(&app, "id:figure") - alpha, 20.0);
    assert_eq!(top(&app, "text:beta") - alpha, 80.0);
    // The press goes to the block's content; the caret does not move.
    app.press("id:figure").unwrap();
    see(&mut app, "Pressed 1");
    assert!(app.shows("Sel -"));
    // Down from line 0 goes to line 1, past the block.
    focus(&mut app);
    keys(&mut app, &["right", "down"]);
    see(&mut app, "Sel 1:1");
}

/// A block without `renderBlock` is blank room that takes no pointer: a
/// press or a drag over it lands on the row of text beside it at the
/// pointer's x (above a line: its first row; below: its last), as on GPUI
/// Kit's spacers.
#[test]
fn a_press_or_drag_over_a_blank_block_lands_on_the_line_beside_it() {
    use nsh_base::editor::EditorBlock;
    use nsh_testing::DragOptions;

    #[component]
    fn Blank() -> impl IntoElement {
        let selections = signal(String::from("-"));
        view()
            .child(
                view().test_id("editor").w(px(600.0)).h(px(300.0)).child(
                    editor()
                        .default_value("alpha\nbeta\ngamma")
                        .line_height(px(20.0))
                        .blocks(vec![
                            EditorBlock::below("gap", 0, px(60.0)),
                            EditorBlock::above("lid", 2, px(40.0)),
                        ])
                        .on_selection_change(move |all: &Vec<EditorSelection>| {
                            selections.set(selections_text(all))
                        })
                        .size_full(),
                ),
            )
            .child(text(move || format!("Sel {}", selections.get())))
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Blank>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let pointer = Arc::new(Mutex::new(HashMap::<NodeId, PointerEvents>::new()));
    let into = pointer.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ViewProps { id, props } = item {
                into.lock().unwrap().insert(*id, props.pointer_events);
            }
        }
    });
    see(&mut app, "Sel -");
    let top = |app: &Headless, selector: &str| {
        let layout = app.screen().layout(selector).unwrap();
        layout.expect(selector).bounds.origin.y.0
    };
    let alpha = top(&app, "text:alpha");
    assert_eq!(top(&app, "text:beta") - alpha, 80.0);
    assert_eq!(top(&app, "text:gamma") - alpha, 140.0);
    // The blocks' views take no pointer, so it reaches the rows below.
    let rooms: Vec<NodeId> = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|n| {
            let (y, h) = (n.bounds.origin.y.0 - alpha, n.bounds.size.height.0);
            (y, h) == (20.0, 60.0) || (y, h) == (100.0, 40.0)
        })
        .map(|n| n.id)
        .collect();
    assert!(!rooms.is_empty());
    let pointer = pointer.lock().unwrap().clone();
    for id in rooms {
        assert_eq!(pointer.get(&id), Some(&PointerEvents::None), "{id:?}");
    }
    // In the room below line 0 (20 to 80 under its top): on line 0, by x.
    app.press_at("text:alpha", point(px(1.0), px(50.0)))
        .unwrap();
    see(&mut app, "Sel 0:0");
    // Presses far enough apart not to count as a double press.
    let apart = Duration::from_secs(1);
    app.wait(apart).unwrap();
    app.press_at("text:alpha", point(px(500.0), px(50.0)))
        .unwrap();
    see(&mut app, "Sel 0:5");
    // In the room above line 2: on line 2.
    app.wait(apart).unwrap();
    app.press_at("text:gamma", point(px(500.0), px(-20.0)))
        .unwrap();
    see(&mut app, "Sel 2:5");
    app.wait(apart).unwrap();
    // A drag from line 2 up into the room below line 0 selects to line 0's
    // end.
    let gamma = app.screen().layout("text:gamma").unwrap();
    let width = gamma.expect("text:gamma").bounds.size.width.0;
    app.drag(
        "text:gamma",
        point(px(500.0 - width / 2.0), px(-100.0)),
        DragOptions::default(),
    )
    .unwrap();
    let sel = app
        .screen()
        .texts()
        .into_iter()
        .find(|t| t.starts_with("Sel "))
        .unwrap();
    assert!(sel.starts_with("Sel 2:") && sel.ends_with("-0:5"), "{sel}");
}

/// A block the app moves to another line keeps its content (moved, not
/// rendered again); a block the app changes otherwise is rendered again.
#[test]
fn a_moved_block_keeps_its_content() {
    use nsh_base::editor::EditorBlock;

    #[component]
    fn Moved() -> impl IntoElement {
        let renders = signal(0u32);
        let block = signal(EditorBlock::new("figure", 0, px(40.0)));
        view()
            .child(
                view().test_id("editor").w(px(600.0)).h(px(300.0)).child(
                    editor()
                        .default_value("alpha\nbeta\ngamma")
                        .line_height(px(20.0))
                        .blocks(move || vec![block.get()])
                        .render_block(move |b: &EditorBlock| {
                            renders.update(|n| *n += 1);
                            view()
                                .test_id("figure")
                                .size_full()
                                .child(text(format!("Figure {}", b.id)))
                        })
                        .size_full(),
                ),
            )
            .child(
                view()
                    .test_id("move")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || block.update(|b| b.line = 1)),
            )
            .child(
                view()
                    .test_id("grow")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || block.update(|b| b.height = px(60.0))),
            )
            .child(text(move || format!("Renders {}", renders.get())))
            .child(text(move || format!("Line {}", block.get().line)))
    }

    let mut app = start_component::<Moved>("Figure figure");
    let top = |app: &Headless, selector: &str| {
        let layout = app.screen().layout(selector).unwrap();
        layout.expect(selector).bounds.origin.y.0
    };
    see(&mut app, "Renders 1");
    let first = app.screen().id("id:figure").unwrap();
    // Below line 1 now: moved, the same content.
    app.press("id:move").unwrap();
    see(&mut app, "Line 1");
    assert_eq!(top(&app, "id:figure") - top(&app, "text:alpha"), 40.0);
    assert!(app.shows("Renders 1"));
    assert_eq!(app.screen().id("id:figure"), Ok(first));
    // Taller: rendered again.
    app.press("id:grow").unwrap();
    see(&mut app, "Renders 2");
}

/// An editor growing from `minRows` is that many rows tall before its text
/// fills them, its border around them: the rows' box that takes the
/// pointer covers them all, so a press under the last row of text focuses
/// the editor and puts the caret on that row, as a press beside its text
/// does; and the rows fit in the editor's scroll view, which has nothing
/// to scroll.
#[test]
fn a_press_under_the_text_of_a_min_rows_editor_focuses_it() {
    #[component]
    fn Grown() -> impl IntoElement {
        let focused = signal(0u32);
        let selections = signal(String::from("-"));
        view()
            .child(
                view().test_id("editor").w(px(600.0)).child(
                    editor()
                        .default_value("alpha")
                        .line_height(px(20.0))
                        .min_rows(12)
                        .max_rows(24)
                        .line_numbers(false)
                        .soft_wrap(true)
                        .border_1()
                        .on_focus(move || focused.update(|n| *n += 1))
                        .on_selection_change(move |all: &Vec<EditorSelection>| {
                            selections.set(selections_text(all))
                        }),
                ),
            )
            .child(text(move || format!("Focused {}", focused.get())))
            .child(text(move || format!("Sel {}", selections.get())))
    }

    let mut app = start_component::<Grown>("alpha");
    let bounds = |app: &Headless, id: NodeId| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.id == id)
            .expect("laid out")
            .bounds
    };
    let editor = app.screen().layout("id:editor").unwrap();
    let editor = editor.expect("id:editor").bounds;
    assert_eq!(editor.size.height.0, 242.0);
    // The view a press on the text goes to is as tall as the editor's rows,
    // and so is the scroll view they are in.
    let rows = app.screen().press_target("text:alpha").unwrap().unwrap();
    let rows = bounds(&app, rows);
    assert_eq!(rows.size.height.0, 240.0, "{rows:?}");
    assert_eq!(rows.origin.y.0, editor.origin.y.0 + 1.0);
    let scroll = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.kind == nsh_core::ViewKind::Scroll)
        .expect("the editor's scroll view");
    assert_eq!(scroll.bounds.size.height.0, 240.0);
    // Under the text, near the editor's bottom: focused, the caret at the
    // end of the row above.
    let alpha = app.screen().layout("text:alpha").unwrap();
    let alpha = alpha.expect("text:alpha").bounds;
    let below = editor.origin.y.0 + 232.0 - alpha.origin.y.0;
    app.press_at("text:alpha", point(px(300.0), px(below)))
        .unwrap();
    see(&mut app, "Focused 1");
    see(&mut app, "Sel 0:5");
}

/// A press elsewhere ends what an input method composes where it was typed,
/// as in a native text field, then puts the caret at the press.
#[test]
fn a_press_elsewhere_commits_the_composition_where_it_was_typed() {
    let mut app = start(props("alpha\ngamma"));
    app.press_at("text:gamma", point(px(500.0), px(5.0)))
        .unwrap();
    see(&mut app, "Sel 1:5");
    app.compose("id:editor", "ni").unwrap();
    see(&mut app, &value("alpha\ngamma"));
    app.press_at("text:alpha", point(px(1.0), px(5.0))).unwrap();
    see(&mut app, &value("alpha\ngammani"));
    see(&mut app, "Sel 0:0");
    app.compose("id:editor", "h").unwrap();
    // In the line composed in, past what is composed.
    app.wait(Duration::from_secs(1)).unwrap();
    app.press_at("text:halpha", point(px(500.0), px(5.0)))
        .unwrap();
    see(&mut app, &value("halpha\ngammani"));
    see(&mut app, "Sel 0:6");
}

/// A text color as a Rust app types it (`StyleRefinement`), not as
/// declarations.
fn typed_color(color: u32) -> nsh_core::element::Style {
    nsh_core::element::StyleRefinement::default()
        .text_color(rgb(color))
        .into()
}

/// Component `C` on a Linux desktop's headless surface, shown once
/// `text` is.
fn start_component<C: Component<Props = ()>>(text: &str) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<C>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, text);
    app
}

/// Typed part styles reach a line number of one part and the caret's,
/// which takes `lineNumber` then `activeLineNumber`, the later winning.
#[test]
fn typed_part_styles_reach_line_numbers_of_one_part_and_of_two() {
    use nsh_base::{editor::EditorStyles, text_view::PartStyle};
    use nsh_core::Color;

    #[component]
    fn Numbered() -> impl IntoElement {
        let mut styles = EditorStyles::default();
        styles.line_number = Some(PartStyle(typed_color(0xff0000)));
        styles.active_line_number = Some(PartStyle(typed_color(0x0000ff)));
        view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
            editor()
                .default_value("abc\ndef")
                .styles(styles)
                .size_full(),
        )
    }

    let app = start_component::<Numbered>("def");
    let color = |selector: &str| app.screen().span_style(selector).unwrap().color;
    assert_eq!(color("id:editor >> text:1"), Color(0x0000_ffff));
    assert_eq!(color("id:editor >> text:2"), Color(0xff00_00ff));
}

/// Those of `texts` on screen, with the y each is at, from the top.
fn gutter_texts(app: &Headless, texts: &[&str]) -> Vec<(String, f32)> {
    let screen = app.screen();
    let mut found: Vec<(String, f32)> = texts
        .iter()
        .filter_map(|text| {
            let layout = screen.layout(&format!("text:{text}")).unwrap()?;
            Some((text.to_string(), layout.bounds.origin.y.0))
        })
        .collect();
    found.sort_by(|a, b| a.1.total_cmp(&b.1));
    found
}

/// How many characters the gutter's numbers have room for, by line number
/// `text`.
fn gutter_columns(app: &Headless, text: &str) -> f32 {
    let layout = app.screen().layout(&format!("text:{text}")).unwrap();
    // The headless text engine's characters are 0.55 of the 13 pt font.
    layout.expect("a number").bounds.size.width.0 / (13.0 * 0.55)
}

/// The gutter holds `text`, and is as wide as `n` characters.
#[track_caller]
fn gutter_holds(app: &Headless, text: &str, n: usize) {
    let got = gutter_columns(app, text);
    // Rounded up to whole points.
    assert!(
        (n as f32..n as f32 + 0.2).contains(&got),
        "{got} columns, not {n}"
    );
}

/// `line_numbers` with a function shows its text for each line, again when
/// a signal it read changes. A wrapped line's further rows stay blank, a
/// press reports the editor's own line, and `false` still hides them.
#[test]
fn line_numbers_show_a_functions_texts_and_follow_what_it_reads() {
    use nsh_base::editor::EditorLineNumbers;

    #[component]
    fn Named() -> impl IntoElement {
        let caret = signal(0u32);
        let shown = signal(true);
        let pressed = signal(None::<u32>);
        // The caret's line reads another text: a branch of its own.
        let named = EditorLineNumbers::from_fn(move |line| match caret.get() == line {
            true => "here".into(),
            false => ["north", "east", "south", "west"][line as usize].to_string(),
        });
        view()
            .child(
                view().test_id("editor").w(px(400.0)).h(px(200.0)).child(
                    editor()
                        .default_value(format!("one\n{}\nthree\nfour", "wrapped ".repeat(20)))
                        .soft_wrap(true)
                        .line_height(px(20.0))
                        .line_numbers(move || match shown.get() {
                            true => named.clone(),
                            false => EditorLineNumbers::None,
                        })
                        .on_line_number_press(move |line: &u32| pressed.set(Some(*line)))
                        .size_full(),
                ),
            )
            .child(text(move || format!("Pressed {:?}", pressed.get())))
            .child(
                view()
                    .test_id("to-2")
                    .size(px(20.0))
                    .on_press(move || caret.set(2)),
            )
            .child(
                view()
                    .test_id("hide")
                    .size(px(20.0))
                    .on_press(move || shown.set(false)),
            )
    }

    const NAMES: [&str; 5] = ["here", "north", "east", "south", "west"];
    let names = |app: &Headless| {
        let texts = gutter_texts(app, &NAMES);
        texts.into_iter().map(|(text, _)| text).collect::<Vec<_>>()
    };
    let mut app = start_component::<Named>("west");
    assert_eq!(names(&app), ["here", "east", "south", "west"]);
    // The second line wraps to several rows, and only its first has a text:
    // no number of the editor's own stands beside the others.
    let at = gutter_texts(&app, &NAMES);
    assert!(at[2].1 - at[1].1 >= 60.0, "{at:?}");
    assert_eq!(count_numbers(&app), 0);
    app.press("id:to-2").unwrap();
    see(&mut app, "north");
    assert_eq!(names(&app), ["north", "east", "here", "west"]);
    app.press("text:here").unwrap();
    see(&mut app, "Pressed Some(2)");
    app.press("id:hide").unwrap();
    app.wait_for_gone("text:here", Duration::from_secs(5))
        .unwrap();
    assert_eq!(names(&app), [""; 0]);
    assert_eq!(count_numbers(&app), 0, "nor the editor's own");
}

/// A function is asked for the lines in and around the view, the first and
/// the last, not for each line of a long text.
#[test]
fn a_line_number_function_is_asked_for_the_lines_in_view() {
    use std::collections::BTreeSet;

    use nsh_base::editor::EditorLineNumbers;

    static ASKED: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());

    #[component]
    fn Long() -> impl IntoElement {
        let ed = component_ref::<Editor>();
        view()
            .child(
                view().test_id("editor").w(px(400.0)).h(px(200.0)).child(
                    editor()
                        .component_ref(&ed)
                        .default_value("line\n".repeat(9_999))
                        .line_numbers(EditorLineNumbers::from_fn(|line| {
                            ASKED.lock().unwrap().insert(line);
                            format!("no. {line}")
                        }))
                        .size_full(),
                ),
            )
            .child(view().test_id("far").size(px(20.0)).on_press(move || {
                if let Some(api) = ed.api::<EditorApi>() {
                    api.scroll_to_line(5_000);
                }
            }))
    }

    let mut app = start_component::<Long>("no. 2");
    let asked = std::mem::take(&mut *ASKED.lock().unwrap());
    assert!(asked.contains(&0) && asked.contains(&9_999), "{asked:?}");
    assert!(asked.len() < 300, "asked for {} lines", asked.len());
    app.press("id:far").unwrap();
    see(&mut app, "no. 5000");
    let asked = std::mem::take(&mut *ASKED.lock().unwrap());
    assert!(asked.len() < 300, "asked for {} lines", asked.len());
}

/// The gutter fits the widest text, wherever it is: the last line's from
/// the start, a middle one's from when its row is made. It stays as wide
/// while the text scrolls on, and fits the new texts when they change.
#[test]
fn the_gutter_fits_the_widest_line_number_and_does_not_follow_the_scroll() {
    use nsh_base::editor::EditorLineNumbers;

    #[component]
    fn Varied() -> impl IntoElement {
        let short = signal(false);
        let ed = component_ref::<Editor>();
        let to = move |id: &str, line: u32| {
            view().test_id(id).size(px(20.0)).on_press(move || {
                if let Some(api) = ed.api::<EditorApi>() {
                    api.reveal_line_at_top(line);
                }
            })
        };
        view()
            .child(
                view().test_id("editor").w(px(400.0)).h(px(200.0)).child(
                    editor()
                        .component_ref(&ed)
                        .default_value("line\n".repeat(1_999))
                        .line_numbers(EditorLineNumbers::from_fn(move |line| {
                            match (line, short.get()) {
                                (0, true) => "s",
                                (0, false) => "top",
                                (1_000, false) => "a middle text",
                                (1_999, false) => "the last",
                                _ => ".",
                            }
                        }))
                        .size_full(),
                ),
            )
            .child(to("middle", 1_000))
            .child(to("top", 0))
            .child(
                view()
                    .test_id("short")
                    .size(px(20.0))
                    .on_press(move || short.set(true)),
            )
    }

    let mut app = start_component::<Varied>("top");
    gutter_holds(&app, "top", "the last".len());
    app.press("id:middle").unwrap();
    see(&mut app, "a middle text");
    gutter_holds(&app, "a middle text", "a middle text".len());
    app.press("id:top").unwrap();
    see(&mut app, "top");
    app.settle();
    gutter_holds(&app, "top", "a middle text".len());
    app.press("id:short").unwrap();
    see(&mut app, "s");
    app.settle();
    gutter_holds(&app, "s", 2);
}

/// The width a function's texts needed is not the next function's, whether
/// it comes in its place or after no line numbers at all.
#[test]
fn another_line_number_function_starts_with_its_own_width() {
    use nsh_base::editor::EditorLineNumbers;

    #[component]
    fn Switched() -> impl IntoElement {
        let kind = signal("wide");
        let ed = component_ref::<Editor>();
        let named = |middle: &'static str| {
            EditorLineNumbers::from_fn(move |line| match line {
                0 => "top",
                1_000 => middle,
                _ => ".",
            })
        };
        let (wide, plain) = (named("a middle text"), named("."));
        let to = move |id: &str, line: u32| {
            view().test_id(id).size(px(20.0)).on_press(move || {
                if let Some(api) = ed.api::<EditorApi>() {
                    api.reveal_line_at_top(line);
                }
            })
        };
        let set = move |to: &'static str| {
            view()
                .test_id(to)
                .size(px(20.0))
                .on_press(move || kind.set(to))
        };
        view()
            .child(
                view().test_id("editor").w(px(400.0)).h(px(200.0)).child(
                    editor()
                        .component_ref(&ed)
                        .default_value("line\n".repeat(1_999))
                        .line_numbers(move || match kind.get() {
                            "wide" => wide.clone(),
                            "plain" => plain.clone(),
                            _ => EditorLineNumbers::None,
                        })
                        .size_full(),
                ),
            )
            .child(to("to-middle", 1_000))
            .child(to("to-top", 0))
            .child(set("wide"))
            .child(set("plain"))
            .child(set("none"))
    }

    let mut app = start_component::<Switched>("top");
    for between in [None, Some("id:none")] {
        app.press("id:to-middle").unwrap();
        see(&mut app, "a middle text");
        app.press("id:to-top").unwrap();
        see(&mut app, "top");
        app.settle();
        gutter_holds(&app, "top", "a middle text".len());
        if let Some(between) = between {
            app.press(between).unwrap();
            app.settle();
        }
        app.press("id:plain").unwrap();
        app.settle();
        gutter_holds(&app, "top", "top".len());
        app.press("id:wide").unwrap();
        app.settle();
    }
}

/// In a proportional font, a text of fewer characters can be the widest.
#[test]
fn the_gutter_fits_line_numbers_in_a_proportional_font() {
    use nsh_base::editor::EditorLineNumbers;

    #[component]
    fn Proportional() -> impl IntoElement {
        view().test_id("editor").w(px(900.0)).h(px(200.0)).child(
            editor()
                .default_value("one\ntwo")
                .line_numbers(EditorLineNumbers::from_fn(|line| {
                    ["iiiii", "WWWW"][line as usize]
                }))
                .size_full(),
        )
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(900.0), px(400.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Proportional>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start_with_text_engine(config, || {
        super::rich_editor::sizing::ProportionalWrapEngine
    })
    .expect("the engine starts");
    see(&mut app, "WWWW");
    let layout = app.screen().layout("text:iiiii").unwrap();
    // The engine's `W` is 120 pt, its other characters 20.
    assert_eq!(layout.expect("a number").bounds.size.width, px(480.0));
}

/// A font registered after the editor shows makes the digits wider: the
/// next edit gives them the room, with the editor's own numbers too.
#[test]
fn the_gutter_fits_line_numbers_in_a_font_that_comes_late() {
    use super::rich_editor::sizing::ProportionalWrapEngine;

    /// Its digits are as wide as `W`s once it has a font.
    struct Late(std::cell::Cell<bool>);

    impl nsh_core::TextEngine for Late {
        type Prepared = <ProportionalWrapEngine as nsh_core::TextEngine>::Prepared;

        fn prepare(&self, text: &nsh_core::AttributedText) -> Self::Prepared {
            let mut text = text.clone();
            if self.0.get() {
                text.text = text.text.replace(|c: char| c.is_ascii_digit(), "W");
            }
            ProportionalWrapEngine.prepare(&text)
        }

        fn measure(&self, prepared: &Self::Prepared, width: Option<Points>) -> Size<Points> {
            ProportionalWrapEngine.measure(prepared, width)
        }

        fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> nsh_core::TextLayout {
            ProportionalWrapEngine.layout(prepared, size)
        }

        fn lines(&self, layout: &nsh_core::TextLayout) -> Vec<nsh_core::TextLine> {
            ProportionalWrapEngine.lines(layout)
        }

        fn caret_rect(
            &self,
            layout: &nsh_core::TextLayout,
            position: nsh_core::TextPosition,
        ) -> Option<Bounds<Points>> {
            ProportionalWrapEngine.caret_rect(layout, position)
        }

        fn register_font(&self, _: &[u8]) -> Result<(), String> {
            self.0.set(true);
            Ok(())
        }
    }

    #[component]
    fn LateNumbered() -> impl IntoElement {
        view()
            .test_id("editor")
            .w(px(900.0))
            .h(px(200.0))
            .child(editor().default_value("one\ntwo\nthree").size_full())
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(900.0), px(400.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<LateNumbered>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start_with_text_engine(config, || Late(std::cell::Cell::new(false)))
        .expect("the engine starts");
    see(&mut app, "three");
    let width = |app: &Headless| {
        let layout = app.screen().layout("text:2").unwrap();
        layout.expect("a number").bounds.size.width
    };
    // Room for two digits.
    assert_eq!(width(&app), px(40.0));
    app.engine().control().register_font(b"a font".to_vec());
    app.settle();
    app.type_text("id:editor", "x").unwrap();
    app.settle();
    assert_eq!(width(&app), px(240.0));
}

/// With soft wrap a wider gutter wraps the lines sooner, which moves lines
/// out of the rows made. A wide text among those must not make the gutter
/// narrow again, and so back and forth.
#[test]
fn a_wide_line_number_settles_with_soft_wrap() {
    use nsh_base::editor::EditorLineNumbers;

    #[component]
    fn Wrapped() -> impl IntoElement {
        view().test_id("editor").w(px(290.0)).h(px(200.0)).child(
            editor()
                .default_value(vec!["x".repeat(30); 10_000].join("\n"))
                .soft_wrap(true)
                .folding(false)
                .line_height(px(20.0))
                .line_numbers(EditorLineNumbers::from_fn(|line| match line {
                    0 => "top".to_string(),
                    75 => "8".repeat(14),
                    _ => "1".to_string(),
                }))
                .size_full(),
        )
    }

    let mut app = start_component::<Wrapped>("top");
    app.wait(Duration::from_millis(300)).unwrap();
    gutter_holds(&app, "top", 14);
    let before = app.work_counts().unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    let work = app.work_counts().unwrap().since(before);
    assert_eq!(work.commits, 0, "{work:?}");
}

/// Handles of a `bool` are still the prop as they were.
#[test]
fn line_numbers_follow_a_bool_signal() {
    #[component]
    fn Switched() -> impl IntoElement {
        let shown = signal(true);
        let read = shown.read_only();
        let inverse = computed(move || !shown.get());
        let one = |id: &str, el: nsh_base::editor::EditorElement| {
            view()
                .test_id(id)
                .w(px(200.0))
                .h(px(60.0))
                .child(el.size_full())
        };
        view()
            .child(one(
                "signal",
                editor().default_value("a").line_numbers(shown),
            ))
            .child(one("read", editor().default_value("b").line_numbers(read)))
            .child(one(
                "memo",
                editor().default_value("c").line_numbers(inverse),
            ))
            .child(
                view()
                    .test_id("switch")
                    .size(px(20.0))
                    .on_press(move || shown.set(false)),
            )
    }

    let mut app = start_component::<Switched>("c");
    let numbered = |app: &Headless, id: &str| app.screen().matches(&format!("id:{id} >> text:1"));
    assert_eq!(numbered(&app, "signal"), Ok(true));
    assert_eq!(numbered(&app, "read"), Ok(true));
    assert_eq!(numbered(&app, "memo"), Ok(false));
    app.press("id:switch").unwrap();
    app.wait_for("id:memo >> text:1").unwrap();
    assert_eq!(numbered(&app, "signal"), Ok(false));
    assert_eq!(numbered(&app, "read"), Ok(false));
}

/// Typed decoration styles reach their range's text (`style`) and their
/// lines' rows (`lineStyle`), whose text takes their color; where two
/// decorations cover the same text or line, the later one wins.
#[test]
fn typed_decoration_styles_reach_their_text_and_rows_the_later_winning() {
    use nsh_base::editor::{EditorDecoration, EditorPosition, EditorRange};
    use nsh_core::Color;

    #[component]
    fn Decorated() -> impl IntoElement {
        let range = |line, from, to| {
            EditorRange::new(
                EditorPosition::new(line, from),
                EditorPosition::new(line, to),
            )
        };
        let text = |line, from, to, color| {
            let mut d = EditorDecoration::default();
            d.range = range(line, from, to);
            d.style = Some(typed_color(color));
            d
        };
        let row = |line, color| {
            let mut d = EditorDecoration::default();
            d.range = range(line, 0, 3);
            d.line_style = Some(typed_color(color));
            d
        };
        view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
            editor()
                .default_value("abc and xyz\ndef\nghi")
                .decorations(vec![
                    text(0, 0, 3, 0xff0000),
                    text(0, 8, 11, 0xff0000),
                    text(0, 8, 11, 0x0000ff),
                    row(1, 0x00ff00),
                    row(2, 0x00ff00),
                    row(2, 0x0000ff),
                ])
                .size_full(),
        )
    }

    let app = start_component::<Decorated>("ghi");
    let color = |selector: &str| app.screen().span_style(selector).unwrap().color;
    assert_eq!(color("id:editor >> text:abc"), Color(0xff00_00ff));
    assert_ne!(color("id:editor >> text: and "), Color(0xff00_00ff));
    assert_eq!(color("id:editor >> text:xyz"), Color(0x0000_ffff));
    assert_eq!(color("id:editor >> text:def"), Color(0x00ff_00ff));
    assert_eq!(color("id:editor >> text:ghi"), Color(0x0000_ffff));
}

/// A typed `lineStyle` the decorations have from the start follows its
/// decoration to a row that had none as it was made: `Move` takes it from
/// line 1 to line 2.
#[test]
fn a_typed_line_style_follows_its_decoration_to_another_row() {
    use nsh_base::editor::{EditorDecoration, EditorPosition, EditorRange};
    use nsh_core::Color;

    #[component]
    fn Moving() -> impl IntoElement {
        let line = signal(0u32);
        view()
            .child(
                view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
                    editor()
                        .default_value("abc\ndef")
                        .decorations(move || {
                            let mut d = EditorDecoration::default();
                            let at = line.get();
                            d.range = EditorRange::new(
                                EditorPosition::new(at, 0),
                                EditorPosition::new(at, 3),
                            );
                            d.line_style = Some(typed_color(0xff0000));
                            vec![d]
                        })
                        .size_full(),
                ),
            )
            .child(text("Move").on_press(move || line.set(1)))
    }

    let mut app = start_component::<Moving>("def");
    let color = |app: &Headless, selector: &str| app.screen().span_style(selector).unwrap().color;
    assert_eq!(color(&app, "id:editor >> text:abc"), Color(0xff00_00ff));
    assert_ne!(color(&app, "id:editor >> text:def"), Color(0xff00_00ff));
    app.press("text:Move").unwrap();
    assert_eq!(color(&app, "id:editor >> text:def"), Color(0xff00_00ff));
    assert_ne!(color(&app, "id:editor >> text:abc"), Color(0xff00_00ff));
}

/// The stems of the selection handles on screen (their clipping boxes, 2
/// points wide).
fn handle_stems(app: &Headless) -> Vec<Bounds<Points>> {
    app.screen()
        .layout_nodes()
        .into_iter()
        .filter(|n| n.clips && n.bounds.size.width == px(2.0))
        .map(|n| n.bounds)
        .collect()
}

/// The harness on a phone running `os`, with one line of words.
fn start_phone(os: Os) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props("alpha beta gamma")
        }))
    };
    config.environment.os = os;
    config.environment.idiom = Idiom::Phone;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, "alpha beta gamma");
    app
}

#[test]
fn a_touch_selection_s_handles_have_stems_along_the_line_on_ios() {
    let mut app = start_phone(Os::Ios);
    assert!(handle_stems(&app).is_empty());
    app.long_press("text:alpha beta gamma").unwrap();
    see(&mut app, "Sel 0:6-0:10");
    let stems = handle_stems(&app);
    assert_eq!(stems.len(), 2, "a stem at each end: {stems:?}");
    // One row tall (20 points), both along it.
    assert!(stems.iter().all(|b| b.size.height == px(20.0)), "{stems:?}");
    assert_eq!(stems[0].origin.y, stems[1].origin.y);
    // Android's handles are knobs alone.
    let mut app = start_phone(Os::Android);
    app.long_press("text:alpha beta gamma").unwrap();
    see(&mut app, "Sel 0:6-0:10");
    assert_eq!(handle_stems(&app), []);
}

/// A reveal the ref asks for once the editor mounts, before its first
/// layout (an app's effect on the ref), scrolls there once the editor has
/// a size, as the same call made later does: `revealPosition`,
/// `scrollToLine` and `goToLine` alike.
#[test]
fn a_reveal_asked_before_the_first_layout_applies_once_laid_out() {
    #[derive(Clone, PartialEq, Props)]
    struct EarlyProps {
        /// 0: `revealPosition` centered, 1: `scrollToLine`, 2: `goToLine`.
        call: u32,
    }

    #[component]
    fn Early(props: EarlyProps) -> impl IntoElement {
        let offset = signal(String::from("-"));
        let ed = component_ref::<Editor>();
        let call = props.call;
        // As a TSX effect on the ref: the editor is rendered, not laid out.
        nsh_core::element::after_render(move || {
            let Some(api) = ed.api::<EditorApi>() else {
                return;
            };
            match call {
                0 => api.reveal_position(nsh_base::EditorPosition::new(150, 0), true),
                1 => api.scroll_to_line(150),
                _ => api.go_to_line(150),
            }
        });
        let text = (0..300)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        view()
            .w(px(400.0))
            .h(px(340.0))
            .child(text_view(offset))
            .child(
                view()
                    .test_id("read")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || {
                        if let Some(api) = ed.api::<EditorApi>() {
                            offset.set(format!("{}", api.scroll_offset().y.0));
                        }
                    }),
            )
            .child(
                view().w(px(400.0)).h(px(300.0)).child(
                    editor()
                        .component_ref(&ed)
                        .default_value(text)
                        .read_only(true)
                        .size_full(),
                ),
            )
    }

    fn text_view(offset: Signal<String>) -> impl IntoElement {
        text(move || format!("Offset {}", offset.get()))
    }

    for call in 0..3u32 {
        let mut config = EngineConfig {
            viewport: Size::new(px(400.0), px(340.0)),
            ..EngineConfig::new(nsh_testing::windowed_root_with::<Early>(move || {
                EarlyProps { call }
            }))
        };
        config.environment.os = Os::Linux;
        config.environment.idiom = Idiom::Desktop;
        let mut app = Headless::start(config).expect("the engine starts");
        app.wait_for("text:Offset -").unwrap();
        app.wait(Duration::from_millis(300)).unwrap();
        app.press("id:read").unwrap();
        let y: f32 = app
            .screen()
            .texts()
            .iter()
            .find_map(|t| t.trim().strip_prefix("Offset ")?.parse().ok())
            .expect("the offset reads");
        assert!(y > 0.0, "call {call}: the early reveal scrolled ({y})");
        assert!(
            app.screen().texts().iter().any(|t| t.trim() == "line 150"),
            "call {call}: line 150 shows"
        );
    }
}

/// Lines `{word} 0` to `{word} 299`, each followed by `filler`.
fn numbered_lines(word: &str, filler: &str) -> String {
    (0..300)
        .map(|i| format!("{word} {i}{filler}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Clone, PartialEq, Props)]
struct FirstFrameProps {
    /// The editor shows a first text from the start and the app sets
    /// another one (with its folds and line at the top); else the editor
    /// mounts with that other text.
    new_value: bool,
    /// Rows wrap (each line makes several).
    wrap: bool,
}

/// An editor 400 × 400 (a view `editor`) that the app gives the text of
/// `beta N` lines after 200 ms, folded at lines 100..=120 and 155..=160,
/// with line 150 at the top: at mount, or in place of a first text of
/// `alpha N` lines.
#[component]
fn FirstFrame(props: FirstFrameProps) -> impl IntoElement {
    let wrap = props.wrap;
    let value = signal(String::from("alpha 0"));
    let ed = component_ref::<Editor>();
    let new_value = props.new_value;
    let shown = signal(new_value);
    let filler = " w".repeat(25);
    let next = numbered_lines("beta", if wrap { &filler } else { "" });
    set_timeout(Duration::from_millis(200), move || {
        value.set(next);
        shown.set(true);
        let restore = move || {
            if let Some(api) = ed.api::<EditorApi>() {
                api.set_folds(vec![
                    EditorFoldRange::new(100, 120),
                    EditorFoldRange::new(155, 160),
                ]);
                api.reveal_line_at_top(42);
                api.reveal_line_at_top(150);
            }
        };
        if new_value {
            restore();
        } else {
            nsh_core::element::after_render(restore);
        }
    });
    view()
        .test_id("editor")
        .w(px(400.0))
        .h(px(400.0))
        .child(dynamic(move || {
            shown.get().then(|| {
                editor()
                    .component_ref(&ed)
                    .value(move || SharedString::from(value.get()))
                    .line_height(px(20.0))
                    .soft_wrap(wrap)
                    .read_only(true)
                    .size_full()
            })
        }))
}

/// What is wrong with the editor as `screen` shows it, once a row of the
/// new text is in view: the old text in view, a first row that is not line
/// 150, a line a fold hides, a fold's own line missing. And whether a row
/// of the new text was in view at all.
fn first_frame_faults(screen: &Screen) -> (bool, Vec<String>) {
    let editor = screen
        .layout("id:editor")
        .unwrap()
        .expect("the editor")
        .bounds;
    let (top, bottom) = (editor.origin.y.0, editor.origin.y.0 + editor.size.height.0);
    let rows: Vec<(String, f32)> = screen
        .layout_nodes()
        .iter()
        .filter_map(|n| {
            let text = n.text.as_ref()?.text.text.to_string();
            let y = n.bounds.origin.y.0;
            let ours = text.starts_with("alpha ") || text.starts_with("beta ");
            (ours && y > top - 0.5 && y < bottom).then_some((text, y))
        })
        .collect();
    let number = |text: &str| -> Option<u32> {
        text.strip_prefix("beta ")?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    };
    let betas: Vec<u32> = rows.iter().filter_map(|(t, _)| number(t)).collect();
    if betas.is_empty() {
        return (false, Vec::new());
    }
    let mut faults = Vec::new();
    if rows.iter().any(|(t, _)| t.starts_with("alpha ")) {
        faults.push("a row of the old text".to_string());
    }
    match rows.iter().min_by(|a, b| a.1.total_cmp(&b.1)) {
        Some((text, y)) if (y - top).abs() <= 0.5 && number(text) == Some(150) => {}
        Some((text, y)) => faults.push(format!("the first row is {text:.12} at {}", y - top)),
        None => unreachable!("rows hold a beta"),
    }
    if let Some(hidden) = betas.iter().find(|n| (156..=160).contains(*n)) {
        faults.push(format!("line {hidden}, which a fold hides"));
    }
    if !betas.contains(&155) {
        faults.push("no row for the fold's own line".to_string());
    }
    (true, faults)
}

/// Every frame the platform would draw after the app gives the editor a
/// text with its folds and its line at the top (at mount, and in place of
/// another text; rows wrapped or not) shows both, none the text unfolded or
/// at the old place.
#[test]
fn every_frame_of_a_text_given_with_folds_and_a_top_line_shows_both() {
    for (new_value, wrap) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut config = EngineConfig {
            viewport: Size::new(px(400.0), px(400.0)),
            ..EngineConfig::new(nsh_testing::windowed_root_with::<FirstFrame>(move || {
                FirstFrameProps { new_value, wrap }
            }))
        };
        config.environment.os = Os::Linux;
        config.environment.idiom = Idiom::Desktop;
        let mut app = Headless::start(config).expect("the engine starts");
        let (mut frames, mut shown) = (0, 0);
        let mut faults = Vec::new();
        let started = std::time::Instant::now();
        loop {
            let Some(_) = app.next_batch(Duration::from_millis(500)) else {
                if shown > 0 {
                    break;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "new value {new_value}, wrap {wrap}: the new text never showed"
                );
                continue;
            };
            frames += 1;
            let (new_text, mut found) = first_frame_faults(app.screen());
            shown += usize::from(new_text);
            faults.extend(found.drain(..).map(|f| format!("batch {frames}: {f}")));
            assert!(frames < 400, "the editor never settles");
        }
        assert!(
            shown > 0,
            "new value {new_value}, wrap {wrap}: the new text never showed"
        );
        assert!(
            faults.is_empty(),
            "new value {new_value}, wrap {wrap}: {shown} of {frames} frames show the new text: {faults:?}"
        );
        // The check does fail on a wrong place: line 150 off the top.
        app.scroll("id:editor", px(20.0)).unwrap();
        let (_, wrong) = first_frame_faults(app.screen());
        assert!(!wrong.is_empty(), "the check sees a text scrolled by a row");
    }
}

/// The text of the row at the top of the view `editor`.
fn top_row(app: &Headless) -> String {
    top_row_of(app.screen()).expect("the editor")
}

fn top_row_of(screen: &Screen) -> Option<String> {
    let top = screen.layout("id:editor").unwrap()?.bounds.origin.y.0;
    screen
        .layout_nodes()
        .iter()
        .filter_map(|n| {
            let text = n.text.as_ref()?.text.text.to_string();
            let numeric = text.trim().parse::<u32>().is_ok();
            (!numeric && n.bounds.origin.y.0 >= top - 0.5).then_some((text, n.bounds.origin.y.0))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(text, _)| text)
}

fn wait_top_row(app: &mut Headless, row: &str) {
    app.wait_until(&format!("the top row {row}"), Duration::from_secs(5), |s| {
        top_row_of(s).as_deref() == Some(row)
    })
    .unwrap_or_else(|e| panic!("{e}; top row: {:?}", top_row_of(app.screen())));
}

fn fold_text(folds: &[EditorFoldRange]) -> String {
    match folds.is_empty() {
        true => "none".into(),
        false => folds
            .iter()
            .map(|f| format!("{}-{}", f.start_line, f.end_line))
            .collect::<Vec<_>>()
            .join(" "),
    }
}

#[derive(Clone, PartialEq, Props)]
struct FoldsAgainProps {
    /// The app saves the folds reported by `onFoldChange` for the next text.
    echo: bool,
}

/// An editor 400 × 300 with folds the app gave (10 to 20), where lines 0 to
/// 5 can fold too, and what the app hears of its folds.
#[component]
fn FoldsAgain(props: FoldsAgainProps) -> impl IntoElement {
    let echo = props.echo;
    let value = signal(numbered_lines("one", ""));
    let folds = signal(vec![EditorFoldRange::new(10, 20)]);
    let reported = signal(String::from("-"));
    let changes = signal(0u32);
    let read = signal(String::from("-"));
    let ed = component_ref::<Editor>();
    let button = move |id: &str, f: Box<dyn Fn(&EditorApi)>| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .on_press(move || {
                if let Some(api) = ed.api::<EditorApi>() {
                    f(&api);
                }
            })
    };
    nsh_core::element::after_render(move || {
        if let Some(api) = ed.api::<EditorApi>() {
            api.set_folds(folds.get());
        }
    });
    view()
        .child(
            view().test_id("editor").w(px(400.0)).h(px(300.0)).child(
                editor()
                    .component_ref(&ed)
                    .value(move || SharedString::from(value.get()))
                    .fold_ranges(Some(vec![
                        EditorFoldRange::new(0, 5),
                        EditorFoldRange::new(10, 20),
                    ]))
                    .read_only(true)
                    .on_fold_change(move |all: &Vec<EditorFoldRange>| {
                        reported.set(fold_text(all));
                        changes.update(|n| *n += 1);
                        if echo {
                            folds.set(all.clone());
                        }
                    })
                    .size_full(),
            ),
        )
        .child(text(move || format!("Reported {}", reported.get())))
        .child(text(move || format!("Changes {}", changes.get())))
        .child(text(move || format!("Read {}", read.get())))
        .child(button("fold-0", Box::new(|a| a.fold(0))))
        .child(button(
            "read",
            Box::new(move |a| read.set(fold_text(&a.folds()))),
        ))
        .child(
            view()
                .test_id("next")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    let saved = folds.get();
                    value.set(numbered_lines("two", ""));
                    if let Some(api) = ed.api::<EditorApi>() {
                        api.set_folds(saved);
                        read.set(fold_text(&api.folds()));
                    }
                }),
        )
}

fn start_sized<C: Component>(props: C::Props, width: f32, height: f32) -> Headless
where
    C::Props: Clone + Send + Sync + 'static,
{
    let mut config = EngineConfig {
        viewport: Size::new(px(width), px(height)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<C>(move || props.clone()))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    Headless::start(config).expect("the engine starts")
}

/// The reader's folds stay and are reported; a new text folds what the
/// app saved: either its initial ranges or the reader’s latest ranges.
#[test]
fn the_readers_folds_are_reported_and_a_new_value_folds_the_apps_again() {
    for echo in [false, true] {
        let mut app = start_sized::<FoldsAgain>(FoldsAgainProps { echo }, 400.0, 600.0);
        app.wait_for("id:read").unwrap();
        app.press("id:read").unwrap();
        see(&mut app, "Read 10-20");
        // The reader folds lines 0 to 5 too: reported, kept.
        app.press("id:fold-0").unwrap();
        see(&mut app, "Reported 0-5 10-20");
        app.wait(Duration::from_millis(100)).unwrap();
        app.press("id:read").unwrap();
        see(&mut app, "Read 0-5 10-20");
        // A new text: the app's folds again. Echoed, they hold the reader's
        // too.
        app.press("id:next").unwrap();
        app.wait(Duration::from_millis(100)).unwrap();
        see(&mut app, if echo { "Read 0-5 10-20" } else { "Read 10-20" });
        app.press("id:read").unwrap();
        see(&mut app, if echo { "Read 0-5 10-20" } else { "Read 10-20" });
        assert!(
            app.screen()
                .texts()
                .iter()
                .any(|t| t.trim().starts_with("two 0")),
            "echo {echo}: the new text shows"
        );
        see(&mut app, "Changes 4");
    }
}

#[derive(Clone, PartialEq, Props)]
struct StaysProps {
    /// 0: wait; 1: the reader scrolls to the top; 2: the app edits the
    /// text through the ref; 3: the app reveals a line already in view;
    /// 4: the app scrolls by half a point; 5: the reader scrolls by one
    /// point; 6: the reader unfolds a range that hides the requested line.
    /// 7: the scroll offset drifts by 0.4 points.
    then: u32,
}

/// An editor 400 × 300 of 40 wide lines that the app gives with line 150 at
/// the top; its width changes on a press (the lines wrap to more rows).
#[component]
fn Stays(props: StaysProps) -> impl IntoElement {
    let width = signal(400.0f32);
    let offset = signal(String::from("-"));
    let ed = component_ref::<Editor>();
    let restore_fold = props.then == 6;
    let filler = " w".repeat(40);
    let lines = numbered_lines("line", &filler);
    let button = move |id: &str, f: Box<dyn Fn(&EditorApi)>| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .on_press(move || {
                if let Some(api) = ed.api::<EditorApi>() {
                    f(&api);
                }
            })
    };
    nsh_core::element::after_render(move || {
        if let Some(api) = ed.api::<EditorApi>() {
            if restore_fold {
                api.reveal_line_at_top(23);
                api.set_folds(vec![EditorFoldRange::new(22, 30)]);
            } else {
                api.reveal_line_at_top(150);
            }
        }
    });
    view()
        .child(
            view()
                .test_id("editor")
                .w(move || px(width.get()))
                .h(px(300.0))
                .child(
                    editor()
                        .component_ref(&ed)
                        .default_value(lines)
                        .soft_wrap(true)
                        .size_full(),
                ),
        )
        .child(text_view(offset))
        .child(button(
            "read",
            Box::new(move |a| offset.set(format!("{}", a.scroll_offset().y.0))),
        ))
        .child(button(
            "to-top",
            Box::new(|a| a.set_scroll_offset(point(px(0.0), px(0.0)))),
        ))
        .child(button(
            "reveal",
            Box::new(|a| a.reveal_position(nsh_base::EditorPosition::new(152, 0), false)),
        ))
        .child(button(
            "nudge",
            Box::new(|a| a.set_scroll_offset(point(px(0.0), a.scroll_offset().y + px(0.5)))),
        ))
        .child(button("unfold", Box::new(|a| a.unfold(22))))
        .child(button(
            "edit",
            Box::new(|a| {
                // The caret is in view, so the edit below scrolls nothing.
                a.set_selections(vec![nsh_base::editor::EditorSelection::caret(
                    nsh_base::EditorPosition::new(152, 0),
                )]);
                a.edit(vec![nsh_base::editor::EditorEdit::new(
                    nsh_base::editor::EditorRange::new(
                        nsh_base::EditorPosition::new(250, 0),
                        nsh_base::EditorPosition::new(250, 0),
                    ),
                    "x",
                )])
            }),
        ))
        .child(
            view()
                .test_id("narrow")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || width.set(300.0)),
        )
}

fn text_view(offset: Signal<String>) -> impl IntoElement {
    text(move || format!("Offset {}", offset.get()))
}

/// The offset the view `editor` is scrolled to, read through the ref.
fn offset_now(app: &mut Headless) -> f32 {
    app.press("id:read").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    app.screen()
        .texts()
        .iter()
        .find_map(|t| t.trim().strip_prefix("Offset ")?.parse().ok())
        .expect("the offset reads")
}

/// An editor of `lines` long lines in a page that scrolls. The text says how
/// far the page and the editor are.
#[derive(Clone, PartialEq, Props)]
struct InPageProps {
    lines: usize,
}

#[component]
fn InPage(props: InPageProps) -> impl IntoElement {
    let (page, at) = (signal(0.0), signal((0.0, 0.0)));
    let lines: Vec<String> = (0..props.lines)
        .map(|i| format!("line {i} {}", "word ".repeat(40)))
        .collect();
    view()
        .h(px(300.0))
        .child(text(move || {
            let (x, y) = at.get();
            format!("Page {} editor {x}, {y};", page.get())
        }))
        .child(
            scroll()
                .flex_1()
                .on_scroll(move |e: &ScrollEvent| page.set(e.offset.y.0))
                .child(
                    editor()
                        .test_id("editor")
                        .h(px(200.0))
                        .default_value(lines.join("\n"))
                        .scroll_beyond_last_line(false)
                        .on_scroll(move |e: &EditorEvent| {
                            if let EditorEvent::Scroll(offset, ..) = e {
                                at.set((offset.x.0, offset.y.0));
                            }
                        }),
                )
                .child(view().test_id("below").h(px(900.0))),
        )
}

/// The page's offset and the editor's.
fn offsets_in_page(app: &mut Headless) -> (f32, f32, f32) {
    app.wait(Duration::from_millis(50)).unwrap();
    let texts = app.screen().texts();
    let said = texts.iter().find(|t| t.starts_with("Page ")).unwrap();
    let n: Vec<f32> = said
        .split([' ', ',', ';'])
        .filter_map(|w| w.parse().ok())
        .collect();
    (n[0], n[1], n[2])
}

/// A diagonal wheel moves the text both ways; at the last line, or where
/// all the lines show, the page around the editor scrolls instead.
#[test]
fn wheels_over_an_editor_move_both_axes_and_pass_on_to_the_page() {
    let shown = |app: &mut Headless| {
        app.wait_for("Page 0 editor 0, 0;").unwrap();
        app.wait_for("text:1").unwrap();
    };
    let mut app = start_sized::<InPage>(InPageProps { lines: 80 }, 600.0, 300.0);
    shown(&mut app);
    assert_eq!(offsets_in_page(&mut app), (0.0, 0.0, 0.0));
    app.wheel("id:editor", point(px(100.0), px(120.0))).unwrap();
    assert_eq!(offsets_in_page(&mut app), (0.0, 100.0, 120.0));
    app.wheel("id:editor", point(px(0.0), px(9000.0))).unwrap();
    let (page, x, end) = offsets_in_page(&mut app);
    assert!(
        page == 0.0 && x == 100.0 && end > 1000.0,
        "{page} {x} {end}"
    );
    app.wheel("id:editor", point(px(30.0), px(40.0))).unwrap();
    assert_eq!(offsets_in_page(&mut app), (40.0, 130.0, end));
    // A drift to the side leaves the text where it is.
    app.wheel("id:editor", point(px(5.0), px(40.0))).unwrap();
    assert_eq!(offsets_in_page(&mut app), (80.0, 130.0, end));

    let mut app = start_sized::<InPage>(InPageProps { lines: 2 }, 600.0, 300.0);
    shown(&mut app);
    app.wheel("id:editor", point(px(0.0), px(40.0))).unwrap();
    assert_eq!(offsets_in_page(&mut app), (40.0, 0.0, 0.0));
}

/// The line at the top stays there while the rows wrap to a new width,
/// until the reader scrolls or the app edits the text.
#[test]
fn a_scroll_or_an_edit_lets_the_top_line_go() {
    for then in [0, 1, 2, 3, 4, 5, 7] {
        let mut app = start_sized::<Stays>(StaysProps { then }, 400.0, 500.0);
        app.wait_until("line 150 at the top", Duration::from_secs(5), |s| {
            top_row_of(s).is_some_and(|row| row.split(' ').nth(1) == Some("150"))
        })
        .unwrap();
        let before = offset_now(&mut app);
        match then {
            1 => app.press("id:to-top").unwrap(),
            2 => app.press("id:edit").unwrap(),
            3 => app.press("id:reveal").unwrap(),
            4 => app.press("id:nudge").unwrap(),
            5 => app.scroll("id:editor", px(1.0)).unwrap(),
            7 => app.wheel("id:editor", point(px(0.0), px(0.4))).unwrap(),
            _ => {}
        }
        let held = offset_now(&mut app);
        if then == 5 {
            assert_eq!(held, before + 1.0);
        }
        if then == 7 {
            assert!((held - before - 0.4).abs() < 0.01);
        }
        app.press("id:narrow").unwrap();
        app.wait(Duration::from_millis(300)).unwrap();
        let after = offset_now(&mut app);
        match then {
            // The rows are taller now, and line 150 is still at the top.
            0 | 7 => {
                assert_ne!(after, before, "the rows moved");
                assert_eq!(top_row(&app).split(' ').nth(1), Some("150"));
            }
            // Scrolled, edited or asked to scroll: nothing puts the line back.
            _ => assert_eq!(
                after, held,
                "then {then}: the offset stays ({before} before)"
            ),
        }
    }
}

#[test]
fn unfolding_a_fold_that_hides_the_requested_top_line_keeps_its_first_line_at_the_top() {
    let mut app = start_sized::<Stays>(StaysProps { then: 6 }, 400.0, 500.0);
    app.wait_until("line 22 at the top", Duration::from_secs(5), |s| {
        top_row_of(s).is_some_and(|row| row.split(' ').nth(1) == Some("22"))
    })
    .unwrap();
    assert_eq!(top_row(&app).split(' ').nth(1), Some("22"));
    let before = offset_now(&mut app);
    app.press("id:unfold").unwrap();
    app.wait_until("line 23 shows", Duration::from_secs(5), |s| {
        s.texts().iter().any(|t| t.starts_with("line 23 "))
    })
    .unwrap();
    assert_eq!(offset_now(&mut app), before);
    assert_eq!(top_row(&app).split(' ').nth(1), Some("22"));
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|t| t.starts_with("line 23 "))
    );
}

#[derive(Clone, PartialEq, Props)]
struct SameProps {
    /// A reveal the app asks for after the editor is rendered.
    reveal: bool,
}

/// An editor 400 × 300 of `line N` lines with line 50 at the top and
/// lines 60 to 70 folded, whose text the app can replace (`beta N`) with
/// the same `folds` and `revealLineAtTop`.
#[component]
fn Same(props: SameProps) -> impl IntoElement {
    let value = signal(numbered_lines("line", ""));
    let ed = component_ref::<Editor>();
    let reveal = props.reveal;
    nsh_core::element::after_render(move || {
        if let Some(api) = ed.api::<EditorApi>() {
            api.set_folds(vec![EditorFoldRange::new(60, 70)]);
            api.reveal_line_at_top(50);
            if reveal {
                api.reveal_position(EditorPosition::new(250, 0), true);
            }
        }
    });
    view()
        .child(
            view().test_id("editor").w(px(400.0)).h(px(300.0)).child(
                editor()
                    .component_ref(&ed)
                    .value(move || SharedString::from(value.get()))
                    .read_only(true)
                    .size_full(),
            ),
        )
        .child(
            view()
                .test_id("to-top")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = ed.api::<EditorApi>() {
                        api.set_scroll_offset(point(px(0.0), px(0.0)));
                        api.unfold(60);
                    }
                }),
        )
        .child(
            view()
                .test_id("next")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    value.set(numbered_lines("beta", ""));
                    if let Some(api) = ed.api::<EditorApi>() {
                        api.set_folds(vec![EditorFoldRange::new(60, 70)]);
                        api.reveal_line_at_top(50);
                    }
                }),
        )
}

/// A new text goes to the line at the top and the folds the app gave,
/// though both are what they were and the reader moved away from them.
#[test]
fn a_new_text_restores_the_same_line_at_the_top_and_the_same_folds() {
    let mut app = start_sized::<Same>(SameProps { reveal: false }, 400.0, 400.0);
    wait_top_row(&mut app, "line 50");
    assert_eq!(top_row(&app), "line 50");
    assert!(app.screen().texts().iter().all(|t| t.trim() != "line 61"));
    app.press("id:to-top").unwrap();
    wait_top_row(&mut app, "line 0");
    assert_eq!(top_row(&app), "line 0");
    app.press("id:next").unwrap();
    wait_top_row(&mut app, "beta 50");
    assert_eq!(top_row(&app), "beta 50");
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|t| t.trim().starts_with("beta 60"))
    );
    assert!(app.screen().texts().iter().all(|t| t.trim() != "beta 61"));
}

#[component]
fn RestoreValueAfterRefCall() -> impl IntoElement {
    let value = signal(SharedString::from("original text"));
    let presses = signal(0);
    let ed = component_ref::<Editor>();
    view()
        .child(
            editor()
                .component_ref(&ed)
                .value(move || value.get())
                .h(px(120.0)),
        )
        .child(
            view()
                .test_id("restore-value")
                .w(px(40.0))
                .h(px(40.0))
                .on_press(move || {
                    let api = ed.api::<EditorApi>().expect("mounted editor");
                    value.set("temporary text".into());
                    api.set_folds(Vec::new());
                    value.set("original text".into());
                    presses.update(|count| *count += 1);
                }),
        )
        .child(text(move || format!("Presses: {}", presses.get())))
}

#[test]
fn a_value_set_back_after_a_ref_call_in_the_same_turn_is_displayed() {
    let mut app = start_sized::<RestoreValueAfterRefCall>((), 400.0, 400.0);
    app.wait_for("id:restore-value").unwrap();
    for count in 1..=2 {
        app.press("id:restore-value").unwrap();
        let marker = format!("Presses: {count}");
        app.wait_until(&marker, Duration::from_secs(5), |s| {
            s.texts().iter().any(|text| text.trim() == marker)
        })
        .unwrap();
        let texts = app.screen().texts();
        assert!(
            texts.iter().any(|text| text.trim() == "original text"),
            "expected original text after press {count}, got {texts:?}"
        );
    }
}

/// A reveal the app asks for after the editor is rendered is the last
/// request: it wins over the line at the top.
#[test]
fn a_reveal_asked_after_the_top_line_wins() {
    let mut app = start_sized::<Same>(SameProps { reveal: true }, 400.0, 400.0);
    app.wait_until("line 250 shows", Duration::from_secs(5), |s| {
        s.texts().iter().any(|t| t.trim() == "line 250")
    })
    .unwrap();
    assert!(
        app.screen().texts().iter().any(|t| t.trim() == "line 250"),
        "line 250 shows"
    );
    assert!(
        app.screen().texts().iter().all(|t| t.trim() != "line 50"),
        "line 50 does not"
    );
}

/// An editor 400 × 300 given folds (lines 10 to 20) with folding off, that
/// the app can swap a new text and folding on into, each prop on its own.
#[component]
fn FoldingOff() -> impl IntoElement {
    let value = signal(numbered_lines("alpha", ""));
    let folding = signal(false);
    let changes = signal(0u32);
    let read = signal(String::from("-"));
    let ed = component_ref::<Editor>();
    nsh_core::element::after_render(move || {
        if let Some(api) = ed.api::<EditorApi>() {
            api.set_folds(vec![EditorFoldRange::new(10, 20)]);
        }
    });
    view()
        .child(
            view().test_id("editor").w(px(400.0)).h(px(300.0)).child(
                editor()
                    .component_ref(&ed)
                    .value(move || SharedString::from(value.get()))
                    .folding(move || folding.get())
                    .line_height(px(20.0))
                    .read_only(true)
                    .on_fold_change(move |_: &Vec<EditorFoldRange>| changes.update(|n| *n += 1))
                    .size_full(),
            ),
        )
        .child(text(move || format!("Changes {}", changes.get())))
        .child(text(move || format!("Read {}", read.get())))
        .child(
            view()
                .test_id("read")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = ed.api::<EditorApi>() {
                        read.set(fold_text(&api.folds()));
                    }
                }),
        )
        .child(
            view()
                .test_id("next")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    value.set(numbered_lines("beta", ""));
                    folding.set(true);
                    if let Some(api) = ed.api::<EditorApi>() {
                        api.set_folds(vec![EditorFoldRange::new(10, 20)]);
                    }
                }),
        )
}

/// With folding off, folds the app gave are neither applied nor reported;
/// a new text that comes with folding on is folded as the app gave.
#[test]
fn folds_given_with_folding_off_wait_for_folding_and_a_new_text() {
    let mut app = start_sized::<FoldingOff>((), 400.0, 600.0);
    app.wait_for("id:read").unwrap();
    app.press("id:read").unwrap();
    see(&mut app, "Read none");
    assert!(app.shows("Changes 0"), "no fold was reported");
    app.press("id:next").unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    app.press("id:read").unwrap();
    see(&mut app, "Read 10-20");
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|t| t.trim().starts_with("beta 10"))
    );
    assert!(app.screen().texts().iter().all(|t| t.trim() != "beta 11"));
    assert!(app.shows("Changes 1"), "the folds were reported once");
}

/// An editor 400 × 300 of `alpha N` lines that the app gave with lines 10
/// to 20 folded and line 50 at the top, and what the app hears of its folds.
/// The app swaps in `beta N` lines with other folds and no line at the
/// top, in one handler.
#[component]
fn FileSwitch() -> impl IntoElement {
    let value = signal(numbered_lines("alpha", ""));
    let reported = signal(String::new());
    let ed = component_ref::<Editor>();
    nsh_core::element::after_render(move || {
        if let Some(api) = ed.api::<EditorApi>() {
            api.set_folds(vec![EditorFoldRange::new(10, 20)]);
            api.reveal_line_at_top(50);
        }
    });
    view()
        .child(
            view().test_id("editor").w(px(400.0)).h(px(300.0)).child(
                editor()
                    .component_ref(&ed)
                    .value(move || SharedString::from(value.get()))
                    .line_height(px(20.0))
                    .read_only(true)
                    .on_fold_change(move |all: &Vec<EditorFoldRange>| {
                        reported.update(|r| {
                            if !r.is_empty() {
                                r.push_str(" | ");
                            }
                            r.push_str(&fold_text(all));
                        });
                    })
                    .size_full(),
            ),
        )
        .child(text(move || format!("Reported {}", reported.get())))
        .child(
            view()
                .test_id("reader")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = ed.api::<EditorApi>() {
                        api.set_scroll_offset(point(px(0.0), px(0.0)));
                        api.unfold(10);
                    }
                }),
        )
        .child(
            view()
                .test_id("swap")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    value.set(numbered_lines("beta", ""));
                    if let Some(api) = ed.api::<EditorApi>() {
                        api.set_folds(vec![EditorFoldRange::new(30, 40)]);
                    }
                }),
        )
}

/// Restoring folds on the new text keeps the current scroll.
#[test]
fn a_file_switch_gives_the_new_text_its_own_folds_and_no_line_of_the_old_one() {
    let mut app = start_sized::<FileSwitch>((), 400.0, 600.0);
    wait_top_row(&mut app, "alpha 50");
    assert_eq!(top_row(&app), "alpha 50");
    // The reader scrolls to the top and unfolds.
    app.press("id:reader").unwrap();
    see(&mut app, "Reported 10-20 | none");
    assert_eq!(top_row(&app), "alpha 0");
    // The new text has no line at the top: it stays at the top, with the
    // new folds; the old folds were not put on it first.
    app.press("id:swap").unwrap();
    wait_top_row(&mut app, "beta 0");
    assert_eq!(top_row(&app), "beta 0");
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|t| t.trim().starts_with("beta 30"))
    );
    assert!(app.screen().texts().iter().all(|t| t.trim() != "beta 31"));
    see(&mut app, "Reported 10-20 | none | 30-40");
}

/// A new text given without a line at the top keeps the scroll the editor is
/// at. The old file’s line 50 stays at the top.
#[test]
fn a_new_text_without_a_requested_top_line_keeps_the_line_at_the_top() {
    let mut app = start_sized::<FileSwitch>((), 400.0, 600.0);
    wait_top_row(&mut app, "alpha 50");
    assert_eq!(top_row(&app), "alpha 50");
    app.press("id:swap").unwrap();
    wait_top_row(&mut app, "beta 50");
    assert_eq!(top_row(&app), "beta 50", "the scroll stayed");
}

/// A line held at the top stays there when the app moves a block across it:
/// the rows move by the block's room though the text is as tall as before.
#[test]
fn a_block_moved_across_the_top_line_keeps_it_at_the_top() {
    use nsh_base::editor::EditorBlock;

    #[component]
    fn Held() -> impl IntoElement {
        let block = signal(EditorBlock::above("lid", 20, px(40.0)));
        let ed = component_ref::<Editor>();
        nsh_core::element::after_render(move || {
            if let Some(api) = ed.api::<EditorApi>() {
                api.reveal_line_at_top(50);
            }
        });
        view()
            .child(
                view().test_id("editor").w(px(400.0)).h(px(300.0)).child(
                    editor()
                        .component_ref(&ed)
                        .default_value(numbered_lines("line", ""))
                        .line_height(px(20.0))
                        .blocks(move || vec![block.get()])
                        .size_full(),
                ),
            )
            .child(
                view()
                    .test_id("move")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || block.update(|b| b.line = 80)),
            )
    }

    let mut app = start_sized::<Held>((), 400.0, 600.0);
    wait_top_row(&mut app, "line 50");
    assert_eq!(top_row(&app), "line 50", "placed with the block above it");
    app.press("id:move").unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    assert_eq!(
        top_row(&app),
        "line 50",
        "still at the top, block moved below"
    );
}

/// An editor 400 × 300 with folds the app gave, that the app hears typing
/// from and passes back on `echo`.
#[component]
fn TypedThenView() -> impl IntoElement {
    let value = signal(numbered_lines("alpha", ""));
    let last = signal(String::new());
    let read = signal(String::new());
    let ed = component_ref::<Editor>();
    let press =
        move |id: &str, f: Box<dyn Fn()>| view().test_id(id).w(px(20.0)).h(px(20.0)).on_press(f);
    nsh_core::element::after_render(move || {
        if let Some(api) = ed.api::<EditorApi>() {
            api.set_folds(vec![EditorFoldRange::new(5, 8)]);
        }
    });
    view()
        .child(
            view().test_id("editor").w(px(400.0)).h(px(300.0)).child(
                editor()
                    .component_ref(&ed)
                    .value(move || SharedString::from(value.get()))
                    .line_height(px(20.0))
                    .on_change(move |e: &EditorChange| last.set(e.value.to_string()))
                    .size_full(),
            ),
        )
        .child(text(move || format!("Read {}", read.get())))
        .child(press(
            "read",
            Box::new(move || {
                if let Some(api) = ed.api::<EditorApi>() {
                    let head: String = api.value().chars().take(8).collect();
                    read.set(format!("{head:?} {}", fold_text(&api.folds())));
                }
            }),
        ))
        .child(press("echo", Box::new(move || value.set(last.get()))))
}

/// Echoing the typed value preserves its folds and scroll.
#[test]
fn echoing_typed_text_preserves_its_folds_and_scroll() {
    let mut app = start_sized::<TypedThenView>((), 400.0, 600.0);
    wait_top_row(&mut app, "alpha 0");
    app.type_text("id:editor", "x").unwrap();
    app.press("id:read").unwrap();
    see(&mut app, "Read \"xalpha 0\" 5-8");
    app.press("id:echo").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    app.press("id:read").unwrap();
    see(&mut app, "Read \"xalpha 0\" 5-8");
    assert_eq!(top_row(&app), "xalpha 0");
}

/// An editor 400 × 300 of `alpha N` lines with line 50 at the top, whose
/// text the app replaces (`beta N`) in an update that also asks to reveal
/// line 250: in the batch that sets the text, after the render, or in the
/// handler itself.
#[component]
fn SwapAndReveal() -> impl IntoElement {
    let value = signal(numbered_lines("alpha", ""));
    let ed = component_ref::<Editor>();
    nsh_core::element::after_render(move || {
        if let Some(api) = ed.api::<EditorApi>() {
            api.reveal_line_at_top(50);
        }
    });
    let reveal = move || {
        if let Some(api) = ed.api::<EditorApi>() {
            api.reveal_line_at_top(50);
            api.reveal_position(EditorPosition::new(250, 0), true);
        }
    };
    view()
        .child(
            view().test_id("editor").w(px(400.0)).h(px(300.0)).child(
                editor()
                    .component_ref(&ed)
                    .value(move || SharedString::from(value.get()))
                    .line_height(px(20.0))
                    .read_only(true)
                    .size_full(),
            ),
        )
        .child(
            view()
                .test_id("after-render")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    batch(|| {
                        value.set(numbered_lines("beta", ""));
                        nsh_core::element::after_render(reveal);
                    })
                }),
        )
        .child(
            view()
                .test_id("in-handler")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    value.set(numbered_lines("beta", ""));
                    reveal();
                }),
        )
}

/// A reveal the app asks for in the update that gives the new text, after
/// the text, is the last request: it wins over the line at the top.
#[test]
fn a_reveal_asked_with_a_new_text_wins_over_the_line_at_the_top() {
    for press in ["id:after-render", "id:in-handler"] {
        let mut app = start_sized::<SwapAndReveal>((), 400.0, 400.0);
        wait_top_row(&mut app, "alpha 50");
        assert_eq!(top_row(&app), "alpha 50");
        app.press(press).unwrap();
        app.wait_until("line 250 shows", Duration::from_secs(5), |s| {
            s.texts().iter().any(|t| t.trim() == "beta 250")
        })
        .unwrap_or_else(|e| panic!("{press}: {e}"));
        let texts = app.screen().texts();
        assert!(
            texts.iter().any(|t| t.trim() == "beta 250"),
            "{press}: line 250 shows"
        );
        assert!(
            texts.iter().all(|t| t.trim() != "beta 50"),
            "{press}: line 50 does not"
        );
    }
}

/// An editor 400 × 300 of 300 lines (lines 0 to 5 and 10 to 20 can fold)
/// that is given no `folds`, and whose text the app can replace with one
/// that differs only at its end.
#[component]
fn FoldKept() -> impl IntoElement {
    let value = signal(numbered_lines("line", ""));
    let read = signal(String::from("-"));
    let ed = component_ref::<Editor>();
    let button = move |id: &str, f: Box<dyn Fn(&EditorApi)>| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .on_press(move || {
                if let Some(api) = ed.api::<EditorApi>() {
                    f(&api);
                }
            })
    };
    view()
        .child(
            view().test_id("editor").w(px(400.0)).h(px(300.0)).child(
                editor()
                    .component_ref(&ed)
                    .value(move || SharedString::from(value.get()))
                    .fold_ranges(Some(vec![EditorFoldRange::new(10, 20)]))
                    .read_only(true)
                    .size_full(),
            ),
        )
        .child(text(move || format!("Read {}", read.get())))
        .child(button("fold", Box::new(|a| a.fold(10))))
        .child(button(
            "read",
            Box::new(move |a| read.set(fold_text(&a.folds()))),
        ))
        .child(
            view()
                .test_id("next")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || value.set(format!("{}\nthe end", numbered_lines("line", "")))),
        )
}

/// An editor that is given no `folds` keeps the folds the reader made
/// through a new text that changes only its end, as it does without the
/// props.
#[test]
fn a_new_text_without_folds_keeps_the_folds_before_its_change() {
    let mut app = start_sized::<FoldKept>((), 400.0, 600.0);
    app.wait_for("id:fold").unwrap();
    app.press("id:fold").unwrap();
    app.press("id:read").unwrap();
    see(&mut app, "Read 10-20");
    app.press("id:next").unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    app.press("id:read").unwrap();
    see(&mut app, "Read 10-20");
}

/// An editor 400 × 300 given the folds 10 to 20, where lines 10 to 20 can
/// fold, and what the app hears of its folds; a press gives it another text
/// with no fold (`folds` an empty list), and one folds line 10.
#[component]
fn FoldsReported() -> impl IntoElement {
    let value = signal(numbered_lines("alpha", ""));
    let reported = signal(String::new());
    let ed = component_ref::<Editor>();
    nsh_core::element::after_render(move || {
        if let Some(api) = ed.api::<EditorApi>() {
            api.set_folds(vec![EditorFoldRange::new(10, 20)]);
        }
    });
    view()
        .child(
            view().test_id("editor").w(px(400.0)).h(px(300.0)).child(
                editor()
                    .component_ref(&ed)
                    .value(move || SharedString::from(value.get()))
                    .fold_ranges(Some(vec![EditorFoldRange::new(10, 20)]))
                    .read_only(true)
                    .on_fold_change(move |all: &Vec<EditorFoldRange>| {
                        reported.update(|r| {
                            if !r.is_empty() {
                                r.push_str(" | ");
                            }
                            r.push_str(&fold_text(all));
                        });
                    })
                    .size_full(),
            ),
        )
        .child(text(move || format!("Reported {}", reported.get())))
        .child(
            view()
                .test_id("next")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    value.set(numbered_lines("beta", ""));
                    if let Some(api) = ed.api::<EditorApi>() {
                        api.set_folds(Vec::new());
                    }
                }),
        )
        .child(
            view()
                .test_id("fold")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = ed.api::<EditorApi>() {
                        api.fold(10);
                    }
                }),
        )
}

/// The folds the editor reports are the ones it has: a new text that
/// unfolds what the app's folds folded is reported once, and the reader
/// folding the same lines on it is reported too.
#[test]
fn the_reader_folding_what_a_new_text_unfolded_is_reported() {
    let mut app = start_sized::<FoldsReported>((), 400.0, 600.0);
    see(&mut app, "Reported 10-20");
    app.press("id:next").unwrap();
    see(&mut app, "Reported 10-20 | none");
    app.press("id:fold").unwrap();
    see(&mut app, "Reported 10-20 | none | 10-20");
}

/// An editor 400 × 400 that shows `alpha N` lines with folds and line 50 at
/// the top, from which the reader moves to the top (after 200 ms); then the
/// app gives it `beta N` lines with other folds and no line at the top (after
/// 400 ms), in one update.
#[component]
fn FileSwitchFrames() -> impl IntoElement {
    let value = signal(numbered_lines("alpha", ""));
    let ed = component_ref::<Editor>();
    nsh_core::element::after_render(move || {
        if let Some(api) = ed.api::<EditorApi>() {
            api.set_folds(vec![EditorFoldRange::new(10, 20)]);
            api.reveal_line_at_top(50);
        }
    });
    set_timeout(Duration::from_millis(200), move || {
        if let Some(api) = ed.api::<EditorApi>() {
            api.set_scroll_offset(point(px(0.0), px(0.0)));
        }
    });
    set_timeout(Duration::from_millis(400), move || {
        value.set(numbered_lines("beta", ""));
        if let Some(api) = ed.api::<EditorApi>() {
            api.set_folds(vec![EditorFoldRange::new(30, 40)]);
        }
    });
    view().test_id("editor").w(px(400.0)).h(px(400.0)).child(
        editor()
            .component_ref(&ed)
            .value(move || SharedString::from(value.get()))
            .line_height(px(20.0))
            .read_only(true)
            .size_full(),
    )
}

/// No frame shows the new text of a switch at the line the old text was
/// asked to put at the top: the old line never reaches the new text.
#[test]
fn no_frame_of_a_file_switch_shows_the_new_text_at_the_old_top_line() {
    let mut app = start_sized::<FileSwitchFrames>((), 400.0, 400.0);
    let (mut frames, mut betas) = (0, 0);
    let mut faults = Vec::new();
    let started = std::time::Instant::now();
    loop {
        let Some(_) = app.next_batch(Duration::from_millis(600)) else {
            if betas > 0 {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "new text never showed at the old top line"
            );
            continue;
        };
        frames += 1;
        let screen = app.screen();
        let editor = screen
            .layout("id:editor")
            .unwrap()
            .expect("the editor")
            .bounds;
        let (top, bottom) = (editor.origin.y.0, editor.origin.y.0 + editor.size.height.0);
        let mut rows: Vec<(String, f32)> = screen
            .layout_nodes()
            .iter()
            .filter_map(|n| {
                let text = n.text.as_ref()?.text.text.to_string();
                let y = n.bounds.origin.y.0;
                (text.starts_with("beta ") && y > top - 0.5 && y < bottom).then_some((text, y))
            })
            .collect();
        rows.sort_by(|a, b| a.1.total_cmp(&b.1));
        let Some((first, _)) = rows.first() else {
            continue;
        };
        betas += 1;
        if first.trim() != "beta 0" {
            faults.push(format!("batch {frames}: the first row is {first}"));
        }
        assert!(frames < 400, "the editor never settles");
    }
    assert!(betas > 0, "the new text never showed");
    assert!(
        faults.is_empty(),
        "{betas} frames show the new text: {faults:?}"
    );
}

#[test]
fn triple_click_on_the_last_line_excludes_the_previous_newline() {
    let mut app = start(HarnessProps {
        text: "alpha\nbeta\ngamma".into(),
        ..Default::default()
    });
    // Triple-clicking the first line still selects through its trailing newline.
    for _ in 0..3 {
        app.press_at("text:alpha", point(px(5.0), px(5.0))).unwrap();
    }
    see(&mut app, "Sel 0:0-1:0");

    // Wait past the multi-click interval, then triple-click the last line.
    app.wait(Duration::from_secs(1)).unwrap();
    for _ in 0..3 {
        app.press_at("text:gamma", point(px(5.0), px(5.0))).unwrap();
    }
    see(&mut app, "Sel 2:0-2:5");

    // Deleting the selection must clear only the last line, keeping the
    // newline after the previous line intact.
    keys(&mut app, &["backspace"]);
    see(&mut app, &value("alpha\nbeta\n"));
}

#[derive(Clone, PartialEq, Props)]
struct RestoredProps {
    /// The editor starts with soft wrap on.
    wrap: bool,
    /// The offset the app sets after the first render.
    offset_x: f32,
    offset_y: f32,
    /// Lines are long, so that the text scrolls sideways when it does not wrap.
    long: bool,
    /// The line whose box is read.
    line: u32,
}

/// An editor of 400 × 300 with a wrap switch (`id:wrap`), and a button
/// (`id:read`) that shows where the box of the first four characters of
/// `line` is (`Box x y`).
#[component]
fn Restored(props: RestoredProps) -> impl IntoElement {
    let box_at = signal(String::from("-"));
    let wrap = signal(props.wrap);
    let ed = component_ref::<Editor>();
    nsh_core::element::after_render(move || {
        let Some(api) = ed.api::<EditorApi>() else {
            return;
        };
        api.set_scroll_offset(point(px(props.offset_x), px(props.offset_y)));
    });
    let pad = if props.long {
        " ".to_string() + &"x".repeat(150)
    } else {
        String::new()
    };
    let source = (0..300)
        .map(|i| format!("line {i}{pad}"))
        .collect::<Vec<_>>()
        .join("\n");
    view()
        .w(px(400.0))
        .h(px(340.0))
        .child(text(move || format!("Box {}", box_at.get())))
        .child(
            view()
                .flex_row()
                .child(
                    view()
                        .test_id("read")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || {
                            if let Some(api) = ed.api::<EditorApi>() {
                                let line = nsh_base::EditorRange::new(
                                    nsh_base::EditorPosition::new(props.line, 0),
                                    nsh_base::EditorPosition::new(props.line, 4),
                                );
                                let at = api
                                    .range_bounds(line)
                                    .first()
                                    .map_or((f32::NAN, f32::NAN), |b| {
                                        (b.page_bounds.origin.x.0, b.page_bounds.origin.y.0)
                                    });
                                box_at.set(format!("{} {}", at.0, at.1));
                            }
                        }),
                )
                .child(
                    view()
                        .test_id("wrap")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || wrap.update(|w| *w = !*w)),
                ),
        )
        .child(
            view().w(px(400.0)).h(px(300.0)).child(
                editor()
                    .component_ref(&ed)
                    .default_value(source)
                    .soft_wrap(move || wrap.get())
                    .read_only(true)
                    .size_full(),
            ),
        )
}

fn start_restored(props: RestoredProps) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(340.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Restored>(move || {
            props.clone()
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Box -").unwrap();
    app
}

/// The first drawn row that starts with `text`, as (x, y) in the root view.
fn row_at(app: &Headless, text: &str) -> Option<(f32, f32)> {
    app.screen()
        .layout_nodes()
        .iter()
        .find(|n| {
            n.text
                .as_ref()
                .is_some_and(|t| t.text.text.starts_with(text))
        })
        .map(|n| (n.bounds.origin.x.0, n.bounds.origin.y.0))
}

/// The box that `id:read` shows.
fn read_box(app: &mut Headless) -> (f32, f32) {
    app.press("id:read").unwrap();
    app.screen()
        .texts()
        .iter()
        .find_map(|t| {
            let (x, y) = t.trim().strip_prefix("Box ")?.split_once(' ')?;
            Some((x.parse().ok()?, y.parse().ok()?))
        })
        .expect("the box reads")
}

/// Presses `id:read` until the box is where the row `text` is drawn (the
/// editor measures where it is after a layout), or fails after 5 seconds.
fn box_meets_row(app: &mut Headless, text: &str) {
    let mut last = String::new();
    for _ in 0..50 {
        if let Some(row) = row_at(app, text) {
            let boxed = read_box(app);
            if (boxed.0 - row.0).abs() < 1.0 && (boxed.1 - row.1).abs() < 1.0 {
                return;
            }
            last = format!("the box is at {boxed:?}, the row is drawn at {row:?}");
        }
        app.wait(Duration::from_millis(100)).unwrap();
    }
    panic!("the box never met the row {text:?}: {last}");
}

/// A scroll offset the app sets as the editor opens, before its first
/// layout, is where the editor's text is: a box of a line reads where the
/// line is drawn once the editor shows it. The offset must not be read
/// ahead of the scroll view that shows it.
#[test]
fn a_restored_scroll_offset_puts_the_text_boxes_where_the_text_is() {
    let mut app = start_restored(RestoredProps {
        wrap: false,
        offset_x: 0.0,
        offset_y: 2400.0,
        long: false,
        line: 130,
    });
    // The restored offset is applied once the rows are laid out at it.
    app.wait_until("line 130 drawn", Duration::from_secs(5), |s| {
        s.layout_nodes()
            .iter()
            .any(|n| n.text.as_ref().is_some_and(|t| t.text.text == "line 130"))
    })
    .unwrap();
    box_meets_row(&mut app, "line 130");
    // And past the gutter: line numbers are on, so the text starts right of 0.
    assert!(row_left(&app, "line 130") > 0.0);
}

/// The same with soft wrap on.
#[test]
fn a_restored_scroll_offset_puts_the_text_boxes_where_the_wrapped_text_is() {
    let mut app = start_restored(RestoredProps {
        wrap: true,
        offset_x: 0.0,
        offset_y: 2400.0,
        long: false,
        line: 130,
    });
    app.wait_until("line 130 drawn", Duration::from_secs(5), |s| {
        s.layout_nodes()
            .iter()
            .any(|n| n.text.as_ref().is_some_and(|t| t.text.text == "line 130"))
    })
    .unwrap();
    box_meets_row(&mut app, "line 130");
    assert!(row_left(&app, "line 130") > 0.0);
}

/// Text scrolled sideways, then wrapped: the text is back at the left, and
/// the boxes follow it, not the scroll the editor had.
#[test]
fn turning_soft_wrap_on_after_a_sideways_scroll_keeps_the_text_boxes_on_the_text() {
    let mut app = start_restored(RestoredProps {
        wrap: false,
        offset_x: 60.0,
        offset_y: 0.0,
        long: true,
        line: 0,
    });
    app.wait_until("line 0 drawn", Duration::from_secs(5), |s| {
        s.layout_nodes().iter().any(|n| {
            n.text
                .as_ref()
                .is_some_and(|t| t.text.text.starts_with("line 0"))
        })
    })
    .unwrap();
    box_meets_row(&mut app, "line 0");
    app.press("id:wrap").unwrap();
    box_meets_row(&mut app, "line 0");
}

const ACCESSIBILITY_TEXT: &str = "aé中😀z";

#[derive(Clone, PartialEq, Props)]
struct AccessibilityProps {
    text: String,
}

#[component]
fn AccessibilityScreen(props: AccessibilityProps) -> impl IntoElement {
    let ed = component_ref::<Editor>();
    let button = move |id: &'static str, selections: Vec<EditorSelection>| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .on_press(move || {
                if let Some(api) = ed.api::<EditorApi>() {
                    api.set_selections(selections.clone());
                }
            })
    };
    let at = |column: u32| EditorPosition::new(0, column);
    let range = |from: u32, to: u32| EditorSelection::new(at(from), at(to));
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(400.0)).child(
                editor()
                    .component_ref(&ed)
                    .default_value(props.text)
                    .accessibility_label("Code")
                    .size_full(),
            ),
        )
        .child(
            view()
                .flex_row()
                .child(button("select-ascii", vec![range(0, 1)]))
                .child(button("select-latin", vec![range(1, 2)]))
                .child(button("select-cjk", vec![range(2, 3)]))
                .child(button("select-emoji", vec![range(3, 5)]))
                .child(button("select-reversed", vec![range(5, 2)]))
                .child(button(
                    "select-multi",
                    vec![range(0, 1), range(3, 5), range(1, 3)],
                ))
                .child(button(
                    "caret-before-emoji",
                    vec![EditorSelection::caret(at(3))],
                )),
        )
}

fn start_accessibility(text: &str) -> (Headless, Arc<Mutex<Option<AccessibilityValue>>>) {
    let text = text.to_string();
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<AccessibilityScreen>(
            move || AccessibilityProps { text: text.clone() },
        ))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let seen = Arc::new(Mutex::new(None));
    let into = seen.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ViewProps { props, .. } = item
                && props.accessibility.label.as_deref() == Some("Code")
                && props.accessibility.value.is_some()
            {
                *into.lock().unwrap() = props.accessibility.value.clone();
            }
        }
    });
    app.first_render().unwrap();
    (app, seen)
}

fn wait_for_text_selection(
    app: &mut Headless,
    seen: &Arc<Mutex<Option<AccessibilityValue>>>,
    expected: (u32, u32),
) -> AccessibilityValue {
    let mut last = None;
    for _ in 0..100 {
        if let Some(value) = seen.lock().unwrap().clone()
            && value.text_selection == Some(expected)
        {
            return value;
        }
        app.wait(Duration::from_millis(10)).unwrap();
        last = seen.lock().unwrap().clone();
    }
    panic!("expected text_selection {expected:?}, last {last:?}");
}

#[test]
fn editor_sink_accessibility_value_follows_primary_selection_in_utf16() {
    let (mut app, seen) = start_accessibility(ACCESSIBILITY_TEXT);
    let initial = seen
        .lock()
        .unwrap()
        .clone()
        .expect("the sink's accessibility value");
    assert_eq!(initial.text.as_deref(), Some(ACCESSIBILITY_TEXT));
    assert_eq!(initial.text_selection, Some((0, 0)));
    assert_eq!(initial.text_selection_rects.len(), 1);
    assert_eq!(initial.text_selection_rects[0].origin, Point::default());
    assert_eq!(initial.text_selection_rects[0].size.width, px(0.0));
    assert!(initial.text_selection_rects[0].size.height > px(0.0));

    for (button, expected, caret_at_start) in [
        ("select-ascii", (0, 1), Some(false)),
        ("select-latin", (1, 2), Some(false)),
        ("select-cjk", (2, 3), Some(false)),
        ("select-emoji", (3, 5), Some(false)),
        ("select-reversed", (2, 5), Some(true)),
        ("select-multi", (1, 3), Some(false)),
        ("caret-before-emoji", (3, 3), None),
    ] {
        app.press(&format!("id:{button}")).unwrap();
        let value = wait_for_text_selection(&mut app, &seen, expected);
        assert_eq!(
            value.text.as_deref(),
            Some(ACCESSIBILITY_TEXT),
            "{button}: the document text"
        );
        assert_eq!(value.text_selection_rects.len(), 1, "{button}: one row");
        let rect = value.text_selection_rects[0];
        assert_eq!(rect.origin.y, px(0.0), "{button}: the first row");
        assert!(rect.size.height > px(0.0), "{button}: row height");
        match caret_at_start {
            Some(true) => {
                assert_eq!(rect.origin.x, px(0.0), "{button}: starts at the sink");
                assert!(
                    rect.size.width > px(0.0),
                    "{button}: the selected text has width"
                );
            }
            Some(false) => {
                assert!(
                    rect.origin.x < px(0.0),
                    "{button}: ends at the sink, before the caret"
                );
                assert!(
                    (rect.origin.x.0 + rect.size.width.0).abs() < 0.5,
                    "{button}: the selection meets the caret"
                );
                assert!(
                    rect.size.width > px(0.0),
                    "{button}: the selected text has width"
                );
            }
            None => {
                assert_eq!(rect.origin, Point::default(), "{button}: the caret");
                assert_eq!(rect.size.width, px(0.0), "{button}: a caret has no width");
            }
        }
    }

    focus(&mut app);
    keys(&mut app, &["right"]);
    let moved = wait_for_text_selection(&mut app, &seen, (5, 5));
    assert_eq!(moved.text.as_deref(), Some(ACCESSIBILITY_TEXT));
    assert_eq!(moved.text_selection_rects.len(), 1);
    assert_eq!(moved.text_selection_rects[0].origin, Point::default());
    assert_eq!(moved.text_selection_rects[0].size.width, px(0.0));
}

#[test]
fn editor_sink_accessibility_value_accepts_an_empty_document() {
    let (_app, seen) = start_accessibility("");
    let value = seen
        .lock()
        .unwrap()
        .clone()
        .expect("the sink's accessibility value");
    assert_eq!(value.text.as_deref(), Some(""));
    assert_eq!(value.text_selection, Some((0, 0)));
    assert_eq!(value.text_selection_rects.len(), 1);
    assert_eq!(value.text_selection_rects[0].origin, Point::default());
    assert_eq!(value.text_selection_rects[0].size.width, px(0.0));
    assert!(value.text_selection_rects[0].size.height > px(0.0));
}

#[test]
fn selection_rects_follow_the_clamped_sink() {
    let text = ["line"; 32].join("\n");
    let (mut app, seen) = start_accessibility(&text);
    focus(&mut app);
    keys(&mut app, &["mod+a"]);
    app.scroll("id:editor", px(-600.0)).unwrap();
    let value = wait_for_text_selection(&mut app, &seen, (0, text.len() as u32));
    // Back at the top, the sink stays on the last of 20 visible rows
    // while the selection head is still on row 32.
    assert_eq!(value.text_selection_rects[0].origin.y, px(-380.0));
}

#[test]
fn editor_sink_accessibility_selection_rects_cover_only_visible_rows() {
    let line_count = 6_000;
    let text = (0..line_count)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let utf16_len = text.encode_utf16().count() as u32;
    let (mut app, seen) = start_accessibility(&text);
    focus(&mut app);
    keys(&mut app, &["mod+a"]);
    let value = wait_for_text_selection(&mut app, &seen, (0, utf16_len));
    // The 600 × 400 editor has 20-point rows, so 20 rows show at a time.
    let visible_rows = 20;
    assert!(
        (1..=visible_rows + 2).contains(&value.text_selection_rects.len()),
        "{} rects for a {line_count}-row select-all",
        value.text_selection_rects.len()
    );
}

#[test]
fn programmatic_text_replacement_updates_search_matches_selections_and_history() {
    // 1. Imperative `set_value` replacement.
    let mut app = start(props("foo bar foo"));
    app.press("id:search").unwrap();
    see(&mut app, "Matches 2 -");
    app.press("id:find-next").unwrap();
    see(&mut app, "Matches 2 0");
    see(&mut app, "Sel 0:0-0:3");
    app.press("id:find-next").unwrap();
    see(&mut app, "Matches 2 1");
    see(&mut app, "Sel 0:8-0:11");

    app.press("id:set-bar").unwrap();
    see(&mut app, &value("bar"));
    see(&mut app, "Changes 1");
    see(&mut app, "Matches 0 -");
    see(&mut app, "Sel 0:3");

    // Selection history from the replaced document must not be restored.
    app.press("id:undo-sel").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Sel 0:3"));

    // 2. Controlled `value` prop replacement (still does not emit `onChange`).
    let mut app = start(HarnessProps {
        controlled: true,
        ..props("foo bar foo")
    });
    app.press("id:search").unwrap();
    see(&mut app, "Matches 2 -");
    app.press("id:find-next").unwrap();
    see(&mut app, "Matches 2 0");
    see(&mut app, "Sel 0:0-0:3");
    app.press("id:find-next").unwrap();
    see(&mut app, "Matches 2 1");
    see(&mut app, "Sel 0:8-0:11");

    app.press("id:parent-bar").unwrap();
    see(&mut app, &value("bar"));
    see(&mut app, "bar");
    see(&mut app, "Matches 0 -");
    see(&mut app, "Sel 0:3");
    assert!(app.shows("Changes 0"));

    // Selection history from the replaced document must not be restored.
    app.press("id:undo-sel").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Sel 0:3"));
}

#[derive(Clone, PartialEq, Props)]
struct FoldReplaceProps {
    controlled: bool,
}

#[component]
fn FoldReplaceHarness(props: FoldReplaceProps) -> impl IntoElement {
    let initial = "fn a() {\n    one\n    two\n}\nend";
    let value = signal(initial.to_owned());
    let folds = signal(String::from("-"));
    let ed = component_ref::<Editor>();
    let mut el = editor()
        .on_change(move |e: &EditorChange| value.set(e.value.to_string()))
        .on_fold_change(move |all: &Vec<nsh_base::editor::EditorFoldRange>| {
            let text = all
                .iter()
                .map(|r| format!("{}-{}", r.start_line, r.end_line))
                .collect::<Vec<_>>()
                .join(" ");
            folds.set(if text.is_empty() { "-".into() } else { text });
        })
        .component_ref(&ed)
        .size_full();
    el = match props.controlled {
        true => el.value(move || SharedString::from(value.get())),
        false => el.default_value(initial),
    };
    view()
        .child(view().test_id("editor").w(px(600.0)).h(px(400.0)).child(el))
        .child(text(move || format!("Folds {}", folds.get())))
        .child(
            view()
                .test_id("fold")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = ed.api::<EditorApi>() {
                        api.fold(0);
                    }
                }),
        )
        .child(
            view()
                .test_id("replace")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if props.controlled {
                        value.set("bar".into());
                    } else if let Some(api) = ed.api::<EditorApi>() {
                        api.set_value("bar".into());
                    }
                }),
        )
}

#[test]
fn programmatic_text_replacement_reports_cleared_folds() {
    for controlled in [false, true] {
        let mut config = EngineConfig {
            viewport: Size::new(px(800.0), px(900.0)),
            ..EngineConfig::new(nsh_testing::windowed_root_with::<FoldReplaceHarness>(
                move || FoldReplaceProps { controlled },
            ))
        };
        config.environment.os = Os::Linux;
        config.environment.idiom = Idiom::Desktop;
        let mut app = Headless::start(config).expect("the engine starts");
        see(&mut app, "Folds -");

        app.press("id:fold").unwrap();
        see(&mut app, "Folds 0-2");

        app.press("id:replace").unwrap();
        see(&mut app, "Folds -");
    }
}

#[derive(Clone, PartialEq, Props)]
struct PasteHarnessProps {
    text: String,
    paste_behavior: PasteBehavior,
    read_only: bool,
}

#[component]
fn PasteHarness(props: PasteHarnessProps) -> impl IntoElement {
    let value = signal(props.text.clone());
    let events = signal(String::new());
    let pasted = signal(String::from("-"));
    let ed = component_ref::<Editor>();
    let el = editor()
        .default_value(props.text.clone())
        .read_only(props.read_only)
        .paste_behavior(props.paste_behavior)
        .on_paste(move |e: &PasteEvent| {
            events.update(|log| {
                if !log.is_empty() {
                    log.push(',');
                }
                log.push_str("paste");
            });
            let files: Vec<_> = e
                .files
                .iter()
                .map(|f| format!("{}:{}:{}", f.name, f.mime, f.data.len()))
                .collect();
            let over: Vec<_> = e
                .too_large
                .iter()
                .map(|f| format!("{}:{}:{}", f.name, f.mime, f.len))
                .collect();
            pasted.set(format!(
                "text={:?} html={:?} files={files:?} over={over:?} uris={:?}",
                e.text, e.html, e.uris
            ));
        })
        .on_change(move |e: &EditorChange| {
            events.update(|log| {
                if !log.is_empty() {
                    log.push(',');
                }
                log.push_str("change");
            });
            value.set(e.value.to_string());
        })
        .component_ref(&ed)
        .size_full();
    view()
        .child(view().test_id("editor").w(px(600.0)).h(px(400.0)).child(el))
        .child(text(move || format!("Value {:?}", value.get())))
        .child(text(move || format!("Events [{}]", events.get())))
        .child(text(move || format!("Pasted {}", pasted.get())))
        .child(
            view()
                .test_id("insert-custom")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = ed.api::<EditorApi>() {
                        api.insert("CUSTOM".into());
                    }
                }),
        )
}

fn start_paste(props: PasteHarnessProps) -> (Headless, NodeId) {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<PasteHarness>(move || {
            props.clone()
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let sink = Arc::new(Mutex::new(None::<NodeId>));
    let sink_out = sink.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::Events { id, events } = item
                && events.contains(EventKind::Paste)
            {
                *sink_out.lock().unwrap() = Some(*id);
            }
        }
    });
    see(&mut app, "Pasted -");
    let sink = sink
        .lock()
        .unwrap()
        .expect("the editor mounts its paste sink");
    (app, sink)
}

#[test]
fn paste_reports_before_change_and_inserts_text_by_default() {
    let (mut app, _) = start_paste(PasteHarnessProps {
        text: "hello ".into(),
        paste_behavior: PasteBehavior::Insert,
        read_only: false,
    });
    let mut paste = PasteEvent::new("world");
    paste.html = "<b>world</b>".into();
    paste
        .files
        .push(PastedFile::new("shot.png", "image/png", vec![1, 2, 3]));
    paste.uris.push("file:///tmp/shot.png".into());
    app.paste("id:editor", &paste).unwrap();
    see(&mut app, "Events [paste,change]");
    see(&mut app, r#"Value "worldhello ""#);
    see(
        &mut app,
        r#"Pasted text="world" html="<b>world</b>" files=["shot.png:image/png:3"] over=[] uris=["file:///tmp/shot.png"]"#,
    );
}

#[test]
fn paste_behavior_report_delivers_event_without_inserting_text() {
    let (mut app, _) = start_paste(PasteHarnessProps {
        text: "original".into(),
        paste_behavior: PasteBehavior::Report,
        read_only: false,
    });
    let mut paste = PasteEvent::new("blocked");
    paste
        .files
        .push(PastedFile::new("img.png", "image/png", vec![9, 8]));
    app.paste("id:editor", &paste).unwrap();
    see(
        &mut app,
        r#"Pasted text="blocked" html="" files=["img.png:image/png:2"] over=[] uris=[]"#,
    );
    see(&mut app, "Events [paste]");
    see(&mut app, r#"Value "original""#);

    app.press("id:insert-custom").unwrap();
    see(&mut app, "Events [paste,change]");
    see(&mut app, r#"Value "CUSTOMoriginal""#);
}

#[test]
fn read_only_editor_ignores_pastes() {
    let (mut app, sink) = start_paste(PasteHarnessProps {
        text: "fixed".into(),
        paste_behavior: PasteBehavior::Insert,
        read_only: true,
    });
    let paste = PasteEvent::new("nope");
    assert!(app.paste("id:editor", &paste).is_err());
    app.engine().control().dispatch_event(
        sink,
        EventKind::Paste,
        EventPayload::Paste(Box::new(paste)),
    );
    app.wait(Duration::from_millis(50)).unwrap();
    see(&mut app, r#"Value "fixed""#);
    see(&mut app, "Pasted -");
    see(&mut app, "Events []");
}

#[component]
fn FoldThenEdit() -> impl IntoElement {
    let ed = component_ref::<Editor>();
    let reported = signal(Vec::<String>::new());
    let result = signal(String::new());
    view()
        .child(
            editor()
                .component_ref(&ed)
                .default_value("zero\none\ntwo\nthree\nfour\n")
                .h(px(120.0))
                .on_fold_change(move |folds: &Vec<EditorFoldRange>| {
                    reported.update(|events| events.push(fold_text(folds)));
                })
                .on_change(move |_: &EditorChange| {
                    reported.update(|events| events.push("edit".into()));
                }),
        )
        .child(
            view()
                .test_id("fold-edit")
                .w(px(40.0))
                .h(px(40.0))
                .on_press(move || {
                    let api = ed.api::<EditorApi>().expect("mounted editor");
                    api.set_folds(vec![EditorFoldRange::new(1, 3)]);
                    let start = EditorPosition::new(0, 0);
                    api.edit(vec![nsh_base::editor::EditorEdit::new(
                        nsh_base::editor::EditorRange::new(start, start),
                        "new\n",
                    )]);
                    result.set(fold_text(&api.folds()));
                }),
        )
        .child(text(move || {
            format!("{} | {}", reported.get().join(" "), result.get())
        }))
}

#[test]
fn set_folds_reports_during_the_call_and_an_edit_moves_the_fold() {
    let mut app = start_sized::<FoldThenEdit>((), 400.0, 400.0);
    app.wait_for("id:fold-edit").unwrap();
    app.press("id:fold-edit").unwrap();
    see(&mut app, "1-3 edit 2-4 | 2-4");
}

#[test]
fn offset_at_follows_an_ancestor_scroll_without_pointer_events() {
    #[component]
    fn ScrolledEditor() -> impl IntoElement {
        let read = signal(String::from("-"));
        let ed = component_ref::<Editor>();
        let source = (0..20)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        view()
            .w(px(300.0))
            .h(px(400.0))
            .child(
                scroll().test_id("scroll").w(px(300.0)).h(px(200.0)).child(
                    view()
                        .w_full()
                        .h(px(600.0))
                        .flex_col()
                        .child(view().w_full().h(px(100.0)))
                        .child(
                            view()
                                .test_id("editor")
                                .relative()
                                .w(px(300.0))
                                .h(px(200.0))
                                // The app's own view over the editor (a
                                // cell's shield): the editor's rows take
                                // no pointer, so no event refreshes the
                                // place and only the measure watch keeps
                                // the origin current.
                                .child(
                                    editor()
                                        .component_ref(&ed)
                                        .default_value(source)
                                        .size_full(),
                                )
                                .child(view().absolute().inset_0()),
                        )
                        .child(view().w_full().h(px(300.0))),
                ),
            )
            .child(text(move || format!("Api {}", read.get())))
            .child(
                view()
                    .test_id("query")
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || {
                        if let Some(api) = ed.api::<EditorApi>() {
                            read.set(format!("{:?}", api.offset_at(point(px(0.0), px(145.0)))));
                        }
                    }),
            )
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(300.0), px(400.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<ScrolledEditor>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    see(&mut app, "Api -");
    app.press("id:query").unwrap();
    see(&mut app, "Api Some(12)");
    app.scroll("id:scroll", px(60.0)).unwrap();
    app.press("id:query").unwrap();
    see(&mut app, "Api Some(30)");
}

/// `onChange`'s `edits` as text: `start-end "text"` each, in their order.
fn edits_text(edits: &[EditorEdit]) -> String {
    let at = |p: EditorPosition| format!("{}:{}", p.line, p.column);
    edits
        .iter()
        .map(|e| {
            let (start, end) = (at(e.range.start), at(e.range.end));
            format!("{start}-{end} {:?}", e.text.as_ref())
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Applies `edits` one after another to an ASCII `text`, as an app keeping
/// its own copy does.
fn apply_edits(text: &mut String, edits: &[EditorEdit]) {
    for edit in edits {
        let offset = |p: EditorPosition| {
            let line: usize = text
                .split_inclusive('\n')
                .take(p.line as usize)
                .map(str::len)
                .sum();
            line + p.column as usize
        };
        let range = offset(edit.range.start)..offset(edit.range.end);
        text.replace_range(range, &edit.text);
    }
}

/// An app that keeps its own copy of the text from `edits` alone, and sets
/// `value` itself: every way to edit reports the separate edits, in the
/// text before them.
#[test]
fn changes_report_their_separate_edits() {
    const TEXT: &str = "foo one\nmiddle\nfoo two";

    #[component]
    fn Copying() -> impl IntoElement {
        let value = signal(SharedString::from(TEXT));
        let copy = signal(String::from(TEXT));
        let edits = signal(String::from("-"));
        let ed = component_ref::<Editor>();
        let button = move |id: &str, f: fn(&EditorApi)| {
            view()
                .test_id(id)
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = ed.api::<EditorApi>() {
                        f(&api);
                    }
                })
        };
        view()
            .child(
                view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
                    editor()
                        .value(move || value.get())
                        .search(EditorSearch::new("foo"))
                        .on_change(move |e: &EditorChange| {
                            copy.update(|copy| {
                                apply_edits(copy, &e.edits);
                                assert_eq!(copy.as_str(), e.value.as_ref());
                            });
                            edits.set(edits_text(&e.edits));
                            // Turned down: the app's text stays.
                            if e.value.contains('!') {
                                copy.set("reset".into());
                                value.set("reset".into());
                            }
                        })
                        .component_ref(&ed)
                        .size_full(),
                ),
            )
            .child(text(move || format!("Edits {}", edits.get())))
            .child(
                view()
                    .flex_row()
                    .child(button("carets", |api| {
                        api.set_selections(vec![
                            EditorSelection::caret(EditorPosition::new(0, 7)),
                            EditorSelection::caret(EditorPosition::new(2, 7)),
                        ]);
                    }))
                    .child(button("undo", |api| api.run(EditorCommand::Undo)))
                    .child(button("redo", |api| api.run(EditorCommand::Redo)))
                    .child(button("replace-all", |api| {
                        api.replace_all("bar".into());
                    }))
                    .child(button("set", |api| {
                        api.set_value("bar one\nmid\nbar two".into());
                    })),
            )
    }

    let mut app = start_component::<Copying>("Edits -");
    // Every caret, and what was typed at them undone at once.
    app.press("id:carets").unwrap();
    app.type_text("id:editor", "a").unwrap();
    see(&mut app, r#"Edits 2:7-2:7 "a", 0:7-0:7 "a""#);
    app.type_text("id:editor", "b").unwrap();
    see(&mut app, r#"Edits 2:8-2:8 "b", 0:8-0:8 "b""#);
    app.press("id:undo").unwrap();
    see(&mut app, r#"Edits 2:7-2:9 "", 0:7-0:9 """#);
    app.press("id:redo").unwrap();
    see(&mut app, r#"Edits 2:7-2:7 "ab", 0:7-0:7 "ab""#);
    app.press("id:undo").unwrap();
    see(&mut app, r#"Edits 2:7-2:9 "", 0:7-0:9 """#);
    // Every match replaced, and the difference of a text set.
    app.press("id:replace-all").unwrap();
    see(&mut app, r#"Edits 2:0-2:3 "bar", 0:0-0:3 "bar""#);
    app.press("id:set").unwrap();
    see(&mut app, r#"Edits 1:3-1:6 """#);
    // What an input method composes is no edit until it is committed.
    app.press_at("text:mid", point(px(500.0), px(5.0))).unwrap();
    app.compose("id:editor", "ni").unwrap();
    see(&mut app, r#"Edits 1:3-1:6 """#);
    app.press_at("text:bar two", point(px(1.0), px(5.0)))
        .unwrap();
    see(&mut app, r#"Edits 1:3-1:3 "ni""#);
    // A `value` the app sets instead is not reported; the next edit is one
    // of that text.
    app.type_text("id:editor", "!").unwrap();
    see(&mut app, r#"Edits 2:0-2:0 "!""#);
    app.press_at("text:reset", point(px(500.0), px(5.0)))
        .unwrap();
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, r#"Edits 0:5-0:5 "x""#);
}
