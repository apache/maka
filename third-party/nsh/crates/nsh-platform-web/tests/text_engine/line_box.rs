//! A run in a line taller or shorter than its font carries its line's
//! height (`Run::line_height`), so the DOM gives it a line box that tall and
//! a selection highlights the whole line; a run of its font's own height
//! carries none.

use nsh_core::{AttributedText, FontFamily, Points, ResolvedTextStyle, TextEngine};

use crate::text::{WebLayout, WebTextEngine};

fn line_heights(line_height: Option<f32>) -> Vec<Option<f32>> {
    let engine = WebTextEngine::default();
    let mut t = AttributedText::default();
    let mut style = ResolvedTextStyle::default();
    if let Some(h) = line_height {
        style.line_height = Points(h);
    }
    t.push("one two three", style);
    let p = engine.prepare(&t);
    // Narrow enough for a line per word.
    let size = engine.measure(&p, Some(Points(60.0)));
    let layout = engine.layout(&p, size);
    layout
        .downcast::<WebLayout>()
        .unwrap()
        .runs
        .iter()
        .map(|r| r.line_height)
        .collect()
}

#[test]
fn runs_carry_their_lines_height_when_it_is_not_their_own() {
    // The stub's font is 12 + 4 high.
    assert_eq!(line_heights(None), vec![None; 3]);
    assert_eq!(line_heights(Some(16.0)), vec![None; 3]);
    assert_eq!(line_heights(Some(25.5)), vec![Some(25.5); 3]);
    assert_eq!(line_heights(Some(12.0)), vec![Some(12.0); 3]);
}

#[test]
fn a_fractional_line_height_is_measured_exactly() {
    // Rounded up per label, a column of labels drifts down a point each.
    let engine = WebTextEngine::default();
    let mut t = AttributedText::default();
    t.push(
        "one two three",
        ResolvedTextStyle {
            line_height: Points(22.75),
            ..ResolvedTextStyle::default()
        },
    );
    let p = engine.prepare(&t);
    assert_eq!(engine.measure(&p, None).height, Points(22.75));
    assert_eq!(engine.measure(&p, Some(Points(60.0))).height, Points(68.25));
}

#[test]
fn a_shifted_run_moves_and_its_line_holds_it() {
    // `verticalAlign` on a span: its run is drawn that far up (or down),
    // its line grows to hold it, as a CSS line box holds a shifted inline
    // box. The stub's font is 12 above and 4 below the baseline.
    let engine = WebTextEngine::default();
    let style = ResolvedTextStyle::default();
    let shifted = |shift: f32| {
        let mut t = AttributedText::default();
        t.push("x", style);
        t.push(
            "2",
            ResolvedTextStyle {
                baseline_shift: Points(shift),
                ..style
            },
        );
        let p = engine.prepare(&t);
        let size = engine.measure(&p, None);
        let layout = engine.layout(&p, size);
        let runs = &layout.downcast::<WebLayout>().unwrap().runs;
        let ys: Vec<f32> = runs.iter().map(|r| r.y).collect();
        (size.height.0, ys, engine.first_baseline(&p, size.width))
    };
    assert_eq!(shifted(0.0), (16.0, vec![0.0], Some(Points(12.0))));
    // Raised: the line's baseline moves down to make room above.
    assert_eq!(shifted(5.0), (21.0, vec![5.0, 0.0], Some(Points(17.0))));
    // Lowered: the line grows below.
    assert_eq!(shifted(-3.0), (19.0, vec![0.0, 3.0], Some(Points(12.0))));
}

#[test]
fn an_odd_leading_puts_its_extra_point_below_the_glyphs() {
    // The browser floors the half-leading above the glyphs (Chrome lays
    // 14/20 out with its baseline at 15, not 15.5). Laid out at the exact
    // half, the DOM run was offset half a point and drawn a pixel lower
    // than its line (#5974).
    let engine = WebTextEngine::default();
    let ys = |h: f32| {
        let mut t = AttributedText::default();
        t.push(
            "one",
            ResolvedTextStyle {
                line_height: Points(h),
                ..ResolvedTextStyle::default()
            },
        );
        let p = engine.prepare(&t);
        let size = engine.measure(&p, None);
        let baseline = engine.first_baseline(&p, size.width).unwrap();
        let layout = engine.layout(&p, size);
        let y = layout.downcast::<WebLayout>().unwrap().runs[0].y;
        (y, baseline.0)
    };
    // The stub's font is 12 + 4 high.
    assert_eq!(ys(21.0), (2.0, 14.0));
    assert_eq!(ys(20.0), (2.0, 14.0));
    assert_eq!(ys(13.0), (-2.0, 10.0));
}

#[test]
fn a_lines_ascender_reaches_its_baseline() {
    // `TextLine::ascender` is measured from the line's top, as on the
    // other backends: `y + ascender` is the baseline, half-leading
    // included, so an app can place things on it from `onTextLayout`
    // (#5974). It used to be the font's own ascent.
    let engine = WebTextEngine::default();
    let line = |h: Option<f32>| {
        let mut style = ResolvedTextStyle::default();
        if let Some(h) = h {
            style.line_height = Points(h);
        }
        let mut t = AttributedText::default();
        t.push("one two", style);
        let p = engine.prepare(&t);
        let size = engine.measure(&p, Some(Points(30.0)));
        let baseline = engine.first_baseline(&p, size.width).unwrap();
        let layout = engine.layout(&p, size);
        let lines = engine.lines(&layout);
        assert_eq!(lines.len(), 2);
        let second = &lines[1];
        assert_eq!(second.y + second.ascender, lines[0].height + baseline);
        let l = &lines[0];
        (l.y.0 + l.ascender.0, l.descender.0, l.height.0, baseline.0)
    };
    // The stub's font is 12 + 4 high.
    assert_eq!(line(None), (12.0, 4.0, 16.0, 12.0));
    // Leading 4 (2 above), and an odd leading floored above.
    assert_eq!(line(Some(20.0)), (14.0, 6.0, 20.0, 14.0));
    assert_eq!(line(Some(21.0)), (14.0, 7.0, 21.0, 14.0));
}

#[test]
fn an_empty_text_is_as_tall_as_its_first_line() {
    // It has no spans: its line is the text's own style's (its strut).
    let engine = WebTextEngine::default();
    // The browser has no metrics for this face, so its line grows with its
    // size; the stub answers the same ones for every loaded face.
    let big = ResolvedTextStyle {
        font_size: Points(20.0),
        font_family: Some(FontFamily::new("unloaded")),
        ..ResolvedTextStyle::default()
    };
    let spaced = |line_height: f32| ResolvedTextStyle {
        line_height: Points(line_height),
        ..big
    };
    for style in [big, spaced(40.0), spaced(12.0)] {
        let line = |s: &str| {
            let mut t = AttributedText {
                paragraph_strut: Some(style),
                ..AttributedText::default()
            };
            t.push(s, style);
            let p = engine.prepare(&t);
            let size = engine.measure(&p, Some(Points(100.0)));
            let lines = engine.lines(&engine.layout(&p, size));
            assert_eq!(lines.len(), 1, "{s:?}");
            (
                size.height,
                lines[0].height,
                engine.first_baseline(&p, size.width),
            )
        };
        assert_eq!(line(""), line("x"), "{style:?}");
    }
}

#[test]
fn attachment_only_text_places_copy_texts_at_run_zero() {
    use nsh_core::{Size, TextAttachment};

    let engine = WebTextEngine::default();
    let attachment = |index| TextAttachment {
        index,
        width: Points(40.0),
        height: Points(20.0),
    };

    // Single attachment without any text runs.
    let mut single = AttributedText::default();
    single.push("\u{FFFC}", ResolvedTextStyle::default());
    single.attachments.push(attachment(0));
    let p = engine.prepare(&single);
    let layout = engine.layout(&p, engine.measure(&p, Some(Points(100.0))));
    let web = layout.downcast::<WebLayout>().unwrap();
    assert!(web.runs.is_empty());
    assert_eq!(web.attachment_place(0), Some((0, false)));

    // Two attachments without any text runs.
    let mut pair = AttributedText::default();
    pair.push("\u{FFFC}\u{FFFC}", ResolvedTextStyle::default());
    pair.attachments.push(attachment(0));
    pair.attachments.push(attachment(1));
    let p = engine.prepare(&pair);
    let layout = engine.layout(&p, engine.measure(&p, Some(Points(100.0))));
    let web = layout.downcast::<WebLayout>().unwrap();
    assert!(web.runs.is_empty());
    assert_eq!(web.attachment_place(0), Some((0, false)));
    assert_eq!(web.attachment_place(1), Some((0, false)));

    // Attachment on a line cut off by `max_lines` still returns `None`.
    let mut clamped = AttributedText::default();
    clamped.push("\u{FFFC}\n\u{FFFC}", ResolvedTextStyle::default());
    clamped.max_lines = 1;
    clamped.ellipsize = nsh_core::EllipsizeMode::Clip;
    clamped.attachments.push(attachment(0));
    clamped.attachments.push(attachment(2));
    let p = engine.prepare(&clamped);
    let measured = engine.measure(&p, Some(Points(100.0)));
    let layout = engine.layout(&p, Size::new(measured.width, measured.height));
    let web = layout.downcast::<WebLayout>().unwrap();
    assert!(web.runs.is_empty());
    assert_eq!(web.attachment_place(0), Some((0, false)));
    assert_eq!(web.attachment_place(2), None);
}
