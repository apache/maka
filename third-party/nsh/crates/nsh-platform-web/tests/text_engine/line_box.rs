//! A run in a line taller or shorter than its font carries its line's
//! height (`Run::line_height`), so the DOM gives it a line box that tall and
//! a selection highlights the whole line; a run of its font's own height
//! carries none.

use nsh_core::{AttributedText, Points, ResolvedTextStyle, TextEngine};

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
