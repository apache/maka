//! Mixed-direction paragraphs draw their styled runs in visual order, and
//! hit testing uses those same positions.

use std::ops::Range;

use nsh_core::{
    Affinity, AttributedText, EllipsizeMode, Points, ResolvedTextStyle, Size, TextEngine,
    TextLayout, TextPosition, geometry::point,
};

use crate::text::{WebLayout, WebTextEngine};

fn layout(parts: &[&str], rtl: bool) -> (WebTextEngine, TextLayout) {
    layout_at(parts, rtl, None)
}

fn layout_at(parts: &[&str], rtl: bool, max_width: Option<f32>) -> (WebTextEngine, TextLayout) {
    let mut text = AttributedText {
        rtl,
        ..AttributedText::default()
    };
    for (i, part) in parts.iter().enumerate() {
        text.push(
            part,
            ResolvedTextStyle {
                font_size: Points(if i == 1 { 20.0 } else { 16.0 }),
                ..ResolvedTextStyle::default()
            },
        );
    }
    let engine = WebTextEngine::default();
    let prepared = engine.prepare(&text);
    let size = engine.measure(&prepared, max_width.map(Points));
    let layout = engine.layout(&prepared, size);
    (engine, layout)
}

fn drawn_runs(layout: &TextLayout) -> Vec<(String, f32, f32, f32, Range<u32>)> {
    let layout = layout.downcast::<WebLayout>().unwrap();
    layout
        .runs
        .iter()
        .map(|run| {
            let start = run.start.unwrap_or(0);
            let font = &layout.styles[run.style as usize].font;
            let width = run.text.chars().count() as f32 * (8.0 + (font.len() % 3) as f32);
            (
                run.text.clone(),
                run.x,
                run.y,
                width,
                start..start + run.text.encode_utf16().count() as u32,
            )
        })
        .collect()
}

fn runs(layout: &TextLayout) -> Vec<(f32, Range<u32>)> {
    drawn_runs(layout)
        .into_iter()
        .map(|(_, x, _, _, range)| (x, range))
        .collect()
}

fn assert_hits_own_run(engine: &WebTextEngine, layout: &TextLayout) {
    for (text, x, y, width, range) in drawn_runs(layout) {
        // The measurement stub gives bidi controls a width; the DOM does not.
        if text.contains('…')
            || text.chars().any(|c| {
                matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
            })
        {
            continue;
        }
        let at = x + width / 2.0;
        let hit = engine.hit_test(layout, point(Points(at), Points(y + 1.0)));
        assert!(
            range.start <= hit.offset && hit.offset <= range.end,
            "point at x={at} hit offset {}, expected {range:?}",
            hit.offset
        );
    }
}

#[test]
fn rtl_paragraph_places_an_ltr_run_in_visual_order() {
    let (engine, layout) = layout(&["مرحبا ", "NSH 2026", " عالم"], true);
    let runs = runs(&layout);
    assert_eq!(runs.len(), 3);
    assert!(runs[2].0 < runs[1].0 && runs[1].0 < runs[0].0, "{runs:?}");
    assert_hits_own_run(&engine, &layout);
}

#[test]
fn ltr_paragraph_places_an_rtl_run_in_visual_order() {
    let (engine, layout) = layout(
        &[
            "Hello \u{2067}",
            "עברית \u{2066}",
            "NSH",
            "\u{2069} עולם",
            "\u{2069}",
        ],
        false,
    );
    let runs = runs(&layout);
    assert_eq!(runs.len(), 5, "{runs:?}");
    assert!(
        runs[0].0 < runs[3].0
            && runs[3].0 < runs[2].0
            && runs[2].0 < runs[1].0
            && runs[1].0 < runs[4].0,
        "{runs:?}"
    );
    assert_hits_own_run(&engine, &layout);
}

#[test]
fn wrapped_mixed_paragraph_reorders_each_line_independently() {
    let (engine, layout) = layout_at(&["مرحبا ", "NSH", " 2026 عالم"], true, Some(120.0));
    assert_eq!(engine.lines(&layout).len(), 2);
    let runs = drawn_runs(&layout);
    assert_eq!(
        runs.iter().map(|r| (r.0.as_str(), r.2)).collect::<Vec<_>>(),
        [
            ("مرحبا ", 0.0),
            ("NSH", 0.0),
            ("2026", 16.0),
            (" عالم", 16.0)
        ]
    );
    assert!(runs[1].1 < runs[0].1, "{runs:?}");
    assert!(runs[3].1 < runs[2].1, "{runs:?}");
    assert_hits_own_run(&engine, &layout);
}

#[test]
fn pure_ltr_layout_is_unchanged() {
    let (_, layout) = layout(&["plain ", "text"], false);
    assert_eq!(
        drawn_runs(&layout),
        [
            ("plain ".to_owned(), 0.0, 0.0, 60.0, 0..6),
            ("text".to_owned(), 60.0, 0.0, 40.0, 6..10),
        ]
    );
}

#[test]
fn pure_rtl_layout_is_unchanged() {
    let (_, layout) = layout(&["אב גד"], true);
    assert_eq!(
        drawn_runs(&layout),
        [("אב גד".to_owned(), 0.0, 0.0, 50.0, 0..5)]
    );
}

/// The run that holds `text`.
fn run_at(runs: &[(String, f32, f32, f32, Range<u32>)], text: &str) -> (f32, f32) {
    let (_, x, y, _, _) = runs
        .iter()
        .find(|run| run.0.contains(text))
        .unwrap_or_else(|| panic!("no run holds {text:?}: {runs:?}"));
    (*x, *y)
}

fn assert_rtl_run_edges(parts: &[&str], text: &str, max_width: f32) {
    let (engine, layout) = layout_at(parts, false, Some(max_width));
    let (_, x, y, width, range) = drawn_runs(&layout)
        .into_iter()
        .find(|run| run.0.contains(text))
        .unwrap_or_else(|| panic!("no run holds {text:?}"));

    let left = engine.hit_test(&layout, point(Points(x + 0.01), Points(y + 1.0)));
    assert_eq!(left.offset, range.end, "left edge of {text:?}");

    let start = engine
        .caret_rect(
            &layout,
            TextPosition::new(range.start, Affinity::Downstream),
        )
        .unwrap();
    let end = engine
        .caret_rect(&layout, TextPosition::new(range.end, Affinity::Upstream))
        .unwrap();
    assert!(
        (start.origin.x.0 - (x + width)).abs() < 0.01,
        "start caret of {text:?}: {} != {}",
        start.origin.x.0,
        x + width
    );
    assert!(
        (end.origin.x.0 - x).abs() < 0.01,
        "end caret of {text:?}: {} != {x}",
        end.origin.x.0
    );

    let mut selected = Vec::new();
    engine.range_rects(&layout, range, &mut selected);
    assert_eq!(selected.len(), 1);
    assert!((selected[0].origin.x.0 - x).abs() < 0.01);
    assert!((selected[0].size.width.0 - width).abs() < 0.01);
}

#[test]
fn odd_level_runs_hit_from_their_right_edge() {
    assert_rtl_run_edges(&["\u{202E}abc ", "def ", "gh\u{202C}"], "def", 75.0);
    assert_rtl_run_edges(&["\u{2067}abc ", "2026", " אב\u{2069}"], "אב", 85.0);
}

#[test]
fn an_override_spanning_a_wrap_keeps_its_direction_on_the_next_line() {
    let (engine, layout) = layout_at(&["\u{202E}abc ", "def ", "gh\u{202C}"], false, Some(75.0));
    assert_eq!(engine.lines(&layout).len(), 2);
    let runs = drawn_runs(&layout);
    let def = run_at(&runs, "def");
    let gh = run_at(&runs, "gh");
    assert!(gh.0 < def.0, "{runs:?}");
    assert_hits_own_run(&engine, &layout);
}

#[test]
fn an_override_run_is_shaped_right_to_left_by_the_dom() {
    let (_, layout) = layout(&["\u{202E}abc def\u{202C}"], false);
    let layout = layout.downcast::<WebLayout>().unwrap();
    let run = layout
        .runs
        .iter()
        .find(|run| run.text == "abc def")
        .expect("the override's Latin run");
    assert!(run.rtl);
}

#[test]
fn an_isolate_spanning_a_wrap_keeps_its_direction_on_the_next_line() {
    let (engine, layout) = layout_at(&["\u{2067}abc ", "2026", " אב\u{2069}"], false, Some(85.0));
    assert_eq!(engine.lines(&layout).len(), 2);
    let runs = drawn_runs(&layout);
    let number = run_at(&runs, "2026");
    let hebrew = run_at(&runs, "אב");
    assert!(hebrew.0 < number.0, "{runs:?}");
    assert_hits_own_run(&engine, &layout);
}

#[test]
fn a_number_after_rtl_text_keeps_its_paragraph_weak_type_on_the_next_line() {
    let (engine, layout) = layout_at(&["שלום ", "2026", " אב"], false, Some(75.0));
    assert_eq!(engine.lines(&layout).len(), 2);
    let runs = drawn_runs(&layout);
    let number = run_at(&runs, "2026");
    let hebrew = run_at(&runs, "אב");
    assert!(hebrew.0 < number.0, "{runs:?}");
    assert_hits_own_run(&engine, &layout);
}

#[test]
fn an_override_spanning_into_a_clamped_line_keeps_its_direction() {
    let mut text = AttributedText {
        max_lines: 2,
        ellipsize: EllipsizeMode::Tail,
        ..AttributedText::default()
    };
    text.push("\u{202E}abc ", ResolvedTextStyle::default());
    text.push(
        "def ",
        ResolvedTextStyle {
            font_size: Points(20.0),
            ..ResolvedTextStyle::default()
        },
    );
    text.push("ghi jkl\u{202C}", ResolvedTextStyle::default());
    let engine = WebTextEngine::default();
    let prepared = engine.prepare(&text);
    let size = engine.measure(&prepared, Some(Points(75.0)));
    let layout = engine.layout(&prepared, size);
    assert_eq!(engine.lines(&layout).len(), 2);
    let runs = drawn_runs(&layout);
    let def = run_at(&runs, "def");
    let gh = run_at(&runs, "gh");
    assert!(gh.0 < def.0, "{runs:?}");
    assert_hits_own_run(&engine, &layout);
}

/// `cargo test -p nsh-platform-web --release --test text_engine -- --ignored --nocapture`
#[test]
#[ignore = "a benchmark: prints paragraph layout timings"]
fn paragraph_layout_timings() {
    use std::time::Instant;

    fn layout(s: &str, rounds: usize) -> f64 {
        let mut times: Vec<_> = (0..rounds)
            .map(|_| {
                let mut text = AttributedText::default();
                text.push(s, ResolvedTextStyle::default());
                let engine = WebTextEngine::default();
                let prepared = engine.prepare(&text);
                let width = Points(600.0);
                let start = Instant::now();
                let size = engine.measure(&prepared, Some(width));
                let _ = engine.first_baseline(&prepared, width);
                let _ = engine.layout(&prepared, Size::new(width, size.height));
                start.elapsed()
            })
            .collect();
        times.sort();
        times[times.len() / 2].as_secs_f64() * 1000.0
    }

    let mixed = "Hello \u{2067}עברית ועוד 2026\u{2069} world, price 1,234.56. ".repeat(100);
    let ltr = "The quick brown fox jumps over the lazy dog. ".repeat(100);
    println!(
        "mixed {} chars: {:.3} ms",
        mixed.chars().count(),
        layout(&mixed, 51)
    );
    println!(
        "ltr {} chars: {:.3} ms",
        ltr.chars().count(),
        layout(&ltr, 51)
    );
}

#[test]
fn numbers_inside_rtl_text_keep_their_digit_order() {
    let (engine, layout) = layout(&["مرحبا ", "2026", " عالم"], true);
    let runs = drawn_runs(&layout);
    assert_eq!(runs[1].0, "2026");
    assert!(runs[2].1 < runs[1].1 && runs[1].1 < runs[0].1, "{runs:?}");
    for (i, expected) in (6..10).enumerate() {
        let hit = engine.hit_test(
            &layout,
            point(Points(runs[1].1 + 1.0 + i as f32 * 10.0), Points(1.0)),
        );
        assert_eq!(hit.offset, expected);
    }
}
