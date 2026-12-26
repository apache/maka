//! A word whose style changes inside it (a highlighted or bold part) wraps
//! as it does in one style: the line never breaks where the style changes,
//! as on the native backends and in a browser's own layout.

use nsh_core::{
    AttachmentAlignments, AttributedText, Color, Points, ResolvedTextStyle, Size, TextEngine,
    TextOptions,
};

use crate::text::WebTextEngine;

/// Another color: the same font, so the same widths.
fn marked() -> ResolvedTextStyle {
    ResolvedTextStyle {
        color: Color(0xff00_00ff),
        ..ResolvedTextStyle::default()
    }
}

/// `s` with its characters `from..to` (counted in chars) marked.
fn text(s: &str, mark: Option<(usize, usize)>) -> AttributedText {
    let mut t = AttributedText::default();
    let byte = |c: usize| s.char_indices().nth(c).map_or(s.len(), |(b, _)| b);
    match mark {
        Some((from, to)) => {
            let (from, to) = (byte(from), byte(to));
            t.push(&s[..from], ResolvedTextStyle::default());
            t.push(&s[from..to], marked());
            t.push(&s[to..], ResolvedTextStyle::default());
        }
        None => t.push(s, ResolvedTextStyle::default()),
    }
    t
}

/// The lines of `t` at `width` with the first line `indent` in, as UTF-16
/// ranges.
fn lines(engine: &WebTextEngine, t: &AttributedText, width: f32, indent: f32) -> Vec<(u32, u32)> {
    let options = TextOptions::default().indent(Points(indent));
    let p = engine.prepare_with(t, &AttachmentAlignments::default(), &options);
    let size = engine.measure(&p, Some(Points(width)));
    let layout = engine.layout(&p, Size::new(Points(width), size.height));
    engine
        .lines(&layout)
        .iter()
        .map(|l| (l.start, l.end))
        .collect()
}

#[test]
fn feature_changes_do_not_reuse_plain_widths() {
    let engine = WebTextEngine::default();
    let measure = |features| {
        let mut t = AttributedText::default();
        t.push(
            // Both styles must measure the same whole word, not digit pairs.
            "office",
            ResolvedTextStyle {
                font_feature_settings: features,
                ..Default::default()
            },
        );
        engine.measure(&engine.prepare(&t), None).width.0
    };
    let plain = measure(Default::default());
    let enabled = nsh_core::FontFeatureSettings::parse("\"liga\" 1").unwrap();
    assert_eq!(measure(enabled), plain + 18.0);
    assert_eq!(measure(Default::default()), plain);
    assert_eq!(measure(enabled), plain + 18.0);
}

#[test]
fn font_axes_do_not_reuse_plain_widths() {
    let engine = WebTextEngine::default();
    let measure = |axes| {
        let mut t = AttributedText::default();
        t.push(
            "office",
            ResolvedTextStyle {
                font_variation_settings: axes,
                ..Default::default()
            },
        );
        engine.measure(&engine.prepare(&t), None);
    };
    measure(Default::default());
    let axes = nsh_core::FontVariationSettings::parse("'wdth' 75").unwrap();
    crate::ffi::reset_measure_counts();
    measure(axes);
    assert_eq!(crate::ffi::measure_counts(), (1, 0, 0));
    measure(axes);
    measure(Default::default());
    assert_eq!(crate::ffi::measure_counts(), (1, 0, 0));
}

/// The width of one character (the stub measures them all alike).
fn char_width(engine: &WebTextEngine) -> f32 {
    engine
        .measure(&engine.prepare(&text("x", None)), None)
        .width
        .0
}

#[test]
fn a_highlighted_part_of_a_word_does_not_end_a_line() {
    let engine = WebTextEngine::default();
    let w = char_width(&engine);
    // "unbounded re" fits on the first line; "rebounded" with "re" marked
    // moves to the next line whole, marked to the end of the word or from
    // the space before it as well.
    let s = "unbounded rebounded";
    let plain = lines(&engine, &text(s, None), 12.0 * w, 0.0);
    assert_eq!(plain.len(), 2);
    assert_eq!(plain[1], (10, 19));
    for mark in [(10, 12), (10, 19), (9, 12), (12, 19)] {
        let t = text(s, Some(mark));
        assert_eq!(lines(&engine, &t, 12.0 * w, 0.0), plain, "{mark:?}");
    }
}

/// Marking any part of a text leaves its lines as they are in one style,
/// at every width, with and without an indent: Latin words, hyphens, CJK
/// text broken per character, punctuation, a no-break space and words
/// wider than a line.
#[test]
fn marking_any_part_keeps_the_lines_of_one_style() {
    let engine = WebTextEngine::default();
    let w = char_width(&engine);
    for s in [
        "unbounded rebounded words",
        "Hohenzollern-Sigmaringen and co-op",
        "中文文本按字断行，不在标点前。",
        "期待v2.1的版本 (beta) 发布",
        "Total:\u{a0}$660 due",
        "Incomprehensibilities",
    ] {
        let n = s.chars().count();
        for (width, indent) in (1..=n).flat_map(|width| [(width, 0.0), (width, 3.0 * w)]) {
            let width = width as f32 * w;
            let plain = lines(&engine, &text(s, None), width, indent);
            for from in 0..n {
                for to in from + 1..=n.min(from + 3) {
                    assert_eq!(
                        lines(&engine, &text(s, Some((from, to))), width, indent),
                        plain,
                        "{s:?} marked {from}..{to} at {width}, {indent} in"
                    );
                }
            }
        }
    }
}
