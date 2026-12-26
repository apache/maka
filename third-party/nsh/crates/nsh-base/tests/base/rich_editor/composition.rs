//! Composition transitions are observable without manufacturing an editor
//! transaction. Observers see settled state and can remove the view.

use super::*;

#[derive(Clone, PartialEq, Props)]
struct CompositionProps {
    session: Option<EditorSession>,
    close_on_end: bool,
}

#[component]
fn CompositionProbe(props: CompositionProps) -> impl IntoElement {
    let editor = props.session.clone().expect("a session");
    let shown = signal(true);
    let transitions = signal(Vec::<bool>::new());
    let settled = signal(true);
    let observed = signal(String::new());
    let close_on_end = props.close_on_end;
    view()
        .child(when(
            move || shown.get(),
            move || {
                let read = editor.clone();
                view()
                    .test_id("composition-editor")
                    .w(px(400.0))
                    .h(px(120.0))
                    .child(
                        rich_editor()
                            .editor(editor.clone())
                            .size_full()
                            .on_composition_change(move |composing: &bool| {
                                settled.set(read.composing() == *composing);
                                observed.set(doc_text(read.state().doc()));
                                transitions.update(|seen| seen.push(*composing));
                                if !composing && close_on_end {
                                    shown.set(false);
                                }
                            }),
                    )
            },
        ))
        // Rendered witnesses make event completion observable to the
        // headless driver even when the document/layout never changes.
        .child(text(move || format!("Transitions {:?}", transitions.get())))
        .child(text(move || format!("Settled {}", settled.get())))
        .child(text(move || format!("Observed {}", observed.get())))
        .child(text(move || if shown.get() { "Open" } else { "Closed" }))
}

fn start_composition(close_on_end: bool) -> (Headless, EditorSession) {
    start_composition_in(&["Seed"], close_on_end)
}

fn start_composition_in(texts: &[&str], close_on_end: bool) -> (Headless, EditorSession) {
    let editor = session(paragraphs(texts));
    let shown = editor.clone();
    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root_with::<
        CompositionProbe,
    >(move || CompositionProps {
        session: Some(shown.clone()),
        close_on_end,
    })))
    .unwrap();
    app.wait_for("text:Transitions []").unwrap();
    app.type_text("id:composition-editor", "").unwrap();
    (app, editor)
}

#[test]
fn start_repeated_updates_and_cancel_report_only_transitions_without_transactions() {
    let (mut app, editor) = start_composition(false);
    let state = editor.state();
    compose(&mut app, true, "");
    see(&mut app, "Transitions [true]");
    see(&mut app, "Settled true");
    assert!(editor.composing());
    for text in ["に", "にほ", "にほ"] {
        compose(&mut app, true, text);
    }
    see(&mut app, "Transitions [true]");
    assert_eq!(editor.state().revision(), state.revision());
    assert!(editor.state().doc().ptr_eq(state.doc()));
    compose(&mut app, false, "");
    see(&mut app, "Transitions [true, false]");
    see(&mut app, "Observed Seed");
    see(&mut app, "Settled true");
    assert!(!editor.composing());
    assert_eq!(
        editor.state().revision(),
        state.revision(),
        "cancel creates no transaction"
    );
    assert!(editor.state().doc().ptr_eq(state.doc()));
    compose(&mut app, false, "");
    see(&mut app, "Transitions [true, false]");
}

#[test]
fn an_end_observer_sees_the_committed_text_and_composition_state() {
    let (mut app, editor) = start_composition(false);
    let state = editor.state();
    compose(&mut app, true, "にほん");
    // The platform holds changed input text while composition is active;
    // ending it publishes the commit before the end observer runs.
    sink_text(&mut app, "日本");
    assert_eq!(editor.state().revision(), state.revision());
    compose(&mut app, false, "");
    see(&mut app, "Transitions [true, false]");
    see(&mut app, "Settled true");
    let committed = doc_text(editor.state().doc());
    assert!(committed.contains("日本"), "{committed}");
    see(&mut app, &format!("Observed {committed}"));
    assert!(editor.state().revision() > state.revision());
    assert!(!editor.composing());
    keys(&mut app, &["mod+z"]);
    assert_eq!(
        doc_text(editor.state().doc()),
        "Seed",
        "one undo removes the composition commit"
    );
}

#[test]
fn a_cancel_observer_can_remove_the_editor_after_its_state_settles() {
    let (mut app, editor) = start_composition(true);
    let state = editor.state();
    compose(&mut app, true, "");
    see(&mut app, "Transitions [true]");
    compose(&mut app, false, "");
    see(&mut app, "Closed");
    see(&mut app, "Transitions [true, false]");
    see(&mut app, "Settled true");
    app.wait_for_gone("id:composition-editor", Duration::from_secs(5))
        .unwrap();
    assert!(!editor.composing());
    assert_eq!(editor.state().revision(), state.revision());
    assert!(editor.state().doc().ptr_eq(state.doc()));
}

#[test]
fn the_generated_js_event_payload_names_the_composing_state() {
    let mut registry = nsh_core::element::Registry::new();
    registry.register::<nsh_base::rich_editor::view::RichEditor>();
    let declarations = nsh_core::element::declarations(&registry, &[]);
    assert!(
        declarations.contains("onCompositionChange?: (event: { composing: boolean }) => void;"),
        "{declarations}"
    );
}

/// Android keyboards compose the word before the caret again when it
/// lands there (FlorisBoard's `setComposingRegion` over "notes" in
/// "Release notes", which the sink holds as the caret's context): the
/// document shows that word already, so the composition draws only what
/// it adds, not the word a second time after the caret.
#[test]
fn a_composition_over_the_word_before_the_caret_draws_it_once() {
    let mut app = start_on(paragraphs(&["Release notes"]), Os::Android, false);
    app.type_text("id:editor", "").unwrap();
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 14-14");
    compose(&mut app, true, "notes");
    see(&mut app, "Release notes");
    assert!(!app.shows("Release notesnotes"), "the word reads twice");
    // Typing on it: the composition is reported before the text holding it.
    compose(&mut app, true, "notesx");
    sink_text(&mut app, "Release notesx");
    see(&mut app, "Release notesx");
    assert!(!app.shows("Release notesnotesx"), "the word reads twice");
    see(&mut app, &doc("Release notes"));
    compose(&mut app, false, "");
    see(&mut app, &doc("Release notesx"));
    see(&mut app, "Sel 15-15");
}

/// Whether the editor's sink was told to end its input method's
/// composition.
fn commit_sent(app: &Headless) -> bool {
    app.screen()
        .commands()
        .iter()
        .any(|(_, c)| *c == nsh_core::Command::CommitComposition)
}

/// A composer's Send reads the document and clears it (or sets the next
/// draft) while an input method still composes in the editor (#5431): the
/// composition ends there, and what it composed is not typed into the new
/// content when the input method's own end comes after: neither where the
/// platform already holds the composed text in the sink (macOS, iOS,
/// Android), nor where it reports it as an edit only as it commits (an
/// input method on Linux that commits on reset).
#[test]
fn an_app_change_ends_the_composition_without_carrying_it_into_the_new_content() {
    // Cleared, then set to the next draft.
    for expected in ["", "Draft"] {
        for held_in_sink in [true, false] {
            let (mut app, editor) = start_composition(false);
            app.clear_commands();
            compose(&mut app, true, "にほん");
            if held_in_sink {
                sink_text(&mut app, "にほん");
            }
            see(&mut app, "Transitions [true]");
            assert!(editor.composing());
            let mut tr = editor.state().tr();
            if expected.is_empty() {
                tr.delete(1, 5).unwrap();
            } else {
                tr.insert_text(expected, Some(1), Some(5));
            }
            editor.dispatch(tr).unwrap();
            see(&mut app, "Transitions [true, false]");
            assert!(commit_sent(&app), "the sink's composition is committed");
            assert!(!editor.composing());
            // The input method's own end of it, after the app's change.
            sink_text(&mut app, "にほん");
            compose(&mut app, false, "");
            assert_eq!(doc_text(editor.state().doc()), expected);
            see(&mut app, "Transitions [true, false]");
            // The next message starts clean.
            compose(&mut app, true, "か");
            sink_text(&mut app, "か");
            compose(&mut app, false, "");
            see(&mut app, "Transitions [true, false, true, false]");
            let text = doc_text(editor.state().doc());
            assert_eq!(text.matches('か').count(), 1, "{text}");
            assert_eq!(text.replace('か', ""), expected);
        }
    }
}

/// A change the app makes away from the composition (another block)
/// leaves it going: it commits as the user ends it.
#[test]
fn an_app_change_elsewhere_leaves_the_composition_alone() {
    let (mut app, editor) = start_composition_in(&["Seed", "Other"], false);
    app.clear_commands();
    compose(&mut app, true, "にほん");
    sink_text(&mut app, "日本");
    see(&mut app, "Transitions [true]");
    // The block the caret is not in: "Seed" spans 1..5, "Other" 7..12.
    let head = editor.state().selection().head();
    let at = if head <= 6 { 12 } else { 5 };
    let mut tr = editor.state().tr();
    tr.insert_text("!", Some(at), Some(at));
    editor.dispatch(tr).unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(editor.composing());
    assert!(!commit_sent(&app));
    compose(&mut app, false, "");
    see(&mut app, "Transitions [true, false]");
    let text = doc_text(editor.state().doc());
    assert!(text.contains("日本") && text.contains('!'), "{text}");
}

/// The view's own edits (the input method's commit) are not the app's:
/// they do not end a composition.
#[test]
fn the_views_own_commit_does_not_ask_the_sink_to_commit() {
    let (mut app, editor) = start_composition(false);
    app.clear_commands();
    compose(&mut app, true, "にほん");
    sink_text(&mut app, "日本");
    compose(&mut app, false, "");
    see(&mut app, "Transitions [true, false]");
    assert!(doc_text(editor.state().doc()).contains("日本"));
    assert!(!commit_sent(&app));
    compose(&mut app, true, "か");
    sink_text(&mut app, "日本か");
    see(&mut app, "Transitions [true, false, true]");
    assert!(editor.composing());
    assert!(!commit_sent(&app));
}

#[component]
fn CompositionShortcutProbe(props: CompositionProps) -> impl IntoElement {
    let editor = props.session.expect("session");
    let outer_enters = signal(0u32);
    let composing = signal(false);
    on_key_with(
        "enter",
        KeyOptions {
            when: nsh_core::keymap::When::Always,
            ..Default::default()
        },
        move |_| outer_enters.update(|n| *n += 1),
    );
    view()
        .w(px(500.0))
        .h(px(200.0))
        .child(
            view()
                .test_id("composition-editor")
                .w(px(400.0))
                .h(px(120.0))
                .child(
                    rich_editor()
                        .editor(editor)
                        .size_full()
                        .on_composition_change(move |active: &bool| composing.set(*active)),
                ),
        )
        .child(text(move || format!("OuterEnter {}", outer_enters.get())))
        .child(text(move || format!("Composing {}", composing.get())))
}

#[test]
fn shortcuts_are_released_while_composing_and_rebound_after() {
    let editor = session(paragraphs(&["Seed"]));
    let shown = editor.clone();
    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root_with::<
        CompositionShortcutProbe,
    >(move || CompositionProps {
        session: Some(shown.clone()),
        close_on_end: false,
    })))
    .unwrap();
    app.wait_for("text:OuterEnter 0").unwrap();
    app.type_text("id:composition-editor", "").unwrap();

    // Focused, not composing: RichEditor holds Enter and splits the paragraph.
    keys(&mut app, &["enter"]);
    app.wait_until("Enter splits while focused", Duration::from_secs(5), |_| {
        editor.state().doc().child_count() == 2
    })
    .unwrap();
    see(&mut app, "OuterEnter 0");

    // While composing, RichEditor must release its shortcuts so the key is not
    // swallowed by its keymap (allowing the IME / lower-priority handlers to receive it).
    compose(&mut app, true, "nihao");
    see(&mut app, "Composing true");
    keys(&mut app, &["enter"]);
    see(&mut app, "OuterEnter 1");
    assert_eq!(editor.state().doc().child_count(), 2);

    // Ending composition rebinds RichEditor shortcuts again.
    compose(&mut app, false, "");
    see(&mut app, "Composing false");
    keys(&mut app, &["enter"]);
    app.wait_until(
        "Enter splits again after composition",
        Duration::from_secs(5),
        |_| editor.state().doc().child_count() == 3,
    )
    .unwrap();
    see(&mut app, "OuterEnter 1");
}

/// A press elsewhere ends the composition where it was typed, as in a
/// native text field, then puts the caret at the press.
#[test]
fn a_press_elsewhere_commits_the_composition_where_it_was_typed() {
    let mut app = start(paragraphs(&["hello world", "other"]));
    app.type_text("id:editor", "").unwrap();
    app.press_at("text:other", Point::new(px(500.0), px(5.0)))
        .unwrap();
    see(&mut app, "Sel 19-19");
    app.compose("id:editor", "ni").unwrap();
    see(&mut app, "otherni");
    let at = char_point(&app, "hello world", 0);
    app.press_at("text:hello world", Point::new(px(0.0), at.y))
        .unwrap();
    see(&mut app, &doc("hello world|otherni"));
    see(&mut app, "Sel 1-1");
    assert!(commit_sent(&app));
    // What is composed next goes in at the press, and the commit before it
    // is one step to undo.
    app.compose("id:editor", "h").unwrap();
    see(&mut app, "hhello world");
    app.compose("id:editor", "").unwrap();
    keys(&mut app, &["mod+z"]);
    see(&mut app, &doc("hello world|other"));
}

/// A press in the line composed in lands in the text the commit leaves.
#[test]
fn a_press_after_the_composition_in_its_line_counts_the_committed_text() {
    let mut app = start(paragraphs(&["hello world"]));
    app.type_text("id:editor", "").unwrap();
    app.press_at("text:hello world", Point::new(px(0.0), px(5.0)))
        .unwrap();
    see(&mut app, "Sel 1-1");
    app.compose("id:editor", "ni").unwrap();
    see(&mut app, "nihello world");
    app.press_at("text:nihello world", Point::new(px(500.0), px(5.0)))
        .unwrap();
    see(&mut app, &doc("nihello world"));
    see(&mut app, "Sel 14-14");
}

/// A finger's tap and long press end it too, and the long press selects
/// the word under it once it has.
#[test]
fn a_tap_and_a_long_press_commit_the_composition_where_it_was_typed() {
    let line = "alpha beta";
    let mut app = start_with(paragraphs(&[line]), Os::Android, false, Idiom::Phone);
    app.press_at(&format!("text:{line}"), Point::new(px(300.0), px(5.0)))
        .unwrap();
    see(&mut app, "Sel 11-11");
    app.compose("id:editor", "x").unwrap();
    see(&mut app, "alpha betax");
    app.wait(Duration::from_secs(1)).unwrap();
    app.press_at("text:alpha betax", Point::new(px(0.0), px(5.0)))
        .unwrap();
    see(&mut app, &doc("alpha betax"));
    see(&mut app, "Sel 1-1");
    app.compose("id:editor", "y").unwrap();
    see(&mut app, "yalpha betax");
    app.wait(Duration::from_secs(1)).unwrap();
    let at = char_point(&app, "yalpha betax", 9);
    app.long_press_at("text:yalpha betax", at).unwrap();
    see(&mut app, &doc("yalpha betax"));
    see(&mut app, "Sel 8-13");
    // The finger lifted before the word was selected: its menu opens.
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(app.menu().is_some());
}
