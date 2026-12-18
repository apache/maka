//! Batched width measurement in [`WebTextEngine`]: uncached words, CJK
//! characters, figure parts, multi-style spans and wide-word clusters cross
//! FFI once per pass instead of once per token.

use nsh_core::{
    AttributedText, FontFeatureSettings, FontVariant, Points, ResolvedTextStyle, TextEngine as _,
    TextSpan,
};

use crate::{ffi, text::WebTextEngine};

fn plain(text: &str) -> AttributedText {
    let units = text.encode_utf16().count() as u32;
    AttributedText {
        text: text.to_owned(),
        spans: vec![TextSpan {
            start: 0,
            end: units,
            style: ResolvedTextStyle::default(),
        }],
        ..Default::default()
    }
}

#[test]
fn cjk_and_english_paragraphs_measure_in_one_batch_call() {
    let engine = WebTextEngine::default();
    let cjk: String = (0..500)
        .map(|i| char::from_u32(0x4e00 + i).unwrap())
        .collect();

    ffi::reset_measure_counts();
    let p = engine.prepare(&plain(&cjk));
    let (singles, batches, items) = ffi::measure_counts();
    assert_eq!(singles, 0, "expected no per-character FFI calls");
    assert_eq!(batches, 1, "expected one batch FFI call for 500 CJK chars");
    assert_eq!(items, 500);
    let size = engine.measure(&p, Some(Points(200.0)));
    assert!(size.width.0 > 0.0 && size.height.0 > 0.0);

    // Re-preparing with the same characters hits the cache with zero FFI calls.
    let reversed: String = cjk.chars().rev().collect();
    ffi::reset_measure_counts();
    let p2 = engine.prepare(&plain(&reversed));
    assert_eq!(ffi::measure_counts(), (0, 0, 0));
    assert_eq!(engine.measure(&p2, Some(Points(200.0))), size);

    // Uncached English words also measure in one batch call.
    let words: String = (0..300)
        .map(|i| format!("word{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    ffi::reset_measure_counts();
    let _ = engine.prepare(&plain(&words));
    let (singles, batches, items) = ffi::measure_counts();
    assert_eq!(singles, 0);
    assert_eq!(batches, 1);
    assert_eq!(items, 301); // 300 distinct words + 1 space atom
}

#[test]
fn single_uncached_token_uses_single_call_without_batch_overhead() {
    let engine = WebTextEngine::default();
    ffi::reset_measure_counts();
    let _ = engine.prepare(&plain("Submit"));
    assert_eq!(ffi::measure_counts(), (1, 0, 0));
}

#[test]
fn multi_style_spans_figures_and_wide_words_batch_equivalently() {
    let engine = WebTextEngine::default();
    let style_a = ResolvedTextStyle {
        font_size: Points(14.0),
        ..Default::default()
    };
    let style_b = ResolvedTextStyle {
        font_size: Points(16.0),
        font_weight: 700,
        font_variant: FontVariant(FontVariant::TABULAR_NUMS),
        letter_spacing: Points(1.5),
        ..Default::default()
    };
    let style_c = ResolvedTextStyle {
        font_size: Points(18.0),
        font_feature_settings: FontFeatureSettings::parse("\"tnum\" 1").unwrap(),
        ..Default::default()
    };

    let part_a = "中文段落 alpha beta ";
    let part_b = "$1,234.56 -98.7% ";
    let part_c = "features 111.11";
    let full = format!("{part_a}{part_b}{part_c}");
    let len_a = part_a.encode_utf16().count() as u32;
    let len_b = part_b.encode_utf16().count() as u32;
    let len_c = part_c.encode_utf16().count() as u32;

    let text = AttributedText {
        text: full,
        spans: vec![
            TextSpan {
                start: 0,
                end: len_a,
                style: style_a,
            },
            TextSpan {
                start: len_a,
                end: len_a + len_b,
                style: style_b,
            },
            TextSpan {
                start: len_a + len_b,
                end: len_a + len_b + len_c,
                style: style_c,
            },
        ],
        ..Default::default()
    };

    ffi::reset_measure_counts();
    let prepared = engine.prepare(&text);
    let (singles, batches, items) = ffi::measure_counts();
    assert_eq!(singles, 0);
    assert_eq!(batches, 1);
    assert!(items > 10);

    let size_batched = engine.measure(&prepared, Some(Points(180.0)));
    // Second prepare uses the populated cache and must produce identical geometry.
    ffi::reset_measure_counts();
    let cached = engine.prepare(&text);
    assert_eq!(ffi::measure_counts(), (0, 0, 0));
    assert_eq!(engine.measure(&cached, Some(Points(180.0))), size_batched);

    // Wide unbroken token splits into clusters and batches all uncached clusters in 1 FFI call.
    let wide = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let wide_engine = WebTextEngine::default();
    let p_wide = wide_engine.prepare(&plain(wide));
    ffi::reset_measure_counts();
    let wide_size = wide_engine.measure(&p_wide, Some(Points(60.0)));
    let (singles, batches, items) = ffi::measure_counts();
    assert_eq!(singles, 0);
    assert_eq!(batches, 1);
    assert_eq!(items, wide.len());
    assert!(wide_size.height.0 > 20.0);
}

#[test]
fn cache_eviction_boundary_never_drops_in_flight_figure_parts() {
    let engine = WebTextEngine::default();
    // Fill cache past MAX_CACHED_WIDTHS (20_000) so the next prepare triggers eviction.
    let big: String = (0..20_050)
        .map(|i| format!("tok{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let _ = engine.prepare(&plain(&big));

    // Seed part of a figure into the cache? Eviction happens before Pass 1, so
    // preparing a figure right past the limit must measure cleanly without panicking.
    let p = engine.prepare(&plain("12,345.67 + 89.01%"));
    let size = engine.measure(&p, None);
    assert!(size.width.0 > 0.0);
}

#[test]
fn spans_with_identical_font_metrics_deduplicate_tokens_across_spans() {
    let engine = WebTextEngine::default();
    let style = ResolvedTextStyle {
        font_size: Points(16.0),
        ..Default::default()
    };
    // Two spans differing only in color share the exact same font/numeric/features key.
    let colored = ResolvedTextStyle {
        color: nsh_core::Color::rgba(255, 0, 0, 255),
        ..style
    };

    let text = AttributedText {
        text: "same token same token".to_owned(),
        spans: vec![
            TextSpan {
                start: 0,
                end: 11,
                style,
            },
            TextSpan {
                start: 11,
                end: 21,
                style: colored,
            },
        ],
        ..Default::default()
    };

    ffi::reset_measure_counts();
    let _ = engine.prepare(&text);
    // Only 3 distinct tokens ("same", " ", "token"), not 6 across the two spans.
    assert_eq!(ffi::measure_counts(), (0, 1, 3));
}
