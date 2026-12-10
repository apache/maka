//! Canvas `measureText`'s font box (`canvas_extent`): the ascent and
//! descent text layout uses for the font's line (`line_extents`).

use nsh_core::canvas::CanvasFont;

use crate::text;

/// The extents are the font's line, as text lays it out (the stubbed
/// browser answers 12 and 4 for every loaded font).
#[test]
fn a_canvas_font_box_is_the_lines_extents() {
    let font = CanvasFont::parse("64px serif").unwrap();
    assert_eq!(text::canvas_extent(&font), (12.0, 4.0));
}

/// A face the browser has no metrics for yet gets text layout's share of
/// its size.
#[test]
fn a_font_without_metrics_gets_a_share_of_its_size() {
    let font = CanvasFont::parse("64px unloaded").unwrap();
    assert_eq!(text::canvas_extent(&font), (64.0 * 0.93, 64.0 * 0.24));
}
