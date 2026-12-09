//! The caret after spaces that end a paragraph stands past them, as on
//! CoreText and Pango, so typing a space at the end of a line moves it.
//! Spaces a soft wrap drops still take no room.

use nsh_core::{
    Affinity, AttributedText, Points, ResolvedTextStyle, TextEngine, TextPosition, geometry::point,
};

use crate::text::WebTextEngine;

/// The caret's x at each offset of `text` laid out `width` wide.
fn caret_xs(text: &str, width: f32) -> Vec<f32> {
    caret_xs_with(text, width, Affinity::Downstream)
}

fn caret_xs_with(text: &str, width: f32, affinity: Affinity) -> Vec<f32> {
    let engine = WebTextEngine::default();
    let mut t = AttributedText::default();
    t.push(text, ResolvedTextStyle::default());
    let p = engine.prepare(&t);
    let size = engine.measure(&p, Some(Points(width)));
    let layout = engine.layout(&p, size);
    (0..=text.encode_utf16().count() as u32)
        .map(|offset| {
            engine
                .caret_rect(&layout, TextPosition::new(offset, affinity))
                .expect("lines")
                .origin
                .x
                .0
        })
        .collect()
}

#[test]
fn the_caret_moves_through_spaces_that_end_a_paragraph() {
    let xs = caret_xs("abc   ", 500.0);
    // Each space moves the caret on, as each letter does.
    for pair in xs.windows(2) {
        assert!(pair[1] > pair[0], "caret stuck at {xs:?}");
    }
}

#[test]
fn the_spaces_move_the_caret_as_far_as_the_line_counts_them_and_a_click_past_lands_after() {
    let engine = WebTextEngine::default();
    let mut t = AttributedText::default();
    t.push("abc   ", ResolvedTextStyle::default());
    let p = engine.prepare(&t);
    let layout = engine.layout(&p, engine.measure(&p, Some(Points(500.0))));
    let line = &engine.lines(&layout)[0];
    let x = |offset| {
        engine
            .caret_rect(&layout, TextPosition::new(offset, Affinity::Downstream))
            .expect("lines")
            .origin
            .x
            .0
    };
    // The line counts its three spaces in its width (half of it here: the
    // stub measures every character alike); the caret goes that far past
    // the drawn text, which it starts from wherever the browser drew it.
    assert!(
        ((x(6) - x(3)) - line.width.0 / 2.0).abs() < 0.01,
        "{} {} {line:?}",
        x(3),
        x(6)
    );
    let hit = engine.hit_test(&layout, point(Points(400.0), Points(2.0)));
    assert_eq!(hit.offset, 6);
}

#[test]
fn the_caret_moves_through_a_line_of_only_spaces() {
    let xs = caret_xs("   ", 500.0);
    for pair in xs.windows(2) {
        assert!(pair[1] > pair[0], "caret stuck at {xs:?}");
    }
}

#[test]
fn the_caret_moves_through_spaces_before_a_hard_break() {
    let xs = caret_xs("ab  \ncd", 500.0);
    assert!(xs[3] > xs[2] && xs[4] > xs[3], "caret stuck at {xs:?}");
}

#[test]
fn spaces_a_soft_wrap_drops_still_take_no_room() {
    // "def" wraps to a line of its own; the space after "abc" hangs at the
    // end of the first line, so the caret after it (upstream, still on that
    // line) stands right after "abc", not past the space.
    let up = caret_xs_with("abc def", 40.0, Affinity::Upstream);
    let down = caret_xs("abc def", 40.0);
    assert_eq!(up[4], down[3], "{up:?} {down:?}");
}
