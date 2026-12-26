//! Cursive scripts cut into styled runs keep their joined shaping via edge
//! `Run::join` flags while `Run::text`, `Run::start`, link slices, carets,
//! hit testing and range boxes remain in clean `AttributedText` offsets.

use nsh_core::{
    Affinity, AttributedText, Color, EllipsizeMode, EventMask, Points, ResolvedTextStyle, Size,
    TextEngine, TextLayout, TextLink, TextPosition, geometry::point,
};

use crate::text::{JOIN_END, JOIN_START, WebLayout, WebTextEngine};

struct CursiveShapingGuard;

impl CursiveShapingGuard {
    fn new() -> Self {
        crate::ffi::CURSIVE_SHAPING.set(true);
        Self
    }
}

impl Drop for CursiveShapingGuard {
    fn drop(&mut self) {
        crate::ffi::CURSIVE_SHAPING.set(false);
    }
}

fn color(rgba: u32) -> ResolvedTextStyle {
    ResolvedTextStyle {
        color: Color(rgba),
        ..ResolvedTextStyle::default()
    }
}

fn styled_rtl(parts: &[(&str, u32)]) -> AttributedText {
    let mut t = AttributedText {
        rtl: true,
        ..AttributedText::default()
    };
    for &(s, c) in parts {
        t.push(s, color(c));
    }
    t
}

fn lay(
    engine: &WebTextEngine,
    t: &AttributedText,
    max_width: Option<f32>,
) -> (Size<Points>, TextLayout) {
    let p = engine.prepare(t);
    let measured = engine.measure(&p, max_width.map(Points));
    let size = Size::new(max_width.map_or(measured.width, Points), measured.height);
    let layout = engine.layout(&p, size);
    (measured, layout)
}

#[test]
fn styled_arabic_runs_join_across_dual_boundaries_with_clean_text_and_exact_geometry() {
    let _guard = CursiveShapingGuard::new();
    let engine = WebTextEngine::default();

    // Whole `"القطار"` in one style.
    let whole_text = styled_rtl(&[("القطار", 0x1111_11ff)]);
    let (whole_size, whole_layout) = lay(&engine, &whole_text, None);
    let whole_web = whole_layout.downcast::<WebLayout>().unwrap();
    assert_eq!(whole_web.runs.len(), 1);
    assert_eq!(whole_web.runs[0].text, "القطار");
    assert_eq!(whole_web.runs[0].join, 0);

    // Split `"ال"` + `"قطار"` (`D | D`): joins across the style boundary.
    let split_text = styled_rtl(&[("ال", 0x1111_11ff), ("قطار", 0xdc26_26ff)]);
    let (split_size, split_layout) = lay(&engine, &split_text, None);
    let split_web = split_layout.downcast::<WebLayout>().unwrap();
    assert_eq!(split_size, whole_size);
    assert_eq!(
        split_web
            .runs
            .iter()
            .map(|r| (r.text.as_str(), r.start, r.join, r.rtl))
            .collect::<Vec<_>>(),
        [
            ("ال", Some(0), JOIN_END, true),
            ("قطار", Some(2), JOIN_START, true),
        ]
    );
    assert!(!split_web.runs.iter().any(|r| r.text.contains('\u{200d}')));

    // Letter-by-letter typewriter styles (`ا`, `ل`, `ق`, `ط`, `ا`, `ر`).
    let letters_text = styled_rtl(&[
        ("ا", 0x1000_00ff),
        ("ل", 0x2000_00ff),
        ("ق", 0x3000_00ff),
        ("ط", 0x4000_00ff),
        ("ا", 0x5000_00ff),
        ("ر", 0x6000_00ff),
    ]);
    let (letters_size, letters_layout) = lay(&engine, &letters_text, None);
    let letters_web = letters_layout.downcast::<WebLayout>().unwrap();
    assert_eq!(letters_size, whole_size);
    assert_eq!(
        letters_web
            .runs
            .iter()
            .map(|r| (r.text.as_str(), r.start, r.join))
            .collect::<Vec<_>>(),
        [
            ("ا", Some(0), 0),
            ("ل", Some(1), JOIN_END),
            ("ق", Some(2), JOIN_START | JOIN_END),
            ("ط", Some(3), JOIN_START | JOIN_END),
            ("ا", Some(4), JOIN_START),
            ("ر", Some(5), 0),
        ]
    );

    // Every caret offset 0..=6, hit point, and selection range box matches whole `"القطار"`.
    for other in [&split_layout, &letters_layout] {
        for offset in 0..=6 {
            for affinity in [Affinity::Downstream, Affinity::Upstream] {
                let want = engine
                    .caret_rect(&whole_layout, TextPosition::new(offset, affinity))
                    .unwrap();
                let got = engine
                    .caret_rect(other, TextPosition::new(offset, affinity))
                    .unwrap();
                assert!(
                    (got.origin.x.0 - want.origin.x.0).abs() < 0.01,
                    "offset {offset} {affinity:?}: got {}, want {}",
                    got.origin.x.0,
                    want.origin.x.0
                );
            }
        }
        for step in 0..=51 {
            let p = point(Points(step as f32), Points(1.0));
            assert_eq!(
                engine.hit_test(other, p),
                engine.hit_test(&whole_layout, p),
                "hit at x={step}"
            );
        }
        for from in 0..6 {
            for to in from + 1..=6 {
                let (mut want, mut got) = (Vec::new(), Vec::new());
                engine.range_rects(&whole_layout, from..to, &mut want);
                engine.range_rects(other, from..to, &mut got);
                assert_eq!(got.len(), want.len(), "{from}..{to}");
                assert!(
                    (got[0].origin.x.0 - want[0].origin.x.0).abs() < 0.01
                        && (got[0].size.width.0 - want[0].size.width.0).abs() < 0.01,
                    "{from}..{to}: got {got:?}, want {want:?}"
                );
            }
        }
    }
}

#[test]
fn right_joining_alef_and_persian_zwnj_do_not_falsely_join() {
    let _guard = CursiveShapingGuard::new();
    let engine = WebTextEngine::default();

    // `ا|لقطار`: `ا` is Right_Joining (`R`), so neither side gets a synthetic joiner.
    let whole = lay(&engine, &styled_rtl(&[("القطار", 0x1111_11ff)]), None);
    let after_alef = styled_rtl(&[("ا", 0x1111_11ff), ("لقطار", 0xdc26_26ff)]);
    let (size, layout) = lay(&engine, &after_alef, None);
    assert_eq!(size, whole.0);
    let web = layout.downcast::<WebLayout>().unwrap();
    assert_eq!(web.runs[0].join, 0);
    assert_eq!(web.runs[1].join, 0);

    // Persian `می‌روم` with U+200C ZWNJ at the span boundary stays unjoined.
    let persian = styled_rtl(&[("می\u{200C}", 0x1111_11ff), ("روم", 0xdc26_26ff)]);
    let (_, persian_layout) = lay(&engine, &persian, None);
    let persian_web = persian_layout.downcast::<WebLayout>().unwrap();
    assert_eq!(persian_web.runs[0].join, 0);
    assert_eq!(persian_web.runs[1].join, 0);

    // Transparent harakat across the boundary (`الَ` + `قطار`) still joins.
    let vocalized = styled_rtl(&[("ال\u{064E}", 0x1111_11ff), ("قطار", 0xdc26_26ff)]);
    let (_, voc_layout) = lay(&engine, &vocalized, None);
    let voc_web = voc_layout.downcast::<WebLayout>().unwrap();
    assert_eq!(voc_web.runs[0].join, JOIN_END);
    assert_eq!(voc_web.runs[1].join, JOIN_START);
}

#[test]
fn wide_word_wrapping_merges_same_style_clusters_without_internal_or_line_break_joiners() {
    let _guard = CursiveShapingGuard::new();
    let engine = WebTextEngine::default();

    // One-style `"القطار"` forced to wrap across lines: split clusters on the
    // same line merge back into one clean `Run` with `join == 0` (no internal
    // joiners, and line-break edges drop their joiners).
    let single = styled_rtl(&[("القطار", 0x1111_11ff)]);
    let (_, layout) = lay(&engine, &single, Some(28.0));
    let web = layout.downcast::<WebLayout>().unwrap();
    assert!(engine.lines(&layout).len() >= 2);
    for run in &web.runs {
        assert_eq!(run.join, 0, "wrapped single-style run kept joiner: {run:?}");
        assert!(!run.text.contains('\u{200d}'));
    }
    assert_eq!(
        web.runs.iter().map(|r| r.text.as_str()).collect::<String>(),
        "القطار"
    );
}

#[test]
fn links_and_padding_spacers_align_with_clean_characters() {
    let _guard = CursiveShapingGuard::new();
    let engine = WebTextEngine::default();

    // A link covering `"قط"` inside `"قطار"` (`JOIN_START`) keeps clean UTF-16 slice `(0, 2, 0)`.
    let mut linked = styled_rtl(&[("ال", 0x1111_11ff), ("قطار", 0xdc26_26ff)]);
    linked.links.push(TextLink {
        start: 2,
        end: 4,
        node: 7,
        events: EventMask::default(),
        focus_stop: true,
    });
    let (_, layout) = lay(&engine, &linked, None);
    let web = layout.downcast::<WebLayout>().unwrap();
    assert_eq!(web.runs[1].text, "قطار");
    assert_eq!(web.runs[1].join, JOIN_START);
    assert_eq!(web.runs[1].links, [(0, 2, 0)]);

    // `[U+FFFC][U+2060]` horizontal padding around `"قطار"` prevents joining across the box.
    let mut padded = AttributedText {
        rtl: true,
        ..AttributedText::default()
    };
    let s0 = color(0x1111_11ff);
    let s1 = color(0xdc26_26ff);
    let spacer = Size::new(Points(8.0), Points::ZERO);
    padded.push("ال", s0);
    padded.push_attachment(spacer, s1);
    padded.push("\u{2060}", s1);
    padded.push("قطار", s1);
    padded.push("\u{2060}", s1);
    padded.push_attachment(spacer, s1);
    let (_, padded_layout) = lay(&engine, &padded, None);
    let padded_web = padded_layout.downcast::<WebLayout>().unwrap();
    assert_eq!(
        padded_web
            .runs
            .iter()
            .map(|r| (r.text.as_str(), r.join))
            .collect::<Vec<_>>(),
        [("ال", 0), ("قطار", 0)]
    );
}

#[test]
fn clamping_clears_joiners_against_the_ellipsis() {
    let _guard = CursiveShapingGuard::new();
    let engine = WebTextEngine::default();

    // Tail clamp: `"ال"` + `"قطار طويل"` cut inside `"قطار"` keeps `JOIN_END` on `"ال"` and
    // `JOIN_START` on the retained prefix of `"قطار"`, while clearing `JOIN_END` before `…`.
    let mut tail = styled_rtl(&[("ال", 0x1111_11ff), ("قطار طويل", 0xdc26_26ff)]);
    tail.max_lines = 1;
    tail.ellipsize = EllipsizeMode::Tail;
    let (_, layout) = lay(&engine, &tail, Some(45.0));
    let web = layout.downcast::<WebLayout>().unwrap();
    assert_eq!(web.runs[0].text, "ال");
    assert_eq!(web.runs[0].join, JOIN_END);
    assert!(web.runs[1].text.ends_with('…'), "{:?}", web.runs);
    assert_eq!(web.runs[1].join, JOIN_START);

    // Narrower tail clamp where `"قطار"` does not fit at all: `"ال"` before `…` drops `JOIN_END`,
    // and the line never overflows the box even when unjoined `"ال"` is wider than joined `"ال‍"`.
    for box_w in [29.0, 31.0] {
        let (_, narrow) = lay(&engine, &tail, Some(box_w));
        let narrow_web = narrow.downcast::<WebLayout>().unwrap();
        for run in &narrow_web.runs {
            assert_eq!(run.join & JOIN_END, 0, "box {box_w}: {narrow_web:?}");
        }
        let line = &engine.lines(&narrow)[0];
        assert!(line.width.0 <= box_w + 0.01, "box {box_w}: {line:?}");
    }

    // Head clamp: `"…قطار"` clears `JOIN_START` right after `…`.
    let mut head = styled_rtl(&[("بداية طويلة ال", 0x1111_11ff), ("قطار", 0xdc26_26ff)]);
    head.max_lines = 1;
    head.ellipsize = EllipsizeMode::Head;
    let (_, head_layout) = lay(&engine, &head, Some(46.0));
    let head_web = head_layout.downcast::<WebLayout>().unwrap();
    let last_run = head_web.runs.last().unwrap();
    assert_eq!(last_run.join & JOIN_START, 0, "{head_web:?}");
}

#[test]
fn incremental_long_text_edits_update_boundary_join_flags_across_spans_and_marks() {
    let _guard = CursiveShapingGuard::new();
    let engine = WebTextEngine::default();
    let pad_a = "كلمة ".repeat(260);
    let pad_b = " نص".repeat(260);
    let s0 = color(0x1111_11ff);
    let s1 = color(0xdc26_26ff);
    let s2 = color(0x2563_ebff);

    // 1. Editing right after a span boundary (`"ال"` | `" قطار"` -> `"ال"` | `"قطار"`)
    // flips `"ال"`'s `JOIN_END` and `"قطار"`'s `JOIN_START`.
    let build = |mid: &str, right: &str| {
        let mut t = AttributedText {
            rtl: true,
            ..AttributedText::default()
        };
        t.push(&format!("{pad_a}ال"), s0);
        if !mid.is_empty() {
            t.push(mid, s2);
        }
        t.push(&format!("{right}{pad_b}"), s1);
        t
    };

    let before = build("", " قطار");
    let _ = engine.prepare(&before);
    let after = build("", "قطار");
    let edited = engine.prepare(&after);
    assert!(edited.is_edit());
    let fresh = WebTextEngine::default().prepare(&after);
    assert_eq!(edited.atoms_debug(), fresh.atoms_debug());

    // 2. Editing after a separate Transparent harakat span (`"ال"` | `"\u{064E}"` | `" قطار"` -> `"قطار"`)
    // reaches back across the transparent span to update `"ال"`'s `JOIN_END`.
    let engine2 = WebTextEngine::default();
    let before_mark = build("\u{064E}", " قطار");
    let _ = engine2.prepare(&before_mark);
    let after_mark = build("\u{064E}", "قطار");
    let edited_mark = engine2.prepare(&after_mark);
    assert!(edited_mark.is_edit());
    let fresh_mark = WebTextEngine::default().prepare(&after_mark);
    assert_eq!(edited_mark.atoms_debug(), fresh_mark.atoms_debug());

    // 3. Editing before a Transparent harakat span (`"ا"` -> `"ال"` before `"\u{064E}"` | `"قطار"`)
    // reaches forward across the transparent span to update `"قطار"`'s `JOIN_START`.
    let build_left = |left: &str| {
        let mut t = AttributedText {
            rtl: true,
            ..AttributedText::default()
        };
        t.push(&format!("{pad_a}{left}"), s0);
        t.push("\u{064E}", s2);
        t.push(&format!("قطار{pad_b}"), s1);
        t
    };
    let engine3 = WebTextEngine::default();
    let _ = engine3.prepare(&build_left("ا"));
    let after_left = build_left("ال");
    let edited_left = engine3.prepare(&after_left);
    assert!(edited_left.is_edit());
    let fresh_left = WebTextEngine::default().prepare(&after_left);
    assert_eq!(edited_left.atoms_debug(), fresh_left.atoms_debug());
}

#[test]
fn wrapped_and_clamped_arabic_words_never_overflow_with_unjoined_line_edges() {
    let _guard = CursiveShapingGuard::new();
    let engine = WebTextEngine::default();
    let words = [
        vec![("التطبيقات", 0x1111_11ff)],
        vec![("المكتبات", 0x1111_11ff)],
        vec![("والاستقلال", 0x1111_11ff)],
        vec![("القطار", 0x1111_11ff)],
        vec![("التط", 0x1111_11ff), ("بيقات", 0xdc26_26ff)],
        vec![
            ("ال", 0x1111_11ff),
            ("مكت", 0xdc26_26ff),
            ("بات", 0x2563_ebff),
        ],
        vec![
            ("نص ", 0x1111_11ff),
            ("والاستقلال", 0xdc26_26ff),
            (" طويل", 0x2563_ebff),
        ],
    ];
    for parts in &words {
        // Wrap single-style and multi-style words across narrow widths.
        let text = styled_rtl(parts);
        let full_w = lay(&engine, &text, None).0.width.0;
        let mut box_w = 12.0;
        while box_w <= full_w + 1.0 {
            let (_, layout) = lay(&engine, &text, Some(box_w));
            let web = layout.downcast::<WebLayout>().unwrap();
            let lines = engine.lines(&layout);
            for line in &lines {
                let cluster_count = line.text.chars().count();
                if cluster_count > 1 || line.width.0 <= box_w {
                    assert!(
                        line.width.0 <= box_w + 0.02,
                        "wrap {parts:?} box={box_w}: line width {} > {box_w} ({line:?})",
                        line.width.0
                    );
                }
            }
            // Group runs by line y and verify outer line edges drop joiners.
            let mut ys: Vec<f32> = web.runs.iter().map(|r| r.y).collect();
            ys.sort_by(f32::total_cmp);
            ys.dedup_by(|a, b| (*a - *b).abs() < 0.01);
            for y in ys {
                let mut row: Vec<_> = web.runs.iter().filter(|r| (r.y - y).abs() < 0.01).collect();
                row.sort_by(|a, b| a.x.total_cmp(&b.x));
                let leftmost = row.first().unwrap();
                let rightmost = row.last().unwrap();
                assert_eq!(
                    leftmost.join & JOIN_END,
                    0,
                    "leftmost RTL run kept JOIN_END: {row:?}"
                );
                assert_eq!(
                    rightmost.join & JOIN_START,
                    0,
                    "rightmost RTL run kept JOIN_START: {row:?}"
                );
                assert!(!row.iter().any(|r| r.text.contains('\u{200d}')));
            }
            box_w += 1.0;
        }

        // Single-line clamp in Tail, Middle, and Head modes.
        for mode in [
            EllipsizeMode::Tail,
            EllipsizeMode::Middle,
            EllipsizeMode::Head,
        ] {
            let mut clamped = styled_rtl(parts);
            clamped.max_lines = 1;
            clamped.ellipsize = mode;
            let mut box_w = 18.0;
            while box_w <= full_w + 1.0 {
                let (_, layout) = lay(&engine, &clamped, Some(box_w));
                let web = layout.downcast::<WebLayout>().unwrap();
                let line = &engine.lines(&layout)[0];
                assert!(
                    line.width.0 <= box_w + 0.02,
                    "clamp {mode:?} {parts:?} box={box_w}: line width {} > {box_w} ({web:?})",
                    line.width.0
                );
                assert!(!web.runs.iter().any(|r| r.text.contains('\u{200d}')));
                if let Some(ellipsis_idx) = web.runs.iter().position(|r| r.text.contains('…')) {
                    let ellipsis_run = &web.runs[ellipsis_idx];
                    assert_eq!(
                        ellipsis_run.join & JOIN_END,
                        0,
                        "run carrying ellipsis kept JOIN_END: {web:?}"
                    );
                    if ellipsis_run.text == "…" && ellipsis_idx > 0 {
                        let prev = &web.runs[ellipsis_idx - 1];
                        assert_eq!(
                            prev.join & JOIN_END,
                            0,
                            "run before ellipsis kept JOIN_END: {web:?}"
                        );
                    }
                    if let Some(next) = web.runs.get(ellipsis_idx + 1) {
                        assert_eq!(
                            next.join & JOIN_START,
                            0,
                            "run after ellipsis kept JOIN_START: {web:?}"
                        );
                    }
                }
                box_w += 1.0;
            }
        }
    }
}
