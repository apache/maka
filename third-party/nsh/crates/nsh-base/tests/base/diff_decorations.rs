//! `DiffView`'s decorations: the app's classes, styles and tokens color a
//! range of either side's text, in its own lines and columns (a patch's in
//! its file's), through collapsing, expanding and the unified layout; with
//! `highlighting={false}` the texts are not parsed and only the
//! decorations color them; ranges past the text style nothing there.

use std::{
    ops::Range,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use nsh_base::{
    DiffDecoration, DiffLayout, DiffSide, DiffView, DiffViewApi, diff_view,
    editor::{
        EditorHighlighter, EditorLanguage, EditorPosition, EditorRange, EditorText, EditorTextEdit,
        EditorToken, EditorTokens, register_highlighter, register_language,
    },
};
use nsh_core::{
    Color, Size,
    element::StyleRefinement,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::{Headless, Screen};

const RED: Color = Color(0xff00_00ff);
const GREEN: Color = Color(0x00ff_00ff);
const BLUE: u32 = 0x0000_ffff;

/// Line `line`, UTF-16 columns `columns`.
fn on(line: u32, columns: Range<u32>) -> EditorRange {
    EditorRange::new(
        EditorPosition::new(line, columns.start),
        EditorPosition::new(line, columns.end),
    )
}

/// `range` of `side` in red, a typed style as a Rust app writes it.
fn red(side: DiffSide, range: EditorRange) -> DiffDecoration {
    DiffDecoration::new(side, range).style(StyleRefinement::default().text_color(rgb(0xff0000)))
}

/// `range` of `side` in green, a class as a TSX app writes it.
fn green(side: DiffSide, range: EditorRange) -> DiffDecoration {
    DiffDecoration::new(side, range).class("text-[#00ff00]")
}

/// The decorations a test gives the view (props cross to the view's
/// thread, which a `Style` does not).
#[derive(Clone, Copy, Default, PartialEq, PropEnum)]
enum Case {
    #[default]
    Sides,
    Nested,
    Collapse,
    Toggle,
    TokensOnly,
    Beyond,
    Patch,
}

fn decorations(case: Case) -> Vec<DiffDecoration> {
    match case {
        // The inner range comes first and runs backwards. On the middle
        // line both ranges cover every column.
        Case::Nested => vec![
            red(
                DiffSide::New,
                EditorRange::new(EditorPosition::new(3, 2), EditorPosition::new(1, 0)),
            ),
            DiffDecoration::new(
                DiffSide::New,
                EditorRange::new(EditorPosition::new(0, 0), EditorPosition::new(4, 2)),
            )
            .style(StyleRefinement::default().text_color(rgb(0x00ff00))),
        ],
        Case::Sides => vec![
            red(DiffSide::Old, on(1, 4..9)),
            green(DiffSide::New, on(1, 4..9)),
            // `same` on the new side only.
            green(DiffSide::New, on(0, 0..4)),
        ],
        Case::Collapse => vec![
            red(DiffSide::New, on(2, 0..4)),
            green(DiffSide::Old, on(9, 0..4)),
            DiffDecoration::new(DiffSide::New, on(9, 0..0))
                .line_style(StyleRefinement::default().bg(rgb(0x0000ff))),
        ],
        Case::Toggle => vec![red(DiffSide::New, on(1, 3..8))],
        Case::TokensOnly => vec![
            DiffDecoration::new(DiffSide::New, on(0, 3..7)).token(EditorToken::Keyword),
            DiffDecoration::new(DiffSide::New, on(1, 3..8))
                .token(EditorToken::Keyword)
                .class("text-[#00ff00]"),
        ],
        Case::Beyond => vec![
            red(DiffSide::New, on(0, 1..999)),
            red(DiffSide::New, on(7, 0..3)),
            red(
                DiffSide::New,
                EditorRange::new(EditorPosition::new(40, 2), EditorPosition::new(90, 0)),
            ),
            green(
                DiffSide::Old,
                EditorRange::new(EditorPosition::new(0, 3), EditorPosition::new(0, 2)),
            ),
            green(DiffSide::New, on(1, 1..3)),
            // A path is not read with two texts.
            green(DiffSide::Old, on(0, 0..1)).path("elsewhere.txt"),
        ],
        Case::Patch => vec![
            // b.txt's line 21 on each side.
            red(DiffSide::New, on(20, 6..11)).path("b.txt"),
            green(DiffSide::Old, on(20, 6..11)).path("b.txt"),
            // a.txt's line 21 is not in the patch; line 10 is.
            red(DiffSide::New, on(20, 0..5)).path("a.txt"),
            red(DiffSide::New, on(9, 0..5)).path("a.txt"),
            // No path, and a file the patch does not have.
            red(DiffSide::New, on(2, 0..5)),
            red(DiffSide::New, on(19, 0..5)).path("c.txt"),
        ],
    }
}

#[derive(Clone, PartialEq, Props)]
struct DecoratedProps {
    old: Option<String>,
    new: Option<String>,
    patch: Option<String>,
    language: Option<String>,
    decorations: Case,
    highlighting: bool,
}

fn texts(old: &str, new: &str, decorations: Case) -> DecoratedProps {
    DecoratedProps {
        old: Some(old.into()),
        new: Some(new.into()),
        patch: None,
        language: None,
        decorations,
        highlighting: true,
    }
}

/// A diff view of 800 × 400 (in a view `diff`), with buttons for the ref's
/// `expandAll` and `collapseAll`, the unified layout and the built-in
/// highlighting, and a text of the layout and the highlighting.
#[component]
fn Decorated(props: DecoratedProps) -> impl IntoElement {
    register_keywords();
    let layout = signal(DiffLayout::Split);
    let highlighting = signal(props.highlighting);
    let dv = component_ref::<DiffView>();
    let button =
        |id: &'static str, f: Box<dyn Fn()>| view().test_id(id).w(px(20.0)).h(px(20.0)).on_press(f);
    let call = move |f: fn(&DiffViewApi)| -> Box<dyn Fn()> {
        Box::new(move || {
            if let Some(api) = dv.api::<DiffViewApi>() {
                f(&api);
            }
        })
    };
    let mut diff = diff_view()
        .language(props.language.clone().map(SharedString::from))
        .decorations(decorations(props.decorations))
        .layout(move || layout.get())
        .highlighting(move || highlighting.get())
        .component_ref(&dv)
        .size_full();
    diff = match props.patch.clone() {
        Some(patch) => diff.patch(SharedString::from(patch)),
        None => diff
            .old_value(props.old.clone().map(SharedString::from))
            .new_value(props.new.clone().map(SharedString::from)),
    };
    view()
        .child(view().test_id("diff").w(px(800.0)).h(px(400.0)).child(diff))
        .child(text(move || {
            format!("State {:?} {}", layout.get(), highlighting.get())
        }))
        .child(
            view()
                .flex_row()
                .child(button("expand-all", call(|a| a.expand_all())))
                .child(button("collapse-all", call(|a| a.collapse_all())))
                .child(button(
                    "unified",
                    Box::new(move || layout.set(DiffLayout::Unified)),
                ))
                .child(button(
                    "highlighting-off",
                    Box::new(move || highlighting.set(false)),
                )),
        )
}

fn start(props: DecoratedProps) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(900.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Decorated>(move || {
            props.clone()
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("id:diff").unwrap();
    app
}

fn see(app: &mut Headless, text: &str) {
    app.wait_for(&format!("text:{text}")).unwrap();
}

/// The color of the first character where the diff's text reads `text`.
fn color(screen: &Screen, text: &str) -> Color {
    screen
        .span_style(&format!("id:diff >> text:{text}"))
        .unwrap_or_else(|e| panic!("{text}: {e}"))
        .color
}

/// Whether the first character where the diff's text reads `text` has a
/// background (a changed word's).
fn marked(screen: &Screen, text: &str) -> bool {
    screen
        .span_style(&format!("id:diff >> text:{text}"))
        .unwrap()
        .background
        .is_some()
}

/// How many views have `background`.
fn backgrounds(screen: &Screen, background: u32) -> usize {
    screen
        .layout_nodes()
        .iter()
        .filter(|n| !n.hidden)
        .filter(|n| {
            screen
                .view_style(&format!("view:{}", n.id))
                .ok()
                .flatten()
                .and_then(|s| s.background_color)
                == Some(background)
        })
        .count()
}

/// A decoration colors its range on its side only: the old side's range
/// in its color, the new side's in another, the rest of each line as it
/// was. A changed word keeps its tint under the decoration's color.
#[test]
fn a_decoration_colors_its_range_on_its_side() {
    let mut app = start(texts(
        "same\nlet stale = 1;\n",
        "same\nlet fresh = 1;\n",
        Case::Sides,
    ));
    see(&mut app, "let fresh = 1;");
    let screen = app.screen();
    let plain = color(screen, "let stale");
    assert_ne!(plain, RED);
    assert_eq!(color(screen, "stale"), RED);
    assert_eq!(color(screen, "fresh"), GREEN);
    assert_eq!(color(screen, "let fresh"), plain);
    assert_eq!(color(screen, "= 1; >> nth=0"), plain);
    assert!(marked(screen, "stale") && marked(screen, "fresh"));
    // `same` shows on both sides: the old side's first, plain.
    assert_eq!(color(screen, "same >> nth=0"), plain);
    assert_eq!(color(screen, "same >> nth=1"), GREEN);
}

/// Twenty lines, line 10 changed: line 3 is collapsed at first. Its
/// decoration shows when the ref expands it, goes with it when collapsed,
/// and shows in the unified layout, where a deleted line shows the old
/// side's decorations and the others the new side's. A decoration's line
/// style is drawn behind its line's text on its side.
#[test]
fn decorations_follow_collapsing_expanding_and_the_unified_layout() {
    let old: Vec<String> = (1..=20).map(|i| format!("line {i}")).collect();
    let mut new = old.clone();
    new[9] = "line ten".into();
    let mut app = start(texts(&old.join("\n"), &new.join("\n"), Case::Collapse));
    see(&mut app, "line ten");
    assert!(!app.shows("line 3"));
    assert_eq!(color(app.screen(), "line 10"), GREEN);
    assert_eq!(backgrounds(app.screen(), BLUE), 1);
    app.press("id:expand-all").unwrap();
    see(&mut app, "line 3");
    assert_eq!(color(app.screen(), "line 3 >> nth=1"), RED);
    assert_ne!(color(app.screen(), "line 3 >> nth=0"), RED);
    app.press("id:collapse-all").unwrap();
    app.wait_until("line 3 collapsed", Duration::from_secs(5), |s| {
        !s.shows("line 3")
    })
    .unwrap();
    app.press("id:unified").unwrap();
    see(&mut app, "State Unified true");
    app.press("id:expand-all").unwrap();
    see(&mut app, "line 3");
    let screen = app.screen();
    assert_eq!(color(screen, "line 3"), RED);
    assert_eq!(color(screen, "line 10"), GREEN);
    assert_ne!(color(screen, "line ten"), GREEN);
    assert_eq!(backgrounds(screen, BLUE), 1);
}

/// The tokens of `line`: each `kw` a keyword.
fn keywords(line: &str) -> Vec<(Range<usize>, EditorToken)> {
    line.match_indices("kw")
        .map(|(at, _)| (at..at + 2, EditorToken::Keyword))
        .collect()
}

/// Lines a [`Keywords`] highlighter parsed, by language.
static ON_PARSED: AtomicUsize = AtomicUsize::new(0);
static OFF_PARSED: AtomicUsize = AtomicUsize::new(0);

/// A highlighter that colors each `kw` as a keyword and counts its lines.
struct Keywords {
    parsed: &'static AtomicUsize,
    dirty: usize,
}

impl EditorHighlighter for Keywords {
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
        let (mut offset, mut index) = (0, 0);
        let mut line = String::new();
        loop {
            let newline = text.read_line(offset, &mut line);
            if index >= self.dirty {
                tokens.line(index, keywords(&line));
                self.parsed.fetch_add(1, Ordering::Relaxed);
            }
            if !newline || index >= last_line {
                self.dirty = if newline { index + 1 } else { usize::MAX };
                return !newline || index >= last_line;
            }
            offset += line.len();
            index += 1;
        }
    }

    fn frontier(&self) -> usize {
        self.dirty
    }

    fn guess(
        &mut self,
        _text: &EditorText,
        _first_line: usize,
        _offset: usize,
        _last_line: usize,
        _tokens: &mut EditorTokens,
    ) -> bool {
        false
    }
}

static ON_LANGUAGE: EditorLanguage = EditorLanguage::new("DecoratedOn")
    .aliases(&["decoratedon"])
    .extensions(&["decoratedon"]);
static OFF_LANGUAGE: EditorLanguage = EditorLanguage::new("DecoratedOff")
    .aliases(&["decoratedoff"])
    .extensions(&["decoratedoff"]);

fn register_keywords() {
    register_language(&ON_LANGUAGE);
    register_language(&OFF_LANGUAGE);
    register_highlighter("decoratedon", || {
        Box::new(Keywords {
            parsed: &ON_PARSED,
            dirty: 0,
        })
    });
    register_highlighter("decoratedoff", || {
        Box::new(Keywords {
            parsed: &OFF_PARSED,
            dirty: 0,
        })
    });
}

/// With the built-in highlighting, `kw` is a keyword's color; turned off,
/// it is plain again while the decorations keep their colors.
#[test]
fn turning_the_highlighting_off_leaves_the_decorations_colors() {
    let mut props = texts("kw same\nkw stale\n", "kw same\nkw fresh\n", Case::Toggle);
    props.language = Some("decoratedon".into());
    let mut app = start(props);
    app.press("id:unified").unwrap();
    see(&mut app, "State Unified true");
    app.wait_until("kw highlighted", Duration::from_secs(5), |s| {
        color(s, "kw same") != color(s, "same")
    })
    .unwrap();
    assert_eq!(color(app.screen(), "fresh"), RED);
    app.press("id:highlighting-off").unwrap();
    see(&mut app, "State Unified false");
    app.wait_until("kw plain", Duration::from_secs(5), |s| {
        color(s, "kw same") == color(s, "same")
    })
    .unwrap();
    assert_eq!(color(app.screen(), "fresh"), RED);
    assert!(ON_PARSED.load(Ordering::Relaxed) > 0);
}

/// `highlighting={false}` from the start: the texts are never parsed, and
/// a decoration's `token` colors its text as the highlighting colors that
/// kind of token, its `class` over it.
#[test]
fn without_the_highlighting_only_the_decorations_color_the_texts() {
    let mut props = texts(
        "kw same\nkw stale\n",
        "kw same\nkw fresh\n",
        Case::TokensOnly,
    );
    props.language = Some("decoratedoff".into());
    props.highlighting = false;
    let mut app = start(props);
    app.press("id:unified").unwrap();
    see(&mut app, "State Unified false");
    see(&mut app, "kw fresh");
    let screen = app.screen();
    let plain = color(screen, "kw same");
    assert_ne!(color(screen, "same"), plain);
    assert_eq!(color(screen, "kw fresh"), plain);
    assert_eq!(color(screen, "fresh"), GREEN);
    assert_eq!(OFF_PARSED.load(Ordering::Relaxed), 0);
}

#[test]
fn nested_colors_keep_their_priority_across_line_breaks() {
    let mut app = start(texts(
        "old\n",
        "outer\ninner\nmiddle\nendline\nlast\n",
        Case::Nested,
    ));
    see(&mut app, "middle");
    let screen = app.screen();
    assert_eq!(color(screen, "outer"), GREEN);
    assert_eq!(color(screen, "inner"), RED);
    assert_eq!(color(screen, "middle"), RED);
    assert_eq!(color(screen, "endline"), RED);
    assert_eq!(color(screen, "last"), GREEN);
}

/// Ranges past their line's end stop at it, ranges past the text style
/// nothing, a range given backwards is turned around, and a column inside
/// a surrogate pair is its character's start.
#[test]
fn a_decoration_beyond_the_text_is_ignored() {
    let mut app = start(texts("xyz\n", "abc\n😀de\n", Case::Beyond));
    see(&mut app, "abc");
    let screen = app.screen();
    let plain = color(screen, "a");
    assert_ne!(plain, RED);
    assert_eq!(color(screen, "bc"), RED);
    assert_eq!(color(screen, "x"), GREEN);
    assert_ne!(color(screen, "y"), GREEN);
    assert_eq!(color(screen, "z"), GREEN);
    assert_eq!(color(screen, "😀"), GREEN);
    assert_eq!(color(screen, "de"), GREEN);
    assert_eq!(color(screen, "e"), plain);
}

/// With a patch, a decoration names its file and counts in its file's
/// lines: it styles the lines the patch shows, on its side; one without a
/// path, or of a file the patch does not have, styles nothing.
#[test]
fn a_patch_s_decorations_name_their_file() {
    let patch = "\
diff --git a/a.txt b/a.txt
--- a/a.txt
+++ b/a.txt
@@ -10,2 +10,2 @@
 alpha ten
-alpha prior
+alpha fresh
diff --git a/b.txt b/b.txt
--- a/b.txt
+++ b/b.txt
@@ -20,2 +20,2 @@
 bravo twenty
-bravo stale
+bravo novel
";
    let mut props = texts("", "", Case::Patch);
    props.old = None;
    props.new = None;
    props.patch = Some(patch.into());
    props.decorations = Case::Patch;
    let mut app = start(props);
    see(&mut app, "bravo novel");
    let screen = app.screen();
    assert_eq!(color(screen, "novel"), RED);
    assert_eq!(color(screen, "stale"), GREEN);
    assert_ne!(color(screen, "bravo novel"), RED);
    assert_ne!(color(screen, "bravo twenty >> nth=1"), RED);
    assert_ne!(color(screen, "fresh"), RED);
    assert_eq!(color(screen, "alpha ten >> nth=1"), RED);
    assert_ne!(color(screen, "alpha ten >> nth=0"), RED);
}
