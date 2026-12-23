use super::*;
use crate::{
    StyleValue as V,
    geometry::{Edges, size_pt},
};

fn terminal(c: &mut Core<FakeEngine>, on: bool) {
    c.set_environment(crate::element::Environment {
        cell: on.then(|| size_pt(8.0, 16.0)),
        ..Default::default()
    });
}

fn node(id: NodeId, tag: Tag, parent: NodeId, props: &[(&str, V<'_>)]) -> Vec<Op> {
    vec![
        Op::Create { id, tag },
        style_op(id, props),
        Op::Insert {
            parent,
            child: id,
            before: None,
        },
    ]
}

fn view(id: NodeId, parent: NodeId, props: &[(&str, V<'_>)]) -> Vec<Op> {
    node(id, Tag::View, parent, props)
}

/// A text `id` (its raw text `id + 1`) in `parent`.
fn text(id: NodeId, parent: NodeId, content: &str) -> Vec<Op> {
    vec![
        Op::Create { id, tag: Tag::Text },
        Op::CreateText {
            id: id + 1,
            text: content.into(),
        },
        Op::Insert {
            parent: id,
            child: id + 1,
            before: None,
        },
        Op::Insert {
            parent,
            child: id,
            before: None,
        },
    ]
}

fn laid_out(ops: Vec<Op>) -> MountBatch {
    let mut c = core();
    terminal(&mut c, true);
    apply(&mut c, ops);
    c.commit().unwrap()
}

/// No frame, or one of no size.
fn left_out(batch: &MountBatch, id: NodeId) -> bool {
    frame_of(batch, id)
        .is_none_or(|f| f.size.width == Points::ZERO && f.size.height == Points::ZERO)
}

/// A pressable box 40pt high with a 1pt border, 6pt / 12pt padding and
/// a label.
fn button() -> Vec<Op> {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("height", V::Number(40.0)),
            ("borderWidth", V::Number(1.0)),
            ("paddingVertical", V::Number(6.0)),
            ("paddingHorizontal", V::Number(12.0)),
        ],
    );
    ops.push(Op::Listen {
        id: 2,
        event: EventKind::Press,
        enabled: true,
    });
    ops.extend(text(4, 2, "OK"));
    ops
}

#[test]
fn a_button_is_one_row() {
    let batch = laid_out(button());
    // No border nor vertical padding, its height its label's; a
    // column of padding each side.
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 32.0, 16.0)));
    assert_eq!(frame_of(&batch, 4), Some(rect(8.0, 0.0, 16.0, 16.0)));
}

#[test]
fn a_label_on_a_point_keeps_its_row() {
    // A plot's label: a point of no size (absolute, 0 × 0) at a bar's
    // end, a row whose text keeps its size. Its row is
    // its own, not the point's none: above the point for an upright
    // bar (`align-items: flex-end`), below it for a tag (`flex-start`),
    // centered along the point as CSS's unsafe alignment.
    let label = |align: &'static str| {
        let mut ops = view(
            2,
            ROOT_ID,
            &[("width", V::Number(320.0)), ("height", V::Number(160.0))],
        );
        ops.extend(view(
            3,
            2,
            &[
                ("position", V::Str("absolute")),
                ("left", V::Number(80.0)),
                ("top", V::Number(96.0)),
                ("width", V::Number(0.0)),
                ("height", V::Number(0.0)),
                ("flexDirection", V::Str("row")),
                ("justifyContent", V::Str("center")),
                ("alignItems", V::Str(align)),
            ],
        ));
        ops.extend(text(4, 3, "42"));
        laid_out(ops)
    };
    let above = label("flex-end");
    assert_eq!(frame_of(&above, 3), Some(rect(80.0, 96.0, 0.0, 0.0)));
    assert_eq!(frame_of(&above, 4), Some(rect(-8.0, -16.0, 16.0, 16.0)));
    let below = label("flex-start");
    assert_eq!(frame_of(&below, 4), Some(rect(-8.0, 0.0, 16.0, 16.0)));
}

#[test]
fn a_box_of_absolute_children_keeps_its_explicit_height() {
    // A table's header: 32pt high, its one cell absolute in it.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("stretch")),
            ("height", V::Number(32.0)),
        ],
    );
    ops.extend(view(
        3,
        2,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(0.0)),
            ("top", V::Number(0.0)),
            ("bottom", V::Number(0.0)),
            ("width", V::Number(80.0)),
        ],
    ));
    ops.extend(text(4, 3, "Symbol"));
    let batch = laid_out(ops);
    // Two rows, as its content has none to give it.
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height), Some(px(32.0)));
    assert_eq!(frame_of(&batch, 3), Some(rect(0.0, 0.0, 80.0, 32.0)));
}

#[test]
fn an_absolute_box_on_its_bottom_inset_is_as_tall_as_its_content() {
    // A toast stack as tall as its toasts measured, none at first: the
    // toast's slot pinned to its bottom, the toast two texts in
    // padding.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("width", V::Number(160.0)),
            ("height", V::Number(0.0)),
        ],
    );
    ops.extend(view(
        3,
        2,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(0.0)),
            ("right", V::Number(0.0)),
            ("bottom", V::Number(0.0)),
        ],
    ));
    ops.extend(view(
        5,
        3,
        &[
            ("paddingVertical", V::Number(12.0)),
            ("backgroundColor", V::Str("#333333")),
        ],
    ));
    ops.extend(text(6, 5, "Saved"));
    ops.extend(text(8, 5, "Q3"));
    let batch = laid_out(ops);
    let frame = frame_of(&batch, 3).expect("the slot is laid out");
    assert!(
        frame.size.height >= px(32.0),
        "its two rows at least, not the stack's height: {frame:?}"
    );
    assert_eq!(
        frame.origin.y + frame.size.height,
        Points::ZERO,
        "its bottom on the stack's: {frame:?}"
    );
    assert_eq!(
        frame_of(&batch, 8).map(|f| f.size.height),
        Some(px(16.0)),
        "its second text shows"
    );
}

#[test]
fn a_grids_one_row_stretches_over_its_known_height() {
    // A dock's panel: a slot 96pt high, the panel a grid of one cell
    // over all of it (inset 0), the cell a box whose content is all
    // absolute (an editor's layers).
    let mut ops = view(
        10,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("stretch")),
            ("height", V::Number(96.0)),
        ],
    );
    ops.extend(view(
        2,
        10,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(0.0)),
            ("right", V::Number(0.0)),
            ("top", V::Number(0.0)),
            ("bottom", V::Number(0.0)),
            ("display", V::Str("grid")),
            ("gridTemplateColumns", V::Str("1fr")),
            ("gridTemplateRows", V::Str("1fr")),
        ],
    ));
    ops.extend(view(3, 2, &[]));
    ops.extend(view(
        4,
        3,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(0.0)),
            ("top", V::Number(0.0)),
        ],
    ));
    ops.extend(text(20, 4, "let total"));
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 3).map(|f| f.size.height), Some(px(96.0)));
}

#[test]
fn a_grids_items_span_their_columns_and_rows() {
    let s = |v: &'static str| V::Str(v);
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", s("flex-start")),
            ("width", V::Number(240.0)),
            ("display", s("grid")),
            ("gridTemplateColumns", s("1fr 1fr 1fr")),
        ],
    );
    // `col-span-2`, then one track; `row-span-2` under the span, then
    // two tracks beside it.
    // (A text takes two ids, its own and its raw text's.)
    ops.extend(view(3, 2, &[("gridColumn", s("span 2"))]));
    ops.extend(text(4, 3, "wide"));
    ops.extend(text(6, 2, "a"));
    ops.extend(view(8, 2, &[("gridRow", s("span 2"))]));
    ops.extend(text(10, 8, "tall"));
    ops.extend(text(12, 2, "b"));
    ops.extend(text(14, 2, "c"));
    ops.extend(text(16, 2, "d"));
    let batch = laid_out(ops);
    let at = |id| {
        frame_of(&batch, id).map(|f| (f.origin.x.0, f.origin.y.0, f.size.width.0, f.size.height.0))
    };
    assert_eq!(at(3), Some((0.0, 0.0, 160.0, 16.0)));
    assert_eq!(at(6), Some((160.0, 0.0, 80.0, 16.0)));
    assert_eq!(at(8), Some((0.0, 16.0, 80.0, 32.0)));
    assert_eq!(at(12), Some((80.0, 16.0, 80.0, 16.0)));
    assert_eq!(at(14), Some((160.0, 16.0, 80.0, 16.0)));
    // The next row's first free track is beside the tall item.
    assert_eq!(at(16), Some((80.0, 32.0, 80.0, 16.0)));
}

#[test]
fn a_charts_margins_are_gutters_of_their_size() {
    // A chart (a box of layers) keeping 58pt at its right and 21pt
    // below for its axes' labels, in a bordered card as wide as the
    // 320pt viewport (a box never lays a child out past its own
    // border, so a wider card would be held to it): seven Cells and a
    // row; a box of content keeps two Cells of spacing.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("width", V::Number(320.0)),
            ("borderWidth", V::Number(1.0)),
        ],
    );
    ops.extend(view(
        3,
        2,
        &[
            ("marginRight", V::Number(58.0)),
            ("marginBottom", V::Number(21.0)),
            ("height", V::Number(32.0)),
        ],
    ));
    ops.extend(view(
        4,
        3,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(0.0)),
            ("top", V::Number(0.0)),
        ],
    ));
    ops.extend(text(5, 4, "41.83"));
    ops.extend(view(10, 2, &[("marginRight", V::Number(58.0))]));
    ops.extend(text(11, 10, "Below"));
    let batch = laid_out(ops);
    let chart = frame_of(&batch, 3).unwrap();
    let below = frame_of(&batch, 10).unwrap();
    assert_eq!(chart.size.width, px(320.0 - 16.0 - 56.0), "{chart:?}");
    assert_eq!(below.size.width, px(320.0 - 16.0 - 16.0), "{below:?}");
    assert_eq!(
        below.origin.y,
        chart.origin.y + chart.size.height + px(16.0)
    );
}

#[test]
fn an_anchor_of_no_width_keeps_its_height_to_center_its_label_in() {
    // An axis's tick label: an absolute line of no width 64pt high
    // (four rows), its label centered in it by automatic margins.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("stretch")),
            ("height", V::Number(96.0)),
        ],
    );
    ops.extend(view(
        3,
        2,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(80.0)),
            ("top", V::Number(0.0)),
            ("width", V::Number(0.0)),
            ("height", V::Number(64.0)),
            ("flexDirection", V::Str("row")),
        ],
    ));
    ops.extend(view(4, 3, &[]));
    ops.extend(view(5, 4, &[("marginVertical", V::Str("auto"))]));
    ops.extend(text(6, 5, "41.83"));
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 3).map(|f| f.size.height), Some(px(64.0)));
    let label = frame_of(&batch, 5).unwrap();
    // Rows 1 or 2 of the four: centered, not at the anchor's top.
    assert!(
        label.origin.y == px(16.0) || label.origin.y == px(32.0),
        "{label:?}"
    );
    assert_eq!(label.size.width, px(40.0), "{label:?}");
}

#[test]
fn a_label_at_an_axis_end_ends_there_whole() {
    // The last tick's label along an x axis: an anchor of no width at
    // the plot's right end, its window aligning the label to its end.
    // The label keeps its width and ends at the tick, inside the plot,
    // rather than being shrunk to `…` past it.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("stretch")),
            ("height", V::Number(32.0)),
        ],
    );
    ops.extend(view(
        3,
        2,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(160.0)),
            ("top", V::Number(0.0)),
            ("width", V::Number(0.0)),
            ("flexDirection", V::Str("row")),
        ],
    ));
    ops.extend(view(
        4,
        3,
        &[
            ("flexGrow", V::Number(1.0)),
            ("minWidth", V::Number(0.0)),
            ("flexDirection", V::Str("row")),
            ("justifyContent", V::Str("flex-end")),
        ],
    ));
    ops.extend(view(
        5,
        4,
        &[
            ("flexShrink", V::Number(0.0)),
            ("marginHorizontal", V::Str("auto")),
        ],
    ));
    ops.extend(text(6, 5, "100.42"));
    let batch = laid_out(ops);
    let label = frame_of(&batch, 5).unwrap();
    assert_eq!(label.size.width, px(48.0), "{label:?}");
    assert_eq!(label.origin.x, px(-48.0), "ends at the tick: {label:?}");
}

#[test]
fn a_card_has_its_border_and_a_padding_row_from_12_points() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("borderWidth", V::Number(1.0)),
            ("padding", V::Number(16.0)),
        ],
    );
    ops.extend(text(3, 2, "Title"));
    ops.extend(view(5, 2, &[]));
    ops.extend(text(6, 5, "One"));
    ops.extend(view(8, 2, &[]));
    ops.extend(text(9, 8, "Two"));
    let batch = laid_out(ops);
    // A border Cell each side, a column and a row of padding:
    // 1 + 1 + 3 + 1 + 1 rows, 1 + 1 + 5 + 1 + 1 columns.
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 72.0, 112.0)));
    assert_eq!(frame_of(&batch, 3), Some(rect(16.0, 32.0, 40.0, 16.0)));
    assert_eq!(frame_of(&batch, 5), Some(rect(16.0, 48.0, 40.0, 16.0)));
    assert_eq!(frame_of(&batch, 8), Some(rect(16.0, 64.0, 40.0, 16.0)));
}

#[test]
fn a_sidebar_keeps_its_columns_and_the_content_fills() {
    let mut ops = view(2, ROOT_ID, &[("flexDirection", V::Str("row"))]);
    ops.extend(view(3, 2, &[("width", V::Number(240.0))]));
    ops.extend(text(4, 3, "Nav"));
    ops.extend(view(6, 2, &[("flexGrow", V::Number(1.0))]));
    ops.extend(text(7, 6, "Body"));
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 3), Some(rect(0.0, 0.0, 240.0, 16.0)));
    assert_eq!(frame_of(&batch, 6), Some(rect(240.0, 0.0, 80.0, 16.0)));
}

#[test]
fn column_gaps_cost_a_row_from_16_points() {
    for (gap, second) in [(12.0, 16.0), (16.0, 32.0), (32.0, 32.0)] {
        let mut ops = view(2, ROOT_ID, &[("rowGap", V::Number(gap))]);
        ops.extend(text(3, 2, "One"));
        ops.extend(text(5, 2, "Two"));
        let batch = laid_out(ops);
        assert_eq!(
            frame_of(&batch, 5).map(|f| f.origin.y),
            Some(Points(second)),
            "a gap of {gap}"
        );
    }
}

#[test]
fn sections_and_card_rows_keep_one_blank_row() {
    let mut ops = view(2, ROOT_ID, &[("rowGap", V::Number(24.0))]);
    // A card: a border, its rows 16pt apart inside.
    ops.extend(view(
        3,
        2,
        &[
            ("borderWidth", V::Number(1.0)),
            ("marginBottom", V::Number(24.0)),
        ],
    ));
    ops.extend(view(4, 3, &[("rowGap", V::Number(16.0))]));
    ops.extend(text(5, 4, "One"));
    ops.extend(text(7, 4, "Two"));
    ops.extend(view(
        9,
        2,
        &[
            ("borderWidth", V::Number(1.0)),
            ("padding", V::Number(12.0)),
        ],
    ));
    ops.extend(view(10, 9, &[]));
    ops.extend(text(11, 10, "Three"));
    let batch = laid_out(ops);
    // Inside the card a blank row between its rows; between the cards
    // one, the gap and the margin collapsed into it; the second card's
    // 12pt padding a row above and below.
    assert_eq!(frame_of(&batch, 7).map(|f| f.origin.y), Some(Points(32.0)));
    assert_eq!(frame_of(&batch, 3), Some(rect(0.0, 0.0, 320.0, 80.0)));
    assert_eq!(frame_of(&batch, 9), Some(rect(0.0, 96.0, 320.0, 80.0)));
}

#[test]
fn a_badge_with_a_dot_is_one_row_of_its_text() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("flexDirection", V::Str("row")),
            ("columnGap", V::Number(6.0)),
            ("height", V::Number(26.0)),
            ("paddingHorizontal", V::Number(10.0)),
            ("borderWidth", V::Number(1.0)),
        ],
    );
    ops.extend(view(
        3,
        2,
        &[("width", V::Number(8.0)), ("height", V::Number(8.0))],
    ));
    ops.extend(text(4, 2, "2 online"));
    let batch = laid_out(ops);
    // The dot draws nothing and is left out; the badge is its text and
    // a column each side, no border.
    assert!(left_out(&batch, 3));
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 80.0, 16.0)));
    assert_eq!(frame_of(&batch, 4), Some(rect(8.0, 0.0, 64.0, 16.0)));
}

#[test]
fn a_gray_key_before_its_name_keeps_its_cell() {
    // A legend's key: an 8pt round dot of a gray series before its
    // name. It is the series' only mark, so it keeps a Cell (a `●`)
    // though its fill has no hue; between two texts, or as light as
    // the page, it is a decoration.
    let row = |fill: &'static str, before: bool| {
        let mut ops = view(
            2,
            ROOT_ID,
            &[
                ("alignSelf", V::Str("flex-start")),
                ("flexDirection", V::Str("row")),
                ("columnGap", V::Number(8.0)),
            ],
        );
        if before {
            ops.extend(text(6, 2, "A"));
        }
        ops.extend(view(
            3,
            2,
            &[
                ("width", V::Number(8.0)),
                ("height", V::Number(8.0)),
                ("borderRadius", V::Number(4.0)),
                ("backgroundColor", V::Str(fill)),
            ],
        ));
        ops.extend(text(4, 2, "Memory"));
        laid_out(ops)
    };
    let key = row("#8a8a8a", false);
    assert_eq!(frame_of(&key, 3), Some(rect(0.0, 0.0, 8.0, 16.0)));
    assert_eq!(frame_of(&key, 4), Some(rect(16.0, 0.0, 48.0, 16.0)));
    assert!(left_out(&row("#8a8a8a", true), 3), "between two texts");
    assert!(left_out(&row("#f4f4f4", false), 3), "as light as the page");
}

#[test]
fn a_list_against_a_frame_s_line_keeps_a_column_from_it() {
    // A tree's box: a border with no padding of its own around a list
    // padded 6pt (no Cell by itself): the rows keep a column from
    // the line on each side, never start or end on it.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("width", V::Number(160.0)),
            ("borderWidth", V::Number(1.0)),
        ],
    );
    ops.extend(view(4, 2, &[("padding", V::Number(6.0))]));
    ops.extend(view(
        6,
        4,
        &[
            ("flexDirection", V::Str("row")),
            ("justifyContent", V::Str("space-between")),
        ],
    ));
    ops.extend(text(8, 6, "app"));
    ops.extend(text(10, 6, "1.4 KB"));
    ops.extend(text(12, 4, "nsh.json"));
    let c = laid_out(ops);
    // 20 columns: the line's, 18 for the list, a column each side of
    // its rows.
    assert_eq!(frame_of(&c, 4), Some(rect(8.0, 16.0, 144.0, 32.0)));
    assert_eq!(frame_of(&c, 6), Some(rect(8.0, 0.0, 128.0, 16.0)));
    assert_eq!(frame_of(&c, 12), Some(rect(8.0, 16.0, 128.0, 16.0)));
}

#[test]
fn a_closed_reveal_takes_no_row() {
    // An accordion's panel sprung shut: a clip of no height around
    // its content, which shows none of it; the next title follows.
    let mut ops = view(2, ROOT_ID, &[("alignSelf", V::Str("flex-start"))]);
    ops.extend(text(4, 2, "Shipping"));
    ops.extend(view(
        6,
        2,
        &[("height", V::Number(0.0)), ("overflow", V::Str("hidden"))],
    ));
    ops.extend(text(8, 6, "Two to five days"));
    ops.extend(text(10, 2, "Returns"));
    let c = laid_out(ops);
    assert_eq!(frame_of(&c, 6).map(|f| f.size.height), Some(Points(0.0)));
    assert_eq!(frame_of(&c, 10).map(|f| f.origin.y), Some(Points(16.0)));
}

#[test]
fn a_tile_keeps_its_content_stacked() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("width", V::Str("48%")),
            ("borderWidth", V::Number(1.0)),
            ("padding", V::Number(12.0)),
            ("rowGap", V::Number(2.0)),
        ],
    );
    ops.push(Op::Listen {
        id: 2,
        event: EventKind::Press,
        enabled: true,
    });
    // An icon in a ringed circle: its layer holds only the icon.
    ops.extend(view(
        3,
        2,
        &[
            ("width", V::Number(32.0)),
            ("height", V::Number(32.0)),
            ("borderWidth", V::Number(1.0)),
            ("marginBottom", V::Number(8.0)),
        ],
    ));
    ops.extend(view(
        4,
        3,
        &[
            ("position", V::Str("absolute")),
            ("top", V::Number(0.0)),
            ("left", V::Number(0.0)),
            ("right", V::Number(0.0)),
            ("bottom", V::Number(0.0)),
        ],
    ));
    ops.extend(node(
        5,
        Tag::Canvas,
        4,
        &[("width", V::Number(16.0)), ("height", V::Number(16.0))],
    ));
    ops.extend(text(6, 2, "Focus"));
    ops.extend(text(8, 2, "Until tomorrow"));
    let batch = laid_out(ops);
    // A control: no border, its title above its detail, as tall as
    // both; 48% of 40 columns is 19.
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 152.0, 32.0)));
    assert_eq!(frame_of(&batch, 6), Some(rect(8.0, 0.0, 136.0, 16.0)));
    assert_eq!(frame_of(&batch, 8), Some(rect(8.0, 16.0, 136.0, 16.0)));
    assert!(left_out(&batch, 5));
    assert!(left_out(&batch, 3));
}

#[test]
fn a_bordered_box_around_one_row_has_no_border() {
    // A tab list: a hairline around a row of tabs, 2pt inside.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("flexDirection", V::Str("row")),
            ("borderWidth", V::Number(1.0)),
            ("padding", V::Number(2.0)),
        ],
    );
    for (id, label) in [(3, "One"), (6, "Two")] {
        ops.extend(view(id, 2, &[("paddingHorizontal", V::Number(8.0))]));
        ops.push(Op::Listen {
            id,
            event: EventKind::Press,
            enabled: true,
        });
        ops.extend(text(id + 1, id, label));
    }
    let batch = laid_out(ops);
    // One row, no border Cells; mounted without its border, so the
    // platform draws none either.
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 80.0, 16.0)));
    assert_eq!(frame_of(&batch, 3), Some(rect(0.0, 0.0, 40.0, 16.0)));
    let widths = view_style_of(&batch, 2).unwrap().borders.widths;
    assert_eq!(widths, Edges::all(Points::ZERO));
}

#[test]
fn a_card_keeps_its_border_mounted() {
    let mut ops = view(2, ROOT_ID, &[("borderWidth", V::Number(1.0))]);
    ops.extend(view(3, 2, &[]));
    ops.extend(text(4, 3, "One"));
    ops.extend(text(6, 3, "Two"));
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 320.0, 64.0)));
    let widths = view_style_of(&batch, 2).unwrap().borders.widths;
    assert_eq!(widths, Edges::all(Points(1.0)));
}

#[test]
fn a_filled_composer_keeps_its_border_around_its_field() {
    let frame = |field: bool| {
        let mut ops = view(
            2,
            ROOT_ID,
            &[
                ("borderWidth", V::Number(1.0)),
                ("borderRadius", V::Number(12.0)),
                ("backgroundColor", V::Str("#333333")),
            ],
        );
        if field {
            ops.extend(node(3, Tag::Input, 2, &[]));
        } else {
            ops.extend(text(3, 2, "Draft"));
        }
        ops.extend(view(6, 2, &[("flexDirection", V::Str("row"))]));
        ops.extend(text(7, 6, "Send"));
        view_style_of(&laid_out_on_surfaces(ops), 2)
            .unwrap()
            .borders
            .widths
    };
    // Around a field the line stays; a plain filled card is its band.
    assert_eq!(frame(true), Edges::all(Points(1.0)));
    assert_eq!(frame(false), Edges::all(Points::ZERO));
}

#[test]
fn an_icon_button_shows_its_label_or_is_left_out() {
    let mut ops = view(2, ROOT_ID, &[("flexDirection", V::Str("row"))]);
    ops.extend(text(3, 2, "Invoice"));
    for (id, label) in [(5, Some("More")), (8, None)] {
        ops.extend(view(
            id,
            2,
            &[("width", V::Number(28.0)), ("height", V::Number(28.0))],
        ));
        ops.push(Op::Listen {
            id,
            event: EventKind::Press,
            enabled: true,
        });
        if let Some(label) = label {
            ops.push(Op::SetProp {
                id,
                prop: Prop::Accessibility(AccessibilityProp::Label(Some(label.into()))),
            });
        }
        ops.extend(node(
            id + 1,
            Tag::Canvas,
            id,
            &[("width", V::Number(16.0)), ("height", V::Number(16.0))],
        ));
    }
    let batch = laid_out(ops);
    // One row: the labelled one is its label, the other left out.
    assert_eq!(
        frame_of(&batch, 2).map(|f| f.size.height),
        Some(Points(16.0))
    );
    assert_eq!(frame_of(&batch, 5), Some(rect(56.0, 0.0, 32.0, 16.0)));
    assert!(left_out(&batch, 8));
    // The painter draws the label of the one laid out as its label.
    assert!(view_style_of(&batch, 5).is_some_and(|s| s.shows_label));
}

#[test]
fn a_cover_control_over_a_card_is_not_shown_as_its_label() {
    // A card's whole-card press target: a labelled control pinned over
    // it (absolute, every inset 0) holding one empty view, and a
    // labelled control holding nothing. Neither is an icon control
    // whose content was left out: their content is nothing, so the
    // layout gives them no row of their label and the painter must not
    // draw it over the card's text.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("padding", V::Number(12.0)),
            ("borderWidth", V::Number(1.0)),
        ],
    );
    ops.extend(text(3, 2, "Card title"));
    for (id, holds) in [(5, true), (7, false)] {
        ops.extend(view(
            id,
            2,
            &[
                ("position", V::Str("absolute")),
                ("top", V::Number(0.0)),
                ("right", V::Number(0.0)),
                ("bottom", V::Number(0.0)),
                ("left", V::Number(0.0)),
            ],
        ));
        ops.push(Op::Listen {
            id,
            event: EventKind::Press,
            enabled: true,
        });
        ops.push(Op::SetProp {
            id,
            prop: Prop::Accessibility(AccessibilityProp::Label(Some("Open the card".into()))),
        });
        if holds {
            ops.extend(view(id + 1, id, &[]));
        }
    }
    let batch = laid_out(ops);
    for id in [5, 7] {
        // Pinned over the card's rows, not one row of its label.
        let frame = frame_of(&batch, id).unwrap();
        assert!(frame.size.height > px(16.0), "{id}: {frame:?}");
        assert!(
            view_style_of(&batch, id).is_none_or(|s| !s.shows_label),
            "{id}"
        );
    }
}

#[test]
fn a_measured_leaf_stops_at_its_maximum_height() {
    // A maximum adds no rows, so it holds for a text and a field as for
    // any box: past it their content scrolls (a field) or is clipped.
    // Thirty rows of 40 columns (320pt) each.
    let long = "x".repeat(40 * 30);
    let mut ops = view(2, ROOT_ID, &[]);
    ops.extend(text(3, 2, &long));
    ops.push(style_op(3, &[("maxHeight", V::Number(80.0))]));
    ops.extend(node(5, Tag::Input, 2, &[("maxHeight", V::Number(80.0))]));
    ops.push(Op::SetProp {
        id: 5,
        prop: Prop::Multiline(true),
    });
    let mut c = core();
    terminal(&mut c, true);
    apply(&mut c, ops);
    let text = frame_of(&c.commit().unwrap(), 3).unwrap();
    c.input_changed(5, &long, 1);
    let field = frame_of(&c.commit().unwrap(), 5).unwrap();
    // Five rows of 16pt, not thirty.
    assert_eq!(text.size.height, px(80.0), "{text:?}");
    assert_eq!(field.size.height, px(80.0), "{field:?}");
    assert_eq!(field.origin.y, px(80.0), "under the text: {field:?}");
    // Short content keeps its own height under the maximum.
    c.input_changed(5, &"x".repeat(50), 2);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 5).map(|f| f.size.height), Some(px(32.0)));
}

#[test]
fn a_badge_in_a_section_head_is_its_text() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("columnGap", V::Number(16.0)),
        ],
    );
    ops.extend(view(3, 2, &[("flex", V::Number(1.0))]));
    ops.extend(text(4, 3, "Team"));
    ops.extend(view(
        6,
        2,
        &[
            ("height", V::Number(16.0)),
            ("borderRadius", V::Number(13.0)),
            ("justifyContent", V::Str("center")),
            ("borderWidth", V::Number(1.0)),
        ],
    ));
    ops.extend(text(7, 6, "2 online"));
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 6), Some(rect(256.0, 0.0, 64.0, 16.0)));
    assert_eq!(frame_of(&batch, 7), Some(rect(0.0, 0.0, 64.0, 16.0)));
}

#[test]
fn a_badge_pinned_over_an_avatar_is_left_out() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("alignItems", V::Str("center")),
            ("columnGap", V::Number(16.0)),
        ],
    );
    ops.extend(view(
        3,
        2,
        &[
            ("width", V::Number(64.0)),
            ("height", V::Number(64.0)),
            ("borderWidth", V::Number(2.0)),
        ],
    ));
    ops.extend(view(
        4,
        3,
        &[
            ("flexGrow", V::Number(1.0)),
            ("alignItems", V::Str("center")),
            ("justifyContent", V::Str("center")),
            ("borderWidth", V::Number(1.0)),
        ],
    ));
    ops.extend(text(5, 4, "M"));
    ops.extend(view(
        7,
        3,
        &[
            ("position", V::Str("absolute")),
            ("right", V::Number(0.0)),
            ("bottom", V::Number(0.0)),
            ("paddingHorizontal", V::Number(6.0)),
            ("height", V::Number(20.0)),
            ("borderWidth", V::Number(2.0)),
        ],
    ));
    ops.extend(text(8, 7, "PRO"));
    ops.extend(view(
        10,
        2,
        &[("flexGrow", V::Number(1.0)), ("rowGap", V::Number(3.0))],
    ));
    ops.extend(text(11, 10, "Margaret Hamilton"));
    ops.extend(text(13, 10, "Flight software"));
    let batch = laid_out(ops);
    // The badge would cover the initials: left out, the initials kept.
    assert!(left_out(&batch, 7));
    assert_eq!(
        frame_of(&batch, 5).map(|f| f.size),
        Some(size_pt(8.0, 16.0))
    );
    // The name above the role, after the avatar and a gap.
    let name = frame_of(&batch, 11).unwrap();
    assert_eq!(name.size, size_pt(248.0, 16.0));
    assert_eq!(
        frame_of(&batch, 13).map(|f| f.origin.y),
        Some(name.origin.y + Points(16.0))
    );
    assert_eq!(frame_of(&batch, 10).map(|f| f.origin.x), Some(Points(72.0)));
}

#[test]
fn a_presence_dot_on_an_avatar_is_one_cell_at_its_corner() {
    // A 32pt avatar (round: its one row of initials, 4 Cells wide)
    // with a 10pt dot of a color of its own at its bottom right: one
    // Cell, the avatar's last; a neutral dot (an offline one) is left
    // out, and so is one in flow.
    let avatar = |dot: &str, absolute: bool| {
        let mut ops = view(2, ROOT_ID, &[("flexDirection", V::Str("row"))]);
        ops.extend(view(
            3,
            2,
            &[
                ("width", V::Number(32.0)),
                ("height", V::Number(32.0)),
                ("borderRadius", V::Number(16.0)),
                ("alignItems", V::Str("center")),
                ("justifyContent", V::Str("center")),
            ],
        ));
        ops.extend(text(4, 3, "AL"));
        let mut style = vec![
            ("width", V::Number(10.0)),
            ("height", V::Number(10.0)),
            ("borderRadius", V::Number(5.0)),
            ("backgroundColor", V::Str(dot)),
        ];
        if absolute {
            style.extend([
                ("position", V::Str("absolute")),
                ("right", V::Number(-1.0)),
                ("bottom", V::Number(-1.0)),
            ]);
        }
        ops.extend(view(6, 3, &style));
        laid_out(ops)
    };
    let online = avatar("#22c55e", true);
    assert!(!left_out(&online, 6));
    assert_eq!(frame_of(&online, 6), Some(rect(24.0, 0.0, 8.0, 16.0)));
    // A square one row high (a list's avatar), beside its initials.
    let mut ops = view(2, ROOT_ID, &[("flexDirection", V::Str("row"))]);
    ops.extend(view(
        3,
        2,
        &[
            ("width", V::Number(32.0)),
            ("height", V::Number(16.0)),
            ("alignItems", V::Str("center")),
            ("justifyContent", V::Str("center")),
        ],
    ));
    ops.extend(text(4, 3, "AL"));
    ops.extend(view(
        6,
        3,
        &[
            ("width", V::Number(10.0)),
            ("height", V::Number(10.0)),
            ("borderRadius", V::Number(5.0)),
            ("backgroundColor", V::Str("#22c55e")),
            ("position", V::Str("absolute")),
            ("right", V::Number(-1.0)),
            ("bottom", V::Number(-1.0)),
        ],
    ));
    let row = laid_out(ops);
    assert_eq!(frame_of(&row, 4).map(|f| f.origin.x), Some(Points(8.0)));
    assert_eq!(frame_of(&row, 6), Some(rect(24.0, 0.0, 8.0, 16.0)));
    assert!(left_out(&avatar("#888888", true), 6));
    assert!(left_out(&avatar("#22c55e", false), 6));
    // Leading a title in a row (an issue's status), one Cell, the
    // row's gap after it.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("alignItems", V::Str("center")),
            ("columnGap", V::Number(8.0)),
        ],
    );
    ops.extend(view(
        3,
        2,
        &[
            ("width", V::Number(8.0)),
            ("height", V::Number(8.0)),
            ("borderRadius", V::Number(4.0)),
            ("backgroundColor", V::Str("#f59e0b")),
        ],
    ));
    ops.extend(text(4, 2, "In progress"));
    let status = laid_out(ops);
    assert_eq!(frame_of(&status, 3), Some(rect(0.0, 0.0, 8.0, 16.0)));
    assert_eq!(frame_of(&status, 4).map(|f| f.origin.x), Some(Points(16.0)));
}

#[test]
fn an_icon_is_left_out_with_its_gap_and_margin() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("columnGap", V::Number(8.0)),
        ],
    );
    ops.extend(node(
        3,
        Tag::Canvas,
        2,
        &[
            ("width", V::Number(20.0)),
            ("height", V::Number(20.0)),
            ("marginRight", V::Number(16.0)),
        ],
    ));
    ops.extend(text(4, 2, "OK"));
    let batch = laid_out(ops);
    assert!(left_out(&batch, 3));
    assert_eq!(frame_of(&batch, 4), Some(rect(0.0, 0.0, 16.0, 16.0)));
}

#[test]
fn an_image_keeps_its_box_unless_it_is_an_icon() {
    let mut ops = node(
        2,
        Tag::Image,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("width", V::Number(200.0)),
            ("height", V::Number(100.0)),
        ],
    );
    ops.extend(node(
        3,
        Tag::Image,
        ROOT_ID,
        &[("width", V::Number(16.0)), ("height", V::Number(16.0))],
    ));
    ops.extend(text(4, ROOT_ID, "After"));
    let batch = laid_out(ops);
    // 25 columns, 6.25 rows to 6: what follows stays below it.
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 200.0, 96.0)));
    // An icon-sized picture (a star, a logo) would be a blot of half
    // blocks: it is left out, and what follows closes up.
    assert!(left_out(&batch, 3));
    assert_eq!(frame_of(&batch, 4), Some(rect(0.0, 96.0, 320.0, 16.0)));
}

#[test]
fn an_icon_image_before_a_label_is_left_out_with_its_gap() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("columnGap", V::Number(8.0)),
        ],
    );
    ops.extend(node(
        3,
        Tag::Image,
        2,
        &[("width", V::Number(16.0)), ("height", V::Number(16.0))],
    ));
    ops.extend(text(4, 2, "Inbox"));
    // An avatar a little larger than a glyph keeps its picture.
    ops.extend(node(
        6,
        Tag::Image,
        ROOT_ID,
        &[("width", V::Number(24.0)), ("height", V::Number(24.0))],
    ));
    let batch = laid_out(ops);
    assert!(left_out(&batch, 3));
    assert_eq!(frame_of(&batch, 4).map(|f| f.origin.x), Some(Points(0.0)));
    assert!(!left_out(&batch, 6));
}

#[test]
fn an_avatar_holding_only_its_picture_keeps_its_rows() {
    // An avatar 40pt square: its initials gone once its picture has
    // loaded, it holds only the picture over it (absolute), filling it.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("width", V::Number(40.0)),
            ("height", V::Number(40.0)),
        ],
    );
    ops.extend(view(3, 2, &[("flexGrow", V::Number(1.0))]));
    ops.extend(node(
        4,
        Tag::Image,
        3,
        &[
            ("position", V::Str("absolute")),
            ("top", V::Number(0.0)),
            ("left", V::Number(0.0)),
            ("right", V::Number(0.0)),
            ("bottom", V::Number(0.0)),
        ],
    ));
    let batch = laid_out(ops);
    // Five columns, 2.5 rows to 2.
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 40.0, 32.0)));
    assert_eq!(frame_of(&batch, 3), Some(rect(0.0, 0.0, 40.0, 32.0)));
    assert_eq!(frame_of(&batch, 4), Some(rect(0.0, 0.0, 40.0, 32.0)));
}

#[test]
fn a_box_holding_a_growing_scroll_view_keeps_its_explicit_height() {
    // A picker 160pt tall: a search row, then its grid in a scroll view
    // growing into what is left, which has no rows of its content.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("height", V::Number(160.0)),
        ],
    );
    ops.extend(text(3, 2, "Search"));
    ops.extend(node(5, Tag::Scroll, 2, &[("flexGrow", V::Number(1.0))]));
    ops.extend(text(6, 5, "Grid"));
    let batch = laid_out(ops);
    // Ten rows: one for the search, nine for the grid.
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(160.0));
    assert_eq!(frame_of(&batch, 5).map(|f| f.size.height.0), Some(144.0));
}

#[test]
fn a_chart_sized_canvas_keeps_its_size_in_cells() {
    let batch = laid_out(node(
        2,
        Tag::Canvas,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("width", V::Number(300.0)),
            ("height", V::Number(200.0)),
        ],
    ));
    // 37.5 columns and 12.5 rows, halves rounding down.
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 296.0, 192.0)));
}

#[test]
fn justify_space_between_puts_the_space_between() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("justifyContent", V::Str("space-between")),
        ],
    );
    ops.extend(text(3, 2, "A"));
    ops.extend(text(5, 2, "B"));
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 3), Some(rect(0.0, 0.0, 8.0, 16.0)));
    assert_eq!(frame_of(&batch, 5), Some(rect(312.0, 0.0, 8.0, 16.0)));
}

#[test]
fn wrapped_children_take_lines() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("flexWrap", V::Str("wrap")),
            ("alignSelf", V::Str("flex-start")),
            ("width", V::Number(80.0)),
            ("columnGap", V::Number(8.0)),
        ],
    );
    for id in [3, 5, 7] {
        ops.extend(text(id, 2, "abcd"));
    }
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 3), Some(rect(0.0, 0.0, 32.0, 16.0)));
    assert_eq!(frame_of(&batch, 5), Some(rect(40.0, 0.0, 32.0, 16.0)));
    assert_eq!(frame_of(&batch, 7), Some(rect(0.0, 16.0, 32.0, 16.0)));
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 80.0, 32.0)));
}

#[test]
fn an_absolute_child_is_placed_by_its_insets() {
    let mut ops = view(2, ROOT_ID, &[("height", V::Number(100.0))]);
    ops.extend(text(3, 2, "In flow"));
    ops.extend(view(
        5,
        2,
        &[
            ("position", V::Str("absolute")),
            ("top", V::Number(16.0)),
            ("left", V::Number(16.0)),
        ],
    ));
    ops.extend(text(6, 5, "X"));
    let batch = laid_out(ops);
    // It takes no room: the text in flow stays at the top.
    assert_eq!(frame_of(&batch, 3), Some(rect(0.0, 0.0, 320.0, 16.0)));
    assert_eq!(frame_of(&batch, 5), Some(rect(16.0, 16.0, 8.0, 16.0)));
}

#[test]
fn a_scroll_view_lays_its_content_out_unbounded() {
    let mut ops = node(2, Tag::Scroll, ROOT_ID, &[("height", V::Number(64.0))]);
    for i in 0..10u32 {
        ops.extend(text(10 + 2 * i, 2, "Line"));
    }
    let batch = laid_out(ops);
    // Four rows of it shown, all ten laid out, a column narrower than
    // the view for its bar.
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 320.0, 64.0)));
    assert_eq!(frame_of(&batch, 28), Some(rect(0.0, 144.0, 312.0, 16.0)));
    let content = batch.items.iter().find_map(|i| match i {
        MountItem::ScrollContent { id: 2, size } => Some(*size),
        _ => None,
    });
    assert_eq!(content, Some(size_pt(320.0, 160.0)));
}

#[test]
fn a_vertical_scroll_view_wraps_rows_within_its_width() {
    let mut ops = node(
        2,
        Tag::Scroll,
        ROOT_ID,
        &[
            ("width", V::Number(96.0)),
            ("height", V::Number(32.0)),
            ("flexDirection", V::Str("row")),
            ("flexWrap", V::Str("wrap")),
        ],
    );
    for id in [3, 5, 7, 9, 11, 13, 15] {
        ops.extend(text(id, 2, "chip"));
    }
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 96.0, 32.0)));
    assert_eq!(frame_of(&batch, 7), Some(rect(0.0, 16.0, 32.0, 16.0)));
    assert_eq!(frame_of(&batch, 15), Some(rect(0.0, 48.0, 32.0, 16.0)));
    assert_eq!(scroll_content_size(&batch, 2), Some(size_pt(96.0, 64.0)));
}

/// A padded scroll view's content holds its padding once on each
/// side, as with Taffy's layout: a horizontal one's column of padding
/// each side (from 16pt) around a text that fits is as wide as the
/// view, and around a wider one scrolls to the right column and no
/// further.
#[test]
fn a_scroll_view_holds_its_trailing_padding_once() {
    let content = |width: f32| {
        let mut ops = node(
            2,
            Tag::Scroll,
            ROOT_ID,
            &[("width", V::Number(160.0)), ("padding", V::Number(16.0))],
        );
        ops.push(Op::SetProp {
            id: 2,
            prop: Prop::Horizontal(true),
        });
        ops.extend(node(
            4,
            Tag::Text,
            2,
            &[("width", V::Number(width)), ("flexShrink", V::Number(0.0))],
        ));
        ops.push(Op::CreateText {
            id: 5,
            text: "ABCDE".into(),
        });
        ops.push(Op::Insert {
            parent: 4,
            child: 5,
            before: None,
        });
        let batch = laid_out(ops);
        assert_eq!(frame_of(&batch, 4).map(|f| f.origin.x.0), Some(8.0));
        batch.items.iter().find_map(|i| match i {
            MountItem::ScrollContent { id: 2, size } => Some(size.width.0),
            _ => None,
        })
    };
    assert_eq!(content(144.0), Some(160.0));
    assert_eq!(content(400.0), Some(416.0));
}

#[test]
fn a_horizontal_scroll_view_lays_its_content_out_unbounded_along_x() {
    let mut ops = node(2, Tag::Scroll, ROOT_ID, &[("width", V::Number(24.0))]);
    ops.push(Op::SetProp {
        id: 2,
        prop: Prop::Horizontal(true),
    });
    ops.extend(node(
        4,
        Tag::Text,
        2,
        &[("width", V::Number(40.0)), ("flexShrink", V::Number(0.0))],
    ));
    ops.push(Op::CreateText {
        id: 5,
        text: "ABCDE".into(),
    });
    ops.push(Op::Insert {
        parent: 4,
        child: 5,
        before: None,
    });
    let batch = laid_out(ops);
    // Three columns shown, the text's five laid out.
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 24.0, 16.0)));
    assert_eq!(frame_of(&batch, 4), Some(rect(0.0, 0.0, 40.0, 16.0)));
    let content = batch.items.iter().find_map(|i| match i {
        MountItem::ScrollContent { id: 2, size } => Some(*size),
        _ => None,
    });
    assert_eq!(content, Some(size_pt(40.0, 16.0)));
}

#[test]
fn a_native_component_takes_its_explicit_size() {
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Native,
        },
        Op::SetProp {
            id: 2,
            prop: Prop::Component("example.label".into()),
        },
    ];
    ops.push(style_op(
        2,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("width", V::Number(80.0)),
            ("height", V::Number(32.0)),
        ],
    ));
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    let batch = laid_out(ops);
    // Laid out where the platform draws it, or leaves it blank.
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 80.0, 32.0)));
}

/// The border widths node `id` is mounted with, last.
fn widths(batch: &MountBatch, id: NodeId) -> Option<Edges<Points>> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::ViewStyle { id: v, style } if *v == id => Some(style.borders.widths),
        _ => None,
    })
}

/// Laid out in a dark terminal (its page black).
fn laid_out_on_surfaces(ops: Vec<Op>) -> MountBatch {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        cell: Some(size_pt(8.0, 16.0)),
        dark: true,
        ..Default::default()
    });
    apply(&mut c, ops);
    c.commit().unwrap()
}

#[test]
fn a_circle_has_no_border_and_keeps_its_initials_on_a_row() {
    let mut ops = view(2, ROOT_ID, &[("flexDirection", V::Str("row"))]);
    ops.extend(view(
        3,
        2,
        &[
            ("width", V::Number(20.0)),
            ("height", V::Number(20.0)),
            ("borderRadius", V::Number(10.0)),
            ("borderWidth", V::Number(1.0)),
            ("alignItems", V::Str("center")),
            ("justifyContent", V::Str("center")),
        ],
    ));
    ops.extend(view(4, 3, &[]));
    ops.extend(text(5, 4, "DK"));
    let batch = laid_out(ops);
    // Two columns, no border: its initials on one row.
    assert_eq!(frame_of(&batch, 3), Some(rect(0.0, 0.0, 16.0, 16.0)));
    assert_eq!(frame_of(&batch, 5), Some(rect(0.0, 0.0, 16.0, 16.0)));
}

#[test]
fn a_text_keeps_its_longest_word_while_a_sibling_can_shrink() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("width", V::Number(120.0)),
            ("columnGap", V::Number(24.0)),
        ],
    );
    ops.extend(text(3, 2, "Hello world"));
    ops.extend(view(5, 2, &[]));
    ops.extend(text(6, 5, "Description"));
    let batch = laid_out(ops);
    // 11 + 2 + 11 columns in 15: the gap gives one, then both texts
    // their columns down to their longest words.
    let a = frame_of(&batch, 3).unwrap();
    let b = frame_of(&batch, 5).unwrap();
    assert!(a.size.width >= Points(40.0), "{a:?}");
    assert!(b.size.width >= Points(40.0), "{b:?}");
    assert!(b.origin.x - (a.origin.x + a.size.width) <= Points(8.0));
}

#[test]
fn a_track_over_a_blank_rail_is_placed() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("width", V::Number(80.0)),
        ],
    );
    ops.push(Op::Listen {
        id: 2,
        event: EventKind::Press,
        enabled: true,
    });
    ops.extend(text(3, 2, " "));
    ops.extend(view(
        5,
        2,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(0.0)),
            ("top", V::Number(0.0)),
            ("width", V::Number(40.0)),
        ],
    ));
    ops.extend(text(6, 5, "━━━━━"));
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 5), Some(rect(0.0, 0.0, 40.0, 16.0)));
}

#[test]
fn a_bar_pinned_over_a_scroll_view_is_placed() {
    let mut ops = view(2, ROOT_ID, &[]);
    ops.extend(node(3, Tag::Scroll, 2, &[("height", V::Number(64.0))]));
    for i in 0..6u32 {
        ops.extend(text(10 + 2 * i, 3, "Line"));
    }
    ops.extend(view(
        30,
        2,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(0.0)),
            ("right", V::Number(0.0)),
            ("bottom", V::Number(0.0)),
        ],
    ));
    ops.extend(text(31, 30, "Search"));
    let batch = laid_out(ops);
    // Over the scroll view's last row, not left out.
    let bar = frame_of(&batch, 30).unwrap();
    assert_eq!(
        (bar.origin.y, bar.size.height),
        (Points(48.0), Points(16.0))
    );
    assert!(!left_out(&batch, 31));
}

#[test]
fn a_filled_box_is_a_surface_with_padding_and_no_border() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("backgroundColor", V::Str("#333333")),
            ("borderWidth", V::Number(1.0)),
            ("borderColor", V::Str("#3a3a3a")),
            ("padding", V::Number(16.0)),
        ],
    );
    ops.extend(text(3, 2, "Title"));
    ops.extend(view(5, 2, &[]));
    ops.extend(text(6, 5, "Body"));
    let batch = laid_out_on_surfaces(ops);
    // A row of padding above and below, two columns each side.
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 320.0, 64.0)));
    assert_eq!(
        frame_of(&batch, 3).map(|f| f.origin),
        Some(point(Points(16.0), Points(16.0)))
    );
    assert_eq!(widths(&batch, 2), Some(Edges::all(Points::ZERO)));
}

#[test]
fn a_filled_box_draws_no_border_however_it_stands_out() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("backgroundColor", V::Str("#1a1a1a")),
            ("borderWidth", V::Number(1.0)),
            ("borderColor", V::Str("#ffffff")),
            ("padding", V::Number(16.0)),
        ],
    );
    ops.extend(text(3, 2, "Title"));
    ops.extend(view(5, 2, &[]));
    ops.extend(text(6, 5, "Body"));
    let batch = laid_out_on_surfaces(ops);
    // A face is a line or a fill, never both: a surface's padding, no
    // border Cell, however its line stands out.
    assert_eq!(
        frame_of(&batch, 3).map(|f| f.origin),
        Some(point(Points(16.0), Points(16.0)))
    );
    assert_eq!(widths(&batch, 2), Some(Edges::all(Points::ZERO)));
    // Where fills are not bands it is laid out the same: the color
    // depth never moves anything.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("backgroundColor", V::Str("#1a1a1a")),
            ("borderWidth", V::Number(1.0)),
            ("borderColor", V::Str("#ffffff")),
            ("padding", V::Number(16.0)),
        ],
    );
    ops.extend(text(3, 2, "Title"));
    ops.extend(view(5, 2, &[]));
    ops.extend(text(6, 5, "Body"));
    let batch = laid_out(ops);
    assert_eq!(
        frame_of(&batch, 3).map(|f| f.origin),
        Some(point(Points(16.0), Points(16.0)))
    );
    assert_eq!(widths(&batch, 2), Some(Edges::all(Points::ZERO)));
}

#[test]
fn a_fill_of_its_parents_color_is_no_surface() {
    let mut ops = view(2, ROOT_ID, &[("backgroundColor", V::Str("#000000"))]);
    ops.extend(view(
        3,
        2,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("backgroundColor", V::Str("#000000")),
            ("paddingHorizontal", V::Number(16.0)),
        ],
    ));
    ops.extend(text(4, 3, "Same"));
    ops.extend(view(6, 3, &[]));
    ops.extend(text(7, 6, "Box"));
    let batch = laid_out_on_surfaces(ops);
    // A column of padding as any box, not a surface's two.
    assert_eq!(frame_of(&batch, 4).map(|f| f.origin.x), Some(Points(8.0)));
}

#[test]
fn stacked_avatars_keep_their_initials_and_a_column_apart() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("alignItems", V::Str("center")),
        ],
    );
    for (n, initials) in ["DK", "FA", "MH", "+1.3k"].iter().enumerate() {
        let id = 10 + 10 * n as NodeId;
        let margin = if n == 0 { 0.0 } else { -8.0 };
        ops.extend(view(
            id,
            2,
            &[
                ("width", V::Number(20.0)),
                ("height", V::Number(20.0)),
                ("borderRadius", V::Number(10.0)),
                ("borderWidth", V::Number(2.0)),
                ("marginLeft", V::Number(margin)),
                ("flexShrink", V::Number(0.0)),
            ],
        ));
        ops.extend(view(id + 1, id, &[("flexGrow", V::Number(1.0))]));
        ops.extend(text(id + 2, id + 1, initials));
    }
    let batch = laid_out(ops);
    // `DK FA MH +1.3k`: no borders, the initials on a row, a column
    // between the avatars the negative margins stacked.
    assert_eq!(frame_of(&batch, 10), Some(rect(0.0, 0.0, 16.0, 16.0)));
    assert_eq!(frame_of(&batch, 20), Some(rect(24.0, 0.0, 16.0, 16.0)));
    assert_eq!(frame_of(&batch, 30), Some(rect(48.0, 0.0, 16.0, 16.0)));
    assert_eq!(frame_of(&batch, 40), Some(rect(72.0, 0.0, 40.0, 16.0)));
    assert_eq!(frame_of(&batch, 42), Some(rect(0.0, 0.0, 40.0, 16.0)));
}

/// A pressable view `id` in `parent`, labelled `label` when given.
fn pressable(id: NodeId, parent: NodeId, props: &[(&str, V<'_>)], label: Option<&str>) -> Vec<Op> {
    let mut ops = view(id, parent, props);
    ops.push(Op::Listen {
        id,
        event: EventKind::Press,
        enabled: true,
    });
    if let Some(label) = label {
        ops.push(Op::SetProp {
            id,
            prop: Prop::Accessibility(AccessibilityProp::Label(Some(label.into()))),
        });
    }
    ops
}

#[test]
fn a_split_button_is_one_row_without_a_border() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("alignSelf", V::Str("flex-start")),
            ("borderWidth", V::Number(1.0)),
            ("paddingVertical", V::Number(12.0)),
        ],
    );
    ops.extend(pressable(
        3,
        2,
        &[("paddingHorizontal", V::Number(12.0))],
        None,
    ));
    ops.extend(text(4, 3, "Squash and merge"));
    ops.extend(pressable(
        6,
        2,
        &[("width", V::Number(32.0)), ("height", V::Number(32.0))],
        Some("More"),
    ));
    ops.extend(node(
        7,
        Tag::Canvas,
        6,
        &[("width", V::Number(16.0)), ("height", V::Number(16.0))],
    ));
    let batch = laid_out(ops);
    // A group of controls is never a card: one row, no border.
    assert_eq!(
        frame_of(&batch, 2).map(|f| f.size.height),
        Some(Points(16.0))
    );
    assert_eq!(
        frame_of(&batch, 4).map(|f| f.size),
        Some(size_pt(128.0, 16.0))
    );
    assert!(!left_out(&batch, 6));
    assert_eq!(widths(&batch, 2), Some(Edges::all(Points::ZERO)));
    // Its label and the menu's, `More`, two blank columns apart: the
    // label's padding and one.
    let (main, more) = (frame_of(&batch, 3).unwrap(), frame_of(&batch, 6).unwrap());
    assert_eq!(
        more.origin.x - (main.origin.x + main.size.width),
        Points(8.0)
    );
}

#[test]
fn a_steppers_pair_of_marks_reads_as_one_and_marks_beside_more_keep_a_column() {
    // A number input's steppers: `▴` and `▾` alone in their box, and
    // the same two marks with a third (a clear `×`) in another.
    let marks = |id: NodeId, parent: NodeId, glyphs: &[&str]| {
        let mut ops = view(
            id,
            parent,
            &[
                ("flexDirection", V::Str("row")),
                ("alignSelf", V::Str("flex-start")),
            ],
        );
        for (i, glyph) in glyphs.iter().enumerate() {
            let button = id + 2 + 4 * i as NodeId;
            ops.extend(pressable(button, id, &[], None));
            ops.extend(text(button + 2, button, glyph));
        }
        ops
    };
    let mut ops = marks(2, ROOT_ID, &["▴", "▾"]);
    ops.extend(marks(20, ROOT_ID, &["×", "▴", "▾"]));
    let batch = laid_out_on_surfaces(ops);
    let x = |id: NodeId| frame_of(&batch, id).map(|f| f.origin.x);
    // The pair: side by side, two columns in all.
    assert_eq!((x(4), x(8)), (Some(Points::ZERO), Some(Points(8.0))));
    assert_eq!(
        frame_of(&batch, 2).map(|f| f.size.width),
        Some(Points(16.0))
    );
    // Three marks: a column between each.
    assert_eq!(
        (x(22), x(26), x(30)),
        (Some(Points::ZERO), Some(Points(16.0)), Some(Points(32.0)))
    );
}

#[test]
fn a_filled_split_button_is_one_row_where_fills_are_not_bands() {
    // The gallery's: a filled, framed pill of the main action, a
    // divider and the menu's trigger in the menu's view, in a terminal
    // that shows no bands (16 colors, no colors).
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("alignSelf", V::Str("flex-start")),
            ("alignItems", V::Str("stretch")),
            ("borderWidth", V::Number(1.0)),
            ("borderRadius", V::Number(8.0)),
            ("backgroundColor", V::Str("#2563eb")),
        ],
    );
    ops.extend(pressable(
        3,
        2,
        &[
            ("height", V::Number(40.0)),
            ("paddingHorizontal", V::Number(16.0)),
        ],
        None,
    ));
    ops.extend(text(4, 3, "Squash and merge"));
    ops.extend(view(
        6,
        2,
        &[
            ("width", V::Number(1.0)),
            ("backgroundColor", V::Str("#ffffff")),
        ],
    ));
    ops.extend(view(8, 2, &[]));
    ops.extend(pressable(
        10,
        8,
        &[("width", V::Number(40.0)), ("height", V::Number(40.0))],
        Some("Merge options"),
    ));
    ops.extend(node(
        12,
        Tag::Canvas,
        10,
        &[("width", V::Number(14.0)), ("height", V::Number(14.0))],
    ));
    let batch = laid_out(ops);
    // One row, no border, its label whole.
    assert_eq!(
        frame_of(&batch, 2).map(|f| f.size.height),
        Some(Points(16.0))
    );
    assert_eq!(widths(&batch, 2), Some(Edges::all(Points::ZERO)));
    assert_eq!(
        frame_of(&batch, 4).map(|f| f.size),
        Some(size_pt(128.0, 16.0))
    );
}

#[test]
fn a_filled_card_around_an_inset_well_draws_no_line() {
    // The gallery's Dock: a framed card padded 5pt around an inset well
    // with a line of its own, drawn as one frame where fills are bands.
    let framed_card = |ops: &mut Vec<Op>| {
        ops.extend(view(
            2,
            ROOT_ID,
            &[
                ("flex", V::Number(1.0)),
                ("padding", V::Number(5.0)),
                ("gap", V::Number(5.0)),
                ("borderWidth", V::Number(1.0)),
                ("borderRadius", V::Number(12.0)),
                ("borderColor", V::Str("#b0b0b0")),
                ("backgroundColor", V::Str("#262626")),
            ],
        ));
    };
    let mut ops = Vec::new();
    framed_card(&mut ops);
    ops.extend(view(
        3,
        2,
        &[
            ("flex", V::Number(1.0)),
            ("borderWidth", V::Number(1.0)),
            ("borderRadius", V::Number(8.0)),
            ("borderColor", V::Str("#b0b0b0")),
            ("backgroundColor", V::Str("#0a0a0a")),
        ],
    ));
    ops.extend(view(4, 3, &[("paddingLeft", V::Number(12.0))]));
    ops.extend(text(5, 4, "Files"));
    let batch = laid_out_on_surfaces(ops);
    // A face is a line or a fill, never both: the filled card and the
    // well inside it draw no line, their colors set them apart.
    assert!(widths(&batch, 2).is_none_or(|w| w == Edges::all(Points::ZERO)));
    assert!(widths(&batch, 3).is_none_or(|w| w == Edges::all(Points::ZERO)));
    // The card's 5pt is a column each side, the well's edge.
    let (card, well) = (frame_of(&batch, 2).unwrap(), frame_of(&batch, 3).unwrap());
    assert_eq!(well.origin.x, Points(8.0));
    assert_eq!(
        card.size.width - (well.origin.x + well.size.width),
        Points(8.0)
    );
    // A text right in the card (beside a box: a card of texts alone is
    // a one-row chip) keeps that column off its band's edge.
    let mut ops = Vec::new();
    framed_card(&mut ops);
    ops.extend(text(3, 2, "Files"));
    ops.extend(view(5, 2, &[]));
    ops.extend(text(6, 5, "Open"));
    let batch = laid_out_on_surfaces(ops);
    assert_eq!(frame_of(&batch, 3).map(|f| f.origin.x), Some(Points(8.0)));
}

#[test]
fn a_band_whose_line_a_padded_card_leaves_out_lies_against_the_cards_line() {
    // The gallery's inline command palette: a card padded a Cell inside
    // its line, holding (through a wrapper of no insets) a framed,
    // filled palette and a caption under it.
    let ops = |ops: &mut Vec<Op>| {
        ops.extend(view(
            2,
            ROOT_ID,
            &[
                ("borderWidth", V::Number(1.0)),
                ("borderColor", V::Str("#b0b0b0")),
                ("paddingHorizontal", V::Number(15.0)),
                ("paddingVertical", V::Number(15.0)),
            ],
        ));
        ops.extend(view(3, 2, &[]));
        ops.extend(view(
            4,
            3,
            &[
                ("borderWidth", V::Number(1.0)),
                ("borderRadius", V::Number(12.0)),
                ("borderColor", V::Str("#b0b0b0")),
                ("backgroundColor", V::Str("#262626")),
                ("overflow", V::Str("hidden")),
            ],
        ));
        ops.extend(view(5, 4, &[("paddingHorizontal", V::Number(8.0))]));
        ops.extend(text(6, 5, "Inbox"));
        ops.extend(view(8, 4, &[("paddingHorizontal", V::Number(8.0))]));
        ops.extend(text(9, 8, "Archive"));
        ops.extend(text(11, 3, "In Inbox"));
    };
    let mut all = Vec::new();
    ops(&mut all);
    let batch = laid_out_on_surfaces(all);
    let wrapper = frame_of(&batch, 3).unwrap();
    let palette = frame_of(&batch, 4).unwrap();
    // The palette drops its line and reaches across the card's padding
    // to its line on both sides.
    assert!(widths(&batch, 4).is_none_or(|w| w == Edges::all(Points::ZERO)));
    assert_eq!(wrapper.origin.x, Points(16.0));
    assert_eq!(palette.origin.x, Points(-8.0));
    assert_eq!(palette.size.width, wrapper.size.width + Points(16.0));
    // Its rows' text starts where the caption under it does: one column
    // inside the card's line, once.
    let row = frame_of(&batch, 5).unwrap();
    let label = frame_of(&batch, 6).unwrap();
    assert_eq!(
        palette.origin.x + row.origin.x + label.origin.x,
        Points(0.0)
    );
    assert_eq!(frame_of(&batch, 11).map(|f| f.origin.x), Some(Points(0.0)));
    // Laid out the same where fills are left out: the color depth
    // never moves anything.
    let mut all = Vec::new();
    ops(&mut all);
    let batch = laid_out(all);
    assert!(widths(&batch, 4).is_none_or(|w| w == Edges::all(Points::ZERO)));
    assert_eq!(frame_of(&batch, 4).map(|f| f.origin.x), Some(Points(-8.0)));
}

#[test]
fn a_fields_marks_and_suffix_keep_one_column_apart() {
    // A combobox's row in a terminal: the field, its `×` and `▾`, and
    // the app's `⌘K` a margin after them.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("width", V::Number(400.0)),
        ],
    );
    ops.extend(node(4, Tag::Input, 2, &[("flexGrow", V::Number(1.0))]));
    ops.extend(pressable(6, 2, &[], None));
    ops.extend(text(8, 6, "×"));
    ops.extend(pressable(10, 2, &[], None));
    ops.extend(text(12, 10, "▾"));
    ops.extend(text(14, 2, "⌘K"));
    ops.push(style_op(14, &[("marginLeft", V::Number(8.0))]));
    let batch = laid_out(ops);
    let (clear, toggle, keys) = (
        frame_of(&batch, 6).unwrap(),
        frame_of(&batch, 10).unwrap(),
        frame_of(&batch, 14).unwrap(),
    );
    assert_eq!(clear.size.width, Points(8.0));
    assert_eq!(
        toggle.origin.x - (clear.origin.x + clear.size.width),
        Points(8.0)
    );
    assert_eq!(
        keys.origin.x - (toggle.origin.x + toggle.size.width),
        Points(8.0)
    );
}

#[test]
fn a_prefix_showing_nothing_spaces_nothing_before_the_field() {
    // A field's prefix holding only its focus ring (its icon left out
    // in a terminal), with the column the field keeps after a prefix.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("width", V::Number(400.0)),
        ],
    );
    ops.extend(view(4, 2, &[("marginRight", V::Number(8.0))]));
    ops.extend(view(
        6,
        4,
        &[
            ("position", V::Str("absolute")),
            ("top", V::Number(0.0)),
            ("left", V::Number(0.0)),
            ("right", V::Number(0.0)),
            ("bottom", V::Number(0.0)),
            ("borderWidth", V::Number(1.0)),
        ],
    ));
    ops.extend(node(8, Tag::Input, 2, &[("flexGrow", V::Number(1.0))]));
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 8).map(|f| f.origin.x), Some(Points(0.0)));
}

#[test]
fn a_filled_split_buttons_halves_keep_a_column_apart() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("alignSelf", V::Str("flex-start")),
            ("backgroundColor", V::Str("#2563eb")),
        ],
    );
    ops.extend(pressable(
        3,
        2,
        &[("paddingHorizontal", V::Number(12.0))],
        None,
    ));
    ops.extend(text(4, 3, "Merge"));
    ops.extend(pressable(
        6,
        2,
        &[("width", V::Number(32.0)), ("height", V::Number(32.0))],
        Some("More"),
    ));
    ops.extend(node(
        7,
        Tag::Canvas,
        6,
        &[("width", V::Number(16.0)), ("height", V::Number(16.0))],
    ));
    let batch = laid_out_on_surfaces(ops);
    // One band: a column of the page between its halves, so they read
    // as two.
    let (main, more) = (frame_of(&batch, 3).unwrap(), frame_of(&batch, 6).unwrap());
    assert_eq!(
        more.origin.x - (main.origin.x + main.size.width),
        Points(8.0)
    );
}

#[test]
fn icon_buttons_give_their_labels_before_a_text_wraps() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("width", V::Number(240.0)),
        ],
    );
    ops.extend(view(3, 2, &[("flex", V::Number(1.0))]));
    ops.extend(text(4, 3, "Harbor at dawn.jpg"));
    for (id, label) in [(10, "Add to favorites"), (20, "Share"), (30, "Delete")] {
        ops.extend(pressable(
            id,
            2,
            &[("width", V::Number(28.0)), ("height", V::Number(28.0))],
            Some(label),
        ));
        ops.extend(node(
            id + 1,
            Tag::Canvas,
            id,
            &[("width", V::Number(16.0)), ("height", V::Number(16.0))],
        ));
    }
    let batch = laid_out(ops);
    // 30 columns: the name keeps its 18 on one row, the labels share
    // what is left, cut short or left out.
    assert_eq!(
        frame_of(&batch, 4).map(|f| f.size),
        Some(size_pt(144.0, 16.0))
    );
    let labels: i32 = [10, 20, 30]
        .iter()
        .map(|&id| frame_of(&batch, id).map_or(0, |f| (f.size.width.0 / 8.0) as i32))
        .sum();
    assert!(labels <= 12, "{labels}");
}

#[test]
fn a_nested_group_of_icon_buttons_gives_its_labels_before_a_text_wraps() {
    // The gallery's card: the name and its details in a column that
    // fills the row, the icon buttons in a row of their own.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("alignItems", V::Str("center")),
            ("gap", V::Number(12.0)),
            ("width", V::Number(320.0)),
        ],
    );
    ops.extend(view(
        3,
        2,
        &[("flex", V::Number(1.0)), ("gap", V::Number(2.0))],
    ));
    ops.extend(text(4, 3, "Harbor at dawn.jpg"));
    ops.extend(text(6, 3, "4032 × 3024 · 3.2 MB"));
    ops.extend(view(
        8,
        2,
        &[
            ("flexDirection", V::Str("row")),
            ("alignItems", V::Str("center")),
            ("gap", V::Number(4.0)),
        ],
    ));
    let labels = [
        (10, "Add to favorites"),
        (20, "Share…"),
        (30, "Download"),
        (40, "Move to the trash"),
    ];
    for (id, label) in labels {
        ops.extend(pressable(
            id,
            8,
            &[("width", V::Number(40.0)), ("height", V::Number(40.0))],
            Some(label),
        ));
        ops.extend(view(id + 1, id, &[]));
        ops.extend(node(
            id + 2,
            Tag::Canvas,
            id + 1,
            &[("width", V::Number(18.0)), ("height", V::Number(18.0))],
        ));
    }
    let batch = laid_out(ops);
    // 40 columns: both texts keep one row each, the group gives.
    assert_eq!(
        frame_of(&batch, 4).map(|f| f.size.height),
        Some(Points(16.0))
    );
    assert_eq!(
        frame_of(&batch, 6).map(|f| f.size.height),
        Some(Points(16.0))
    );
    let group = frame_of(&batch, 8).unwrap();
    assert!(group.size.width.0 / 8.0 <= 19.0, "{group:?}");
}

#[test]
fn a_badge_of_an_explicit_height_is_not_stretched_down_a_row() {
    // A section's head: its title and subtitle, the badge beside them.
    let mut ops = view(
        2,
        ROOT_ID,
        &[("flexDirection", V::Str("row")), ("gap", V::Number(16.0))],
    );
    ops.extend(view(3, 2, &[("flex", V::Number(1.0))]));
    ops.extend(text(4, 3, "Split button"));
    ops.extend(text(6, 3, "The main action"));
    ops.extend(view(
        8,
        2,
        &[
            ("height", V::Number(16.0)),
            ("justifyContent", V::Str("center")),
            ("backgroundColor", V::Str("#333333")),
        ],
    ));
    ops.extend(text(9, 8, "Open"));
    let batch = laid_out_on_surfaces(ops);
    assert_eq!(
        frame_of(&batch, 8).map(|f| (f.origin.y, f.size.height)),
        Some((Points(0.0), Points(16.0)))
    );
}

#[test]
fn a_trigger_whose_chevron_grows_shows_its_label() {
    let mut ops = view(2, ROOT_ID, &[("flexDirection", V::Str("row"))]);
    ops.extend(pressable(
        10,
        2,
        &[("width", V::Number(40.0)), ("height", V::Number(40.0))],
        Some("Merge options"),
    ));
    // A layer that grows to center the chevron, as a menu trigger's.
    ops.extend(view(11, 10, &[("flexGrow", V::Number(1.0))]));
    ops.extend(node(
        12,
        Tag::Canvas,
        11,
        &[("width", V::Number(14.0)), ("height", V::Number(14.0))],
    ));
    let batch = laid_out(ops);
    assert_eq!(
        frame_of(&batch, 10).map(|f| f.size),
        Some(size_pt(104.0, 16.0))
    );
}

/// A terminal mark, `[ ]` or `( )` and its space, as `nsh-base`'s
/// `mark_view`: texts `id`, `id + 2`, `id + 4`, `id + 6` in view `id - 1`.
fn mark(id: NodeId, parent: NodeId, ends: (&str, &str, &str)) -> Vec<Op> {
    let mut ops = view(id - 1, parent, &[("flexDirection", V::Str("row"))]);
    ops.extend(text(id, id - 1, ends.0));
    ops.extend(text(id + 2, id - 1, ends.1));
    ops.extend(text(id + 4, id - 1, ends.2));
    ops.extend(text(id + 6, id - 1, " "));
    ops
}

#[test]
fn radios_in_a_group_line_up_whether_their_ring_holds_a_dot() {
    let mut ops = view(2, ROOT_ID, &[]);
    for (row, on) in [(10, false), (30, true), (50, false)] {
        ops.extend(pressable(
            row,
            2,
            &[
                ("flexDirection", V::Str("row")),
                ("alignItems", V::Str("center")),
                ("gap", V::Number(12.0)),
                ("marginHorizontal", V::Number(-8.0)),
                ("paddingStart", V::Number(8.0)),
                ("paddingEnd", V::Number(8.0)),
            ],
            None,
        ));
        ops.extend(mark(row + 2, row, ("(", if on { "●" } else { " " }, ")")));
        // The app's own ring, a circle the terminal draws none of.
        ops.extend(view(
            row + 10,
            row,
            &[
                ("width", V::Number(32.0)),
                ("height", V::Number(32.0)),
                ("borderRadius", V::Number(16.0)),
                ("borderWidth", V::Number(1.0)),
            ],
        ));
        if on {
            ops.extend(view(
                row + 11,
                row + 10,
                &[
                    ("width", V::Number(10.0)),
                    ("height", V::Number(10.0)),
                    ("borderRadius", V::Number(5.0)),
                ],
            ));
        }
        ops.extend(text(row + 12, row, "Choice"));
    }
    let batch = laid_out(ops);
    // `( ) Choice` on every row: the mark's space is the gap's column.
    for row in [10, 30, 50] {
        assert!(left_out(&batch, row + 10), "the ring of row {row}");
        assert_eq!(
            frame_of(&batch, row + 12).map(|f| f.origin.x),
            Some(Points(40.0)),
            "the label of row {row}"
        );
    }
}

#[test]
fn checkboxes_side_by_side_keep_two_columns_and_their_marks_one() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[("flexDirection", V::Str("row")), ("gap", V::Number(12.0))],
    );
    for (id, label) in [(10, "Small"), (30, "Regular")] {
        ops.extend(pressable(
            id,
            2,
            &[("flexDirection", V::Str("row")), ("gap", V::Number(8.0))],
            None,
        ));
        ops.extend(mark(id + 2, id, ("[", " ", "]")));
        ops.extend(text(id + 12, id, label));
    }
    let batch = laid_out(ops);
    // `[ ] Small  [ ] Regular`.
    assert_eq!(frame_of(&batch, 22).map(|f| f.origin.x), Some(Points(32.0)));
    let (a, b) = (frame_of(&batch, 10).unwrap(), frame_of(&batch, 30).unwrap());
    assert_eq!(a.size.width, Points(72.0));
    assert_eq!(b.origin.x - (a.origin.x + a.size.width), Points(16.0));
}

#[test]
fn a_control_of_an_explicit_width_keeps_its_label_whole() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("flexWrap", V::Str("wrap")),
            ("gap", V::Number(6.0)),
            ("width", V::Number(320.0)),
        ],
    );
    for (id, slot) in [(10, "09:00"), (30, "09:30"), (50, "10:00"), (70, "10:30")] {
        ops.extend(pressable(
            id,
            2,
            &[
                ("flexDirection", V::Str("row")),
                ("width", V::Number(62.0)),
                ("height", V::Number(30.0)),
                ("borderWidth", V::Number(1.0)),
                ("borderRadius", V::Number(8.0)),
            ],
            None,
        ));
        ops.extend(mark(id + 2, id, ("(", " ", ")")));
        ops.extend(text(id + 12, id, slot));
    }
    let batch = laid_out(ops);
    // `( ) 09:00` on one row: the slots wrap, their labels do not.
    for id in [10, 30, 50, 70] {
        let slot = frame_of(&batch, id).unwrap();
        assert!(slot.size.width >= Points(72.0), "slot {id}: {slot:?}");
        assert_eq!(
            frame_of(&batch, id + 12).map(|f| f.size.height),
            Some(Points(16.0)),
            "slot {id}"
        );
    }
}

#[test]
fn tiles_and_their_labels_share_a_center_in_equal_columns() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("justifyContent", V::Str("space-between")),
            ("width", V::Number(320.0)),
        ],
    );
    let cases = [
        (10, "KJ", "Loads"),
        (30, "AT", "Fails"),
        (50, "DK", "No picture"),
        (70, "", "No name"),
    ];
    for (id, initials, title) in cases {
        ops.extend(view(
            id,
            2,
            &[
                ("flex", V::Number(1.0)),
                ("alignItems", V::Str("center")),
                ("gap", V::Number(6.0)),
            ],
        ));
        ops.extend(view(
            id + 2,
            id,
            &[
                ("width", V::Number(52.0)),
                ("height", V::Number(52.0)),
                ("flexShrink", V::Number(0.0)),
                ("alignItems", V::Str("center")),
                ("justifyContent", V::Str("center")),
            ],
        ));
        if !initials.is_empty() {
            ops.extend(text(id + 4, id + 2, initials));
        }
        ops.extend(text(id + 6, id, title));
        ops.extend(text(id + 8, id, "idle"));
    }
    let batch = laid_out(ops);
    let center = |id| {
        let f = frame_of(&batch, id).unwrap();
        f.origin.x.0 + f.size.width.0 / 2.0
    };
    for (id, ..) in cases {
        let column = frame_of(&batch, id).unwrap();
        assert_eq!(column.size.width, Points(80.0), "column {id}");
        assert!(
            (center(id + 2) - center(id + 6)).abs() <= 8.0,
            "column {id}: tile {:?}, label {:?}",
            frame_of(&batch, id + 2),
            frame_of(&batch, id + 6)
        );
    }
}

#[test]
fn auto_margins_take_the_space_left() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[("width", V::Number(320.0)), ("height", V::Number(320.0))],
    );
    ops.extend(view(
        3,
        2,
        &[
            ("width", V::Number(160.0)),
            ("marginHorizontal", V::Str("auto")),
        ],
    ));
    ops.extend(text(4, 3, "Command"));
    ops.extend(view(6, 2, &[("flexDirection", V::Str("row"))]));
    ops.extend(text(7, 6, "Title"));
    ops.extend(view(9, 6, &[("marginLeft", V::Str("auto"))]));
    ops.extend(text(10, 9, "Close"));
    let batch = laid_out(ops);
    // Centered across a column, as CSS's `margin: 0 auto`.
    assert_eq!(frame_of(&batch, 3), Some(rect(80.0, 0.0, 160.0, 16.0)));
    // Pushed to a row's end.
    assert_eq!(frame_of(&batch, 9).map(|f| f.origin.x), Some(Points(280.0)));
}

#[test]
fn a_list_takes_its_explicit_height_before_its_cells_are_laid_out() {
    // Its cells are laid out apart, in the size it is given: content
    // of no rows would leave it none to lay them out in.
    for horizontal in [false, true] {
        let mut ops = view(2, ROOT_ID, &[]);
        ops.extend(node(3, Tag::List, 2, &[("height", V::Number(128.0))]));
        ops.push(Op::SetProp {
            id: 3,
            prop: Prop::EstimatedItemSize(px(232.0)),
        });
        ops.push(Op::SetProp {
            id: 3,
            prop: Prop::Count(20),
        });
        ops.push(Op::SetProp {
            id: 3,
            prop: Prop::Horizontal(horizontal),
        });
        let batch = laid_out(ops);
        assert_eq!(
            frame_of(&batch, 3).map(|f| f.size.height),
            Some(Points(128.0)),
            "horizontal {horizontal}"
        );
    }
}

#[test]
fn a_horizontal_scroll_view_s_slides_of_its_full_width_are_one_viewport_each() {
    let mut ops = node(2, Tag::Scroll, ROOT_ID, &[("width", V::Number(160.0))]);
    ops.push(Op::SetProp {
        id: 2,
        prop: Prop::Horizontal(true),
    });
    for (id, label) in [(4, "Welcome"), (8, "Import")] {
        ops.extend(view(id, 2, &[("width", V::Str("100%"))]));
        ops.extend(text(id + 1, id, label));
    }
    let batch = laid_out(ops);
    // A percentage is of the viewport, as CSS's: one slide per view.
    assert_eq!(frame_of(&batch, 4), Some(rect(0.0, 0.0, 160.0, 16.0)));
    assert_eq!(frame_of(&batch, 8), Some(rect(160.0, 0.0, 160.0, 16.0)));
    let content = batch.items.iter().find_map(|i| match i {
        MountItem::ScrollContent { id: 2, size } => Some(*size),
        _ => None,
    });
    assert_eq!(content, Some(size_pt(320.0, 16.0)));
}

#[test]
fn a_stretched_scroll_view_s_slides_of_its_full_width_are_one_viewport_each() {
    // A carousel's content: no width of its own (stretched by its
    // card), its slides `width: 100%` and `flexShrink: 0`, each a
    // paragraph that would wrap into a narrower slide.
    let mut ops = view(2, ROOT_ID, &[("width", V::Number(240.0))]);
    ops.extend(node(4, Tag::Scroll, 2, &[("height", V::Number(96.0))]));
    ops.push(Op::SetProp {
        id: 4,
        prop: Prop::Horizontal(true),
    });
    for id in [6, 10, 14] {
        ops.extend(view(
            id,
            4,
            &[
                ("width", V::Str("100%")),
                ("flexShrink", V::Number(0.0)),
                ("alignItems", V::Str("center")),
                ("paddingHorizontal", V::Number(24.0)),
            ],
        ));
        ops.extend(text(
            id + 2,
            id,
            "Capture ideas the moment they arrive, from any device.",
        ));
    }
    let batch = laid_out(ops);
    assert_eq!(
        frame_of(&batch, 4).map(|f| f.size.width),
        Some(Points(240.0))
    );
    for (i, id) in [6, 10, 14].into_iter().enumerate() {
        let f = frame_of(&batch, id).unwrap();
        assert_eq!(
            (f.origin.x, f.size.width),
            (Points(240.0 * i as f32), Points(240.0)),
            "slide {id}"
        );
    }
}

#[test]
fn a_vertical_scroll_view_s_slides_of_its_full_height_are_one_viewport_each() {
    let mut ops = view(2, ROOT_ID, &[("width", V::Number(240.0))]);
    ops.extend(node(4, Tag::Scroll, 2, &[("height", V::Number(32.0))]));
    for id in [6, 10, 14] {
        ops.extend(view(
            id,
            4,
            &[
                ("height", V::Str("100%")),
                ("justifyContent", V::Str("center")),
            ],
        ));
        ops.extend(text(id + 2, id, "A line"));
    }
    let batch = laid_out(ops);
    assert_eq!(
        frame_of(&batch, 4).map(|f| f.size.height),
        Some(Points(32.0))
    );
    for (i, id) in [6, 10, 14].into_iter().enumerate() {
        let f = frame_of(&batch, id).unwrap();
        assert_eq!(
            (f.origin.y, f.size.height),
            (Points(32.0 * i as f32), Points(32.0)),
            "slide {id}"
        );
    }
}

/// A Rust component whose root is a horizontal scroll view holding
/// its JSX children (a carousel's content).
#[derive(Clone, Copy, PartialEq, crate::element::Props)]
struct StripProps {
    children: crate::element::Children,
}

#[crate::prelude::component]
fn Strip(props: StripProps) -> impl crate::prelude::IntoElement {
    use crate::prelude::*;
    crate::element::scroll().horizontal().child(props.children)
}

#[test]
fn a_component_s_scroll_view_root_lays_its_slides_out_as_a_scroll_view() {
    // The host becomes the scroll view when it expands: its slides of
    // its full width are one viewport each, as a scroll view's.
    let mut c = core();
    terminal(&mut c, true);
    let mut registry = crate::element::Registry::new();
    registry.register::<Strip>();
    c.set_components(registry);
    let mut ops = view(2, ROOT_ID, &[("width", V::Number(240.0))]);
    ops.extend([
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        Op::SetProp {
            id: 4,
            prop: Prop::Component(std::any::type_name::<Strip>().into()),
        },
        style_op(4, &[("height", V::Number(96.0))]),
        Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        },
    ]);
    for id in [6, 10, 14] {
        ops.extend(view(
            id,
            4,
            &[("width", V::Str("100%")), ("flexShrink", V::Number(0.0))],
        ));
        ops.extend(text(
            id + 2,
            id,
            "Capture ideas the moment they arrive, from any device.",
        ));
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, 4).map(|f| f.size.width),
        Some(Points(240.0))
    );
    for (i, id) in [6, 10, 14].into_iter().enumerate() {
        let f = frame_of(&batch, id).unwrap();
        assert_eq!(
            (f.origin.x, f.size.width),
            (Points(240.0 * i as f32), Points(240.0)),
            "slide {id}"
        );
    }
}

#[test]
fn a_text_breaks_its_lines_within_its_maximum_width() {
    // A centered paragraph of 54 characters, at most 320pt (40
    // columns) wide in a 400pt column: two rows, and its column as
    // tall.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("width", V::Number(400.0)),
            ("alignItems", V::Str("center")),
        ],
    );
    ops.extend(text(
        6,
        2,
        "Capture ideas the moment they arrive, from any device.",
    ));
    ops.push(style_op(6, &[("maxWidth", V::Number(320.0))]));
    let batch = laid_out(ops);
    let f = frame_of(&batch, 6).unwrap();
    assert_eq!((f.size.width, f.size.height), (Points(320.0), Points(32.0)));
    assert_eq!(
        frame_of(&batch, 2).map(|f| f.size.height),
        Some(Points(32.0))
    );
}

#[test]
fn a_legend_wraps_into_columns_beside_a_taller_chart() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("maxHeight", V::Number(64.0)),
        ],
    );
    ops.extend(view(
        3,
        2,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("flexWrap", V::Str("wrap")),
            ("maxHeight", V::Number(32.0)),
        ],
    ));
    for (id, day) in [(4, "Mon"), (6, "Tue"), (8, "Wed"), (10, "Thu")] {
        ops.extend(text(id, 3, day));
    }
    ops.extend(view(
        12,
        2,
        &[("width", V::Number(96.0)), ("minHeight", V::Number(80.0))],
    ));
    ops.extend(text(13, 2, "Total"));
    ops.push(style_op(
        13,
        &[("minHeight", V::Number(64.0)), ("maxHeight", V::Str("50%"))],
    ));
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 3), Some(rect(0.0, 0.0, 48.0, 32.0)));
    assert_eq!(frame_of(&batch, 8), Some(rect(24.0, 0.0, 24.0, 16.0)));
    assert_eq!(frame_of(&batch, 12), Some(rect(48.0, 0.0, 96.0, 80.0)));
    assert_eq!(frame_of(&batch, 13), Some(rect(144.0, 0.0, 40.0, 32.0)));
}

#[test]
fn a_wrapping_row_breaks_its_lines_at_its_fills_bases() {
    // Six tiles `flexGrow: 1` at `flexBasis: 28%` in a 320pt (40
    // columns) row that wraps: three on a line, as CSS's, each a
    // third of it, not six squeezed into one.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("width", V::Number(320.0)),
            ("flexDirection", V::Str("row")),
            ("flexWrap", V::Str("wrap")),
            ("gap", V::Number(8.0)),
        ],
    );
    let tiles = [4, 8, 12, 16, 20, 24];
    for id in tiles {
        ops.extend(view(
            id,
            2,
            &[("flexGrow", V::Number(1.0)), ("flexBasis", V::Str("28%"))],
        ));
        ops.extend(text(id + 2, id, "Interview"));
    }
    let batch = laid_out(ops);
    let frames: Vec<_> = tiles
        .iter()
        .map(|&id| frame_of(&batch, id).unwrap())
        .collect();
    let (first, second) = (frames[0].origin.y, frames[3].origin.y);
    assert!(second > first, "{frames:?}");
    for (i, f) in frames.iter().enumerate() {
        assert_eq!(
            f.origin.y,
            if i < 3 { first } else { second },
            "tile {i}: {frames:?}"
        );
        // A third of the line less its gaps: 12 or 13 columns.
        assert!(f.size.width >= Points(96.0), "tile {i}: {frames:?}");
    }
}

#[test]
fn a_splitter_pinned_on_a_box_s_edge_takes_its_cell_out_of_the_content() {
    // A column header: its title right-aligned, its resize handle (a
    // `col-resize` band, absolute at `right: 0`) one Cell over its
    // end: the title ends before it, whole.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("width", V::Number(96.0)),
            ("flexDirection", V::Str("row")),
            ("justifyContent", V::Str("flex-end")),
        ],
    );
    ops.extend(text(4, 2, "Price"));
    ops.extend(view(
        6,
        2,
        &[
            ("position", V::Str("absolute")),
            ("top", V::Number(0.0)),
            ("bottom", V::Number(0.0)),
            ("right", V::Number(0.0)),
            ("width", V::Number(8.0)),
            ("cursor", V::Str("col-resize")),
        ],
    ));
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 4), Some(rect(48.0, 0.0, 40.0, 16.0)));
    assert_eq!(frame_of(&batch, 6).map(|f| f.origin.x), Some(Points(88.0)));
}

#[test]
fn a_text_cut_short_gives_its_columns_before_the_gaps_of_its_row() {
    // A name column (8 columns, no shrinking), two columns, then a
    // one-line description too long for the 20 columns left: the
    // description is cut short, the gap stays, so the descriptions of
    // rows like it line up.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("width", V::Number(160.0)),
            ("flexDirection", V::Str("row")),
            ("gap", V::Number(24.0)),
        ],
    );
    ops.extend(text(4, 2, "Analytic"));
    ops.push(style_op(
        4,
        &[
            ("minWidth", V::Number(64.0)),
            ("flexShrink", V::Number(0.0)),
        ],
    ));
    ops.extend(text(
        6,
        2,
        "Which pages are visited, counted without who visited them",
    ));
    ops.push(style_op(
        6,
        &[
            ("numberOfLines", V::Number(1.0)),
            ("flexShrink", V::Number(1.0)),
        ],
    ));
    let batch = laid_out(ops);
    // The columns only: the test's text engine ignores `numberOfLines`
    // (the platforms' engines keep the text on its one line).
    let detail = frame_of(&batch, 6).unwrap();
    assert_eq!(
        (detail.origin.x, detail.size.width),
        (Points(80.0), Points(80.0))
    );
}

#[test]
fn a_card_around_an_image_that_fills_it_keeps_its_height() {
    // A photo's card: 200 x 150pt, framed and filled, its image
    // `flex: 1` (no size of its own, so none it gives the card).
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("width", V::Number(200.0)),
            ("height", V::Number(150.0)),
            ("borderWidth", V::Number(1.0)),
            ("borderColor", V::Str("#888888")),
            ("backgroundColor", V::Str("#333333")),
        ],
    );
    ops.extend(node(3, Tag::Image, 2, &[("flex", V::Number(1.0))]));
    let batch = laid_out_on_surfaces(ops);
    // Nine rows, the image in what its frame leaves.
    assert_eq!(
        frame_of(&batch, 2).map(|f| f.size),
        Some(size_pt(200.0, 144.0))
    );
    let image = frame_of(&batch, 3).unwrap();
    assert!(image.size.height >= Points(112.0), "{image:?}");
}

#[test]
fn a_bar_of_its_own_color_thinner_than_a_row_keeps_one() {
    // A media player's track over its time: 4pt high, filled.
    let mut ops = view(2, ROOT_ID, &[("gap", V::Number(4.0))]);
    ops.extend(view(
        3,
        2,
        &[
            ("height", V::Number(4.0)),
            ("backgroundColor", V::Str("#555555")),
        ],
    ));
    ops.extend(text(4, 2, "0:00"));
    // A hairline (a divider) takes none.
    ops.extend(view(
        6,
        2,
        &[
            ("height", V::Number(1.0)),
            ("backgroundColor", V::Str("#555555")),
        ],
    ));
    ops.extend(text(7, 2, "End"));
    let batch = laid_out_on_surfaces(ops);
    assert_eq!(
        frame_of(&batch, 3).map(|f| f.size.height),
        Some(Points(16.0))
    );
    assert_eq!(frame_of(&batch, 4).map(|f| f.origin.y), Some(Points(16.0)));
    assert_eq!(frame_of(&batch, 7).map(|f| f.origin.y), Some(Points(32.0)));
}

#[test]
fn a_bar_pinned_under_a_row_of_text_before_it_is_placed() {
    // A stepper: its bar absolute before the row of its dots' marks,
    // which is drawn over it; a badge after a text is still left out.
    let mut ops = view(2, ROOT_ID, &[("height", V::Number(40.0))]);
    ops.extend(view(
        3,
        2,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(8.0)),
            ("right", V::Number(8.0)),
            ("top", V::Number(0.0)),
        ],
    ));
    ops.extend(view(
        4,
        3,
        &[
            ("height", V::Number(4.0)),
            ("backgroundColor", V::Str("#555555")),
        ],
    ));
    ops.extend(view(
        5,
        2,
        &[
            ("flexDirection", V::Str("row")),
            ("justifyContent", V::Str("space-between")),
        ],
    ));
    ops.extend(text(6, 5, "1"));
    ops.extend(text(8, 5, "2"));
    ops.extend(view(
        10,
        2,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(0.0)),
            ("top", V::Number(0.0)),
        ],
    ));
    ops.extend(text(11, 10, "9"));
    let batch = laid_out_on_surfaces(ops);
    assert_eq!(
        frame_of(&batch, 3).map(|f| f.size.height),
        Some(Points(16.0))
    );
    assert!(!left_out(&batch, 4));
    assert!(left_out(&batch, 10));
}

#[test]
fn a_ball_the_user_drags_stays_when_its_dot_is_left_out() {
    // A 60pt ball of an opaque fill around an 18pt dot, with touch
    // handlers (a PanResponder's): the dot is a decoration, the ball
    // keeps its box. The same tile without handlers (an onboarding
    // slide's icon tile) goes with its icon, and so does a 32pt one.
    let ball = |size: f32, handled: bool| {
        let mut ops = view(2, ROOT_ID, &[("alignItems", V::Str("flex-start"))]);
        ops.extend(view(
            3,
            2,
            &[
                ("width", V::Number(size)),
                ("height", V::Number(size)),
                ("borderRadius", V::Number(16.0)),
                ("backgroundColor", V::Str("#3b82f6")),
                ("alignItems", V::Str("center")),
                ("justifyContent", V::Str("center")),
            ],
        ));
        if handled {
            ops.push(Op::Listen {
                id: 3,
                event: EventKind::Touch,
                enabled: true,
            });
        }
        ops.extend(view(
            4,
            3,
            &[
                ("width", V::Number(18.0)),
                ("height", V::Number(18.0)),
                ("borderRadius", V::Number(9.0)),
                ("backgroundColor", V::Str("#ffffff")),
            ],
        ));
        laid_out_on_surfaces(ops)
    };
    let batch = ball(60.0, true);
    assert!(!left_out(&batch, 3));
    assert!(frame_of(&batch, 3).is_some_and(|f| f.size.height.0 >= 48.0));
    assert!(left_out(&batch, 4));
    assert!(left_out(&ball(60.0, false), 3));
    assert!(left_out(&ball(32.0, true), 3));
}

#[test]
fn an_icons_lit_backing_goes_with_its_icon() {
    // A quick settings tile's 32pt circle: a lit layer over it (absolute,
    // nothing in it, filled) and its 16pt icon centered on it. Without
    // the icon the layer would be a solid block beside the switch.
    let tile = |size: f32| {
        let mut ops = view(2, ROOT_ID, &[("alignItems", V::Str("flex-start"))]);
        ops.extend(view(
            3,
            2,
            &[
                ("width", V::Number(size)),
                ("height", V::Number(size)),
                ("borderRadius", V::Number(size / 2.0)),
                ("borderWidth", V::Number(1.0)),
                ("borderColor", V::Str("#3a3a3a")),
            ],
        ));
        ops.extend(view(
            4,
            3,
            &[
                ("position", V::Str("absolute")),
                ("top", V::Number(-1.0)),
                ("left", V::Number(-1.0)),
                ("right", V::Number(-1.0)),
                ("bottom", V::Number(-1.0)),
                ("backgroundColor", V::Str("#3b82f6")),
            ],
        ));
        ops.extend(node(
            5,
            Tag::Canvas,
            3,
            &[("width", V::Number(16.0)), ("height", V::Number(16.0))],
        ));
        laid_out_on_surfaces(ops)
    };
    let batch = tile(32.0);
    assert!(left_out(&batch, 3));
    assert!(left_out(&batch, 4));
    // Larger than an icon, its fill is the box's own: it stays.
    assert!(!left_out(&tile(80.0), 3));
}

/// A 188pt stage `stage_h` high holding an absolute ring `size` points
/// across at 34pt, framed by a 1pt line, with a 10pt dot in it when
/// `dot` (an orbit).
fn ring_in_a_stage(size: f32, stage_h: f32, dot: bool) -> MountBatch {
    let mut ops = view(
        2,
        ROOT_ID,
        &[("width", V::Number(188.0)), ("height", V::Number(stage_h))],
    );
    ops.extend(view(
        3,
        2,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(34.0)),
            ("top", V::Number(34.0)),
            ("width", V::Number(size)),
            ("height", V::Number(size)),
            ("borderRadius", V::Number(size / 2.0)),
            ("borderWidth", V::Number(1.0)),
            ("borderColor", V::Str("#888888")),
        ],
    ));
    if dot {
        ops.extend(view(
            4,
            3,
            &[
                ("width", V::Number(10.0)),
                ("height", V::Number(10.0)),
                ("borderRadius", V::Number(5.0)),
                ("backgroundColor", V::Str("#3b82f6")),
            ],
        ));
    }
    laid_out(ops)
}

#[test]
fn an_absolute_ring_larger_than_an_icon_is_its_outline() {
    // A pulse's ring: nothing in it, round, its own line; and an orbit
    // around the dot on it, which is left out.
    for dot in [false, true] {
        let batch = ring_in_a_stage(120.0, 188.0, dot);
        assert!(!left_out(&batch, 3), "dot: {dot}");
        assert_eq!(
            widths(&batch, 3),
            Some(Edges::all(Points(1.0))),
            "dot: {dot}"
        );
    }
    assert!(left_out(&ring_in_a_stage(120.0, 188.0, true), 4));
    // An icon's ring is left out as before.
    assert!(left_out(&ring_in_a_stage(40.0, 188.0, false), 3));
}

#[test]
fn a_texts_explicit_width_rounds_up_to_hold_its_line() {
    // A column of curve names, each 84pt (10.5 Cells) wide, then its
    // track: rounded to the nearest, "cubic inOut" would be cut.
    for (width, cols) in [(84.0, 11.0), (80.0, 10.0)] {
        let mut ops = view(
            2,
            ROOT_ID,
            &[
                ("flexDirection", V::Str("row")),
                ("width", V::Number(400.0)),
            ],
        );
        ops.extend(text(4, 2, "cubic inOut"));
        ops.push(style_op(
            4,
            &[
                ("width", V::Number(width)),
                ("numberOfLines", V::Number(1.0)),
            ],
        ));
        ops.extend(view(
            6,
            2,
            &[("flexGrow", V::Number(1.0)), ("height", V::Number(16.0))],
        ));
        let batch = laid_out(ops);
        assert_eq!(
            frame_of(&batch, 4).map(|f| f.size.width),
            Some(Points(cols * 8.0)),
            "width: {width}"
        );
        assert_eq!(
            frame_of(&batch, 6).map(|f| f.origin.x),
            Some(Points(cols * 8.0)),
            "width: {width}"
        );
    }
}

/// A box 86pt (11 Cells) wide holding a label stretched across it
/// (absolute, `left` and `right` 0) of `content`.
fn a_label_across_a_box(content: &str) -> MountBatch {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("width", V::Number(86.0)),
            ("height", V::Number(64.0)),
        ],
    );
    ops.extend(view(
        4,
        2,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(0.0)),
            ("right", V::Number(0.0)),
            ("top", V::Number(0.0)),
            ("alignItems", V::Str("flex-end")),
        ],
    ));
    ops.extend(text(6, 4, content));
    laid_out(ops)
}

#[test]
fn a_box_holds_a_label_stretched_across_it() {
    // A funnel's stage name in its column: 12 Cells in a box of 11.
    let batch = a_label_across_a_box("KYC verified");
    assert_eq!(
        frame_of(&batch, 2).map(|f| f.size.width),
        Some(Points(96.0))
    );
    assert_eq!(
        frame_of(&batch, 6).map(|f| f.size.width),
        Some(Points(96.0))
    );
    // A paragraph laid over it still wraps in it.
    let batch = a_label_across_a_box("A paragraph far wider than the box it is laid over");
    assert_eq!(
        frame_of(&batch, 2).map(|f| f.size.width),
        Some(Points(88.0))
    );
}

#[test]
fn an_absolute_ring_its_parent_would_cut_is_left_out() {
    // The stage is shorter than the ring: its outline would be open.
    let batch = ring_in_a_stage(120.0, 64.0, false);
    assert!(left_out(&batch, 3));
}

/// A vertical scroll view 160pt (20 Cells) wide and 64pt high in a
/// view of `parent` styles, holding a row whose text is at its right and
/// a view `tall` points high; `scrollbar` set when given.
fn scroll_with_a_right_text(
    parent: &[(&str, V<'_>)],
    tall: f32,
    scrollbar: Option<crate::ScrollbarSetting>,
) -> MountBatch {
    let mut ops = view(2, ROOT_ID, parent);
    ops.extend(node(
        3,
        Tag::Scroll,
        2,
        &[("width", V::Number(160.0)), ("height", V::Number(64.0))],
    ));
    if let Some(setting) = scrollbar {
        ops.push(Op::SetProp {
            id: 3,
            prop: Prop::Scrollbar(setting),
        });
    }
    ops.extend(view(
        4,
        3,
        &[
            ("flexDirection", V::Str("row")),
            ("justifyContent", V::Str("flex-end")),
        ],
    ));
    ops.extend(text(5, 4, "end"));
    ops.extend(view(7, 3, &[("height", V::Number(tall))]));
    laid_out(ops)
}

fn right_of(batch: &MountBatch, id: NodeId) -> Option<f32> {
    frame_of(batch, id).map(|f| (f.origin.x + f.size.width).0)
}

#[test]
fn an_overflowing_scroll_view_keeps_a_column_for_its_bar() {
    // Its content is a Cell narrower: the text's last Cell is the one
    // before the bar's.
    let batch = scroll_with_a_right_text(&[], 200.0, None);
    assert_eq!(right_of(&batch, 4), Some(152.0));
    assert_eq!(right_of(&batch, 5), Some(152.0));
}

#[test]
fn a_scroll_view_keeps_no_column_when_it_fits_or_hides_its_bar() {
    let fits = scroll_with_a_right_text(&[], 16.0, None);
    assert_eq!(right_of(&fits, 4), Some(160.0));
    let hidden = scroll_with_a_right_text(&[], 200.0, Some(crate::ScrollbarSetting::Hidden));
    assert_eq!(right_of(&hidden, 4), Some(160.0));
}

#[test]
fn a_scroll_view_on_its_parents_right_line_keeps_no_column() {
    // Framed with no padding: the painter draws the bar on that line.
    let batch = scroll_with_a_right_text(
        &[
            ("borderWidth", V::Number(1.0)),
            ("borderColor", V::Str("#888888")),
            ("alignSelf", V::Str("flex-start")),
        ],
        200.0,
        None,
    );
    assert_eq!(right_of(&batch, 4), Some(160.0));
}

#[test]
fn a_framed_box_stated_three_rows_tall_keeps_its_border_around_a_text() {
    // A specimen on a pressable stage: a 76pt box framed on every side
    // around one label (and a circle cut by it). It is a box, not a
    // badge: its border and the label inside it, three rows.
    let mut ops = pressable(
        2,
        ROOT_ID,
        &[
            ("height", V::Number(104.0)),
            ("alignItems", V::Str("center")),
            ("justifyContent", V::Str("center")),
            ("borderWidth", V::Number(1.0)),
        ],
        None,
    );
    ops.extend(view(
        3,
        2,
        &[
            ("width", V::Number(112.0)),
            ("height", V::Number(76.0)),
            ("alignItems", V::Str("center")),
            ("justifyContent", V::Str("center")),
            ("borderWidth", V::Number(1.5)),
            ("borderRadius", V::Number(22.0)),
        ],
    ));
    ops.extend(view(
        4,
        3,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(-26.0)),
            ("top", V::Number(-26.0)),
            ("width", V::Number(72.0)),
            ("height", V::Number(72.0)),
            ("borderRadius", V::Number(36.0)),
        ],
    ));
    ops.extend(text(6, 3, "Click"));
    let batch = laid_out(ops);
    let specimen = frame_of(&batch, 3).unwrap();
    assert_eq!(specimen.size, size_pt(112.0, 48.0));
    assert_eq!(frame_of(&batch, 6).map(|f| f.origin.y), Some(Points(16.0)));
    // A badge around its text stays one row, without its border.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("alignSelf", V::Str("flex-start")),
            ("borderWidth", V::Number(1.0)),
            ("height", V::Number(24.0)),
        ],
    );
    ops.extend(text(4, 2, "New"));
    let batch = laid_out(ops);
    assert_eq!(
        frame_of(&batch, 2).map(|f| f.size.height),
        Some(Points(16.0))
    );
}

#[test]
fn a_code_cell_keeps_its_size_with_its_digit() {
    // A one-time code's cells, 36 × 44pt and framed: the one that holds
    // a digit is the same box as the empty one, three rows with its
    // border, its digit on the middle row.
    let cell = |digit: Option<&str>| {
        let mut ops = view(2, ROOT_ID, &[("flexDirection", V::Str("row"))]);
        ops.extend(view(
            3,
            2,
            &[
                ("width", V::Number(36.0)),
                ("height", V::Number(44.0)),
                ("borderWidth", V::Number(1.0)),
                ("borderRadius", V::Number(8.0)),
                ("alignItems", V::Str("center")),
                ("justifyContent", V::Str("center")),
            ],
        ));
        if let Some(digit) = digit {
            ops.extend(text(4, 3, digit));
        }
        laid_out(ops)
    };
    let (empty, filled) = (cell(None), cell(Some("2")));
    assert_eq!(
        frame_of(&empty, 3).map(|f| f.size),
        Some(size_pt(32.0, 48.0))
    );
    assert_eq!(
        frame_of(&filled, 3).map(|f| f.size),
        Some(size_pt(32.0, 48.0))
    );
    assert_eq!(widths(&filled, 3), Some(Edges::all(Points(1.0))));
    assert_eq!(frame_of(&filled, 4).map(|f| f.origin.y), Some(Points(16.0)));
    // On a band of its own (a filled cell's fill, unlike the empty
    // ones') it is the same box, its band in place of its line: a face
    // is a line or a fill, never both.
    let mut ops = view(2, ROOT_ID, &[("flexDirection", V::Str("row"))]);
    ops.extend(view(
        3,
        2,
        &[
            ("width", V::Number(36.0)),
            ("height", V::Number(44.0)),
            ("borderWidth", V::Number(1.0)),
            ("borderColor", V::Str("#3a3a3a")),
            ("backgroundColor", V::Str("#2a2a2a")),
            ("alignItems", V::Str("center")),
            ("justifyContent", V::Str("center")),
        ],
    ));
    ops.extend(text(4, 3, "2"));
    let banded = laid_out_on_surfaces(ops);
    assert_eq!(
        frame_of(&banded, 3).map(|f| f.size),
        Some(size_pt(32.0, 48.0))
    );
    assert!(widths(&banded, 3).is_none_or(|w| w == Edges::all(Points::ZERO)));
    // In a card, too.
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("borderWidth", V::Number(1.0)),
            ("borderColor", V::Str("#505050")),
            ("padding", V::Number(16.0)),
            ("alignItems", V::Str("center")),
        ],
    );
    ops.extend(view(8, 2, &[("flexDirection", V::Str("row"))]));
    ops.extend(view(
        3,
        8,
        &[
            ("width", V::Number(36.0)),
            ("height", V::Number(44.0)),
            ("borderWidth", V::Number(1.0)),
            ("borderRadius", V::Number(8.0)),
            ("borderColor", V::Str("#b0b0b0")),
            ("backgroundColor", V::Str("#2a2a2a")),
            ("alignItems", V::Str("center")),
            ("justifyContent", V::Str("center")),
        ],
    ));
    ops.extend(text(4, 3, "2"));
    ops.extend(text(6, 2, "The code is 246810"));
    let carded = laid_out_on_surfaces(ops);
    assert_eq!(widths(&carded, 2), Some(Edges::all(Points(1.0))));
    assert_eq!(
        frame_of(&carded, 3).map(|f| f.size),
        Some(size_pt(32.0, 48.0))
    );
    assert!(widths(&carded, 3).is_none_or(|w| w == Edges::all(Points::ZERO)));
    // A round one on its band (an avatar's ring around its initials) is
    // the band alone, its initials on its first row with its badge
    // under them.
    let mut ops = view(2, ROOT_ID, &[("flexDirection", V::Str("row"))]);
    ops.extend(view(
        3,
        2,
        &[
            ("width", V::Number(64.0)),
            ("height", V::Number(64.0)),
            ("borderRadius", V::Number(32.0)),
            ("borderWidth", V::Number(2.0)),
            ("borderColor", V::Str("#3a3a3a")),
            ("backgroundColor", V::Str("#2a2a2a")),
        ],
    ));
    ops.extend(text(4, 3, "MH"));
    let ring = laid_out_on_surfaces(ops);
    assert!(widths(&ring, 3).is_none_or(|w| w == Edges::all(Points::ZERO)));
    assert_eq!(frame_of(&ring, 4).map(|f| f.origin.y), Some(Points(0.0)));
    // A circle that low (a group's overflow count) is a badge, one row.
    let mut ops = view(2, ROOT_ID, &[("flexDirection", V::Str("row"))]);
    ops.extend(view(
        3,
        2,
        &[
            ("width", V::Number(40.0)),
            ("height", V::Number(40.0)),
            ("borderRadius", V::Number(20.0)),
            ("borderWidth", V::Number(2.0)),
            ("alignItems", V::Str("center")),
            ("justifyContent", V::Str("center")),
        ],
    ));
    ops.extend(text(4, 3, "+5"));
    assert_eq!(
        frame_of(&laid_out(ops), 3).map(|f| f.size.height),
        Some(Points(16.0))
    );
    // Without a width a frame that low is a badge's, one row.
    let mut ops = view(2, ROOT_ID, &[("alignSelf", V::Str("flex-start"))]);
    ops.extend(view(
        3,
        2,
        &[("height", V::Number(44.0)), ("borderWidth", V::Number(1.0))],
    ));
    ops.extend(text(4, 3, "Tag"));
    assert_eq!(
        frame_of(&laid_out(ops), 3).map(|f| f.size.height),
        Some(Points(16.0))
    );
}

#[test]
fn a_box_holds_its_absolute_children_placed_from_its_top() {
    // A step's dot (left out) with its label 24pt under it, then the
    // buttons: the label keeps a row of its own above them.
    let mut ops = view(2, ROOT_ID, &[]);
    ops.extend(view(3, 2, &[("width", V::Number(18.0))]));
    ops.extend(view(
        4,
        3,
        &[
            ("width", V::Number(18.0)),
            ("height", V::Number(18.0)),
            ("borderRadius", V::Number(9.0)),
            ("borderWidth", V::Number(1.0)),
        ],
    ));
    ops.extend(view(
        6,
        3,
        &[
            ("position", V::Str("absolute")),
            ("top", V::Number(24.0)),
            ("left", V::Number(-23.0)),
            ("width", V::Number(64.0)),
        ],
    ));
    ops.extend(text(7, 6, "Account"));
    ops.extend(text(10, 2, "Next step"));
    let batch = laid_out(ops);
    let label = frame_of(&batch, 6).unwrap();
    let next = frame_of(&batch, 10).unwrap();
    assert!(
        label.origin.y + label.size.height <= next.origin.y,
        "label {label:?}, next {next:?}"
    );
}

#[test]
fn a_disclosure_keeps_two_columns_for_its_mark() {
    let state = |id, has_popup| Op::SetProp {
        id,
        prop: Prop::Accessibility(AccessibilityProp::State(crate::AccessibilityState {
            expanded: Some(false),
            has_popup,
            ..Default::default()
        })),
    };
    let mut ops = view(2, ROOT_ID, &[]);
    // A collapsible's trigger: `▸ ` before its title.
    ops.extend(pressable(3, 2, &[("flexDirection", V::Str("row"))], None));
    ops.push(state(3, false));
    ops.extend(text(4, 3, "Storage"));
    // One that draws its own mark keeps none for the painter's.
    ops.extend(pressable(6, 2, &[("flexDirection", V::Str("row"))], None));
    ops.push(state(6, false));
    ops.extend(text(7, 6, "▸ Privacy"));
    // A popup's trigger is no disclosure.
    ops.extend(pressable(9, 2, &[("flexDirection", V::Str("row"))], None));
    ops.push(state(9, true));
    ops.extend(text(10, 9, "Sort by"));
    // One whose leading spacer already keeps the two columns.
    ops.extend(pressable(12, 2, &[("flexDirection", V::Str("row"))], None));
    ops.push(state(12, false));
    ops.extend(view(14, 12, &[("width", V::Number(16.0))]));
    ops.extend(text(15, 12, "Options"));
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 4).map(|f| f.origin.x), Some(Points(16.0)));
    assert_eq!(frame_of(&batch, 7).map(|f| f.origin.x), Some(Points(0.0)));
    assert_eq!(frame_of(&batch, 10).map(|f| f.origin.x), Some(Points(0.0)));
    assert_eq!(frame_of(&batch, 15).map(|f| f.origin.x), Some(Points(16.0)));
}

/// An icon-only popup trigger padded each side (`Merge options`), with
/// `beside` after it in its row, `gap` apart.
fn icon_popup_trigger(beside: Option<&str>, gap: f32) -> MountBatch {
    let mut ops = view(
        2,
        ROOT_ID,
        &[("flexDirection", V::Str("row")), ("gap", V::Number(gap))],
    );
    ops.extend(pressable(
        3,
        2,
        &[("paddingHorizontal", V::Number(8.0))],
        Some("Merge options"),
    ));
    ops.push(Op::SetProp {
        id: 3,
        prop: Prop::Accessibility(AccessibilityProp::State(crate::AccessibilityState {
            expanded: Some(false),
            has_popup: true,
            ..Default::default()
        })),
    });
    ops.extend(node(
        4,
        Tag::Canvas,
        3,
        &[("width", V::Number(16.0)), ("height", V::Number(16.0))],
    ));
    if let Some(beside) = beside {
        ops.extend(text(5, 2, beside));
    }
    laid_out(ops)
}

#[test]
fn a_popup_trigger_flush_against_words_is_one_column_of_its_arrow() {
    // A split button's other half: the words beside it say what it
    // opens, so it shows `▾` in place of its label, with its padding's
    // column each side.
    let batch = icon_popup_trigger(Some("Merge"), 0.0);
    assert_eq!(
        frame_of(&batch, 3).map(|f| f.size.width),
        Some(Points(24.0))
    );
    let style = view_style_of(&batch, 3).unwrap();
    assert!(style.shows_label && style.label_arrow_only);
}

#[test]
fn a_popup_trigger_with_no_words_beside_it_shows_its_name_and_arrow() {
    // Alone, or apart from the words in its row (a toolbar's), only
    // its name says what it opens: `Merge options ▾`, 15 columns, and
    // its padding's column each side.
    for batch in [
        icon_popup_trigger(None, 0.0),
        icon_popup_trigger(Some("Merge"), 8.0),
    ] {
        assert_eq!(
            frame_of(&batch, 3).map(|f| f.size.width),
            Some(Points(17.0 * 8.0))
        );
        let style = view_style_of(&batch, 3).unwrap();
        assert!(style.shows_label && !style.label_arrow_only);
    }
}

#[test]
fn a_band_inside_a_card_draws_no_second_line() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("backgroundColor", V::Str("#262626")),
            ("borderWidth", V::Number(1.0)),
            ("borderColor", V::Str("#777777")),
            ("padding", V::Number(5.0)),
        ],
    );
    ops.extend(view(
        3,
        2,
        &[
            ("backgroundColor", V::Str("#333333")),
            ("borderWidth", V::Number(1.0)),
            ("borderColor", V::Str("#999999")),
        ],
    ));
    ops.extend(view(5, 3, &[]));
    ops.extend(text(6, 5, "Files"));
    ops.extend(text(8, 3, "Preview"));
    let batch = laid_out_on_surfaces(ops);
    // A face is a line or a fill, never both: the filled card is its
    // band, and the well in it is its own band, with no line between.
    assert_eq!(widths(&batch, 2), Some(Edges::all(Points::ZERO)));
    assert_eq!(widths(&batch, 3), Some(Edges::all(Points::ZERO)));
}

#[test]
fn icon_buttons_shown_as_labels_keep_two_columns_apart() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[("flexDirection", V::Str("row")), ("gap", V::Number(8.0))],
    );
    for (id, label) in [(3, "Search"), (6, "Hide the sidebar")] {
        ops.extend(pressable(id, 2, &[], Some(label)));
        ops.extend(node(
            id + 1,
            Tag::Canvas,
            id,
            &[("width", V::Number(16.0)), ("height", V::Number(16.0))],
        ));
    }
    let batch = laid_out(ops);
    // Labels read as words: a column between them would make one
    // phrase of the two.
    let (a, b) = (frame_of(&batch, 3).unwrap(), frame_of(&batch, 6).unwrap());
    assert_eq!(b.origin.x - (a.origin.x + a.size.width), Points(16.0));
}

#[test]
fn a_bare_overlay_keeps_its_border_as_its_outline() {
    let ops = node(
        2,
        Tag::Overlay,
        ROOT_ID,
        &[
            ("left", V::Number(80.0)),
            ("top", V::Number(32.0)),
            ("width", V::Number(160.0)),
            ("height", V::Number(96.0)),
            ("borderWidth", V::Number(1.0)),
            ("borderColor", V::Str("#3b82f6")),
            ("borderRadius", V::Number(4.0)),
        ],
    );
    let batch = laid_out(ops);
    // A drop preview: its size the app's, its border sent for the
    // painter to draw over its outer Cells.
    assert_eq!(frame_of(&batch, 2), Some(rect(80.0, 32.0, 160.0, 96.0)));
    assert_eq!(widths(&batch, 2), Some(Edges::all(Points(1.0))));
    assert!(!left_out(&batch, 2));
}

#[test]
fn a_popups_panel_is_its_band_or_its_line_close_around_its_content() {
    // A hover card's panel in its overlay: filled, framed, padded 16pt,
    // a name over a box of figures.
    let popup = || {
        let mut ops = node(
            2,
            Tag::Overlay,
            ROOT_ID,
            &[("left", V::Number(80.0)), ("top", V::Number(32.0))],
        );
        ops.extend(view(
            3,
            2,
            &[
                ("width", V::Number(240.0)),
                ("padding", V::Number(16.0)),
                ("borderWidth", V::Number(1.0)),
                ("borderRadius", V::Number(12.0)),
                ("borderColor", V::Str("#b0b0b0")),
                ("backgroundColor", V::Str("#262626")),
            ],
        ));
        ops.extend(text(4, 3, "Mira Chen"));
        ops.extend(view(6, 3, &[]));
        ops.extend(text(7, 6, "Design lead"));
        ops
    };
    // Its band alone, a column each side, no rows: its first text on
    // its first row; laid out the same where fills are not bands, as
    // the color depth never moves anything.
    for batch in [laid_out_on_surfaces(popup()), laid_out(popup())] {
        assert!(widths(&batch, 3).is_none_or(|w| w == Edges::all(Points::ZERO)));
        assert_eq!(
            frame_of(&batch, 4).map(|f| f.origin),
            Some(point(Points(8.0), Points::ZERO))
        );
        let panel = frame_of(&batch, 3).unwrap();
        assert_eq!(panel.size.height, Points(32.0));
    }
}

#[test]
fn a_menu_whose_panel_the_app_filled_is_framed_a_cell_out_and_padded_a_column() {
    // A trigger, and a menu under it: its list holds the app's filled
    // and bordered panel, and an item in that.
    let menu = || {
        let mut ops = view(
            2,
            ROOT_ID,
            &[
                ("width", V::Number(80.0)),
                ("height", V::Number(16.0)),
                ("alignSelf", V::Str("flex-start")),
            ],
        );
        ops.extend(node(4, Tag::Overlay, ROOT_ID, &[]));
        ops.extend(view(6, 4, &[]));
        ops.push(Op::SetProp {
            id: 6,
            prop: Prop::Accessibility(AccessibilityProp::Role(crate::AccessibilityRole::Menu)),
        });
        ops.extend(view(
            8,
            6,
            &[
                ("width", V::Number(160.0)),
                ("padding", V::Number(4.0)),
                ("borderWidth", V::Number(1.0)),
                ("borderColor", V::Str("#36383c")),
                ("backgroundColor", V::Str("#25262a")),
            ],
        ));
        ops.extend(text(10, 8, "New document"));
        ops.extend([
            overlay_prop(
                4,
                crate::OverlayProp::Anchor(crate::overlay::OverlayAnchor::Node(2)),
            ),
            overlay_prop(
                4,
                crate::OverlayProp::Placement(crate::overlay::Placement::Bottom),
            ),
            overlay_prop(4, crate::OverlayProp::Align(crate::overlay::Align::Start)),
        ]);
        ops
    };
    // Its panel's fill is the popup itself, its line a Cell outside it
    // at every depth of color: a Cell clear of the trigger's row, its
    // panel's own border no Cells, its item a column in on its first
    // row.
    for batch in [laid_out_on_surfaces(menu()), laid_out(menu())] {
        assert_eq!(frame_of(&batch, 4).map(|f| f.origin.y), Some(Points(32.0)));
    }
    let batch = laid_out_on_surfaces(menu());
    assert!(widths(&batch, 8).is_none_or(|w| w == Edges::all(Points::ZERO)));
    assert_eq!(
        frame_of(&batch, 10).map(|f| f.origin),
        Some(point(Points(8.0), Points::ZERO))
    );
}

#[test]
fn a_popups_line_starts_on_the_row_under_its_trigger_whatever_its_offset() {
    // A menu 4pt below its trigger (the app's gap in a GUI): rounded
    // up to a Cell it would leave a blank row between the trigger and
    // the line, over the page's text there.
    let menu = |offset: f32| {
        let mut ops = view(
            2,
            ROOT_ID,
            &[
                ("width", V::Number(80.0)),
                ("height", V::Number(16.0)),
                ("alignSelf", V::Str("flex-start")),
            ],
        );
        ops.extend(node(4, Tag::Overlay, ROOT_ID, &[]));
        ops.extend(view(
            8,
            4,
            &[
                ("width", V::Number(160.0)),
                ("padding", V::Number(4.0)),
                ("borderWidth", V::Number(1.0)),
                ("borderColor", V::Str("#36383c")),
            ],
        ));
        ops.extend(text(10, 8, "New document"));
        ops.extend([
            overlay_prop(
                4,
                crate::OverlayProp::Anchor(crate::overlay::OverlayAnchor::Node(2)),
            ),
            overlay_prop(
                4,
                crate::OverlayProp::Placement(crate::overlay::Placement::Bottom),
            ),
            overlay_prop(4, crate::OverlayProp::Offset(Points(offset))),
        ]);
        ops
    };
    // The trigger is row 0, the line row 1, the item row 2, whether
    // the line is the panel's own border or a ring outside its box.
    for offset in [0.0, 4.0, 12.0] {
        for batch in [laid_out_on_surfaces(menu(offset)), laid_out(menu(offset))] {
            let y = |id| frame_of(&batch, id).map_or(Points::ZERO, |f| f.origin.y);
            assert_eq!(y(4) + y(8) + y(10), Points(32.0), "offset {offset}");
        }
    }
}

#[test]
fn a_menus_rows_reach_its_line_and_keep_their_text_a_column_in() {
    // A menu's panel (padded 4pt, bordered, filled by the app or not)
    // holds a group's title, an item the pointer is on (filled) and
    // one it is not.
    let menu = |filled: bool| {
        let mut ops = view(
            2,
            ROOT_ID,
            &[
                ("width", V::Number(80.0)),
                ("height", V::Number(16.0)),
                ("alignSelf", V::Str("flex-start")),
            ],
        );
        ops.extend(node(4, Tag::Overlay, ROOT_ID, &[]));
        ops.extend(view(6, 4, &[]));
        ops.push(Op::SetProp {
            id: 6,
            prop: Prop::Accessibility(AccessibilityProp::Role(crate::AccessibilityRole::Menu)),
        });
        ops.extend(view(
            8,
            6,
            &[
                ("width", V::Number(160.0)),
                ("padding", V::Number(4.0)),
                ("borderWidth", V::Number(1.0)),
                ("borderColor", V::Str("#36383c")),
                (
                    "backgroundColor",
                    V::Str(if filled { "#25262a" } else { "transparent" }),
                ),
            ],
        ));
        ops.extend(text(10, 8, "Sort by"));
        ops.extend(view(12, 8, &[("backgroundColor", V::Str("#36383c"))]));
        ops.extend(text(14, 12, "Name"));
        ops.extend(view(16, 8, &[]));
        ops.extend(text(18, 16, "Date"));
        ops.extend([
            overlay_prop(
                4,
                crate::OverlayProp::Anchor(crate::overlay::OverlayAnchor::Node(2)),
            ),
            overlay_prop(
                4,
                crate::OverlayProp::Placement(crate::overlay::Placement::Bottom),
            ),
            overlay_prop(4, crate::OverlayProp::Align(crate::overlay::Align::Start)),
        ]);
        ops
    };
    // Each row's band runs from the first column inside the line to
    // the last (filled or not: its fill follows the pointer), and its
    // text, as the title's, starts a column in. A filled panel is the
    // popup (its line a Cell outside it); an unfilled one keeps its own
    // line, a Cell inside its box.
    for filled in [true, false] {
        let batch = laid_out_on_surfaces(menu(filled));
        let line = if filled { 0.0 } else { 8.0 };
        for row in [12, 16] {
            let f = frame_of(&batch, row).unwrap();
            assert_eq!(
                (f.origin.x, f.size.width),
                (Points(line), Points(160.0 - 2.0 * line)),
                "row {row}, filled {filled}"
            );
        }
        assert_eq!(
            frame_of(&batch, 10).map(|f| f.origin.x),
            Some(Points(line + 8.0))
        );
        for label in [14, 18] {
            assert_eq!(
                frame_of(&batch, label).map(|f| f.origin.x),
                Some(Points(8.0)),
                "label {label}, filled {filled}"
            );
        }
    }
}

#[test]
fn a_lists_rows_in_a_popup_styled_on_its_overlay_reach_its_line() {
    // A select's list: its popup's own box filled, framed and padded
    // 6pt (the app's popup style on the overlay), a scroll view in it
    // holding the list of options.
    let mut c = core();
    c.set_environment(crate::element::Environment {
        cell: Some(size_pt(8.0, 16.0)),
        dark: true,
        ..Default::default()
    });
    let mut ops = node(
        2,
        Tag::Overlay,
        ROOT_ID,
        &[
            ("left", V::Number(80.0)),
            ("top", V::Number(32.0)),
            ("width", V::Number(160.0)),
            ("padding", V::Number(6.0)),
            ("borderWidth", V::Number(1.0)),
            ("borderColor", V::Str("#36383c")),
            ("backgroundColor", V::Str("#25262a")),
        ],
    );
    ops.extend(node(4, Tag::Scroll, 2, &[("height", V::Number(32.0))]));
    ops.extend([
        Op::Create {
            id: 6,
            tag: Tag::List,
        },
        Op::SetProp {
            id: 6,
            prop: Prop::ListViewport(crate::ListViewport::Parent),
        },
        Op::SetProp {
            id: 6,
            prop: Prop::EstimatedItemSize(px(16.0)),
        },
        Op::SetProp {
            id: 6,
            prop: Prop::Count(2),
        },
        Op::Insert {
            parent: 4,
            child: 6,
            before: None,
        },
    ]);
    apply(&mut c, ops);
    let first = c.commit().unwrap();
    let (mut next, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next, &mut cells, 16.0);
    assert!(!cells.is_empty());
    // Each cell holds the option's row, its text in it.
    let row = |i: usize| 300 + 4 * i as NodeId;
    for (i, &cell) in cells.iter().enumerate() {
        let mut ops = view(row(i), cell, &[]);
        ops.extend(text(row(i) + 2, row(i), "Name"));
        apply(&mut c, ops);
    }
    let batch = c.commit().unwrap();
    // The scroll view lies against the line across the panel's
    // padding, so each row's band runs line to line (its fill follows
    // the highlight); its text keeps the padding, a column in.
    assert_eq!(
        frame_of(&first, 4).map(|f| (f.origin.x, f.size.width)),
        Some((Points::ZERO, Points(160.0)))
    );
    for (i, &cell) in cells.iter().enumerate() {
        let span = |id| frame_of(&batch, id).map(|f| (f.origin.x, f.size.width));
        assert_eq!(
            span(cell),
            Some((Points::ZERO, Points(160.0))),
            "cell {cell}"
        );
        assert_eq!(
            span(row(i)),
            Some((Points::ZERO, Points(160.0))),
            "cell {cell}"
        );
        assert_eq!(
            frame_of(&batch, row(i) + 2).map(|f| f.origin.x),
            Some(Points(8.0)),
            "cell {cell}"
        );
    }
}

#[test]
fn a_frame_around_one_frame_draws_one_line() {
    let framed = |pad: f32| {
        let mut ops = view(
            2,
            ROOT_ID,
            &[("borderWidth", V::Number(1.0)), ("padding", V::Number(pad))],
        );
        ops.extend(view(3, 2, &[]));
        ops.extend(view(
            4,
            3,
            &[
                ("borderWidth", V::Number(1.0)),
                ("padding", V::Number(16.0)),
            ],
        ));
        ops.extend(text(5, 4, "Dock"));
        ops.extend(view(8, 4, &[]));
        ops.extend(text(9, 8, "Panel"));
        laid_out(ops)
    };
    let batch = framed(0.0);
    assert_eq!(widths(&batch, 2), Some(Edges::all(Points::ZERO)));
    assert_eq!(widths(&batch, 4), Some(Edges::all(Points(1.0))));
    assert_eq!(
        frame_of(&batch, 4).map(|f| f.origin),
        Some(point(Points::ZERO, Points::ZERO))
    );
    // Padding of its own: two frames, the app's.
    let batch = framed(16.0);
    assert_eq!(widths(&batch, 2), Some(Edges::all(Points(1.0))));
    assert_eq!(widths(&batch, 4), Some(Edges::all(Points(1.0))));
}

#[test]
fn a_dividers_gap_keeps_its_row_in_a_card() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("borderWidth", V::Number(1.0)),
            ("padding", V::Number(16.0)),
            ("gap", V::Number(24.0)),
        ],
    );
    ops.extend(view(3, 2, &[]));
    ops.extend(text(4, 3, "Editor"));
    ops.extend(view(6, 2, &[]));
    ops.extend(text(7, 6, "Console"));
    ops.extend(view(
        9,
        2,
        &[
            ("position", V::Str("absolute")),
            ("left", V::Number(0.0)),
            ("right", V::Number(0.0)),
            ("top", V::Number(32.0)),
            ("cursor", V::Str("row-resize")),
        ],
    ));
    ops.extend(text(10, 9, "─"));
    let batch = laid_out(ops);
    let editor = frame_of(&batch, 3).unwrap();
    let console = frame_of(&batch, 6).unwrap();
    assert_eq!(
        console.origin.y - (editor.origin.y + editor.size.height),
        Points(16.0)
    );
}

#[test]
fn a_resize_handle_is_one_column_between_its_panels() {
    let mut ops = view(2, ROOT_ID, &[("flexDirection", V::Str("row"))]);
    ops.extend(view(3, 2, &[("flex", V::Number(1.0))]));
    ops.extend(text(4, 3, "Left"));
    ops.extend(view(
        6,
        2,
        &[("width", V::Number(4.0)), ("cursor", V::Str("col-resize"))],
    ));
    // Its grip: a small bare view, a decoration elsewhere.
    ops.extend(view(
        7,
        6,
        &[("width", V::Number(2.0)), ("height", V::Number(12.0))],
    ));
    ops.extend(view(8, 2, &[("flex", V::Number(1.0))]));
    ops.extend(text(9, 8, "Right"));
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 6), Some(rect(160.0, 0.0, 8.0, 16.0)));
    assert_eq!(frame_of(&batch, 8).map(|f| f.origin.x), Some(Points(168.0)));
}

#[test]
fn a_labelled_resize_handle_is_a_divider_not_its_label() {
    // A panel's resize handle pinned on its edge: an adjustable control
    // with an accessibility label, holding only its grip (a small bar in
    // an absolute strip). Its content is all left out, as an icon
    // button's is, but it is a divider: one column, and the painter
    // draws no label over it (one column would cut it to `…`).
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("width", V::Number(160.0)),
            ("flexDirection", V::Str("row")),
        ],
    );
    ops.extend(text(3, 2, "Sidebar"));
    ops.extend(view(
        5,
        2,
        &[
            ("position", V::Str("absolute")),
            ("top", V::Number(0.0)),
            ("bottom", V::Number(0.0)),
            ("right", V::Number(-2.5)),
            ("width", V::Number(6.0)),
            ("cursor", V::Str("col-resize")),
        ],
    ));
    ops.push(Op::SetProp {
        id: 5,
        prop: Prop::Accessibility(AccessibilityProp::Role(
            crate::AccessibilityRole::Adjustable,
        )),
    });
    ops.push(Op::SetProp {
        id: 5,
        prop: Prop::Accessibility(AccessibilityProp::Label(Some("Resize the sidebar".into()))),
    });
    ops.extend(view(
        6,
        5,
        &[
            ("position", V::Str("absolute")),
            ("top", V::Number(0.0)),
            ("bottom", V::Number(0.0)),
            ("left", V::Number(1.5)),
            ("width", V::Number(3.0)),
            ("justifyContent", V::Str("center")),
        ],
    ));
    ops.extend(view(
        7,
        6,
        &[("width", V::Number(3.0)), ("height", V::Number(0.0))],
    ));
    let batch = laid_out(ops);
    assert_eq!(frame_of(&batch, 5).map(|f| f.size.width), Some(Points(8.0)));
    assert!(
        view_style_of(&batch, 5).is_none_or(|s| !s.shows_label),
        "{:?}",
        view_style_of(&batch, 5)
    );
}

#[test]
fn a_flex_basis_is_a_panels_length_both_ways() {
    let mut ops = view(2, ROOT_ID, &[("flexDirection", V::Str("row"))]);
    ops.extend(view(
        3,
        2,
        &[
            ("flexBasis", V::Number(220.0)),
            ("flexGrow", V::Number(0.0)),
        ],
    ));
    ops.extend(text(4, 3, "Sidebar"));
    ops.extend(view(
        6,
        2,
        &[("flexBasis", V::Number(0.0)), ("flexGrow", V::Number(1.0))],
    ));
    ops.extend(view(7, 6, &[]));
    ops.extend(view(
        8,
        7,
        &[("flexBasis", V::Number(0.0)), ("flexGrow", V::Number(1.0))],
    ));
    ops.extend(text(9, 8, "Editor"));
    ops.extend(view(
        11,
        7,
        &[
            ("flexBasis", V::Number(140.0)),
            ("flexGrow", V::Number(0.0)),
            ("minHeight", V::Number(64.0)),
        ],
    ));
    ops.extend(text(12, 11, "Console"));
    let batch = laid_out(ops);
    // 220pt is 27 columns (27.5, a half down), the rest the editor's;
    // 140pt is 9 rows, whatever the console holds.
    assert_eq!(frame_of(&batch, 3), Some(rect(0.0, 0.0, 216.0, 160.0)));
    assert_eq!(
        frame_of(&batch, 6).map(|f| (f.origin.x, f.size.width)),
        Some((Points(216.0), Points(104.0)))
    );
    assert_eq!(
        frame_of(&batch, 11).map(|f| f.size.height),
        Some(Points(144.0))
    );
}

#[test]
fn an_absolute_box_stretches_between_two_insets() {
    let mut ops = view(2, ROOT_ID, &[]);
    for i in 0..3u32 {
        ops.extend(text(10 + 2 * i, 2, "Line"));
    }
    ops.extend(view(
        20,
        2,
        &[
            ("position", V::Str("absolute")),
            ("top", V::Number(0.0)),
            ("bottom", V::Number(0.0)),
            ("left", V::Number(80.0)),
            ("width", V::Number(8.0)),
        ],
    ));
    ops.push(Op::SetProp {
        id: 20,
        prop: Prop::Accessibility(AccessibilityProp::Role(
            crate::AccessibilityRole::Adjustable,
        )),
    });
    ops.extend(text(21, 20, "│"));
    let batch = laid_out(ops);
    // Down the whole column: a divider's band.
    assert_eq!(frame_of(&batch, 20), Some(rect(80.0, 0.0, 8.0, 48.0)));
}

#[test]
fn every_frame_is_whole_cells() {
    let mut ops = view(
        2,
        ROOT_ID,
        &[
            ("flexDirection", V::Str("row")),
            ("marginLeft", V::Number(5.0)),
            ("paddingVertical", V::Number(17.0)),
            ("columnGap", V::Number(3.0)),
        ],
    );
    ops.extend(view(
        3,
        2,
        &[("width", V::Number(37.0)), ("height", V::Number(23.0))],
    ));
    ops.extend(text(4, 2, "abc"));
    ops.extend(view(6, 2, &[("flex", V::Number(1.0))]));
    let batch = laid_out(ops);
    let frames: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Frame { id, frame } => Some((*id, *frame)),
            _ => None,
        })
        .collect();
    assert!(frames.len() >= 3);
    for (id, f) in frames {
        let whole = |v: Points, cell: f32| (v.0 / cell).fract() == 0.0;
        assert!(
            whole(f.origin.x, 8.0)
                && whole(f.size.width, 8.0)
                && whole(f.origin.y, 16.0)
                && whole(f.size.height, 16.0),
            "{id}: {f:?}"
        );
    }
}

#[test]
fn leaving_the_terminal_lays_out_in_points_again() {
    let mut c = core();
    terminal(&mut c, true);
    apply(&mut c, button());
    c.commit().unwrap();
    terminal(&mut c, false);
    let batch = c.commit().unwrap();
    // The style as given: 1 + 12 + 16 + 12 + 1 wide, 40 high.
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 42.0, 40.0)));
    terminal(&mut c, true);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 32.0, 16.0)));
}
