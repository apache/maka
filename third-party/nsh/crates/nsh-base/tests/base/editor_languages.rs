//! The languages and highlighters an app registers with its engine
//! (`register_language`, `register_highlighter`): `language` finds them by
//! name, alias, extension or path before the built-in ones, the app's
//! highlighter colors the editor's and the diff view's text, a UI set
//! registers them from its setup (`Registry::setup`), and each engine
//! keeps its own.

use std::time::Duration;

use nsh_base::{
    diff_view,
    editor::{
        Editor, EditorApi, EditorChange, EditorCompletionItem, EditorCompletionRequest,
        EditorHighlighter, EditorLanguage, EditorText, EditorTextEdit, EditorToken, EditorTokens,
        editor, register_highlighter, register_language,
    },
};
use nsh_core::{
    Size,
    element::Registry,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// A language of notes: `%%` comments, files `*.nts`.
static NOTES: EditorLanguage = EditorLanguage::new("Notes")
    .aliases(&["notes"])
    .extensions(&["nts"])
    .line_comment("%%")
    .tab_size(2);

/// The notes' highlighter: every `note` is a comment (italic), every
/// `done` a keyword. It highlights line by line from the first line an
/// edit touched, a line a call (so it takes several), and does not guess.
#[derive(Default)]
struct Notes {
    /// The first line that is not current.
    dirty: usize,
    /// It highlights up to the line asked for in one call.
    at_once: bool,
}

impl EditorHighlighter for Notes {
    fn edited(&mut self, edit: &EditorTextEdit) {
        self.dirty = self.dirty.min(edit.first_line);
    }

    fn highlight(
        &mut self,
        text: &EditorText,
        last_line: usize,
        _budget: Duration,
        tokens: &mut EditorTokens,
    ) -> bool {
        let mut line = String::new();
        let (mut offset, mut index) = (0, 0);
        loop {
            let newline = text.read_line(offset, &mut line);
            if index == self.dirty {
                let found = ["note", "done"].into_iter().flat_map(|word| {
                    let token = match word {
                        "note" => EditorToken::Comment,
                        _ => EditorToken::Keyword,
                    };
                    line.match_indices(word)
                        .map(move |(at, _)| (at..at + word.len(), token))
                });
                let mut found: Vec<_> = found.collect();
                found.sort_by_key(|(r, _)| r.start);
                tokens.line(index, found);
                self.dirty = match newline {
                    true => index + 1,
                    false => usize::MAX,
                };
                if self.dirty > last_line || !self.at_once {
                    return self.dirty > last_line;
                }
            }
            if !newline {
                return true;
            }
            offset += line.len();
            index += 1;
        }
    }

    fn frontier(&self) -> usize {
        self.dirty
    }
}

fn register() {
    register_language(&NOTES);
    register_highlighter("notes", || Box::new(Notes::default()));
}

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    /// The editor's `language`.
    language: String,
    /// Its first text.
    text: String,
    /// The root registers the notes before it mounts the editor.
    register: bool,
    /// The root registers the notes' highlighter for Rust.
    rust_notes: bool,
    /// A diff view of the text against an empty one in place of the
    /// editor.
    diff: bool,
    /// The editor completes every word with `done`.
    completion: bool,
}

fn props(language: &str, text: &str) -> HarnessProps {
    HarnessProps {
        language: language.into(),
        text: text.into(),
        register: true,
        rust_notes: false,
        diff: false,
        completion: false,
    }
}

/// An editor (or a diff view) of 600 × 300 in a view `editor`, and the
/// text the app heard (`Value "…"`).
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    if props.register {
        register();
    }
    if props.rust_notes {
        register_highlighter("rs", || Box::new(Notes::default()));
    }
    let value = signal(props.text.clone());
    let language = SharedString::from(props.language.clone());
    let ed = component_ref::<Editor>();
    let shown = match props.diff {
        true => diff_view()
            .language(language)
            .old_value(SharedString::from(""))
            .new_value(SharedString::from(props.text.clone()))
            .size_full()
            .into_element(),
        false => editor()
            .language(language)
            .default_value(props.text.clone())
            .on_change(move |e: &EditorChange| value.set(e.value.to_string()))
            .completion(props.completion)
            .on_completion_request(move |e: &EditorCompletionRequest| {
                if let Some(api) = ed.api::<EditorApi>() {
                    api.present_completions(e.id, vec![EditorCompletionItem::new("done")], None);
                }
            })
            .component_ref(&ed)
            .size_full()
            .into_element(),
    };
    view()
        .child(
            view()
                .test_id("editor")
                .w(px(600.0))
                .h(px(300.0))
                .child(shown),
        )
        .child(text(move || format!("Value {:?}", value.get())))
}

/// The harness of `props` on a Linux desktop's headless surface, with
/// `ui_sets`, shown.
fn start_with(props: HarnessProps, ui_sets: Vec<Registry>) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(600.0)),
        ui_sets,
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props.clone()
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:/^Value /").unwrap();
    app
}

fn start(props: HarnessProps) -> Headless {
    start_with(props, Vec::new())
}

/// Whether the editor shows `word` in italic (a comment's color).
fn italic(app: &Headless, word: &str) -> bool {
    app.screen()
        .span_style(&format!("id:editor >> text:{word}"))
        .is_ok_and(|style| style.italic)
}

/// Waits until the editor shows `word` as a comment.
fn see_comment(app: &mut Headless, word: &str) {
    app.wait_until(
        &format!("{word} highlighted"),
        Duration::from_secs(5),
        |screen| {
            screen
                .span_style(&format!("id:editor >> text:{word}"))
                .is_ok_and(|style| style.italic)
        },
    )
    .unwrap();
}

#[test]
fn the_apps_highlighter_colors_a_registered_language() {
    let mut app = start(props("notes", "plain note\nall done"));
    see_comment(&mut app, "note");
    // `done` is a keyword: colored, not as the plain text around it.
    app.wait_until("done highlighted", Duration::from_secs(5), |screen| {
        let color = |word: &str| {
            screen
                .span_style(&format!("id:editor >> text:{word}"))
                .map(|style| style.color)
        };
        matches!((color("done"), color("all")), (Ok(done), Ok(all)) if done != all)
    })
    .unwrap();
    let screen = app.screen();
    assert!(!italic(&app, "plain"));
    let done = screen.span_style("id:editor >> text:done").unwrap();
    let all = screen.span_style("id:editor >> text:all").unwrap();
    assert_ne!(done.color, all.color);
    assert!(!done.italic);
}

/// Accepting a completion (`accept`) leaves the highlighter working:
/// what is typed after it is highlighted too (#5144).
fn highlights_after_accepting_a_completion(accept: impl FnOnce(&mut Headless)) {
    let mut app = start(HarnessProps {
        completion: true,
        ..props("notes", "x")
    });
    app.type_text("id:editor", "").unwrap();
    app.press_key("ctrl+end").unwrap();
    app.type_text("id:editor", " d").unwrap();
    app.wait_for("text:done").unwrap();
    accept(&mut app);
    app.wait_for(&format!("text:Value {:?}", "x done")).unwrap();
    app.type_text("id:editor", " note").unwrap();
    app.wait_for(&format!("text:Value {:?}", "x done note"))
        .unwrap();
    see_comment(&mut app, "note");
}

#[test]
fn highlighting_goes_on_after_enter_accepts_a_completion() {
    highlights_after_accepting_a_completion(|app| app.press_key("enter").unwrap());
}

#[test]
fn highlighting_goes_on_after_tab_accepts_a_completion() {
    highlights_after_accepting_a_completion(|app| app.press_key("tab").unwrap());
}

#[test]
fn highlighting_goes_on_after_a_click_accepts_a_completion() {
    highlights_after_accepting_a_completion(|app| app.press("text:done").unwrap());
}

#[test]
fn a_registered_language_is_found_by_extension_and_edits_by_its_rules() {
    let mut app = start(props("drafts/today.nts", "a note"));
    see_comment(&mut app, "note");
    // Its line comment is `%%`.
    app.type_text("id:editor", "").unwrap();
    app.press_key("mod+/").unwrap();
    app.wait_for(&format!("text:Value {:?}", "%% a note"))
        .unwrap();
    // The edited line is highlighted again: `note` moved and stays a
    // comment.
    see_comment(&mut app, "note");
}

#[test]
fn the_apps_highlighter_replaces_the_built_in_one_of_a_built_in_language() {
    // Registered by extension: Rust's highlighter is the app's.
    let mut app = start(HarnessProps {
        register: false,
        rust_notes: true,
        ..props("main.rs", "fn note() {}")
    });
    see_comment(&mut app, "note");
}

#[test]
fn a_diff_view_highlights_a_registered_language() {
    let mut app = start(HarnessProps {
        diff: true,
        ..props("notes", "one note\n")
    });
    see_comment(&mut app, "note");
}

#[test]
fn a_ui_set_registers_its_languages_in_its_setup() {
    let mut set = Registry::ui_set("test/notes");
    set.setup(register);
    let mut app = start_with(
        HarnessProps {
            register: false,
            ..props("notes", "a note")
        },
        vec![set],
    );
    see_comment(&mut app, "note");
}

#[test]
fn each_engine_keeps_its_own_languages() {
    let mut registered = start(props("notes", "a note"));
    let mut other = start(HarnessProps {
        register: false,
        ..props("notes", "a note")
    });
    see_comment(&mut registered, "note");
    other.wait(Duration::from_millis(200)).unwrap();
    // Plain text in the engine that registered nothing: no highlighting,
    // no `%%` comments.
    assert!(!italic(&other, "note"));
    other.type_text("id:editor", "").unwrap();
    other.press_key("mod+/").unwrap();
    other.wait(Duration::from_millis(50)).unwrap();
    assert!(other.shows(&format!("Value {:?}", "a note")));
}

/// An editor of notes whose layout the app changes: a press on
/// `font-size`, `line-height`, `font-family`, `tab-size` or `folding`
/// changes that prop alone, one on `fold` folds the first block.
#[component]
fn Relaid(props: RelaidProps) -> impl IntoElement {
    register();
    register_highlighter("notes", || {
        Box::new(Notes {
            at_once: true,
            ..Notes::default()
        })
    });
    let font_size = signal(px(26.0));
    let line_height = signal(px(40.0));
    let family = signal(SharedString::from("monospace"));
    let tab_size = signal(2u32);
    let folding = signal(true);
    let ed = component_ref::<Editor>();
    let button = |id: &'static str, press: Box<dyn Fn()>| {
        view().test_id(id).w(px(20.0)).h(px(20.0)).on_press(press)
    };
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(300.0)).child(
                editor()
                    .component_ref(&ed)
                    .language("notes")
                    .default_value(props.text.clone())
                    .font_size(move || font_size.get())
                    .line_height(move || line_height.get())
                    .font_family(move || family.get())
                    .tab_size(move || tab_size.get())
                    .folding(move || folding.get())
                    .size_full(),
            ),
        )
        .child(button(
            "font-size",
            Box::new(move || font_size.set(px(13.0))),
        ))
        .child(button(
            "line-height",
            Box::new(move || line_height.set(px(20.0))),
        ))
        .child(button(
            "font-family",
            Box::new(move || family.set("serif".into())),
        ))
        .child(button("tab-size", Box::new(move || tab_size.set(8))))
        .child(button("folding", Box::new(move || folding.set(false))))
        .child(button(
            "fold",
            Box::new(move || {
                if let Some(api) = ed.api::<EditorApi>() {
                    api.fold(0);
                }
            }),
        ))
}

#[derive(Clone, PartialEq, Props)]
struct RelaidProps {
    text: String,
}

fn start_relaid(text: String) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(600.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Relaid>(move || {
            RelaidProps { text: text.clone() }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    Headless::start(config).expect("the engine starts")
}

/// A new font, line height or tab size, and folding turned off, lay the
/// same text out again: it keeps its colors without a scroll or an edit
/// (#7269).
#[test]
fn a_layout_change_keeps_the_highlighting() {
    for change in [
        "font-size",
        "line-height",
        "font-family",
        "tab-size",
        "folding",
    ] {
        let mut app = start_relaid("\ta note\n".into());
        see_comment(&mut app, "note");
        app.press(&format!("id:{change}")).unwrap();
        app.wait(Duration::from_millis(200)).unwrap();
        assert!(italic(&app, "note"), "{change} dropped the highlighting");
    }
}

/// Folding a block longer than what is highlighted ahead of the view
/// brings lines never highlighted into it: they are highlighted without a
/// scroll or an edit.
#[test]
fn lines_a_fold_brings_into_view_are_highlighted() {
    let block = "  line\n".repeat(1200);
    let mut app = start_relaid(format!("a note\n{block}\nthe done\n"));
    see_comment(&mut app, "note");
    // The highlighting ahead of the view ends.
    app.wait(Duration::from_millis(500)).unwrap();
    app.press("id:fold").unwrap();
    app.wait_until("done highlighted", Duration::from_secs(5), |screen| {
        let color = |word: &str| {
            screen
                .span_style(&format!("id:editor >> text:{word}"))
                .map(|style| style.color)
        };
        matches!((color("done"), color("the")), (Ok(done), Ok(the)) if done != the)
    })
    .unwrap();
}
