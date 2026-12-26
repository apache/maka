//! `Editor`'s completion: typing a word asks the app, whose answer shows
//! as a list that filters as typing goes on; the keys move in it, accept
//! and close it; a trigger character asks with an empty query; stale
//! answers are dropped; and a pause in typing asks for an inline
//! completion, which Tab inserts.

use std::{
    sync::{
        Once,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use nsh_base::editor::{
    Editor, EditorApi, EditorChange, EditorCommand, EditorCompletionAcceptEvent,
    EditorCompletionItem, EditorCompletionKind, EditorCompletionRequest, EditorCompletionTrigger,
    EditorDecoration, EditorEdit, EditorInlineCompletionRequest, EditorPosition, EditorRange,
    EditorSelection, EditorToken, editor,
};
use nsh_core::{
    PayloadValue, Size,
    keymap::When,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    /// The first text.
    text: String,
    /// Requests are answered at once with the items (else by the
    /// `answer` button).
    answer: bool,
    /// The inline completion answering every inline request.
    inline: Option<String>,
    /// Pause before an inline completion is asked for, in milliseconds.
    inline_delay: f64,
    /// Columns of the first line the app colors as a keyword (a
    /// decoration's token), from and to.
    keyword: Vec<u32>,
    /// The editor's placeholder.
    placeholder: Option<String>,
    /// What the app suggests (default [`items`]).
    items: Option<Vec<EditorCompletionItem>>,
    /// The parent controls the text (`value`, updated from `onChange`).
    controlled: bool,
}

fn props(text: &str) -> HarnessProps {
    HarnessProps {
        text: text.into(),
        answer: true,
        inline: None,
        inline_delay: 50.0,
        keyword: Vec::new(),
        placeholder: None,
        items: None,
        controlled: false,
    }
}

/// A snippet item: its label, and the LSP snippet accepting it inserts.
fn snippet(label: &str, insert: &str) -> EditorCompletionItem {
    let mut item = EditorCompletionItem::new(label.to_owned());
    item.kind = Some(EditorCompletionKind::Snippet);
    item.insert_text = Some(insert.to_owned().into());
    item
}

/// The selections as `line:column`, one `anchor-head` when it is not a
/// caret, as [`crate::editor`] writes them.
fn selections_text(selections: &[EditorSelection]) -> String {
    let at = |p: EditorPosition| format!("{}:{}", p.line, p.column);
    selections
        .iter()
        .map(|s| match s.anchor == s.head {
            true => at(s.head),
            false => format!("{}-{}", at(s.anchor), at(s.head)),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What the app suggests: four words, the first with a kind, a detail and
/// documentation.
fn items() -> Vec<EditorCompletionItem> {
    let mut print = EditorCompletionItem::new("print");
    print.kind = Some(EditorCompletionKind::Function);
    print.detail = Some("(value)".into());
    print.documentation = Some("Prints a value.".into());
    ["println", "private", "process"]
        .into_iter()
        .map(EditorCompletionItem::new)
        .fold(vec![print], |mut all, item| {
            all.push(item);
            all
        })
}

/// An editor of 600 × 400 with completion on (`.` triggers it), and what
/// the app heard: the last request, how many, the item accepted, the
/// last inline request.
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let value = signal(props.text.clone());
    let requests = signal(0u32);
    let last = signal(String::from("-"));
    let character = signal(String::new());
    let last_id = signal(0u32);
    let last_inline_id = signal(0u32);
    let accepted = signal(String::from("-"));
    let inline = signal(String::from("-"));
    let inline_delay = signal(props.inline_delay);
    let read_only = signal(false);
    let selected = signal(String::from("0:0"));
    let suggested = props.items.clone();
    let suggested_btn = props.items.clone();
    let ed = component_ref::<Editor>();
    let api = move |f: &dyn Fn(&EditorApi)| {
        if let Some(api) = ed.api::<EditorApi>() {
            f(&api);
        }
    };
    let answer = props.answer;
    let ghost = props.inline.clone();
    let button = move |id: &str, f: Box<dyn Fn(&EditorApi)>| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .focusable(false)
            .on_press(move || api(&*f))
    };
    let always = || KeyOptions {
        when: When::Always,
        ..Default::default()
    };
    on_key_with("f6", always(), move |_| api(&|a| a.set_value("x".into())));
    on_key_with("f7", always(), move |_| {
        api(&|a| a.set_value("other".into()))
    });
    on_key_with("f8", always(), move |_| value.set("other".into()));
    on_key_with("f9", always(), move |_| {
        api(&|a| {
            let caret = |line| {
                let p = EditorPosition::new(line, 1);
                EditorSelection::new(p, p)
            };
            a.set_selections(vec![caret(1), caret(2)]);
            a.show_completions();
        });
    });
    // A reply arriving while the menu is open must not press outside it.
    let delayed = props.items.clone();
    on_key_with("f10", always(), move |_| {
        api(&|a| {
            a.present_completions(
                last_id.get_untracked(),
                delayed.clone().unwrap_or_else(items),
                Some(true),
            )
        })
    });
    let mut el = editor()
        .placeholder(props.placeholder.clone().map(SharedString::from))
        .decorations(
            props
                .keyword
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[from, to]| {
                    let mut keyword = EditorDecoration::default();
                    keyword.range =
                        EditorRange::new(EditorPosition::new(0, from), EditorPosition::new(0, to));
                    keyword.token = Some(EditorToken::Keyword);
                    keyword
                })
                .collect::<Vec<_>>(),
        )
        .completion(true)
        .completion_trigger_characters(vec![SharedString::from(".")])
        .inline_completion_delay(move || inline_delay.get())
        .read_only(move || read_only.get())
        .on_change(move |e: &EditorChange| value.set(e.value.to_string()))
        .on_selection_change(move |all: &Vec<EditorSelection>| selected.set(selections_text(all)))
        .on_completion_request(move |e: &EditorCompletionRequest| {
            requests.update(|n| *n += 1);
            last_id.set(e.id);
            character.set(e.character.clone().unwrap_or_default());
            let trigger = match e.trigger {
                EditorCompletionTrigger::Typing => "typing",
                EditorCompletionTrigger::Character => "character",
                EditorCompletionTrigger::Invoked => "invoked",
            };
            last.set(format!(
                "{} [{}] {trigger} at {} from {}",
                e.id, e.query, e.offset, e.query_start
            ));
            if answer {
                let id = e.id;
                let all = suggested.clone().unwrap_or_else(items);
                api(&move |a| a.present_completions(id, all.clone(), None));
            }
        })
        .on_completion_accept(move |e: &EditorCompletionAcceptEvent| {
            accepted.set(e.item.label.to_string())
        })
        .on_inline_completion_request(move |e: &EditorInlineCompletionRequest| {
            last_inline_id.set(e.id);
            inline.set(format!("{} at {}", e.id, e.offset));
            if let Some(text) = ghost.clone() {
                let id = e.id;
                api(&move |a| a.present_inline_completion(id, text.clone()));
            }
        })
        .component_ref(&ed)
        .size_full();
    el = match props.controlled {
        true => el.value(move || SharedString::from(value.get())),
        false => el.default_value(props.text.clone()),
    };
    view()
        .child(view().test_id("editor").w(px(600.0)).h(px(400.0)).child(el))
        .child(text(move || format!("Value {:?}", value.get())))
        .child(text(move || format!("Requests {}", requests.get())))
        .child(text(move || format!("Request {}", last.get())))
        .child(text(move || format!("Trigger {}", character.get())))
        .child(text(move || format!("Accepted {}", accepted.get())))
        .child(text(move || format!("Selected {}", selected.get())))
        .child(text(move || format!("Inline {}", inline.get())))
        .child(text(move || format!("ReadOnly {}", read_only.get())))
        .child(
            view()
                .flex_row()
                .child(button(
                    "answer",
                    Box::new(move |a| {
                        a.present_completions(last_id.get_untracked(), items(), None)
                    }),
                ))
                .child(button(
                    "answer-incomplete",
                    Box::new(move |a| {
                        let all = suggested_btn.clone().unwrap_or_else(items);
                        a.present_completions(last_id.get_untracked(), all, Some(true))
                    }),
                ))
                .child(button(
                    "answer-empty-incomplete",
                    Box::new(move |a| {
                        a.present_completions(last_id.get_untracked(), Vec::new(), Some(true))
                    }),
                ))
                .child(button(
                    "show",
                    Box::new(|a| a.run(EditorCommand::ShowCompletions)),
                ))
                .child(button(
                    "edit",
                    Box::new(|a| {
                        let at = |a, b| {
                            EditorRange::new(EditorPosition::new(0, a), EditorPosition::new(0, b))
                        };
                        a.edit(vec![
                            EditorEdit::new(at(6, 6), "big "),
                            EditorEdit::new(at(0, 5), "goodbye"),
                            // Overlaps the one before: dropped.
                            EditorEdit::new(at(1, 3), "x"),
                        ])
                    }),
                ))
                .child(
                    view()
                        .test_id("delay-inf")
                        .w(px(20.0))
                        .h(px(20.0))
                        .focusable(false)
                        .on_press(move || inline_delay.set(f64::INFINITY)),
                )
                .child(
                    view()
                        .test_id("delay-short")
                        .w(px(20.0))
                        .h(px(20.0))
                        .focusable(false)
                        .on_press(move || inline_delay.set(50.0)),
                )
                .child(
                    view()
                        .test_id("read-only-on")
                        .w(px(20.0))
                        .h(px(20.0))
                        .focusable(false)
                        .on_press(move || read_only.set(true)),
                )
                .child(
                    view()
                        .test_id("read-only-off")
                        .w(px(20.0))
                        .h(px(20.0))
                        .focusable(false)
                        .on_press(move || read_only.set(false)),
                )
                .child(button(
                    "answer-inline",
                    Box::new(move |a| {
                        a.present_inline_completion(last_inline_id.get_untracked(), "ln!()".into())
                    }),
                ))
                .child(
                    view()
                        .test_id("ro-answer")
                        .w(px(20.0))
                        .h(px(20.0))
                        .focusable(false)
                        .on_press(move || {
                            batch(|| {
                                read_only.set(true);
                                api(&move |a| {
                                    a.present_completions(last_id.get_untracked(), items(), None)
                                });
                            });
                        }),
                )
                .child(
                    view()
                        .test_id("ro-answer-inline")
                        .w(px(20.0))
                        .h(px(20.0))
                        .focusable(false)
                        .on_press(move || {
                            batch(|| {
                                read_only.set(true);
                                api(&move |a| {
                                    a.present_inline_completion(
                                        last_inline_id.get_untracked(),
                                        "ln!()".into(),
                                    )
                                });
                            });
                        }),
                ),
        )
}

/// The harness of `props` on a Linux desktop's headless surface, shown.
fn start(props: HarnessProps) -> Headless {
    start_on(props, nsh_engine::Clock::system())
}

/// Like [`start`], on a paused manual clock so typing-pause timers advance only
/// on explicit [`Headless::run_for`] calls.
fn start_paused(props: HarnessProps) -> Headless {
    let mut app = start_on(
        props,
        nsh_engine::Clock::manual(std::time::SystemTime::now()),
    );
    app.pause_clock().unwrap();
    app
}

fn start_on(props: HarnessProps, clock: nsh_engine::Clock) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        clock,
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props.clone()
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Requests 0").unwrap();
    app
}

fn see(app: &mut Headless, text: &str) {
    app.wait_for(&format!("text:{text}")).unwrap();
}

fn gone(app: &mut Headless, text: &str) {
    app.wait_for_gone(&format!("text:{text}"), Duration::from_secs(5))
        .unwrap();
}

fn value(text: &str) -> String {
    format!("Value {text:?}")
}

/// How many texts on screen read `row` whole (a row of the editor).
fn rows(app: &Headless, row: &str) -> usize {
    app.screen()
        .texts()
        .iter()
        .filter(|t| t.trim() == row)
        .count()
}

fn typed(app: &mut Headless, text: &str) {
    app.type_text("id:editor", text).unwrap();
}

/// Focuses the editor with the caret at the end of the first line, then
/// types `text` there.
fn typed_at_end(app: &mut Headless, text: &str) {
    typed(app, "");
    app.press_key("end").unwrap();
    typed(app, text);
}

use crate::{compose, composition_event};

/// The sink's text changed to `text`, as platforms report it while an input
/// method composes (the uncommitted text in it). Sent to every node, as
/// [`compose`] is.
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

#[test]
fn composing_at_the_start_of_a_line_keeps_the_whole_candidate() {
    let mut app = start(props(""));
    typed(&mut app, "");
    sink_text(&mut app, "阿");
    app.press_key("left").unwrap();
    see(&mut app, "Selected 0:0");
    assert_eq!(app.screen().input_field_text("id:editor"), Ok(Some("")));
    composition_event(&mut app, true, "a's'd", Some(0));
    sink_text(&mut app, "阿斯顿");
    compose(&mut app, false, "");
    see(&mut app, &value("阿斯顿阿"));
}

#[test]
fn a_partial_commit_after_moving_the_caret_does_not_duplicate_the_prefix() {
    let mut app = start(props(""));
    typed(&mut app, "");
    sink_text(&mut app, "阿");
    app.press_key("left").unwrap();
    see(&mut app, "Selected 0:0");

    composition_event(&mut app, true, "ni'hao'shi'jie", Some(1));
    composition_event(&mut app, true, "shi'jie", Some(3));
    sink_text(&mut app, "阿你好shi'jie");
    sink_text(&mut app, "阿你好世界");
    compose(&mut app, false, "");
    see(&mut app, &value("你好世界阿"));
}

#[test]
fn composing_changes_nothing_and_asks_nothing_until_it_commits() {
    let mut app = start(props("x "));
    typed(&mut app, "");
    app.press_key("end").unwrap();
    // Platforms report what is composed as the sink's text, after saying it
    // is composed.
    compose(&mut app, true, "da");
    sink_text(&mut app, "da");
    // The composition shows in its row.
    see(&mut app, "x da");
    see(&mut app, &value("x "));
    assert!(app.shows("Requests 0"));
    assert!(app.shows("Inline -"));
    // The commit is reported before the end.
    sink_text(&mut app, "大");
    compose(&mut app, false, "");
    see(&mut app, &value("x 大"));
    see(&mut app, "x 大");
    gone(&mut app, "x da");
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(app.shows("Requests 0"));
    assert!(app.shows("Inline -"));
    // One undo step, and later typing goes on after it.
    app.press_key("mod+z").unwrap();
    see(&mut app, &value("x "));
    typed(&mut app, "p");
    see(&mut app, "Requests 1");
}

/// An input method commits over a selection whose end is not where a
/// character of the new text starts (two bytes replaced by three): the
/// composition's place, from the text before the commit, is not read
/// against the text after it (#4825).
#[test]
fn a_composition_committed_over_a_selection_replaces_it() {
    let mut app = start(props("ab一二三"));
    typed(&mut app, "");
    app.press_key("home").unwrap();
    app.press_key("shift+right").unwrap();
    app.press_key("shift+right").unwrap();
    see(&mut app, "Selected 0:0-0:2");
    compose(&mut app, true, "da");
    sink_text(&mut app, "da");
    sink_text(&mut app, "大");
    compose(&mut app, false, "");
    see(&mut app, &value("大一二三"));
    see(&mut app, "大一二三");
    // Again over a selection ending inside the row, after the commit.
    app.press_key("shift+right").unwrap();
    compose(&mut app, true, "xy");
    sink_text(&mut app, "xy");
    sink_text(&mut app, "xy");
    compose(&mut app, false, "");
    see(&mut app, &value("大xy二三"));
}

#[test]
fn a_cancelled_composition_leaves_the_text() {
    let mut app = start(props("x "));
    typed(&mut app, "");
    compose(&mut app, true, "da");
    sink_text(&mut app, "da");
    see(&mut app, "dax");
    sink_text(&mut app, "");
    compose(&mut app, false, "");
    gone(&mut app, "dax");
    see(&mut app, "x");
    see(&mut app, &value("x "));
    assert!(app.shows("Requests 0"));
}

#[test]
fn backspace_inside_a_composition_deletes_nothing_of_the_text() {
    let mut app = start(props("x "));
    typed(&mut app, "");
    compose(&mut app, true, "d");
    sink_text(&mut app, "d");
    // Soft keyboards report the key while the sink, for the editor, is empty.
    for id in 1..4096 {
        app.engine().control().dispatch_event(
            id,
            EventKind::KeyPress,
            EventPayload::Map(vec![("key", PayloadValue::Str("Backspace".to_owned()))]),
        );
    }
    app.wait(Duration::from_millis(50)).unwrap();
    see(&mut app, &value("x "));
}

#[test]
fn a_composition_inside_a_row_moves_what_follows_aside() {
    let mut app = start(props("ab cd"));
    typed(&mut app, "");
    app.press_key("right").unwrap();
    compose(&mut app, true, "da");
    see(&mut app, "adab cd");
    see(&mut app, &value("ab cd"));
}

#[test]
fn a_composition_keeps_the_decorations_of_its_row() {
    // `cd` is a keyword the app colors; the composition goes in at its
    // start, outside it.
    let mut app = start(HarnessProps {
        keyword: vec![3, 5],
        ..props("ab cd")
    });
    typed(&mut app, "");
    let color = |app: &Headless, word: &str| {
        app.screen()
            .span_style(&format!("id:editor >> text:{word}"))
            .map(|style| style.color)
    };
    let (plain, keyword) = (color(&app, "ab").unwrap(), color(&app, "cd").unwrap());
    assert_ne!(plain, keyword);
    for _ in 0..3 {
        app.press_key("right").unwrap();
    }
    compose(&mut app, true, "da");
    see(&mut app, "ab dacd");
    // The row shows `cd` once, still colored, after the composition, which
    // is plain as its commit will be.
    assert_eq!(rows(&app, "ab dacd"), 1);
    assert_eq!(rows(&app, "cd"), 0);
    assert_eq!(color(&app, "cd"), Ok(keyword));
    assert_eq!(color(&app, "da"), Ok(plain));
    let underlined = app
        .screen()
        .span_style("id:editor >> text:da")
        .map(|style| style.decoration.underline);
    assert_eq!(underlined, Ok(true));
    see(&mut app, &value("ab cd"));
    // Cancelled: the row is as it was.
    sink_text(&mut app, "da");
    sink_text(&mut app, "");
    compose(&mut app, false, "");
    see(&mut app, "ab cd");
    assert_eq!(rows(&app, "ab cd"), 1);
    assert_eq!(color(&app, "cd"), Ok(keyword));
    see(&mut app, &value("ab cd"));
    // Committed: the text shows once, in the text, `cd` still colored.
    compose(&mut app, true, "da");
    sink_text(&mut app, "da");
    sink_text(&mut app, "大");
    compose(&mut app, false, "");
    see(&mut app, &value("ab 大cd"));
    see(&mut app, "ab 大cd");
    assert_eq!(rows(&app, "ab 大cd"), 1);
    assert!(!app.shows("ab dacd"));
    assert_eq!(color(&app, "cd"), Ok(keyword));
    assert_eq!(color(&app, "大"), Ok(plain));
}

#[test]
fn a_composition_follows_the_caret_to_another_line() {
    let mut app = start(props("ab cd\nef"));
    typed(&mut app, "");
    compose(&mut app, true, "da");
    see(&mut app, "daab cd");
    // The caret moves down while composing: the composition goes along,
    // the line it left shows its own text again.
    app.press_key("down").unwrap();
    see(&mut app, "daef");
    assert_eq!(rows(&app, "ab cd"), 1);
    assert_eq!(rows(&app, "daab cd"), 0);
    see(&mut app, &value("ab cd\nef"));
}

#[test]
fn a_composition_hides_the_placeholder() {
    let mut app = start(HarnessProps {
        placeholder: Some("Write something".into()),
        ..props("")
    });
    typed(&mut app, "");
    see(&mut app, "Write something");
    compose(&mut app, true, "da");
    see(&mut app, "da");
    gone(&mut app, "Write something");
    // Cancelled, the text is empty again.
    compose(&mut app, false, "");
    see(&mut app, "Write something");
}

#[test]
fn a_composition_closes_the_open_list() {
    let mut app = start(props(""));
    typed(&mut app, "pr");
    see(&mut app, "println");
    compose(&mut app, true, "da");
    gone(&mut app, "println");
    assert!(app.shows("Requests 1"));
}

#[test]
fn typing_a_word_asks_once_and_the_list_filters_as_typing_goes_on() {
    let mut app = start(props(""));
    typed(&mut app, "pr");
    // The first character asked; the second refined the list in place.
    see(&mut app, "Request 1 [p] typing at 1 from 0");
    see(&mut app, "Requests 1");
    for label in ["print", "println", "private", "process"] {
        see(&mut app, label);
    }
    // The first item's kind, detail and documentation (it is selected).
    see(&mut app, "fn");
    see(&mut app, "(value)");
    see(&mut app, "Prints a value.");
    typed(&mut app, "in");
    gone(&mut app, "private");
    assert!(!app.shows("process"));
    assert!(app.shows("Requests 1"));
    // Enter accepts the selected item, replacing the query.
    app.press_key("enter").unwrap();
    see(&mut app, &value("print"));
    see(&mut app, "Accepted print");
    gone(&mut app, "println");
    // Accepting asked nothing more.
    assert!(app.shows("Requests 1"));
}

#[test]
fn arrows_move_the_selection_around_the_ends_and_tab_accepts() {
    let mut app = start(props("x "));
    // Focused first: the editor's keys are bound while it has the focus.
    typed(&mut app, "");
    app.press_key("ctrl+end").unwrap();
    typed(&mut app, "pr");
    see(&mut app, "process");
    app.press_key("down").unwrap();
    app.press_key("up").unwrap();
    // Up from the first wraps to the last.
    app.press_key("up").unwrap();
    app.press_key("tab").unwrap();
    see(&mut app, &value("x process"));
    see(&mut app, "Accepted process");
    // One undo step takes the insertion back to what was typed.
    app.press_key("ctrl+z").unwrap();
    see(&mut app, &value("x pr"));
}

#[test]
fn additional_edits_follow_the_selected_item_and_undo_with_it() {
    let suggestion = |source: &'static str| {
        let mut item = EditorCompletionItem::new("Button");
        item.additional_text_edits = Some(vec![EditorEdit::new(EditorRange::default(), source)]);
        item
    };
    let mut app = start(HarnessProps {
        items: Some(vec![suggestion("first\n"), suggestion("import Button\r\n")]),
        ..props("let b = ")
    });
    typed_at_end(&mut app, "B");
    see(&mut app, "Button");
    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    see(&mut app, &value("import Button\nlet b = Button"));
    see(&mut app, "Selected 1:14");
    see(&mut app, "Accepted Button");
    app.press_key("ctrl+z").unwrap();
    see(&mut app, &value("let b = B"));
    see(&mut app, "Selected 0:9");
    app.press_key("ctrl+y").unwrap();
    see(&mut app, &value("import Button\nlet b = Button"));
}

fn first_line(start: u32, end: u32) -> EditorRange {
    EditorRange::new(EditorPosition::new(0, start), EditorPosition::new(0, end))
}

#[test]
fn additional_edits_move_snippet_stops_and_apply_once_on_press() {
    let mut item = snippet("render", "render(${1:view})$0");
    item.additional_text_edits = Some(vec![
        EditorEdit::new(first_line(3, 4), " = "),
        EditorEdit::new(first_line(0, 2), "import 界\r\n"),
    ]);
    let mut app = start(HarnessProps {
        items: Some(vec![item]),
        ..props("😀x=")
    });
    typed_at_end(&mut app, "r");
    see(&mut app, "render");
    app.press("text:render").unwrap();
    see(&mut app, &value("import 界\nx = render(view)"));
    see(&mut app, "Selected 1:11-1:15");
    app.press_key("tab").unwrap();
    see(&mut app, "Selected 1:16");
    app.press_key("ctrl+z").unwrap();
    see(&mut app, &value("😀x=r"));
}

#[test]
fn additional_edits_apply_once_across_carets_and_cannot_overlap_either() {
    for conflict in [false, true] {
        let mut item = EditorCompletionItem::new("print");
        let mut edits = vec![EditorEdit::new(EditorRange::default(), "use io\n")];
        if conflict {
            let p = EditorPosition::new(1, 0);
            edits.push(EditorEdit::new(EditorRange::new(p, p), "conflict"));
        }
        item.additional_text_edits = Some(edits);
        let mut app = start(HarnessProps {
            items: Some(vec![item]),
            ..props("//\np\np")
        });
        typed(&mut app, "");
        app.press_key("f9").unwrap();
        see(&mut app, "print");
        app.press_key("tab").unwrap();
        if conflict {
            gone(&mut app, "print");
            assert!(app.shows("Accepted -"));
        } else {
            see(&mut app, &value("use io\n//\nprint\nprint"));
            see(&mut app, "Selected 2:5 3:5");
            app.press_key("ctrl+z").unwrap();
        }
        see(&mut app, &value("//\np\np"));
        see(&mut app, "Selected 1:1 2:1");
    }
}

#[test]
fn additional_edits_only_mirror_matching_suffixes_on_character_boundaries() {
    for (secondary, primary, replaced) in [
        ("pabc", "p界", "pabc"),
        ("p😀", "pX", "p😀"),
        ("p界", "p界", "print"),
    ] {
        let mut item = EditorCompletionItem::new("print");
        item.range = Some(EditorRange::new(
            EditorPosition::new(2, 0),
            EditorPosition::new(2, 2),
        ));
        item.additional_text_edits =
            Some(vec![EditorEdit::new(EditorRange::default(), "use io\n")]);
        let mut app = start(HarnessProps {
            items: Some(vec![item]),
            ..props(&format!("//\n{secondary}\n{primary}"))
        });
        typed(&mut app, "");
        app.press_key("f9").unwrap();
        see(&mut app, "print");
        app.press_key("enter").unwrap();
        see(&mut app, &value(&format!("use io\n//\n{replaced}\nprint")));
    }
}

#[test]
fn additional_edits_reject_the_whole_item_for_bad_or_overlapping_ranges() {
    let edit = |a, b| EditorEdit::new(first_line(a, b), "!");
    for (main, extra) in [
        (None, vec![edit(0, 0), edit(3, 4)]),
        (None, vec![edit(0, 3), edit(2, 3)]),
        (None, vec![edit(0, 0), edit(0, 0)]),
        (None, vec![edit(1, 1)]),
        (None, vec![edit(3, 2)]),
        (None, vec![edit(5, 5)]),
        (Some(first_line(3, 5)), vec![edit(0, 0)]),
    ] {
        let mut item = EditorCompletionItem::new("print");
        item.range = main;
        item.additional_text_edits = Some(extra);
        let mut app = start(HarnessProps {
            items: Some(vec![item]),
            ..props("😀 ")
        });
        typed_at_end(&mut app, "p");
        see(&mut app, "print");
        app.press_key("enter").unwrap();
        gone(&mut app, "print");
        assert!(app.shows(&value("😀 p")));
        assert!(app.shows("Accepted -"));
        app.press_key("ctrl+z").unwrap();
        see(&mut app, &value("😀 "));
    }
}

#[test]
fn a_complete_list_with_edits_filters_in_place_until_escape() {
    let mut item = EditorCompletionItem::new("print");
    item.additional_text_edits = Some(vec![EditorEdit::new(EditorRange::default(), "use io\n")]);
    let mut app = start(HarnessProps {
        items: Some(vec![item]),
        ..props("x ")
    });
    typed_at_end(&mut app, "p");
    see(&mut app, "print");
    typed(&mut app, "r");
    see(&mut app, "Request 1 [p] typing at 3 from 2");
    see(&mut app, "Requests 1");
    see(&mut app, "print");
    app.press_key("escape").unwrap();
    gone(&mut app, "print");
    assert!(app.shows(&value("x pr")));
    assert!(app.shows("Accepted -"));
}

#[test]
fn incomplete_lists_with_edits_stay_visible_and_drop_cancelled_replies() {
    let mut item = EditorCompletionItem::new("print");
    item.additional_text_edits = Some(vec![EditorEdit::new(EditorRange::default(), "use io\n")]);
    let mut app = start(HarnessProps {
        answer: false,
        items: Some(vec![item]),
        ..props("x ")
    });
    typed_at_end(&mut app, "pr");
    see(&mut app, "Requests 1");
    app.press_key("f10").unwrap();
    see(&mut app, "Requests 2");
    see(&mut app, "print");
    app.press_key("f10").unwrap();
    see(&mut app, "print");
    typed(&mut app, "i");
    see(&mut app, "Requests 3");
    see(&mut app, "print");
    app.press_key("f7").unwrap();
    see(&mut app, &value("other"));
    app.press_key("f10").unwrap();
    assert!(!app.shows("print"));
    assert!(app.shows("Accepted -"));
    assert!(app.shows(&value("other")));
}

#[test]
fn additional_edits_keep_the_trigger_and_escape_cancels_a_pending_refresh() {
    let mut item = EditorCompletionItem::new("print");
    item.additional_text_edits = Some(vec![EditorEdit::new(EditorRange::default(), "use io\n")]);
    let mut app = start(HarnessProps {
        answer: false,
        items: Some(vec![item]),
        ..props("x")
    });
    typed_at_end(&mut app, ".");
    see(&mut app, "Requests 1");
    typed(&mut app, "p");
    app.press_key("f10").unwrap();
    see(&mut app, "Requests 2");
    see(&mut app, "Trigger .");
    app.press_key("f10").unwrap();
    see(&mut app, "print");
    typed(&mut app, "r");
    see(&mut app, "Requests 3");
    see(&mut app, "Trigger .");
    see(&mut app, "print");
    app.press_key("escape").unwrap();
    app.press_key("f10").unwrap();
    assert!(!app.shows("print"));
    assert!(app.shows(&value("x.pr")));
}

#[test]
fn edits_after_the_word_follow_typing_and_deletion_in_request_coordinates() {
    let mut item = EditorCompletionItem::new("print");
    // Request after typing the first p into " 😀tail".
    item.range = Some(first_line(0, 1));
    item.additional_text_edits = Some(vec![EditorEdit::new(first_line(4, 8), "done")]);
    let mut app = start(HarnessProps {
        items: Some(vec![item, EditorCompletionItem::new("push")]),
        ..props(" 😀tail")
    });
    typed(&mut app, "");
    app.press_key("ctrl+home").unwrap();
    typed(&mut app, "p");
    see(&mut app, "push");
    typed(&mut app, "ri");
    gone(&mut app, "push");
    app.press_key("backspace").unwrap();
    see(&mut app, "print");
    see(&mut app, "Requests 1");
    app.press_key("enter").unwrap();
    see(&mut app, &value("print 😀done"));
    app.press_key("ctrl+z").unwrap();
    see(&mut app, &value("pr 😀tail"));
}

#[test]
fn accepting_a_provisional_list_maps_edits_from_the_answered_request() {
    let mut item = EditorCompletionItem::new("print");
    item.additional_text_edits = Some(vec![EditorEdit::new(first_line(2, 6), "done")]);
    let mut app = start(HarnessProps {
        answer: false,
        items: Some(vec![item]),
        ..props(" tail")
    });
    typed(&mut app, "");
    app.press_key("ctrl+home").unwrap();
    typed(&mut app, "pr");
    app.press_key("f10").unwrap();
    see(&mut app, "Requests 2");
    typed(&mut app, "i");
    see(&mut app, "Requests 3");
    see(&mut app, "print");
    app.press_key("tab").unwrap();
    see(&mut app, &value("print done"));
    app.press_key("f10").unwrap();
    assert!(!app.shows("print"));
}

#[test]
fn deleting_into_an_extra_edit_cancels_the_whole_completion() {
    let mut item = EditorCompletionItem::new("print");
    item.additional_text_edits = Some(vec![EditorEdit::new(first_line(1, 3), "gone")]);
    let mut app = start(HarnessProps {
        items: Some(vec![item]),
        ..props(" abcd")
    });
    typed(&mut app, "");
    app.press_key("ctrl+home").unwrap();
    typed(&mut app, "p");
    see(&mut app, "print");
    app.press_key("delete").unwrap();
    see(&mut app, &value("pabcd"));
    see(&mut app, "print");
    app.press_key("enter").unwrap();
    gone(&mut app, "print");
    assert!(app.shows(&value("pabcd")));
    assert!(app.shows("Accepted -"));
}

#[test]
fn escape_closes_the_list_and_a_non_word_character_ends_the_session() {
    let mut app = start(props(""));
    typed(&mut app, "pr");
    see(&mut app, "process");
    app.press_key("escape").unwrap();
    gone(&mut app, "process");
    see(&mut app, &value("pr"));
    // Typing on at the word's end asks again, for the whole word.
    typed(&mut app, "o");
    see(&mut app, "Request 2 [pro] typing at 3 from 0");
    see(&mut app, "process");
    typed(&mut app, " ");
    gone(&mut app, "process");
    see(&mut app, &value("pro "));
}

#[test]
fn a_trigger_character_asks_with_an_empty_query() {
    let mut app = start(props("a"));
    typed(&mut app, "");
    app.press_key("end").unwrap();
    typed(&mut app, ".");
    see(&mut app, "Request 1 [] character at 2 from 2");
    // An empty query shows every item.
    for label in ["print", "println", "private", "process"] {
        see(&mut app, label);
    }
    // Pressing an item accepts it.
    app.press("text:private").unwrap();
    see(&mut app, &value("a.private"));
    see(&mut app, "Accepted private");
}

#[test]
fn an_answer_to_a_session_that_ended_is_dropped() {
    let mut app = start(HarnessProps {
        answer: false,
        ..props("")
    });
    typed(&mut app, "pr");
    see(&mut app, "Requests 1");
    // A space ends the word, and the session with it, before the answer.
    typed(&mut app, " ");
    app.press("id:answer").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(!app.shows("process"));
    // Asked by the command after the space: an empty query, and the
    // answer shows every item.
    app.press("id:show").unwrap();
    see(&mut app, "Request 2 [] invoked at 3 from 3");
    app.press("id:answer").unwrap();
    see(&mut app, "process");
    see(&mut app, "print");
}

#[test]
fn a_pause_in_typing_asks_for_an_inline_completion_which_tab_inserts() {
    let mut app = start(HarnessProps {
        answer: false,
        inline: Some("ln!()".into()),
        ..props("")
    });
    typed(&mut app, "print");
    // No answer, no list: the pause asks for an inline completion.
    // (A pause between the keystrokes may have asked earlier.)
    app.wait_for(r"text:/^Inline \d+ at 5$/").unwrap();
    see(&mut app, "ln!()");
    app.press_key("tab").unwrap();
    see(&mut app, &value("println!()"));
    gone(&mut app, "ln!()");
}

#[test]
fn a_snippet_completion_expands_and_selects_its_first_placeholder() {
    let mut app = start(HarnessProps {
        items: Some(vec![snippet("fn", "fn ${1:name}(${2:arg}) {}")]),
        ..props("x ")
    });
    typed_at_end(&mut app, ".");
    see(&mut app, "fn");
    app.press_key("enter").unwrap();
    see(&mut app, &value("x .fn name(arg) {}"));
    see(&mut app, "Selected 0:6-0:10");
    // Typing replaces the selected placeholder.
    typed(&mut app, "value");
    see(&mut app, &value("x .fn value(arg) {}"));
    see(&mut app, "Selected 0:11");
}

#[test]
fn tab_and_shift_tab_move_between_a_snippets_placeholders() {
    let mut app = start(HarnessProps {
        items: Some(vec![snippet("fn", "fn ${1:name}(${2:arg}) {}")]),
        ..props("x ")
    });
    typed_at_end(&mut app, ".");
    app.press_key("enter").unwrap();
    see(&mut app, "Selected 0:6-0:10");
    app.press_key("tab").unwrap();
    see(&mut app, "Selected 0:11-0:14");
    app.press_key("shift+tab").unwrap();
    see(&mut app, "Selected 0:6-0:10");
    app.press_key("tab").unwrap();
    typed(&mut app, "x");
    see(&mut app, &value("x .fn name(x) {}"));
}

#[test]
fn a_snippet_finishes_at_its_final_stop() {
    let mut app = start(HarnessProps {
        items: Some(vec![snippet("fn", "fn ${1:name}(${2:arg}) { $0 }")]),
        ..props("x ")
    });
    typed_at_end(&mut app, ".");
    app.press_key("enter").unwrap();
    see(&mut app, "Selected 0:6-0:10");
    app.press_key("tab").unwrap();
    see(&mut app, "Selected 0:11-0:14");
    // `$0` is the last stop: a caret where the snippet ends.
    app.press_key("tab").unwrap();
    see(&mut app, "Selected 0:18");
    // Tab past it ends the walk and stays there.
    app.press_key("tab").unwrap();
    see(&mut app, "Selected 0:18");
    typed(&mut app, "z");
    see(&mut app, &value("x .fn name(arg) { z }"));
}

#[test]
fn escape_ends_a_snippet_and_tab_indents_again() {
    let mut app = start(HarnessProps {
        items: Some(vec![snippet("fn", "fn ${1:name}(${2:arg}) {}")]),
        ..props("x ")
    });
    typed_at_end(&mut app, ".");
    app.press_key("enter").unwrap();
    see(&mut app, "Selected 0:6-0:10");
    app.press_key("escape").unwrap();
    // The placeholder is still selected, but Tab is the editor's again:
    // it indents over the selection instead of moving to the next stop.
    app.press_key("tab").unwrap();
    see(&mut app, &value("x .fn   (arg) {}"));
    see(&mut app, "Selected 0:8");
}

#[test]
fn an_edit_outside_a_snippets_placeholders_ends_the_walk() {
    let mut app = start(HarnessProps {
        items: Some(vec![snippet("fn", "fn ${1:name}(${2:arg}) {}")]),
        ..props("x ")
    });
    typed_at_end(&mut app, ".");
    app.press_key("enter").unwrap();
    see(&mut app, "Selected 0:6-0:10");
    app.press_key("ctrl+end").unwrap();
    typed(&mut app, "!");
    see(&mut app, &value("x .fn name(arg) {}!"));
    // Tab indents at the caret now, rather than selecting the next stop.
    app.press_key("tab").unwrap();
    see(&mut app, &value("x .fn name(arg) {}! "));
    see(&mut app, "Selected 0:20");
}

#[test]
fn undo_takes_a_snippet_back_in_one_step() {
    let mut app = start(HarnessProps {
        items: Some(vec![snippet("fn", "fn ${1:name}(${2:arg}) {}")]),
        ..props("x ")
    });
    typed_at_end(&mut app, ".");
    app.press_key("enter").unwrap();
    see(&mut app, &value("x .fn name(arg) {}"));
    app.press_key("ctrl+z").unwrap();
    see(&mut app, &value("x ."));
}

#[test]
fn a_plain_completion_item_inserts_its_text_as_it_is() {
    let mut plain = EditorCompletionItem::new("plain");
    plain.insert_text = Some("text $1 ${2:x}".into());
    let mut app = start(HarnessProps {
        items: Some(vec![plain]),
        ..props("x ")
    });
    typed_at_end(&mut app, ".");
    app.press_key("enter").unwrap();
    see(&mut app, &value("x .text $1 ${2:x}"));
}

#[test]
fn linked_placeholders_are_selected_and_edited_together() {
    let mut app = start(HarnessProps {
        items: Some(vec![snippet("link", "${1:name} and ${1:name}")]),
        ..props("x ")
    });
    typed_at_end(&mut app, ".");
    app.press_key("enter").unwrap();
    see(&mut app, "Selected 0:3-0:7 0:12-0:16");
    typed(&mut app, "x");
    see(&mut app, &value("x .x and x"));
}

#[test]
fn a_snippet_parses_its_placeholders_choices_variables_and_escapes() {
    let mut app = start(HarnessProps {
        items: Some(vec![snippet(
            "parse",
            r"a $1 b ${2:two} c ${3} d \$ e ${4|one,two|} f ${VAR:seen} g ${VAR} h ${7:outer ${8:inner}}",
        )]),
        ..props("x ")
    });
    typed_at_end(&mut app, ".");
    app.press_key("enter").unwrap();
    see(
        &mut app,
        &value("x .a  b two c  d $ e one f seen g  h outer inner"),
    );
}

#[test]
fn edit_replaces_ranges_in_one_undo_step_and_carries_the_carets() {
    let mut app = start(props("hello world"));
    typed(&mut app, "");
    app.press_key("ctrl+end").unwrap();
    typed(&mut app, "!");
    see(&mut app, &value("hello world!"));
    app.press("id:edit").unwrap();
    see(&mut app, &value("goodbye big world!"));
    // The caret went along with the text after it.
    typed(&mut app, "?");
    see(&mut app, &value("goodbye big world!?"));
    app.press_key("ctrl+z").unwrap();
    see(&mut app, &value("goodbye big world!"));
    // One step takes every replacement back.
    app.press_key("ctrl+z").unwrap();
    see(&mut app, &value("hello world!"));
}

/// Counts panics from inline-completion delay scheduling on any thread
/// (the engine catches event-handler panics on its own thread).
fn watch_inline_delay_panics() -> &'static AtomicUsize {
    static PANICS: AtomicUsize = AtomicUsize::new(0);
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let text = info.to_string();
            if text.contains("cannot convert float seconds to Duration")
                || text.contains("overflow when adding duration to instant")
                || text.contains("editor/completion.rs")
                || text.contains(r"editor\completion.rs")
            {
                PANICS.fetch_add(1, Ordering::SeqCst);
            }
            previous(info);
        }));
    });
    &PANICS
}

#[test]
fn unrepresentable_inline_completion_delay_does_not_panic_or_request() {
    let panics = watch_inline_delay_panics();
    for delay in [f64::INFINITY, 1e30, 1e22, 1e18] {
        let before = panics.load(Ordering::SeqCst);
        let mut app = start_paused(HarnessProps {
            answer: false,
            inline: Some("ln!()".into()),
            inline_delay: delay,
            ..props("")
        });
        typed(&mut app, "print");
        see(&mut app, &value("print"));
        app.run_for(Duration::from_millis(100)).unwrap();
        assert_eq!(
            panics.load(Ordering::SeqCst) - before,
            0,
            "engine panicked for delay={delay}"
        );
        assert!(
            app.shows("Inline -"),
            "unexpected inline request for delay={delay}"
        );
        assert!(!app.shows("ln!()"));
    }
}

#[test]
fn switching_inline_completion_delay_to_infinity_cancels_pending_wait_and_recovers() {
    let panics = watch_inline_delay_panics();
    let before = panics.load(Ordering::SeqCst);
    let mut app = start_paused(HarnessProps {
        answer: false,
        inline: Some("ln!()".into()),
        inline_delay: 50.0,
        ..props("")
    });
    // Start a pending wait loop for the 50 ms delay.
    typed(&mut app, "p");
    // Switch to an infinite delay before the timer fires and type again so the
    // pending deadline is cleared; advancing past 50 ms lets the wait loop exit
    // cleanly and reset `inline_waiting` without requesting.
    app.press("id:delay-inf").unwrap();
    typed(&mut app, "r");
    app.run_for(Duration::from_millis(100)).unwrap();
    assert_eq!(
        panics.load(Ordering::SeqCst) - before,
        0,
        "engine panicked when switching inline_completion_delay to Infinity"
    );
    assert!(app.shows("Inline -"));
    assert!(!app.shows("ln!()"));
    // Restoring a finite delay schedules a new wait loop and requests normally.
    app.press("id:delay-short").unwrap();
    typed(&mut app, "i");
    app.run_for(Duration::from_millis(100)).unwrap();
    assert_eq!(panics.load(Ordering::SeqCst) - before, 0);
    assert!(app.shows("Inline 1 at 3"));
    assert!(app.shows("ln!()"));
}

#[test]
fn making_editor_read_only_closes_completion_menu_and_ends_snippet() {
    let mut app = start(HarnessProps {
        items: Some(vec![snippet("fn", "fn ${1:name}(${2:arg}) {}")]),
        ..props("x ")
    });
    typed_at_end(&mut app, ".");
    see(&mut app, "fn");
    see(&mut app, "Selected 0:3");
    // Flipping read_only closes the open menu immediately.
    app.press("id:read-only-on").unwrap();
    see(&mut app, "ReadOnly true");
    gone(&mut app, "fn");
    // Pressing Enter/Tab does not emit CompletionAccept, alter the text or
    // selection, or activate a snippet.
    app.press_key("enter").unwrap();
    app.press_key("tab").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(app.shows(&value("x .")));
    assert!(app.shows("Selected 0:3"));
    assert!(app.shows("Accepted -"));
    assert!(!app.shows("fn"));

    // Re-enabling editing restores completion and snippet expansion; flipping
    // read_only mid-snippet ends the placeholder walk so Tab does not jump.
    app.press("id:read-only-off").unwrap();
    see(&mut app, "ReadOnly false");
    app.press("id:show").unwrap();
    see(&mut app, "fn");
    app.press_key("enter").unwrap();
    see(&mut app, &value("x .fn name(arg) {}"));
    see(&mut app, "Accepted fn");
    see(&mut app, "Selected 0:6-0:10");
    app.press("id:read-only-on").unwrap();
    see(&mut app, "ReadOnly true");
    app.press_key("tab").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(app.shows(&value("x .fn name(arg) {}")));
    assert!(app.shows("Selected 0:6-0:10"));
}

#[test]
fn in_flight_completion_answer_is_ignored_when_read_only() {
    let mut app = start(HarnessProps {
        answer: false,
        ..props("")
    });
    typed(&mut app, "pr");
    see(&mut app, "Requests 1");
    // An in-flight answer arriving after read_only flips true is ignored.
    app.press("id:read-only-on").unwrap();
    see(&mut app, "ReadOnly true");
    app.press("id:answer").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(!app.shows("process"));
    assert!(!app.shows("print"));
    app.press_key("enter").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(app.shows(&value("pr")));
    assert!(app.shows("Accepted -"));

    // Even when present_completions runs in the same batch as read_only
    // flipping true (before the prop effect runs), the menu stays closed.
    app.press("id:read-only-off").unwrap();
    see(&mut app, "ReadOnly false");
    app.press("id:show").unwrap();
    see(&mut app, "Requests 2");
    app.press("id:ro-answer").unwrap();
    see(&mut app, "ReadOnly true");
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(!app.shows("process"));
    assert!(!app.shows("print"));

    // Switching read_only back to false restores completion normally.
    app.press("id:read-only-off").unwrap();
    see(&mut app, "ReadOnly false");
    app.press("id:show").unwrap();
    see(&mut app, "Requests 3");
    app.press("id:answer").unwrap();
    see(&mut app, "process");
    see(&mut app, "print");
}

#[test]
fn read_only_blocks_pending_and_active_inline_completions_and_recovers() {
    // Pending inline_completion_delay timer is cancelled when read_only flips
    // true, recovers when flipped back, and active ghost text is dismissed
    // immediately without accepting on Tab.
    let mut app = start_paused(HarnessProps {
        answer: false,
        inline: Some("ln!()".into()),
        inline_delay: 50.0,
        ..props("")
    });
    typed(&mut app, "p");
    app.press("id:read-only-on").unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.shows("ReadOnly true"));
    assert!(app.shows("Inline -"));
    assert!(!app.shows("ln!()"));

    app.press("id:read-only-off").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    assert!(app.shows("ReadOnly false"));
    typed(&mut app, "r");
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.shows("Inline 1 at 2"));
    assert!(app.shows("ln!()"));

    app.press("id:read-only-on").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    assert!(app.shows("ReadOnly true"));
    assert!(!app.shows("ln!()"));
    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    assert!(app.shows(&value("pr")));
    assert!(app.shows("Selected 0:2"));

    // In-flight present_inline_completion arriving after (or in the same batch
    // as) read_only flipping true is ignored; switching back to writable works
    // normally again.
    let mut app = start_paused(HarnessProps {
        answer: false,
        inline: None,
        inline_delay: 50.0,
        ..props("")
    });
    typed(&mut app, "p");
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.shows("Inline 1 at 1"));

    app.press("id:read-only-on").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    app.press("id:answer-inline").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    assert!(!app.shows("ln!()"));
    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    assert!(app.shows(&value("p")));

    app.press("id:read-only-off").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    typed(&mut app, "r");
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.shows("Inline 2 at 2"));

    app.press("id:ro-answer-inline").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    assert!(app.shows("ReadOnly true"));
    assert!(!app.shows("ln!()"));
    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    assert!(app.shows(&value("pr")));

    app.press("id:read-only-off").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    typed(&mut app, "i");
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.shows("Inline 3 at 3"));
    app.press("id:answer-inline").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    assert!(app.shows("ln!()"));
    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    assert!(app.shows(&value("priln!()")));
}

#[test]
fn typing_while_an_incomplete_completion_is_in_flight_re_requests_on_answer() {
    let mut app = start(HarnessProps {
        answer: false,
        ..props("")
    });
    typed(&mut app, ".");
    see(&mut app, "Request 1 [] character at 1 from 1");
    // Type ahead before the app answers request 1.
    typed(&mut app, "pr");
    see(&mut app, &value(".pr"));
    assert!(app.shows("Requests 1"));

    // Answering with an incomplete list re-requests for the updated query
    // while keeping provisional matches filtered on screen.
    app.press("id:answer-incomplete").unwrap();
    see(&mut app, "Request 2 [pr] character at 3 from 1");
    see(&mut app, "Requests 2");
    see(&mut app, "print");

    // Typing again and answering with an empty incomplete list also
    // re-requests instead of dismissing the session.
    typed(&mut app, "i");
    see(&mut app, &value(".pri"));
    app.press("id:answer-empty-incomplete").unwrap();
    see(&mut app, "Request 3 [pri] character at 4 from 1");
    see(&mut app, "Requests 3");
}

#[test]
fn explicit_completion_range_carries_across_characters_typed_since_request() {
    let mut item = EditorCompletionItem::new("print");
    item.insert_text = Some(".print".into());
    item.range = Some(EditorRange::new(
        EditorPosition::new(0, 0),
        EditorPosition::new(0, 1),
    ));
    let mut app = start(HarnessProps {
        items: Some(vec![item]),
        ..props("")
    });
    // Trigger at `.` (range covers 0:0..0:1), then refine locally with `pr`.
    typed(&mut app, ".");
    see(&mut app, "Request 1 [] character at 1 from 1");
    see(&mut app, "print");
    typed(&mut app, "pr");
    see(&mut app, &value(".pr"));
    assert!(app.shows("Requests 1"));
    app.press_key("enter").unwrap();
    see(&mut app, &value(".print"));
    see(&mut app, "Accepted print");

    // Also works when backspacing before accepting while preserving suffix text.
    let mut item2 = EditorCompletionItem::new("print");
    item2.insert_text = Some(".print".into());
    item2.range = Some(EditorRange::new(
        EditorPosition::new(0, 0),
        EditorPosition::new(0, 3),
    ));
    let mut app = start(HarnessProps {
        answer: false,
        items: Some(vec![item2]),
        ..props(" tail")
    });
    typed(&mut app, "");
    app.press_key("ctrl+home").unwrap();
    typed(&mut app, ".pr");
    see(&mut app, &value(".pr tail"));
    app.press("id:show").unwrap();
    see(&mut app, "Request 2 [pr] invoked at 3 from 1");
    // Answer while at `.pr`, then backspace `r` before accepting.
    app.press("id:answer-incomplete").unwrap();
    app.press_key("backspace").unwrap();
    see(&mut app, &value(".p tail"));
    app.press_key("enter").unwrap();
    see(&mut app, &value(".print tail"));
}

#[test]
fn multi_character_edit_with_trigger_character_requests_character_completion() {
    let mut app = start(props(""));
    typed(&mut app, "");
    // Coalesced sink edit delivering trigger `.` and query `pr` in one edit.
    sink_text(&mut app, ".pr");
    see(&mut app, &value(".pr"));
    see(&mut app, "Request 1 [pr] character at 3 from 1");
    see(&mut app, "print");
    app.press_key("enter").unwrap();
    see(&mut app, &value(".print"));
    see(&mut app, "Accepted print");
}

#[test]
fn set_value_ends_an_active_snippet_before_tab_indents() {
    let mut app = start(HarnessProps {
        items: Some(vec![snippet("fn", "fn ${1:name}(${2:arg}) {}")]),
        ..props("x ")
    });
    typed_at_end(&mut app, ".");
    see(&mut app, "fn");
    app.press_key("enter").unwrap();
    see(&mut app, &value("x .fn name(arg) {}"));
    see(&mut app, "Selected 0:6-0:10");

    // Shortening the text via `set_value` must end the active snippet and
    // report the clamped selection so Tab indents cleanly instead of jumping
    // to stale out-of-bounds snippet stops.
    app.press_key("f6").unwrap();
    see(&mut app, &value("x"));
    see(&mut app, "Selected 0:1");

    app.press_key("tab").unwrap();
    see(&mut app, &value("x   "));
    see(&mut app, "Selected 0:4");

    // Subsequent typing must not underflow in Plan::commit or corrupt selections.
    typed(&mut app, "y");
    see(&mut app, &value("x   y"));
    see(&mut app, "Selected 0:5");
}

#[test]
fn programmatic_text_replacement_dismisses_completion_menu() {
    // 1. Imperative `set_value` replacement (via key binding, without pressing
    //    outside the overlay).
    let mut app = start(props(""));
    typed(&mut app, "pr");
    see(&mut app, "println");

    app.press_key("f7").unwrap();
    see(&mut app, &value("other"));
    gone(&mut app, "println");
    assert!(!app.shows("process"));
    assert_eq!(app.screen().input_field_text("id:editor"), Ok(Some("")));

    app.press_key("enter").unwrap();
    see(&mut app, &value("ot\nher"));
    assert!(app.shows("Accepted -"));

    // 2. Controlled `value` prop replacement (via key binding, without pressing
    //    outside the overlay).
    let mut app = start(HarnessProps {
        controlled: true,
        ..props("")
    });
    typed(&mut app, "pr");
    see(&mut app, "println");

    app.press_key("f8").unwrap();
    see(&mut app, &value("other"));
    see(&mut app, "other");
    gone(&mut app, "println");
    assert!(!app.shows("process"));
    assert_eq!(app.screen().input_field_text("id:editor"), Ok(Some("")));

    app.press_key("tab").unwrap();
    see(&mut app, &value("ot  her"));
    assert!(app.shows("Accepted -"));
}

#[test]
fn programmatic_text_replacement_dismisses_inline_completion() {
    // 1. Imperative `set_value` dismisses visible ghost text so Tab indents.
    let mut app = start_paused(HarnessProps {
        answer: false,
        inline: Some("ln!()".into()),
        inline_delay: 50.0,
        ..props("")
    });
    typed(&mut app, "print");
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.shows("Inline 1 at 5"));
    assert!(app.shows("ln!()"));

    app.press_key("f7").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    assert!(app.shows(&value("other")));
    assert!(!app.shows("ln!()"));

    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    assert!(app.shows(&value("other   ")));
    assert!(!app.shows("ln!()"));

    // 2. Controlled `value` replacement dismisses visible ghost text so Tab indents.
    let mut app = start_paused(HarnessProps {
        controlled: true,
        answer: false,
        inline: Some("ln!()".into()),
        inline_delay: 50.0,
        ..props("")
    });
    typed(&mut app, "print");
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.shows("Inline 1 at 5"));
    assert!(app.shows("ln!()"));

    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    assert!(app.shows(&value("other")));
    assert!(!app.shows("ln!()"));

    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();
    assert!(app.shows(&value("other   ")));
    assert!(!app.shows("ln!()"));

    // 3. Pending inline completion timer is cancelled on replacement so no
    //    stale request fires after the delay elapses.
    let mut app = start_paused(HarnessProps {
        answer: false,
        inline: Some("ln!()".into()),
        inline_delay: 50.0,
        ..props("")
    });
    typed(&mut app, "p");
    app.press_key("f7").unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.shows(&value("other")));
    assert!(app.shows("Inline -"));
    assert!(!app.shows("ln!()"));
}
