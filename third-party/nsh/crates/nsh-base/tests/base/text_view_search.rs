//! A `TextView`'s search matches: ranges of its plain text in UTF-16 (past
//! multi-byte letters and emoji) show a background behind their glyphs,
//! the current one's stronger, with the text's layout as it was, across a
//! line wrap too; moving the current match recolors the two it leaves and
//! enters; empty ranges, or a new text, show none.

use nsh_base::{TextView, TextViewRange, text_view};
use nsh_core::{Size, prelude::*};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

const FIRST: &str = "Il était une fois 🦀 un **crabe** qui cherchait un café, puis un autre café au bout de la très longue rue pavée.";
const SECOND: &str = "A new text with café in it.";

/// The UTF-16 ranges of `needle` in `markdown`'s plain text.
fn ranges_of(markdown: &str, needle: &str) -> Vec<TextViewRange> {
    let doc = nsh_base::text_view::Parser::new().markdown(markdown);
    let text = TextView::plain_text(doc);
    text.match_indices(needle)
        .map(|(at, m)| {
            let start = text[..at].encode_utf16().count() as u32;
            TextViewRange::new(start, start + m.encode_utf16().count() as u32)
        })
        .collect()
}

/// A button: `label`, doing `f`.
fn button(label: &'static str, f: impl Fn() + 'static) -> View {
    view().h(px(20.0)).on_press(f).child(text(label))
}

/// A text view 200 wide, its matches set by the buttons below it.
#[component]
fn Find() -> impl IntoElement {
    let markdown = signal(FIRST);
    let ranges = signal(Vec::<TextViewRange>::new());
    let current = signal(None::<u32>);
    view()
        .child(
            view().w(px(200.0)).child(
                text_view()
                    .test_id("view")
                    .markdown(move || Some(markdown.get().into()))
                    .search_matches(move || ranges.get())
                    .current_search_match(move || current.get()),
            ),
        )
        .child(button("Find café", move || {
            ranges.set(ranges_of(markdown.get_untracked(), "café"));
            current.set(Some(0));
        }))
        .child(button("Next", move || current.set(Some(1))))
        .child(button("Find wrapped", move || {
            ranges.set(ranges_of(FIRST, "au bout de la très longue rue"))
        }))
        .child(button("Clear", move || ranges.set(Vec::new())))
        .child(button("New text", move || markdown.set(SECOND)))
}

fn start() -> Headless {
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(800.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Find>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app
}

/// The background behind each place `text` reads, in order: its alpha
/// (0.25 a match, 0.55 the current one), `None` where no match shows.
fn backgrounds(screen: &nsh_testing::Screen, text: &str) -> Vec<Option<f32>> {
    (0..)
        .map_while(|n| {
            screen
                .span_style(&format!("id:view >> text:{text} >> nth={n}"))
                .ok()
        })
        .map(|style| {
            style
                .background
                .map(|b| ((b.color.0 & 0xff) as f32 / 255.0 * 100.0).round() / 100.0)
        })
        .collect()
}

/// Waits until `text`'s places show `want`.
fn wait(app: &mut Headless, text: &str, want: &[Option<f32>]) {
    app.wait_until(
        &format!("{text}: {want:?}"),
        std::time::Duration::from_secs(5),
        |screen| backgrounds(screen, text) == want,
    )
    .unwrap();
}

#[test]
fn matches_past_multi_byte_text_and_emoji_show_and_the_current_one_moves() {
    let mut app = start();
    assert_eq!(backgrounds(app.screen(), "café"), [None, None]);
    app.press("text:Find café").unwrap();
    // The first is current; the bold word and the emoji before them are
    // untouched.
    wait(&mut app, "café", &[Some(0.55), Some(0.25)]);
    assert_eq!(backgrounds(app.screen(), "crabe"), [None]);
    assert_eq!(backgrounds(app.screen(), "🦀"), [None]);
    app.press("text:Next").unwrap();
    wait(&mut app, "café", &[Some(0.25), Some(0.55)]);
}

#[test]
fn a_match_across_a_line_wrap_changes_no_layout() {
    let mut app = start();
    let before = app.screen().layout("id:view").unwrap().unwrap().bounds;
    app.press("text:Find wrapped").unwrap();
    wait(&mut app, "au bout de la très longue rue", &[Some(0.25)]);
    // Its last word too: the match is one span across the wrap.
    assert_eq!(backgrounds(app.screen(), "rue"), [Some(0.25)]);
    // The match wraps in 200 points (it is longer than a line), and the
    // view is as it was.
    assert_eq!(
        app.screen().layout("id:view").unwrap().unwrap().bounds,
        before
    );
}

#[test]
fn empty_ranges_or_a_new_text_show_no_match() {
    let mut app = start();
    app.press("text:Find café").unwrap();
    wait(&mut app, "café", &[Some(0.55), Some(0.25)]);
    app.press("text:Clear").unwrap();
    wait(&mut app, "café", &[None, None]);
    // Matches again, then a new text: the old ranges are not the new
    // text's.
    app.press("text:Find café").unwrap();
    wait(&mut app, "café", &[Some(0.55), Some(0.25)]);
    app.press("text:New text").unwrap();
    app.wait_for("text:/A new text/").unwrap();
    wait(&mut app, "café", &[None]);
}

#[component]
fn ReusedSameRange() -> impl IntoElement {
    let markdown = signal("alpha beta");
    let ranges = signal(vec![TextViewRange::new(0, 5)]);
    let version = signal(Some(SharedString::from("row-a:1")));
    view()
        .child(
            view().w(px(240.0)).child(
                text_view()
                    .test_id("view")
                    .markdown(move || Some(markdown.get().into()))
                    .search_matches(move || ranges.get())
                    .search_matches_version(move || version.get())
                    .current_search_match(Some(0)),
            ),
        )
        .child(button("Recycle with version", move || {
            markdown.set("alpha gamma");
            version.set(Some("row-b:1".into()));
        }))
        .child(button("Stream append with version", move || {
            markdown.set("alpha gamma delta");
            version.set(Some("row-b:2".into()));
        }))
        .child(button("Switch without version", move || {
            markdown.set("alpha stale");
        }))
}

#[test]
fn reused_or_streamed_document_with_same_range_keeps_highlight_when_version_advances() {
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(800.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<ReusedSameRange>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    wait(&mut app, "alpha", &[Some(0.55)]);
    app.press("text:Recycle with version").unwrap();
    app.wait_for("text:/gamma/").unwrap();
    wait(&mut app, "alpha", &[Some(0.55)]);
    app.press("text:Stream append with version").unwrap();
    app.wait_for("text:/delta/").unwrap();
    wait(&mut app, "alpha", &[Some(0.55)]);
    // Changing document without advancing version or ranges still clears stale highlights.
    app.press("text:Switch without version").unwrap();
    app.wait_for("text:/stale/").unwrap();
    wait(&mut app, "alpha", &[None]);
}

const CODE_DOC: &str = "Use `needle` here:\n\n```rust\nfn needle() {\n    let needle = 1;\n}\n```";

#[component]
fn FindInCode() -> impl IntoElement {
    let ranges = signal(Vec::<TextViewRange>::new());
    let current = signal(None::<u32>);
    view()
        .child(
            view().w(px(320.0)).child(
                text_view()
                    .test_id("view")
                    .markdown(Some(CODE_DOC.into()))
                    .search_matches(move || ranges.get())
                    .current_search_match(move || current.get()),
            ),
        )
        .child(button("Find needle", move || {
            ranges.set(ranges_of(CODE_DOC, "needle"));
            current.set(Some(0));
        }))
        .child(button("Next code", move || current.set(Some(2))))
}

#[test]
fn inline_code_and_fenced_code_blocks_draw_search_matches() {
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(800.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<FindInCode>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.press("text:Find needle").unwrap();
    wait(&mut app, "needle", &[Some(0.55), Some(0.25), Some(0.25)]);
    app.press("text:Next code").unwrap();
    wait(&mut app, "needle", &[Some(0.25), Some(0.25), Some(0.55)]);
}

#[component]
fn CustomHighlightedCode() -> impl IntoElement {
    let ranges = signal(Vec::<TextViewRange>::new());
    let current = signal(None::<u32>);
    let accent = rgb(0x112233);
    provide_context(nsh_base::text_view::CodeHighlighter::new(move |code| {
        code.code
            .match_indices("needle")
            .map(|(start, m)| {
                (
                    start..start + m.len(),
                    nsh_core::element::StyleRefinement::default().text_color(accent),
                )
            })
            .collect()
    }));
    view()
        .child(
            view().w(px(320.0)).child(
                text_view()
                    .test_id("view")
                    .markdown(Some(CODE_DOC.into()))
                    .search_matches(move || ranges.get())
                    .current_search_match(move || current.get()),
            ),
        )
        .child(button("Find needle", move || {
            ranges.set(ranges_of(CODE_DOC, "needle"));
            current.set(Some(1));
        }))
}

#[test]
fn custom_code_highlighter_is_preserved_during_search_highlighting() {
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(800.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<CustomHighlightedCode>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.press("text:Find needle").unwrap();
    wait(&mut app, "needle", &[Some(0.25), Some(0.55), Some(0.25)]);
    let screen = app.screen();
    let expected_color = rgb(0x112233);
    let highlighted_code_hits = (0..)
        .map_while(|n| {
            screen
                .span_style(&format!("id:view >> text:needle >> nth={n}"))
                .ok()
        })
        .filter(|style| style.color == expected_color.into())
        .count();
    assert_eq!(highlighted_code_hits, 2);
}

#[component]
fn MountedWithSearchMatches() -> impl IntoElement {
    let ranges = signal(ranges_of(CODE_DOC, "needle"));
    let current = signal(Some(1u32));
    view()
        .child(
            view().w(px(320.0)).child(
                text_view()
                    .test_id("view")
                    .markdown(Some(CODE_DOC.into()))
                    .search_matches(move || ranges.get())
                    .current_search_match(move || current.get()),
            ),
        )
        .child(button("Clear", move || ranges.set(Vec::new())))
        .child(button("Reapply", move || {
            ranges.set(ranges_of(CODE_DOC, "needle"));
            current.set(Some(2));
        }))
}

#[test]
fn search_matches_present_on_initial_mount_and_after_clear_highlight() {
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(800.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<MountedWithSearchMatches>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    wait(&mut app, "needle", &[Some(0.25), Some(0.55), Some(0.25)]);
    app.press("text:Clear").unwrap();
    app.wait_until(
        "cleared search highlights",
        std::time::Duration::from_secs(5),
        |screen| {
            let bgs = backgrounds(screen, "needle");
            bgs.len() == 3 && bgs.iter().all(|a| *a != Some(0.25) && *a != Some(0.55))
        },
    )
    .unwrap();
    app.press("text:Reapply").unwrap();
    wait(&mut app, "needle", &[Some(0.25), Some(0.25), Some(0.55)]);
}
