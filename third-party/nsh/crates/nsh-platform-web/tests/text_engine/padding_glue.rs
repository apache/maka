//! The synthetic word joiner of a span's horizontal padding glues the
//! padding to its text for line breaking, but is no content: the DOM runs
//! and a copy or search in the page never hold it, while hit offsets stay
//! in the laid-out text that counts it.

use nsh_core::{
    Affinity, AttributedText, EllipsizeMode, EventMask, Points, ResolvedTextStyle, Size,
    TextEngine, TextLayout, TextLink, TextPosition, geometry::point,
};

use crate::text::{WebLayout, WebTextEngine};

/// `word` between the empty attachments and word joiners
/// `[U+FFFC][U+2060]word[U+2060][U+FFFC]` of horizontal padding.
fn padded(word: &str, padding: f32) -> AttributedText {
    let mut text = AttributedText::default();
    let style = ResolvedTextStyle::default();
    let spacer = Size::new(Points(padding), Points::ZERO);
    text.push_attachment(spacer, style);
    text.push("\u{2060}", style);
    text.push(word, style);
    text.push("\u{2060}", style);
    text.push_attachment(spacer, style);
    text
}

fn layout(engine: &WebTextEngine, text: &AttributedText, width: Option<f32>) -> TextLayout {
    let prepared = engine.prepare(text);
    let measured = engine.measure(&prepared, width.map(Points));
    let size = Size::new(width.map_or(measured.width, Points), measured.height);
    engine.layout(&prepared, size)
}

fn runs(layout: &TextLayout) -> String {
    layout
        .downcast::<WebLayout>()
        .unwrap()
        .runs
        .iter()
        .map(|run| run.text.as_str())
        .collect()
}

fn char_width(engine: &WebTextEngine) -> f32 {
    let mut text = AttributedText::default();
    text.push("x", ResolvedTextStyle::default());
    engine.measure(&engine.prepare(&text), None).width.0
}

#[test]
fn synthetic_padding_glue_stays_out_of_the_dom_runs() {
    let engine = WebTextEngine::default();
    let layout = layout(&engine, &padded("abc", 14.0), None);
    let layout = layout.downcast::<WebLayout>().unwrap();
    assert_eq!(layout.runs.len(), 1);
    assert_eq!(layout.runs[0].text, "abc");
    // "abc" starts at offset 2, after the leading placeholder and glue.
    assert_eq!(layout.runs[0].start, Some(2));
    assert!((layout.runs[0].x - 14.0).abs() < 0.01, "{:?}", layout.runs);
}

#[test]
fn hit_caret_and_range_offsets_stay_in_the_laid_out_text() {
    let engine = WebTextEngine::default();
    let width = char_width(&engine);
    let padding = 14.0;
    let text = padded("abc", padding);
    let layout = layout(&engine, &text, None);
    // Offsets: U+FFFC 0, glue 1, "abc" 2..5, glue 5, U+FFFC 6.
    let caret = |offset| {
        engine
            .caret_rect(&layout, TextPosition::new(offset, Affinity::Downstream))
            .expect("lines")
            .origin
            .x
            .0
    };
    assert!((caret(2) - padding).abs() < 0.01);
    assert!((caret(5) - (padding + 3.0 * width)).abs() < 0.01);
    let hit = engine.hit_test(&layout, point(Points(padding + width * 0.75), Points(1.0)));
    assert_eq!(hit.offset, 3);
    let mut selected = Vec::new();
    engine.range_rects(&layout, 2..5, &mut selected);
    assert_eq!(selected.len(), 1);
    assert!((selected[0].origin.x.0 - padding).abs() < 0.01);
    assert!((selected[0].size.width.0 - 3.0 * width).abs() < 0.01);
}

#[test]
fn a_users_own_word_joiner_stays_in_the_dom() {
    let engine = WebTextEngine::default();
    let layout = layout(&engine, &padded("a\u{2060}b", 12.0), None);
    assert_eq!(runs(&layout), "a\u{2060}b");
}

#[test]
fn a_links_parts_align_with_the_drawn_characters() {
    let engine = WebTextEngine::default();
    let mut text = padded("link", 10.0);
    text.links.push(TextLink {
        start: 0,
        end: text.len_utf16(),
        node: 2,
        events: EventMask::default(),
        focus_stop: false,
    });
    let layout = layout(&engine, &text, None);
    let layout = layout.downcast::<WebLayout>().unwrap();
    assert_eq!(layout.runs.len(), 1);
    assert_eq!(layout.runs[0].text, "link");
    assert_eq!(layout.runs[0].links, [(0, 4, 0)]);
}

/// RTL slicing and merging do not put the zero-width glue in a run, and a
/// hit inside the drawn word still lands in its laid-out offsets.
#[test]
fn bidi_runs_strip_glue_and_hit_the_drawn_text() {
    let engine = WebTextEngine::default();
    let width = char_width(&engine);
    let mut text = padded("עברית", 10.0);
    text.rtl = true;
    let layout = layout(&engine, &text, None);
    let web = layout.downcast::<WebLayout>().unwrap();
    assert_eq!(
        web.runs.iter().map(|r| r.text.as_str()).collect::<String>(),
        "עברית"
    );
    for run in &web.runs {
        let start = run.start.expect("text run");
        let end = start + run.text.encode_utf16().count() as u32;
        assert!(2 <= start && end <= 7, "{start}..{end}");
        let x = run.x + run.text.chars().count() as f32 * width / 2.0;
        let hit = engine.hit_test(&layout, point(Points(x), Points(run.y + 1.0)));
        assert!(
            (start..=end).contains(&hit.offset),
            "hit {} outside {start}..={end}",
            hit.offset
        );
    }
}

/// Clamping and link slicing see only the drawn characters too: no glue or
/// link slice points outside its run, and the ellipsis is no link's.
#[test]
fn clamped_padding_strips_glue_and_keeps_link_slices_valid() {
    let engine = WebTextEngine::default();
    let width = char_width(&engine);
    let mut text = padded("abcdef", 10.0);
    text.max_lines = 1;
    text.ellipsize = EllipsizeMode::Tail;
    text.links.push(TextLink {
        start: 0,
        end: text.len_utf16(),
        node: 2,
        events: EventMask::default(),
        focus_stop: false,
    });
    let layout = layout(&engine, &text, Some(10.0 + 3.0 * width));
    let web = layout.downcast::<WebLayout>().unwrap();
    let shown: String = web.runs.iter().map(|r| r.text.as_str()).collect();
    assert!(shown.ends_with('…'), "{shown:?}");
    assert!(!shown.contains('\u{2060}'), "{shown:?}");
    for run in &web.runs {
        for &(from, to, _) in &run.links {
            let linked = &run.text[from as usize..to as usize];
            assert!(!linked.contains('…'), "{linked:?}");
        }
    }
}

/// A long text edited before a word joiner can turn that joiner into
/// padding glue. Reused atoms are compared with a fresh prepare so the edit
/// path cannot keep or invent the wrong identity.
#[test]
fn edit_reuse_rechecks_which_word_joiner_is_padding_glue() {
    let engine = WebTextEngine::default();
    let style = ResolvedTextStyle::default();
    let with_spacer = |spacer| {
        let mut text = AttributedText::default();
        text.push(&"a ".repeat(600), style);
        if spacer {
            text.push_attachment(Size::new(Points(4.0), Points::ZERO), style);
        }
        text.push("\u{2060}word", style);
        text.push(&" b".repeat(600), style);
        text
    };
    let before = with_spacer(false);
    assert!(runs(&layout(&engine, &before, None)).contains('\u{2060}'));
    let after = with_spacer(true);
    let edited = engine.prepare(&after);
    assert!(edited.is_edit());
    let fresh = WebTextEngine::default().prepare(&after);
    assert_eq!(edited.atoms_debug(), fresh.atoms_debug());
    let measured = engine.measure(&edited, None);
    let laid = engine.layout(&edited, measured);
    assert!(!runs(&laid).contains('\u{2060}'));
}

/// In a box too narrow for even the leading padding and first letter, the
/// line still keeps them together: splitting must not fall back to a cut
/// that leaves a first or last line of padding alone.
#[test]
fn narrow_lines_have_no_orphan_padding() {
    let engine = WebTextEngine::default();
    let width = char_width(&engine);
    let padding = 16.0;
    let text = padded("foo", padding);
    let layout = layout(&engine, &text, Some(padding + width - 1.0));
    let lines = engine.lines(&layout);
    assert!(lines.len() > 1, "{lines:?}");
    // The first line reaches past the first letter (offset 2, so its end
    // is 3), and every line holds at least one of the letters at 2..5.
    assert_eq!(lines[0].end, 3, "{lines:?}");
    assert!(
        lines.iter().all(|line| line.start < 5 && line.end > 2),
        "{lines:?}"
    );
}
