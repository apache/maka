//! Exercise the COM providers against a mounted, windowless RichEdit.
//! The test surface has no HWND, so client (0, 0) is screen (0, 0).

use std::rc::Rc;

use nsh_core::{InputConfig, Points};
use windows::Win32::System::Ole::{SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetUBound};

use super::*;
use crate::{geom::rect, surface::Surface, text_input, view::NshView};

struct Field {
    surface: Rc<Surface>,
    view: NshView,
    provider: ITextProvider,
}

impl Field {
    fn new(text: &str, width: f32, height: f32, multiline: bool) -> Self {
        let (surface, id) = tests::mounted_input("");
        surface.resized((800, 600), 1.0);
        let view = surface.view(id).unwrap();
        let mut config = InputConfig {
            multiline,
            ..Default::default()
        };
        config.style.font_size = Points(16.0);
        config.style.line_height = Points(22.0);
        text_input::config(&surface, &view, &config);
        let provider = Text {
            key: surface.key(),
            source: Source::View(id),
        }
        .into();
        let field = Self {
            surface,
            view,
            provider,
        };
        field.resize(width, height);
        text_input::value(&field.view, text, 0);
        field
    }

    fn resize(&self, width: f32, height: f32) {
        self.view.state_mut().frame = rect(16., 24., width + 8., height + 12.);
        text_input::content(&self.view, rect(4., 6., width, height));
    }

    fn span(&self, start: u32, end: u32) -> ITextRangeProvider {
        range(self.surface.key(), Source::View(self.view.id()), start, end)
    }

    fn document(&self) -> ITextRangeProvider {
        // SAFETY: the input is mounted on this thread.
        unsafe { self.provider.DocumentRange().unwrap() }
    }

    fn at(&self, x: f64, y: f64) -> ITextRangeProvider {
        // SAFETY: the input is mounted on this thread.
        unsafe { self.provider.RangeFromPoint(UiaPoint { x, y }).unwrap() }
    }

    fn visible(&self) -> Vec<String> {
        // SAFETY: the provider returns an owned VT_UNKNOWN array of text
        // ranges. GetElement gives us one reference to release per element.
        unsafe {
            let array = self.provider.GetVisibleRanges().unwrap();
            let mut result = Vec::new();
            for i in 0..=SafeArrayGetUBound(array, 1).unwrap() {
                let mut item: Option<ITextRangeProvider> = None;
                SafeArrayGetElement(array, &i, (&raw mut item).cast()).unwrap();
                result.push(item.unwrap().GetText(-1).unwrap().to_string());
            }
            SafeArrayDestroy(array).unwrap();
            result
        }
    }
}

fn rectangles(span: &ITextRangeProvider) -> Vec<[f64; 4]> {
    // SAFETY: an owned VT_R8 array with one x, y, width, height per row.
    unsafe {
        let array = span.GetBoundingRectangles().unwrap();
        let n = SafeArrayGetUBound(array, 1).unwrap() + 1;
        assert_eq!(n % 4, 0);
        let mut rows = vec![[0.0; 4]; n as usize / 4];
        for (i, value) in rows.iter_mut().flatten().enumerate() {
            SafeArrayGetElement(array, &(i as i32), (value as *mut f64).cast()).unwrap();
        }
        SafeArrayDestroy(array).unwrap();
        rows
    }
}

#[test]
fn screen_point_picks_text_independently_of_selection() {
    let field = Field::new("abcdef\nghijk", 200., 85., true);
    text_input::set_selection(&field.view, 2, 4);
    let before = text_input::accessible_utf16(&field.view).unwrap().1;
    // SAFETY: all ranges belong to the same mounted field.
    unsafe {
        assert!(
            field
                .at(20., 60.)
                .Compare(&field.span(7, 7))
                .unwrap()
                .as_bool()
        );
        assert!(
            field
                .at(180., 37.)
                .Compare(&field.span(6, 6))
                .unwrap()
                .as_bool()
        );
    }
    assert_eq!(text_input::accessible_utf16(&field.view).unwrap().1, before);
}

#[test]
fn bounds_split_at_lines_and_stop_at_the_range_end() {
    let field = Field::new("abcdef\nghijk", 200., 85., true);
    let whole = rectangles(&field.document());
    assert_eq!(whole.len(), 2, "{whole:?}");
    let part = rectangles(&field.span(2, 9));
    assert_eq!(part.len(), 2);
    assert_eq!(whole[0][0], 20.);
    assert_eq!(whole[0][1], 30.);
    assert!(part[0][0] > whole[0][0]);
    assert!(part[1][1] > part[0][1]);
    assert!(part[1][2] < whole[1][2]);
    assert_eq!(rectangles(&field.span(0, 7)), whole[..1]);
    assert!(rectangles(&field.span(3, 3)).is_empty());
}

#[test]
fn scrolling_changes_the_visible_range_and_hides_old_lines() {
    let field = Field::new("first\nsecond\nthird\nfourth\nfifth\nlast", 180., 40., true);
    let before = field.visible().concat();
    assert!(
        before.starts_with("first") && !before.contains("third"),
        "{before:?}"
    );
    let limit = text_input::with_accessible_layout(&field.view, |editor, _, _, scale| {
        Points(editor.scroll_limit() as f32 / scale)
    })
    .unwrap();
    text_input::scroll_to(&field.view, limit);
    let after = field.visible().concat();
    assert!(
        after.ends_with("last") && !after.contains("first"),
        "{after:?}"
    );
    assert!(rectangles(&field.span(0, 5)).is_empty());
    assert!(!rectangles(&field.document()).is_empty());
}

#[test]
fn clip_can_split_the_visible_text_into_disjoint_spans() {
    let field = Field::new("abcdefghijklm\nABCDEFGHIJKLM", 250., 80., true);
    let parent = NshView::new(3, nsh_core::ViewKind::View);
    parent.state_mut().style.overflow_hidden = true;
    parent.state_mut().frame = rect(8., 11., 54., 65.);
    parent.insert_before(&field.surface.root, None);
    field.view.insert_before(&parent, None);

    let shown = field.visible();
    assert_eq!(shown.len(), 2, "{shown:?}");
    for (line, text) in shown.iter().zip(["abcdefghijklm", "ABCDEFGHIJKLM"]) {
        assert!(!line.is_empty() && line.len() < text.len() && text.starts_with(line));
    }
    let rows = rectangles(&field.document());
    assert_eq!(rows.len(), 2);
    for [x, y, width, height] in rows {
        assert_eq!(x, 28.);
        assert!(x + width <= 62. && y + height <= 76.);
    }
    assert!(rectangles(&field.span(10, 13)).is_empty());

    parent.state_mut().frame = rect(8., 11., 54., 20.);
    assert_eq!(field.visible(), [""]);
    assert!(rectangles(&field.document()).is_empty());
}

#[test]
fn zoom_and_dpi_apply_to_both_rectangles_and_points() {
    let field = Field::new("one\ntwo", 160., 100., true);
    let doc = field.document();
    let before = rectangles(&doc);
    assert_eq!(before.len(), 2);
    let scroll = NshView::new(3, nsh_core::ViewKind::Scroll);
    {
        let mut state = scroll.state_mut();
        state.frame = rect(12., 16., 400., 300.);
        let size = state.frame.size;
        let zoom = state.scroll.as_mut().unwrap();
        zoom.content = size;
        zoom.behavior.max_zoom = 4.;
        zoom.zoom = 2.;
    }
    scroll.insert_before(&field.surface.root, None);
    field.view.insert_before(&scroll, None);
    // The displayed transform can change before RichEdit lays out again.
    field.surface.resized((1200, 900), 1.5);
    let rows = rectangles(&doc);
    assert_eq!(rows.len(), 2);
    for ([x, y, w, h], [left, top, width, height]) in rows.iter().copied().zip(before) {
        assert_eq!(x, 18. + left * 3.);
        assert_eq!(y, 24. + top * 3.);
        assert_eq!(w, width * 3.);
        assert_eq!(h, height * 3.);
    }
    let [x, y, _, h] = rows[1];
    // SAFETY: both ranges belong to this thread's field.
    unsafe {
        assert!(
            field
                .at(x, y + h / 2.)
                .Compare(&field.span(4, 4))
                .unwrap()
                .as_bool()
        );
    }
}

#[test]
fn hits_and_clipping_do_not_split_utf16_pairs() {
    let field = Field::new("a😀b", 190., 60., true);
    let [x, y, width, height] = rectangles(&field.span(1, 3))[0];
    assert!(width > 0.);
    let start = field.span(1, 1);
    let end = field.span(3, 3);
    for dx in 0..width as i32 {
        let hit = field.at(x + f64::from(dx), y + height / 2.);
        // SAFETY: all ranges belong to this thread's field.
        unsafe {
            assert!(hit.Compare(&start).unwrap().as_bool() || hit.Compare(&end).unwrap().as_bool());
        }
    }
    field.surface.resized(((x + width / 2.) as u32, 200), 1.);
    assert_eq!(field.visible(), ["a😀"]);
}

#[test]
fn offscreen_rows_do_not_leak_into_the_last_visible_row() {
    let field = Field::new("one\ntwo\nthree", 160., 60., true);
    let doc = field.document();
    let initial = rectangles(&doc);
    assert_eq!(initial.len(), 3);
    assert!(initial[2][3] < initial[1][3]);
    field.view.state_mut().frame.origin.y = Points(-32.);
    assert!(rectangles(&field.span(0, 3)).is_empty());
    let shown = field.visible().concat();
    assert!(
        shown.starts_with("two") && shown.ends_with("three"),
        "{shown:?}"
    );
    field.view.state_mut().frame.origin.y = Points(700.);
    assert!(rectangles(&doc).is_empty());
    assert_eq!(field.visible(), [""]);
}

#[test]
fn a_secondary_window_uses_its_own_screen_origin() {
    use nsh_core::{MountItem, ViewKind};

    use crate::app_window;

    let app = crate::app::AppView::new(None, Default::default()).unwrap();
    let surface = app.surface();
    let hwnd = app_window::tests::open_test_window(surface, 7, None);
    let id = 70;
    for item in [
        MountItem::Create {
            id,
            kind: ViewKind::Input,
        },
        MountItem::Insert {
            parent: 7,
            child: id,
            before: None,
        },
    ] {
        surface.mounter.borrow_mut().apply(surface, &item);
    }
    surface.view(7).unwrap().state_mut().frame = rect(0., 0., 400., 300.);
    let view = surface.view(id).unwrap();
    let config = InputConfig {
        multiline: true,
        ..Default::default()
    };
    text_input::config(surface, &view, &config);
    let field = Field {
        surface: surface.clone(),
        view,
        provider: Text {
            key: surface.key(),
            source: Source::View(id),
        }
        .into(),
    };
    field.resize(200., 100.);
    text_input::value(&field.view, "first\nsecond", 0);
    let (ox, oy) = super::super::client_origin(hwnd);
    let scale = f64::from(crate::window::dpi(hwnd)) / 96.;
    let rows = rectangles(&field.document());
    assert_eq!(rows.len(), 2);
    assert!((rows[0][0] - (ox + scale * 20.)).abs() <= 1.);
    assert!((rows[0][1] - (oy + scale * 30.)).abs() <= 1.);
    let [x, y, _, h] = rows[1];
    // SAFETY: both ranges are live in the secondary window.
    unsafe {
        assert!(
            field
                .at(x, y + h / 2.)
                .Compare(&field.span(6, 6))
                .unwrap()
                .as_bool()
        );
    }
    app_window::close_all(surface);
}

#[test]
fn wrapping_uses_the_current_display_lines() {
    let text = "alpha bravo charlie delta echo foxtrot golf hotel";
    let field = Field::new(text, 110., 300., true);
    let doc = field.document();
    let rows = rectangles(&doc);
    assert!(rows.len() >= 3, "{rows:?}");
    assert_eq!(field.visible(), [text]);
    for pair in rows.windows(2) {
        assert!(pair[0][1] < pair[1][1]);
    }
    for [left, top, width, height] in rows {
        assert!(width > 0. && width <= 110.);
        let at = field.at(left, top + height / 2.);
        // SAFETY: the range returned by this field is live on this thread.
        unsafe { at.ExpandToEnclosingUnit(TextUnit_Character).unwrap() };
        let line = rectangles(&at);
        assert_eq!(line.len(), 1);
        assert_eq!(line[0][1], top);
    }
    field.resize(680., 80.);
    assert_eq!(rectangles(&doc).len(), 1);
    assert_eq!(field.visible(), [text]);
}

#[test]
fn single_line_input_does_not_report_the_hidden_tail() {
    let text = "0123456789".repeat(20);
    let field = Field::new(&text, 80., 35., false);
    let shown = field.visible().concat();
    assert!(!shown.is_empty() && shown.len() < text.len(), "{shown:?}");
    assert!(text.starts_with(&shown));
    let rows = rectangles(&field.document());
    assert_eq!(rows.len(), 1, "{rows:?}");
    let [x, y, w, h] = rows[0];
    assert!(x >= 20. && y >= 30. && w > 0. && x + w <= 100. && y + h <= 65.);
    assert!(rectangles(&field.span(190, 200)).is_empty());
}

#[test]
fn empty_and_secure_fields_expose_no_text_positions() {
    let field = Field::new("", 180., 50., false);
    assert_eq!(field.visible(), [""]);
    assert!(rectangles(&field.document()).is_empty());
    text_input::value(&field.view, "private", 0);
    let old = field.document();
    assert!(!rectangles(&old).is_empty());
    let config = InputConfig {
        secure: true,
        ..Default::default()
    };
    text_input::config(&field.surface, &field.view, &config);
    assert_eq!(field.visible(), [""]);
    assert!(rectangles(&old).is_empty());
    // SAFETY: both ranges refer to the same secure field.
    unsafe {
        assert!(
            field
                .at(100., 42.)
                .Compare(&field.span(0, 0))
                .unwrap()
                .as_bool()
        );
    }
}

#[test]
fn visible_rows_include_paragraph_breaks_and_rtl_text() {
    for text in [
        "abc\n\nxyz\n",
        "שלום",
        "مرحبا العالم",
        "ABC שלום",
        "שלום 123",
        "A😀B",
        "Simple",
        "Hello שלום!",
        "a שלום a",
        "א",
        "שלום abc",
    ] {
        let field = Field::new(text, 360., 140., true);
        assert_eq!(field.visible(), [text], "{text}");
        assert!(!rectangles(&field.document()).is_empty(), "{text}");
    }
}

#[test]
fn horizontal_scroll_skips_the_hidden_prefix() {
    let text = "abcdefghijklmnopqrstuvwx".repeat(5);
    let field = Field::new(&text, 100., 40., false);
    text_input::with_accessible_layout(&field.view, |editor, _, _, _| {
        editor.scroll_to_left_edge(36);
    })
    .unwrap();
    let shown = field.visible().concat();
    assert!(!shown.is_empty() && !shown.starts_with("abc"), "{shown:?}");
    assert!(rectangles(&field.span(0, 5)).is_empty());
    assert!(!rectangles(&field.span(37, 40)).is_empty());
}

#[test]
fn a_saved_range_tracks_edits_and_never_selects_text() {
    let field = Field::new("old value", 180., 60., true);
    let old = field.span(4, 9);
    assert!(!rectangles(&old).is_empty());
    text_input::value(&field.view, "new", 0);
    text_input::set_selection(&field.view, 1, 2);
    assert!(rectangles(&old).is_empty());
    assert_eq!(field.visible(), ["new"]);
    assert_eq!(text_input::accessible_utf16(&field.view).unwrap().1, (1, 2));
}

#[test]
fn editor_document_never_uses_the_keyboard_sinks_geometry() {
    let field = Field::new("keyboard context", 180., 50., false);
    field.view.state_mut().props.accessibility.value = Some(nsh_core::AccessibilityValue {
        text: Some(Arc::from("the editor document")),
        text_selection: Some((4, 4)),
        ..Default::default()
    });
    assert_eq!(field.visible(), ["the editor document"]);
    assert!(rectangles(&field.document()).is_empty());
    // SAFETY: both ranges refer to this mounted editor.
    unsafe {
        assert!(
            field
                .at(21., 35.)
                .Compare(&field.span(4, 4))
                .unwrap()
                .as_bool()
        );
    }
}

fn span_of(field: &Field, text: &str, needle: &str) -> ITextRangeProvider {
    let start = text.find(needle).expect("needle in text");
    let u16_start = text[..start].encode_utf16().count() as u32;
    let u16_len = needle.encode_utf16().count() as u32;
    field.span(u16_start, u16_start + u16_len)
}

fn selection_ranges(field: &Field) -> Vec<ITextRangeProvider> {
    // SAFETY: the provider returns an owned VT_UNKNOWN array of text ranges.
    unsafe {
        let array = field.provider.GetSelection().unwrap();
        let mut result = Vec::new();
        for i in 0..=SafeArrayGetUBound(array, 1).unwrap() {
            let mut item: Option<ITextRangeProvider> = None;
            SafeArrayGetElement(array, &i, (&raw mut item).cast()).unwrap();
            result.push(item.unwrap());
        }
        SafeArrayDestroy(array).unwrap();
        result
    }
}

fn scroll_range(span: &ITextRangeProvider, align_to_top: bool) {
    // SAFETY: the range belongs to a live mounted input on this thread.
    unsafe { span.ScrollIntoView(align_to_top).unwrap() };
}

#[test]
fn scroll_into_view_aligns_offscreen_multiline_ranges_to_top_and_bottom() {
    let text = "first\nsecond\nthird\nfourth\nfifth\nlast";
    let field = Field::new(text, 180., 40., true);
    let first = span_of(&field, text, "first");
    let second = span_of(&field, text, "second");
    let fourth = span_of(&field, text, "fourth");
    let last = span_of(&field, text, "last");

    let initial_first = rectangles(&first);
    assert_eq!(initial_first.len(), 1, "{initial_first:?}");
    let full_h = initial_first[0][3];
    let initial_second = rectangles(&second);
    assert_eq!(initial_second.len(), 1, "{initial_second:?}");
    assert!(
        initial_second[0][3] < full_h,
        "expected second row clipped initially: {initial_second:?} vs {full_h}"
    );
    assert!(rectangles(&fourth).is_empty());

    // Off-screen line aligned to top.
    scroll_range(&fourth, true);
    let shown = field.visible().concat();
    assert!(
        shown.starts_with("fourth")
            && !shown.contains("first")
            && !shown.contains("second")
            && !shown.contains("third"),
        "{shown:?}"
    );
    let rows = rectangles(&fourth);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] - 30.).abs() <= 1., "{rows:?}");
    assert!((rows[0][3] - full_h).abs() <= 1., "{rows:?} vs {full_h}");
    assert!(rectangles(&first).is_empty());

    // Same line aligned to bottom.
    scroll_range(&fourth, false);
    let shown = field.visible().concat();
    assert!(
        shown.contains("fourth") && !shown.contains("fifth") && !shown.contains("last"),
        "{shown:?}"
    );
    let rows = rectangles(&fourth);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] + rows[0][3] - 70.).abs() <= 1., "{rows:?}");
    assert!((rows[0][3] - full_h).abs() <= 1., "{rows:?} vs {full_h}");

    // Last line aligned to bottom and clamped when asked to align to top.
    scroll_range(&last, false);
    let shown = field.visible().concat();
    assert!(
        shown.ends_with("last") && !shown.contains("first"),
        "{shown:?}"
    );
    let rows = rectangles(&last);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] + rows[0][3] - 70.).abs() <= 1., "{rows:?}");
    assert!((rows[0][3] - full_h).abs() <= 1., "{rows:?} vs {full_h}");

    scroll_range(&last, true);
    let shown = field.visible().concat();
    assert!(
        shown.ends_with("last") && !shown.contains("first"),
        "{shown:?}"
    );
    let rows = rectangles(&last);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] + rows[0][3] - 70.).abs() <= 1., "{rows:?}");
    assert!((rows[0][3] - full_h).abs() <= 1., "{rows:?} vs {full_h}");

    // Scroll back up to first line (clamped at 0).
    scroll_range(&first, true);
    let shown = field.visible().concat();
    assert!(
        shown.starts_with("first") && !shown.contains("last"),
        "{shown:?}"
    );
    let rows = rectangles(&first);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] - 30.).abs() <= 1., "{rows:?}");
    assert!((rows[0][3] - full_h).abs() <= 1., "{rows:?} vs {full_h}");

    scroll_range(&first, false);
    let rows = rectangles(&first);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] - 30.).abs() <= 1., "{rows:?}");

    // Partially clipped bottom line scrolls fully into view flush with bottom.
    scroll_range(&second, false);
    let rows = rectangles(&second);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] + rows[0][3] - 70.).abs() <= 1., "{rows:?}");
    assert!((rows[0][3] - full_h).abs() <= 1., "{rows:?} vs {full_h}");

    // Partially clipped top line scrolls fully into view flush with top.
    scroll_range(&first, true);
    let rows = rectangles(&first);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] - 30.).abs() <= 1., "{rows:?}");
    assert!((rows[0][3] - full_h).abs() <= 1., "{rows:?} vs {full_h}");
}

#[test]
fn scroll_into_view_preserves_focus_and_selection() {
    use nsh_core::{MountItem, ROOT_ID, ViewKind};

    let text = "first\nsecond\nthird\nfourth\nfifth\nlast";
    let field = Field::new(text, 180., 40., true);
    let fifth = span_of(&field, text, "fifth");
    let last = span_of(&field, text, "last");
    let first = span_of(&field, text, "first");
    let fourth = span_of(&field, text, "fourth");

    let assert_selection = |expected: (u32, u32)| {
        assert_eq!(
            text_input::accessible_utf16(&field.view).unwrap().1,
            expected
        );
        let sel = selection_ranges(&field);
        assert_eq!(sel.len(), 1);
        // SAFETY: both ranges belong to the same live mounted input.
        unsafe {
            assert!(
                sel[0]
                    .Compare(&field.span(expected.0, expected.1))
                    .unwrap()
                    .as_bool()
            );
        }
    };

    // Unfocused field keeps focus None and its selection unchanged.
    text_input::set_selection(&field.view, 1, 4);
    assert!(text_input::focused(&field.surface).is_none());
    scroll_range(&fifth, true);
    assert!(text_input::focused(&field.surface).is_none());
    assert_selection((1, 4));
    scroll_range(&fifth, false);
    assert!(text_input::focused(&field.surface).is_none());
    assert_selection((1, 4));

    // Another focused input keeps focus while this field scrolls.
    let other_id = 3;
    for item in [
        MountItem::Create {
            id: other_id,
            kind: ViewKind::Input,
        },
        MountItem::Insert {
            parent: ROOT_ID,
            child: other_id,
            before: None,
        },
    ] {
        field
            .surface
            .mounter
            .borrow_mut()
            .apply(&field.surface, &item);
    }
    let other = field.surface.view(other_id).unwrap();
    text_input::value(&other, "other", 0);
    text_input::focus(&other);
    assert_eq!(text_input::focused(&field.surface).as_ref(), Some(&other));
    scroll_range(&last, false);
    scroll_range(&first, true);
    assert_eq!(text_input::focused(&field.surface).as_ref(), Some(&other));
    assert_selection((1, 4));

    // Focusing this field itself preserves both focus and selection.
    text_input::focus(&field.view);
    text_input::set_selection(&field.view, 2, 5);
    assert_eq!(
        text_input::focused(&field.surface).as_ref(),
        Some(&field.view)
    );
    scroll_range(&last, false);
    assert_eq!(
        text_input::focused(&field.surface).as_ref(),
        Some(&field.view)
    );
    assert_selection((2, 5));
    scroll_range(&fourth, true);
    assert_eq!(
        text_input::focused(&field.surface).as_ref(),
        Some(&field.view)
    );
    assert_selection((2, 5));
}

#[test]
fn scroll_into_view_handles_multiline_spans_wrapped_lines_and_carets() {
    let text = "first\nsecond\nthird\nfourth\nfifth\nlast";
    let field = Field::new(text, 180., 40., true);
    let third = span_of(&field, text, "third");
    let fifth = span_of(&field, text, "fifth");
    let multi = span_of(&field, text, "third\nfourth\nfifth");

    // Multi-line span aligns its start row to top and end row to bottom.
    scroll_range(&multi, true);
    let rows = rectangles(&third);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] - 30.).abs() <= 1., "{rows:?}");

    scroll_range(&multi, false);
    let rows = rectangles(&fifth);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] + rows[0][3] - 70.).abs() <= 1., "{rows:?}");

    // Expanded line ending after its trailing break aligns that line, not the next.
    let fourth = span_of(&field, text, "fourth");
    // SAFETY: range belongs to this thread's live mounted input.
    let expanded = unsafe { fourth.Clone().unwrap() };
    unsafe { expanded.ExpandToEnclosingUnit(TextUnit_Line).unwrap() };
    let expanded_text = unsafe { expanded.GetText(-1).unwrap().to_string() };
    assert!(
        expanded_text.ends_with('\r') || expanded_text.ends_with('\n'),
        "{expanded_text:?}"
    );
    scroll_range(&expanded, false);
    let rows = rectangles(&fourth);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] + rows[0][3] - 70.).abs() <= 1., "{rows:?}");
    assert!(
        !field.visible().concat().contains("fifth"),
        "{:?}",
        field.visible()
    );

    // Degenerate caret range at start of "fourth".
    let fourth_start = text.find("fourth").unwrap() as u32;
    let caret = field.span(fourth_start, fourth_start);
    scroll_range(&caret, true);
    let rows = rectangles(&fourth);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] - 30.).abs() <= 1., "{rows:?}");

    scroll_range(&caret, false);
    let rows = rectangles(&fourth);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] + rows[0][3] - 70.).abs() <= 1., "{rows:?}");

    // Soft-wrapped multiline paragraph without explicit breaks.
    let wrapped = "alpha bravo charlie delta echo foxtrot golf hotel india juliet";
    let wrapped_field = Field::new(wrapped, 110., 40., true);
    let head = span_of(&wrapped_field, wrapped, "alpha");
    let tail = span_of(&wrapped_field, wrapped, "juliet");
    assert!(rectangles(&tail).is_empty());

    scroll_range(&tail, false);
    let rows = rectangles(&tail);
    assert!(!rows.is_empty(), "{rows:?}");
    assert!((rows[0][1] + rows[0][3] - 70.).abs() <= 1., "{rows:?}");
    assert!(
        wrapped_field.visible().concat().ends_with("juliet"),
        "{:?}",
        wrapped_field.visible()
    );

    scroll_range(&head, true);
    let rows = rectangles(&head);
    assert!(!rows.is_empty(), "{rows:?}");
    assert!((rows[0][1] - 30.).abs() <= 1., "{rows:?}");
    assert!(
        wrapped_field.visible().concat().starts_with("alpha"),
        "{:?}",
        wrapped_field.visible()
    );
}

#[test]
fn scroll_into_view_handles_single_line_clipped_and_special_fields() {
    use nsh_core::{MountItem, ViewKind};

    // Single-line horizontal overflow.
    let text = "0123456789".repeat(20);
    let single = Field::new(&text, 80., 35., false);
    text_input::set_selection(&single.view, 10, 15);
    let tail = single.span(190, 200);
    let head = single.span(0, 5);
    assert!(rectangles(&tail).is_empty());

    scroll_range(&tail, false);
    assert!(!rectangles(&tail).is_empty());
    assert!(rectangles(&head).is_empty());
    assert!(
        single.visible().concat().ends_with("6789"),
        "{:?}",
        single.visible()
    );
    assert_eq!(
        text_input::accessible_utf16(&single.view).unwrap().1,
        (10, 15)
    );

    scroll_range(&head, true);
    assert!(!rectangles(&head).is_empty());
    assert!(rectangles(&tail).is_empty());
    assert!(
        single.visible().concat().starts_with("01234"),
        "{:?}",
        single.visible()
    );
    assert_eq!(
        text_input::accessible_utf16(&single.view).unwrap().1,
        (10, 15)
    );

    // Ancestor-clipped multiline input aligns to the clipped visible bottom.
    let lines = "first\nsecond\nthird\nfourth\nfifth\nsixth\nseventh\neighth\nninth\ntenth";
    let clipped = Field::new(lines, 180., 120., true);
    let parent = NshView::new(3, ViewKind::View);
    parent.state_mut().style.overflow_hidden = true;
    parent.state_mut().frame = rect(0., 0., 220., 70.);
    parent.insert_before(&clipped.surface.root, None);
    clipped.view.insert_before(&parent, None);
    let fourth = span_of(&clipped, lines, "fourth");
    scroll_range(&fourth, false);
    assert!(
        clipped.visible().concat().contains("fourth"),
        "{:?}",
        clipped.visible()
    );
    let rows = rectangles(&fourth);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!((rows[0][1] + rows[0][3] - 70.).abs() <= 1., "{rows:?}");

    // Empty field, secure field, and editor sink return Ok without changes.
    let empty = Field::new("", 180., 50., true);
    scroll_range(&empty.document(), true);
    scroll_range(&empty.document(), false);

    let secure = Field::new("private", 180., 50., true);
    text_input::set_selection(&secure.view, 1, 3);
    text_input::config(
        &secure.surface,
        &secure.view,
        &InputConfig {
            multiline: true,
            secure: true,
            ..Default::default()
        },
    );
    scroll_range(&secure.document(), true);
    scroll_range(&secure.document(), false);
    assert_eq!(
        text_input::accessible_utf16(&secure.view).unwrap().1,
        (0, 0)
    );

    let sink = Field::new("keyboard context", 180., 50., true);
    sink.view.state_mut().props.accessibility.value = Some(nsh_core::AccessibilityValue {
        text: Some(Arc::from("the editor document")),
        text_selection: Some((4, 8)),
        ..Default::default()
    });
    scroll_range(&sink.document(), true);
    scroll_range(&sink.document(), false);
    assert_eq!(text_input::accessible_utf16(&sink.view).unwrap().1, (4, 8));

    // Removed input returns UIA_E_ELEMENTNOTAVAILABLE.
    let removed = Field::new("gone", 180., 50., true);
    let span = removed.document();
    let id = removed.view.id();
    removed
        .surface
        .mounter
        .borrow_mut()
        .apply(&removed.surface, &MountItem::Remove { id });
    // SAFETY: live COM range whose backing view was removed.
    let err = unsafe { span.ScrollIntoView(true).unwrap_err() };
    assert_eq!(
        err.code(),
        windows::core::HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32)
    );
}
