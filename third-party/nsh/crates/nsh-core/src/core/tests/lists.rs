use super::*;

/// A list of fixed-box texts whose strings move to another row each tick
/// (a sorted table), beside a ticker that shows other strings every tick: a
/// string that showed before is neither prepared nor typeset again, wherever
/// it goes, though the ticker's layouts push the rows' out of the cache.
#[test]
fn strings_moving_to_another_row_are_not_prepared_again() {
    let mut c = Core::new(
        FakeEngine {
            colors_at_draw: true,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    const ROWS: u32 = 20;
    const TICKER: u32 = 130;
    let string = |n: u32| format!("row-{n:02}");
    let boxed = |id: u32, text: &str| {
        let mut ops = text_block(id, text);
        ops.push(style_op(
            id,
            &[
                ("width", StyleValue::Number(120.0)),
                ("height", StyleValue::Number(16.0)),
            ],
        ));
        ops
    };
    let mut ops = Vec::new();
    for row in 0..ROWS {
        ops.extend(boxed(10 + row * 2, &string(row)));
    }
    for slot in 0..TICKER {
        ops.extend(boxed(1000 + slot * 2, "tick"));
    }
    apply(&mut c, ops);
    c.commit().unwrap();
    // Ten ticks of the ticker: 1300 layouts no row shows, more than the
    // layout cache keeps in both its generations (1024), so the rows' own
    // layouts are out of it before the strings move.
    for tick in 0..10 {
        apply(
            &mut c,
            (0..TICKER)
                .map(|slot| Op::SetText {
                    id: 1001 + slot * 2,
                    text: format!("tick-{tick}-{slot}"),
                })
                .collect(),
        );
        c.commit().unwrap();
    }
    let before = c.work_counts();
    apply(
        &mut c,
        (0..ROWS)
            .map(|row| Op::SetText {
                id: 11 + row * 2,
                text: string((row + 1) % ROWS),
            })
            .collect(),
    );
    c.commit().unwrap();
    let work = c.work_counts().since(before);
    assert_eq!(work.text_prepares, 0, "no string is prepared again");
    assert_eq!(
        work.text_layout_shared, ROWS as u64,
        "each layout is shared"
    );
    // A string no row showed before is prepared once.
    let before = c.work_counts();
    apply(
        &mut c,
        vec![Op::SetText {
            id: 11,
            text: "brand new".into(),
        }],
    );
    c.commit().unwrap();
    assert_eq!(c.work_counts().since(before).text_prepares, 1);
}

#[test]
fn inverted_columns_place_both_cells_after_measuring_the_whole_row() {
    let mut c = core();
    estimated_list(&mut c);
    for prop in [Prop::Count(4), Prop::Columns(2), Prop::Inverted(true)] {
        c.apply(Op::SetProp { id: 2, prop }).unwrap();
    }
    c.commit();
    let mut cells = Vec::new();
    let heights = [40.0, 70.0, 80.0, 30.0];
    assert_eq!(
        render_sized_binds(
            &mut c,
            &mut 100,
            &mut cells,
            &|i| heights[i as usize],
            usize::MAX
        ),
        4
    );
    c.commit();
    let frame = |c: &Core<FakeEngine>, i| c.measure(cell_showing(c, 2, i)).unwrap().frame;
    assert_eq!(frame(&c, 0), rect(0.0, 330.0, 160.0, 40.0));
    assert_eq!(frame(&c, 1), rect(160.0, 330.0, 160.0, 70.0));
    assert_eq!(frame(&c, 2), rect(0.0, 250.0, 160.0, 80.0));

    // The last cell becomes the tallest. Its peer must move this turn.
    let last = cell_showing(&c, 2, 3);
    c.apply(style_op(last, &[("height", StyleValue::Number(125.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, cell_showing(&c, 2, 2)),
        Some(rect(0.0, 205.0, 160.0, 80.0))
    );
    assert_eq!(
        frame_of(&batch, last),
        Some(rect(160.0, 205.0, 160.0, 125.0))
    );
    assert!(c.commit().is_none());
}

#[test]
fn list_renders_window_and_recycles_cells() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(400.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(1000),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    // Estimated 50 pt rows: the viewport, its screen of overscan and the
    // one the start leaves empty above it = 25 rows.
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 100.0), 25);
    let batch = c.commit().unwrap();
    // Rows are really 100 pt: positioned by measured sizes.
    assert_eq!(
        frame_of(&batch, cells[3]),
        Some(rect(0.0, 300.0, 320.0, 100.0))
    );
    let content = batch.items.iter().rev().find_map(|i| match i {
        MountItem::ScrollContent { id: 2, size } => Some(size.height.0),
        _ => None,
    });
    assert_eq!(content, Some(25.0 * 100.0 + 975.0 * 50.0));

    // Scroll far down into unmeasured (50 pt estimated) rows: the window
    // needs 25 rows; the 25 existing cells are reused, none are added.
    c.set_scroll_offset(2, point(px(0.0), px(10_000.0)), u32::MAX);
    c.commit();
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 25);
    assert_eq!(cells.len(), 25);
    c.commit();
    // Scrolling on reuses cells only.
    c.set_scroll_offset(2, point(px(0.0), px(20_000.0)), u32::MAX);
    c.commit();
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 25);
    assert_eq!(cells.len(), 25);
    c.commit();
    assert_eq!(c.node_count(), 2 + cells.len());
}

/// A row's cost counts a list in it as one view, not the cells that list
/// binds (separate layout roots): a feed of carousels keeps its whole
/// overscan when its rows are laid out again with their carousels full.
#[test]
fn a_list_in_a_row_costs_the_row_one_view() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(400.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(20.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(1000),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    // Each row is 20 pt and holds a carousel of 10 pt tiles: about 64 of
    // them bound (its 320 pt and as much overscan), which would make rows
    // of over three views a point and bring the outer overscan from 400
    // pt down to the 200 pt floor.
    let mut next_id = 100;
    let (mut rows, mut carousels) = (Vec::new(), Vec::new());
    let mut tiles: rustc_hash::FxHashMap<NodeId, Vec<NodeId>> = Default::default();
    for _ in 0..20 {
        let mut binds = Vec::new();
        c.take_list_binds(&mut binds);
        c.take_paced_list_binds(usize::MAX, &mut binds);
        if binds.is_empty() {
            break;
        }
        for bind in binds {
            for (slot, index) in bind.binds {
                let outer = bind.list == 2;
                let cells = if outer {
                    &mut rows
                } else {
                    tiles.entry(bind.list).or_default()
                };
                while cells.len() <= slot as usize {
                    let id = next_id;
                    next_id += 2;
                    let mut ops = vec![
                        Op::Create { id, tag: Tag::Cell },
                        Op::SetProp {
                            id,
                            prop: Prop::Slot(CellSlot::Item(cells.len() as u32)),
                        },
                        Op::Insert {
                            parent: bind.list,
                            child: id,
                            before: None,
                        },
                    ];
                    if outer {
                        let carousel = id + 1;
                        ops.extend([
                            Op::Create {
                                id: carousel,
                                tag: Tag::List,
                            },
                            style_op(
                                carousel,
                                &[
                                    ("width", StyleValue::Number(320.0)),
                                    ("height", StyleValue::Number(20.0)),
                                ],
                            ),
                            Op::SetProp {
                                id: carousel,
                                prop: Prop::Horizontal(true),
                            },
                            Op::SetProp {
                                id: carousel,
                                prop: Prop::EstimatedItemSize(px(10.0)),
                            },
                            Op::SetProp {
                                id: carousel,
                                prop: Prop::Count(200),
                            },
                            Op::Insert {
                                parent: id,
                                child: carousel,
                                before: None,
                            },
                        ]);
                        carousels.push(carousel);
                    }
                    apply(&mut c, ops);
                    cells.push(id);
                }
                let cell = cells[slot as usize];
                let size = if outer { "height" } else { "width" };
                c.apply(style_op(
                    cell,
                    &[(size, StyleValue::Number(if outer { 20.0 } else { 10.0 }))],
                ))
                .unwrap();
                c.apply(Op::SetProp {
                    id: cell,
                    prop: Prop::CellIndex(index),
                })
                .unwrap();
            }
        }
        c.commit();
    }
    let outer_window = |c: &Core<FakeEngine>| {
        let list = c.nodes[c.key(2).unwrap() as usize].list.as_ref().unwrap();
        list.slots.iter().filter_map(|s| s.index).max()
    };
    // The viewport and its overscan, with the overscan the start leaves
    // empty above it folded below: rows 0 to 60.
    assert_eq!(outer_window(&c), Some(60));
    assert!(
        tiles.values().all(|t| t.len() > 40),
        "the carousels bound their tiles"
    );

    // Every row is laid out again with its carousel full.
    for &carousel in &carousels {
        c.apply(style_op(carousel, &[("width", StyleValue::Number(319.0))]))
            .unwrap();
    }
    c.commit();
    c.commit();
    assert_eq!(outer_window(&c), Some(60));
}

#[test]
fn list_content_aligns_cells_on_the_cross_axis() {
    for horizontal in [false, true] {
        let mut c = core();
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::List,
                },
                style_op(
                    2,
                    &[
                        (
                            "width",
                            StyleValue::Number(if horizontal { 120.0 } else { 200.0 }),
                        ),
                        ("height", StyleValue::Number(100.0)),
                    ],
                ),
                Op::SetProp {
                    id: 2,
                    prop: Prop::Horizontal(horizontal),
                },
                Op::SetProp {
                    id: 2,
                    prop: Prop::EstimatedItemSize(px(20.0)),
                },
                Op::SetProp {
                    id: 2,
                    prop: Prop::Count(2),
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        );
        c.commit();
        let (mut next_id, mut cells) = (100, Vec::new());
        assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 20.0), 2);
        for (i, &cell) in cells.iter().enumerate() {
            if horizontal {
                c.apply(style_op(cell, &[("height", StyleValue::Null)]))
                    .unwrap();
            }
            let card = 200 + i as u32;
            apply(
                &mut c,
                vec![
                    Op::Create {
                        id: card,
                        tag: Tag::View,
                    },
                    style_op(
                        card,
                        &[
                            ("width", StyleValue::Number(40.0)),
                            ("height", StyleValue::Number(20.0)),
                        ],
                    ),
                    Op::Insert {
                        parent: cell,
                        child: card,
                        before: None,
                    },
                ],
            );
        }
        let batch = c.commit().unwrap();
        let expected = if horizontal {
            [rect(0.0, 0.0, 40.0, 100.0), rect(40.0, 0.0, 40.0, 100.0)]
        } else {
            [rect(0.0, 0.0, 200.0, 20.0), rect(0.0, 20.0, 200.0, 20.0)]
        };
        for (&cell, expected) in cells.iter().zip(expected) {
            assert_eq!(frame_of(&batch, cell), Some(expected), "{horizontal}");
        }

        for (align, cell_at, cell_cross) in [
            (
                taffy::AlignItems::FLEX_START,
                0.0,
                if horizontal { 20.0 } else { 40.0 },
            ),
            (
                taffy::AlignItems::CENTER,
                if horizontal { 40.0 } else { 80.0 },
                if horizontal { 20.0 } else { 40.0 },
            ),
            (
                taffy::AlignItems::FLEX_END,
                if horizontal { 80.0 } else { 160.0 },
                if horizontal { 20.0 } else { 40.0 },
            ),
            (
                taffy::AlignItems::STRETCH,
                0.0,
                if horizontal { 100.0 } else { 200.0 },
            ),
        ] {
            c.apply(Op::SetProp {
                id: 2,
                prop: Prop::ListContent(crate::ListContentStyle {
                    align_items: Some(align),
                    ..Default::default()
                }),
            })
            .unwrap();
            c.commit();
            let expected = if horizontal {
                [
                    rect(0.0, cell_at, 40.0, cell_cross),
                    rect(40.0, cell_at, 40.0, cell_cross),
                ]
            } else {
                [
                    rect(cell_at, 0.0, cell_cross, 20.0),
                    rect(cell_at, 20.0, cell_cross, 20.0),
                ]
            };
            for (&cell, expected) in cells.iter().zip(expected) {
                let frame = c.nodes[c.key(cell).unwrap() as usize].frame;
                assert_eq!(frame, expected, "{horizontal}: {align:?}");
            }
        }
    }
}

/// A list whose columns or content padding change with nothing else in
/// the turn (columns worked out from a width an `onLayout` measured) lays
/// its cells out again at the new column width, not only at the new
/// column positions.
#[test]
fn a_lists_cells_take_a_new_column_width_with_nothing_else_changed() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(400.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Columns(2),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(4),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 4);
    // A card filling each cell.
    for (i, &cell) in cells.iter().enumerate() {
        let card = 200 + i as u32;
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: card,
                    tag: Tag::View,
                },
                style_op(card, &[("height", StyleValue::Number(50.0))]),
                Op::Insert {
                    parent: cell,
                    child: card,
                    before: None,
                },
            ],
        );
    }
    let batch = c.commit().unwrap();
    for (i, &cell) in cells.iter().enumerate() {
        let (x, y) = ((i % 2) as f32 * 160.0, (i / 2) as f32 * 50.0);
        assert_eq!(frame_of(&batch, cell), Some(rect(x, y, 160.0, 50.0)));
        assert_eq!(
            frame_of(&batch, 200 + i as u32),
            Some(rect(0.0, 0.0, 160.0, 50.0))
        );
    }

    // Four columns, and nothing else.
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Columns(4),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    for (i, &cell) in cells.iter().enumerate() {
        assert_eq!(
            frame_of(&batch, cell),
            Some(rect(i as f32 * 80.0, 0.0, 80.0, 50.0)),
            "cell {i}"
        );
        // The card laid out at the new column width, not the old one.
        assert_eq!(
            frame_of(&batch, 200 + i as u32),
            Some(rect(0.0, 0.0, 80.0, 50.0)),
            "card {i}"
        );
    }

    // The same columns again change nothing.
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Columns(4),
    })
    .unwrap();
    assert!(c.commit().is_none());

    // Padding across the content, and nothing else: the columns narrow.
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::ListContent(crate::ListContentStyle {
            padding: crate::props::EdgeInsets {
                left: px(20.0),
                right: px(20.0),
                ..Default::default()
            },
            ..Default::default()
        }),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    for i in 0..cells.len() {
        assert_eq!(
            frame_of(&batch, 200 + i as u32),
            Some(rect(0.0, 0.0, 70.0, 50.0)),
            "card {i}"
        );
    }
}

/// After a jump far into rows laid out by their estimate and corrected
/// as they are measured, and a scroll, the list says which row the
/// viewport starts in and how far into it, as its cells are laid out
/// (rows above measured and estimated alike); scrolling a list made anew
/// to that row, that far, puts the viewport's start back there.
#[test]
fn a_list_measures_where_its_viewport_starts_among_its_rows() {
    let row_height = |index: u32| 30.0 + (index * 37 % 7) as f32 * 15.0;
    let open = |c: &mut Core<FakeEngine>| {
        thousand_rows(c);
        let (mut next_id, mut cells) = (100, Vec::new());
        let mut platform = ScrollingPlatform::default();
        platform.settle(c, &mut next_id, &mut cells, &row_height);
        (next_id, cells, platform)
    };
    let mut c = core();
    let (mut next_id, mut cells, mut platform) = open(&mut c);
    assert_eq!(
        scroll_position(&mut c, 2),
        serde_json::json!({ "index": 0, "offset": 0.0 })
    );
    assert_eq!(scroll_position(&mut c, ROOT_ID), serde_json::Value::Null);

    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToIndex {
            index: 400,
            animated: false,
            automatic: false,
            view_position: crate::geometry::Percentage(0.0),
            view_offset: px(0.0),
        },
    })
    .unwrap();
    platform.settle(&mut c, &mut next_id, &mut cells, &row_height);
    assert_eq!(row_laid_out_at(&c, platform.y), (400, 0.0));
    // Measured rows replaced their estimates on the way.
    assert_ne!(platform.y, 400.0 * 50.0);
    platform.y += 70.0;
    c.set_scroll_offset(2, point(px(0.0), px(platform.y)), platform.applied);
    platform.settle(&mut c, &mut next_id, &mut cells, &row_height);

    let (index, offset) = row_laid_out_at(&c, platform.y);
    assert!(offset > 0.0, "{index} {offset}");
    let at = scroll_position(&mut c, 2);
    assert_eq!(at, serde_json::json!({ "index": index, "offset": offset }));

    // A list made anew restores it with `scrollToIndex`.
    let mut c = core();
    let (mut next_id, mut cells, mut platform) = open(&mut c);
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToIndex {
            index,
            animated: false,
            automatic: false,
            view_position: crate::geometry::Percentage(0.0),
            view_offset: px(-offset),
        },
    })
    .unwrap();
    platform.settle(&mut c, &mut next_id, &mut cells, &row_height);
    assert_eq!(row_laid_out_at(&c, platform.y), (index, offset));
    assert_eq!(scroll_position(&mut c, 2), at);
}

#[test]
fn list_keeps_visible_content_anchored() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(400.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(100),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    // Jump into the middle before anything above was measured.
    c.set_scroll_offset(2, point(px(0.0), px(2000.0)), u32::MAX);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    // Scroll back up so rows above the old position get rendered at 80 pt.
    c.set_scroll_offset(2, point(px(0.0), px(1200.0)), u32::MAX);
    c.commit();
    render_binds(&mut c, &mut next_id, &mut cells, 80.0);
    let batch = c.commit().unwrap();
    let shift: f32 = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::ScrollBy { id: 2, dy, .. } => Some(dy.0),
            _ => None,
        })
        .sum();
    assert!(
        shift > 0.0,
        "rows above the viewport grew; content must be shifted down"
    );
}

#[test]
fn spare_list_cells_are_hidden_until_placed_again() {
    let mut c = core();
    thousand_rows(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 25);
    let batch = c.commit().unwrap();
    for &cell in &cells {
        assert_eq!(
            hidden_in(&batch, cell),
            (None, None),
            "cell {cell} shows its row"
        );
    }

    // The data shrinks: the cells left without a row still show their
    // last one, so they are hidden as well as moved out of sight.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Count(3),
        }],
    );
    let batch = c.commit().unwrap();
    for &cell in &cells[..3] {
        assert_eq!(
            hidden_in(&batch, cell),
            (None, None),
            "cell {cell} keeps its row"
        );
    }
    for &cell in &cells[3..] {
        assert_eq!(
            hidden_in(&batch, cell),
            (Some(true), Some(true)),
            "spare cell {cell}"
        );
        // Those out of the render window (from 800 pt) move out of sight
        // too: past the last row, they would keep a browser scrolling to
        // them.
        assert_eq!(
            frame_of(&batch, cell).map(|f| f.origin.y.0),
            Some(-1.0e6),
            "spare cell {cell}"
        );
    }

    // It grows again: the cells come back with their new rows.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Count(1000),
        }],
    );
    c.commit();
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 22);
    let batch = c.commit().unwrap();
    let mut rows: Vec<f32> = cells[3..]
        .iter()
        .map(|&cell| {
            assert_eq!(
                hidden_in(&batch, cell),
                (Some(false), Some(false)),
                "cell {cell}"
            );
            frame_of(&batch, cell).expect("placed").origin.y.0
        })
        .collect();
    rows.sort_by(f32::total_cmp);
    assert_eq!(
        rows,
        (3..25).map(|row| 50.0 * row as f32).collect::<Vec<_>>()
    );

    // Far down, the rows are 30 pt: the window takes all 25 cells and
    // more; back at the top, the ones it no longer needs stay where the
    // window left them, showing their own rows there, out of sight. Screen
    // readers skip the cells the window left behind (the rows there may
    // have moved since they were laid out) until their new rows are bound:
    // nothing else is mounted before.
    c.set_scroll_offset(2, point(px(0.0), px(10_000.0)), u32::MAX);
    c.commit();
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 30.0), 25);
    c.commit();
    while render_binds(&mut c, &mut next_id, &mut cells, 30.0) > 0 {
        c.commit();
    }
    let made = cells.len();
    assert!(made > 25, "{made}");
    c.set_scroll_offset(2, point(px(0.0), px(0.0)), u32::MAX);
    let left = c.commit().expect("the cells left behind");
    for &cell in &cells {
        assert_eq!(hidden_in(&left, cell), (None, Some(true)), "cell {cell}");
        assert_eq!(frame_of(&left, cell), None, "cell {cell}");
    }
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 25);
    let placed = c.commit().unwrap();
    let mut spare = Vec::new();
    for &cell in &cells {
        match frame_of(&placed, cell) {
            Some(frame) => {
                assert!(frame.origin.y.0 <= 1200.0, "cell {cell} at {frame:?}");
                assert_eq!(hidden_in(&placed, cell), (None, Some(false)), "cell {cell}");
            }
            None => {
                assert_eq!(hidden_in(&placed, cell), (None, None), "cell {cell}");
                spare.push(cell);
            }
        }
    }
    assert_eq!(spare.len(), made - 25);
    // Once the items change, the rows they show may be gone: hidden.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Count(999),
        }],
    );
    let batch = c.commit().unwrap();
    for &cell in &cells {
        let hidden = if spare.contains(&cell) {
            Some(true)
        } else {
            None
        };
        assert_eq!(hidden_in(&batch, cell), (hidden, hidden), "cell {cell}");
        assert_eq!(frame_of(&batch, cell), None, "cell {cell}");
    }
}

#[test]
fn scrolling_on_hides_no_cells() {
    let mut c = core();
    thousand_rows(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    // 70 pt rows estimated at 50: the cells made for the rows that do
    // not fit after all are hidden.
    let mut hidden = Vec::new();
    for _ in 0..2 {
        render_binds(&mut c, &mut next_id, &mut cells, 70.0);
        let Some(batch) = c.commit() else { continue };
        for &cell in &cells {
            match hidden_in(&batch, cell).0 {
                Some(true) => hidden.push(cell),
                Some(false) => hidden.retain(|&h| h != cell),
                None => {}
            }
        }
    }
    assert!(!hidden.is_empty());
    // Then the window loses a row at one end before it gains one at the
    // other (1200 pt is no multiple of 70), which takes the cell left
    // behind: no cell is hidden, those hidden are shown once reused.
    let mut at = 0.0;
    while at < 3000.0 {
        at += 10.0;
        c.set_scroll_offset(2, point(px(0.0), px(at)), u32::MAX);
        let mut batches: Vec<MountBatch> = c.commit().into_iter().collect();
        render_binds(&mut c, &mut next_id, &mut cells, 70.0);
        batches.extend(c.commit());
        for batch in &batches {
            for &cell in &cells {
                match hidden_in(batch, cell).0 {
                    None => {}
                    Some(false) if hidden.contains(&cell) => hidden.retain(|&h| h != cell),
                    other => panic!("cell {cell} at {at}: {other:?}"),
                }
            }
        }
    }
    assert!(hidden.is_empty(), "{hidden:?}");
}

#[test]
fn left_behind_list_cells_hide_when_relaid_out_on_style_change() {
    use StyleValue::{Number, Str};
    let mut c = core();
    thousand_rows(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();

    // Give row 0 a clipped container (maxHeight: 100, overflow: hidden)
    // holding a tall shrink-0 child (1000 pt) so its mounted frame is 100 pt.
    let (clip, inner) = (9000, 9001);
    let cell0 = cells[0];
    apply(
        &mut c,
        vec![
            style_op(cell0, &[]),
            Op::Create {
                id: clip,
                tag: Tag::View,
            },
            style_op(
                clip,
                &[("maxHeight", Number(100.0)), ("overflow", Str("hidden"))],
            ),
            Op::Insert {
                parent: cell0,
                child: clip,
                before: None,
            },
            Op::Create {
                id: inner,
                tag: Tag::View,
            },
            style_op(
                inner,
                &[("height", Number(1000.0)), ("flexShrink", Number(0.0))],
            ),
            Op::Insert {
                parent: clip,
                child: inner,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, cell0).map(|f| f.size.height.0),
        Some(100.0)
    );
    assert_eq!(frame_of(&batch, clip).map(|f| f.size.height.0), Some(100.0));
    assert_eq!(
        frame_of(&batch, inner).map(|f| f.size.height.0),
        Some(1000.0)
    );

    // Scroll past the top overscan so cell 0 is left behind out of the
    // render window (bottom 100 <= window_start 200).
    c.set_scroll_offset(2, point(px(0.0), px(600.0)), u32::MAX);
    let left = c.commit().unwrap();
    assert_eq!(hidden_in(&left, cell0), (None, Some(true)));

    // Mutate clip inside the left-behind cell (unclip + drop maxHeight):
    // flush_dirty emits overflow_hidden=false immediately while place()
    // skips the unbound cell, so the cell itself must be hidden until placed
    // again instead of letting the 1000 pt child bleed into the viewport.
    apply(
        &mut c,
        vec![style_op(clip, &[("overflow", Str("visible"))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(hidden_in(&batch, cell0), (Some(true), Some(true)));

    // Scroll back to the top: row 0 reclaims cell 0, shows it again, and
    // emits the fresh frames for both cell 0 and its unclipped descendant.
    c.set_scroll_offset(2, point(px(0.0), px(0.0)), u32::MAX);
    let shown = c.commit().unwrap();
    assert_eq!(hidden_in(&shown, cell0), (Some(false), Some(false)));
    assert_eq!(
        frame_of(&shown, cell0).map(|f| f.size.height.0),
        Some(1000.0)
    );
    assert_eq!(
        frame_of(&shown, clip).map(|f| f.size.height.0),
        Some(1000.0)
    );
}

#[test]
fn left_behind_list_cells_hide_when_relaid_out_on_cross_resize() {
    use StyleValue::Number;
    let mut c = core();
    thousand_rows(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();

    // Scroll down where rows are 30 pt (growing the pool past 25 cells),
    // then jump back to 0 so the extra cells remain left behind out of sight
    // even after the visible rows are all rendered.
    c.set_scroll_offset(2, point(px(0.0), px(10_000.0)), u32::MAX);
    c.commit();
    while render_binds(&mut c, &mut next_id, &mut cells, 30.0) > 0 {
        c.commit();
    }
    c.set_scroll_offset(2, point(px(0.0), px(0.0)), u32::MAX);
    c.commit();
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 25);
    let placed = c.commit().unwrap();
    let left_behind: Vec<NodeId> = cells
        .iter()
        .copied()
        .filter(|&cell| frame_of(&placed, cell).is_none())
        .collect();
    assert!(!left_behind.is_empty());

    // Narrow the list across its cross axis: layout_cells lays out every
    // cell at the new width, so the unbound left-behind cells' mounted frames
    // are now stale and must be hidden until placed again.
    apply(
        &mut c,
        vec![style_op(
            2,
            &[("width", Number(200.0)), ("height", Number(400.0))],
        )],
    );
    let resized = c.commit().unwrap();
    for &cell in &left_behind {
        assert_eq!(
            hidden_in(&resized, cell),
            (Some(true), Some(true)),
            "left-behind cell {cell} should hide on cross-axis resize"
        );
    }
    for &cell in &cells {
        if !left_behind.contains(&cell) {
            assert_ne!(
                hidden_in(&resized, cell).0,
                Some(true),
                "visible cell {cell}"
            );
            assert_eq!(
                frame_of(&resized, cell).map(|f| f.size.width.0),
                Some(200.0),
                "visible cell {cell}"
            );
        }
    }

    // Scroll back down to where the left-behind cells' rows live: they are
    // placed at the new 200 pt width and shown again.
    c.set_scroll_offset(2, point(px(0.0), px(10_000.0)), u32::MAX);
    c.commit();
    while render_binds(&mut c, &mut next_id, &mut cells, 30.0) > 0 {
        let Some(batch) = c.commit() else { continue };
        for &cell in &left_behind {
            if let Some(frame) = frame_of(&batch, cell) {
                assert_eq!(frame.size.width.0, 200.0, "reused cell {cell}");
                assert_eq!(
                    hidden_in(&batch, cell),
                    (Some(false), Some(false)),
                    "reused cell {cell}"
                );
            }
        }
    }
}

#[test]
fn left_behind_list_cells_hide_when_overlapping_folded_overscan() {
    use StyleValue::Number;
    let mut c = core();
    thousand_rows(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    // At offset 0 (viewport 400, overscan 400), the unused top overscan folds
    // below the viewport so rows 0..25 bind across 0..1250 even though
    // `render_window` ends at 800.
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 25);
    c.commit();

    // Growing row 0 by 200 pt shifts rows 17..20 onto y = 1000..1200 and
    // unbinds rows 21..24 whose mounted frames sit at y = 1050..1250.
    // Even though 1050 >= render_window.1 (800), those unbound cells overlap
    // the folded-overscan cells just placed there and must hide.
    apply(
        &mut c,
        vec![style_op(cells[0], &[("height", Number(250.0))])],
    );
    let batch = c.commit().unwrap();
    for &cell in &cells[21..24] {
        assert_eq!(
            hidden_in(&batch, cell),
            (Some(true), Some(true)),
            "unbound cell {cell} overlapping folded overscan should hide"
        );
    }

    // Shrinking row 0 back reclaims those cells for their rows and shows them
    // again immediately (without needing a fresh JS render).
    apply(
        &mut c,
        vec![style_op(cells[0], &[("height", Number(50.0))])],
    );
    let restored = c.commit().unwrap();
    for &cell in &cells[21..24] {
        assert_eq!(
            hidden_in(&restored, cell),
            (Some(false), Some(false)),
            "reclaimed cell {cell} should show again"
        );
    }
}

#[test]
fn left_behind_list_cells_hide_when_inverted_content_length_changes() {
    use StyleValue::Number;
    let mut c = core();
    thousand_rows(&mut c);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Inverted(true),
        }],
    );
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    // At the bottom, 30 pt rows grow the pool past 25 cells.
    while render_binds(&mut c, &mut next_id, &mut cells, 30.0) > 0 {
        c.commit();
    }
    assert!(cells.len() > 25, "{}", cells.len());

    // Scroll up where rows are 50 pt: the window reuses only 25 cells,
    // leaving the remaining bottom cells untouched (`relaid == false`,
    // `left_behind == true`) below the render window.
    c.set_scroll_offset(2, point(px(0.0), px(40_000.0)), u32::MAX);
    c.commit();
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 25);
    let placed = c.commit().unwrap();
    let left_behind: Vec<NodeId> = cells
        .iter()
        .copied()
        .filter(|&cell| frame_of(&placed, cell).is_none())
        .collect();
    let visible_cell = cells
        .iter()
        .copied()
        .find(|&cell| frame_of(&placed, cell).is_some())
        .expect("visible cell");
    assert!(!left_behind.is_empty());

    // Grow one visible row above those left-behind cells: `content_len` grows
    // by 200 pt and every inverted coordinate below it shifts by +200 pt. The
    // untouched left-behind cells now hold stale frames and must hide.
    apply(
        &mut c,
        vec![style_op(visible_cell, &[("height", Number(250.0))])],
    );
    let grew = c.commit().unwrap();
    for &cell in &left_behind {
        assert_eq!(
            hidden_in(&grew, cell),
            (Some(true), Some(true)),
            "left-behind inverted cell {cell} should hide when content_len changes"
        );
    }

    // Scrolling back to the end reuses those cells at the shifted bottom
    // coordinates and shows them again.
    let content_h = grew
        .items
        .iter()
        .rev()
        .find_map(|item| match item {
            MountItem::ScrollContent { id: 2, size } => Some(size.height.0),
            _ => None,
        })
        .expect("updated content height");
    c.set_scroll_offset(2, point(px(0.0), px(content_h - 400.0)), u32::MAX);
    let mut batches: Vec<MountBatch> = c.commit().into_iter().collect();
    while render_binds(&mut c, &mut next_id, &mut cells, 30.0) > 0 {
        batches.extend(c.commit());
    }
    let mut shown_again = 0usize;
    for batch in &batches {
        for &cell in &left_behind {
            if frame_of(batch, cell).is_some() {
                assert_eq!(
                    hidden_in(batch, cell),
                    (Some(false), Some(false)),
                    "reused inverted cell {cell} should show again"
                );
                shown_again += 1;
            }
        }
    }
    assert_eq!(shown_again, left_behind.len());
}

#[test]
fn a_list_under_display_none_keeps_its_window_and_cells() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
        ],
    );
    thousand_rows(&mut c);
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 3,
            child: 2,
            before: None,
        }],
    );
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 25);
    c.commit();

    // A page kept alive under `display: none`: its list has no size, which
    // is no viewport to empty its window by. Only the page's style goes.
    apply(
        &mut c,
        vec![style_op(3, &[("display", StyleValue::Str("none"))])],
    );
    let hidden = c.commit().unwrap();
    eprintln!("HIDE items {}", hidden.items.len());
    for &cell in &cells {
        assert_eq!(hidden_in(&hidden, cell), (None, None), "cell {cell}");
    }
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 0);

    // Shown again, its cells still show their rows where they were.
    apply(
        &mut c,
        vec![style_op(3, &[("display", StyleValue::Str("flex"))])],
    );
    let shown = c.commit().unwrap();
    eprintln!("SHOW items {}", shown.items.len());
    let mut rows: Vec<f32> = cells
        .iter()
        .map(|&cell| {
            assert_eq!(hidden_in(&shown, cell), (None, None), "cell {cell}");
            frame_of(&shown, cell).expect("placed").origin.y.0
        })
        .collect();
    rows.sort_by(f32::total_cmp);
    assert_eq!(
        rows,
        (0..25).map(|row| 50.0 * row as f32).collect::<Vec<_>>()
    );
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 0);
}

/// The same in a page of a navigation stack, as tabs that keep their
/// stacks mounted hide them: the page is a layout root of its own, laid
/// out at the hidden stack's size of none, and the list in it took that
/// for its viewport and width.
#[test]
fn a_list_in_a_page_of_a_hidden_stack_keeps_its_window_and_cells() {
    let mut c = core();
    let tab = |display: &'static str| {
        style_op(
            3,
            &[
                ("flex", StyleValue::Number(1.0)),
                ("display", StyleValue::Str(display)),
            ],
        )
    };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            tab("flex"),
            Op::Create {
                id: 4,
                tag: Tag::Stack,
            },
            style_op(4, &[("flex", StyleValue::Number(1.0))]),
            Op::Create {
                id: 5,
                tag: Tag::Screen,
            },
            insert(4, 5),
            insert(3, 4),
            insert(ROOT_ID, 3),
        ],
    );
    // The list fills the page: hidden, it has no height either.
    thousand_rows(&mut c);
    apply(
        &mut c,
        vec![
            style_op(2, &[("flex", StyleValue::Number(1.0))]),
            insert(5, 2),
        ],
    );
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    let bound = render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();

    apply(&mut c, vec![tab("none")]);
    let hidden = c.commit().unwrap();
    for &cell in &cells {
        assert_eq!(hidden_in(&hidden, cell), (None, None), "cell {cell}");
    }
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 0);

    apply(&mut c, vec![tab("flex")]);
    let shown = c.commit().unwrap();
    let mut rows: Vec<f32> = cells
        .iter()
        .map(|&cell| {
            assert_eq!(hidden_in(&shown, cell), (None, None), "cell {cell}");
            frame_of(&shown, cell).expect("placed").origin.y.0
        })
        .collect();
    rows.sort_by(f32::total_cmp);
    assert_eq!(
        rows,
        (0..bound).map(|row| 50.0 * row as f32).collect::<Vec<_>>()
    );
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 0);
}

#[test]
fn list_cells_unbound_before_they_are_placed_are_hidden() {
    let mut c = core();
    thousand_rows(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 25);
    // The data shrinks before the new cells were placed: those without a
    // row show the content made for it, with no frame to move them away.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Count(3),
        }],
    );
    let batch = c.commit().unwrap();
    for (row, &cell) in cells.iter().enumerate() {
        if row < 3 {
            assert_eq!(hidden_in(&batch, cell), (None, None), "cell {cell}");
            assert!(frame_of(&batch, cell).is_some());
        } else {
            assert_eq!(
                hidden_in(&batch, cell),
                (Some(true), Some(true)),
                "cell {cell}"
            );
            assert_eq!(frame_of(&batch, cell), None, "cell {cell} was never placed");
        }
    }
}

#[test]
fn spare_list_cells_waiting_for_a_paced_bind_show_when_it_lands() {
    let mut c = core();
    thousand_rows(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 25);
    c.commit();
    // Shrunk to 3 rows, the other 22 cells are hidden; grown back, the
    // viewport's rows bind at once and the overscan's wait.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Count(3),
        }],
    );
    c.commit();
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Count(1000),
        }],
    );
    c.commit();
    assert_eq!(
        render_list_binds(&mut c, &mut next_id, &mut cells, 50.0, 0),
        5
    );
    assert!(c.has_paced_list_binds());
    let batch = c.commit().unwrap();
    let mut waiting = Vec::new();
    for &cell in &cells[3..] {
        match hidden_in(&batch, cell) {
            (Some(false), Some(false)) => {
                assert!(frame_of(&batch, cell).is_some(), "cell {cell}")
            }
            // Still hidden, out of sight, until its bind lands.
            (None, None) => {
                assert_eq!(frame_of(&batch, cell), None, "cell {cell}");
                waiting.push(cell);
            }
            other => panic!("cell {cell}: {other:?}"),
        }
    }
    assert_eq!(waiting.len(), 17);
    // The paced binds land: those cells show, at their rows.
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 17);
    assert!(!c.has_paced_list_binds());
    let batch = c.commit().unwrap();
    let mut rows: Vec<f32> = waiting
        .iter()
        .map(|&cell| {
            assert_eq!(
                hidden_in(&batch, cell),
                (Some(false), Some(false)),
                "cell {cell}"
            );
            frame_of(&batch, cell).expect("placed").origin.y.0
        })
        .collect();
    rows.sort_by(f32::total_cmp);
    assert_eq!(
        rows,
        (8..25).map(|row| 50.0 * row as f32).collect::<Vec<_>>()
    );
}

#[test]
fn follow_end_survives_a_viewport_growth_before_the_next_scroll_report() {
    let (mut c, last) = list_following_its_end(false);
    c.apply(style_op(2, &[("height", StyleValue::Number(444.0))]))
        .unwrap();
    let resize = c.commit().unwrap();
    let at = scrolled(&resize, 4600.0).min(4556.0);
    let (_, grow) = last_row_resized(&mut c, last, 200.0);
    assert_eq!(at + grow.iter().sum::<f32>(), 4706.0);
}

#[test]
fn follow_end_survives_an_unreported_shrink() {
    let (mut c, last) = list_following_its_end(false);
    let (_, shrink) = last_row_resized(&mut c, last, 10.0);
    let (_, grow) = last_row_resized(&mut c, last, 80.0);
    // The platform may apply the smaller extent or coalesce it away.
    let at = 4600.0 + shrink.iter().sum::<f32>();
    let by = grow.iter().sum::<f32>();
    assert_eq!((at + by, at.min(4560.0) + by), (4630.0, 4630.0));
}

#[test]
fn bottom_aligned_follow_end_tracks_a_replacement_tail_across_one_frame() {
    let mut c = core();
    estimated_list(&mut c);
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::ListAlignment(crate::ListAlignment::Bottom),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::FollowEnd(Some(px(32.0)), false),
            },
        ],
    );
    let (mut next_id, mut cells) = (100, Vec::new());
    let mut platform = ScrollingPlatform::default();
    platform.settle(&mut c, &mut next_id, &mut cells, &|i| {
        if i == 99 { 200.0 } else { 50.0 }
    });
    assert_eq!(platform.y, 4750.0);

    // Replace the 200 pt tail with two rows totaling 220 pt. The first
    // reuses its cell; only the new last row waits for a bind at 50 pt.
    let reused = cell_showing(&c, 2, 99);
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::Splice(99, 1, 2),
            },
            style_op(reused, &[("height", StyleValue::Number(50.0))]),
        ],
    );
    let shrink = c.commit().unwrap();

    // No platform scroll report between the shrink and the measurement.
    let height = |index| if index == 100 { 170.0 } else { 50.0 };
    render_sized_binds(&mut c, &mut next_id, &mut cells, &height, usize::MAX);
    let grow = c.commit().unwrap();
    let coalesced = scrolled(&grow, scrolled(&shrink, platform.y));
    platform.apply(&shrink, 2, 400.0);
    platform.apply(&grow, 2, 400.0);
    assert_eq!((coalesced, platform.y), (4770.0, 4770.0));
}

#[test]
fn changing_follow_end_keeps_the_readers_place() {
    let follow = |threshold| Op::SetProp {
        id: 2,
        prop: Prop::FollowEnd(threshold, false),
    };
    for prop in [
        Prop::ListAlignment(crate::ListAlignment::Bottom),
        Prop::Inverted(true),
    ] {
        let mut c = core();
        estimated_list(&mut c);
        c.apply(Op::SetProp { id: 2, prop }).unwrap();
        c.apply(follow(Some(px(40.0)))).unwrap();
        c.apply(follow(Some(px(0.0)))).unwrap();
        let (mut next_id, mut cells) = (100, Vec::new());
        let mut platform = ScrollingPlatform::default();
        platform.settle(&mut c, &mut next_id, &mut cells, &|_| 50.0);
        assert_eq!(platform.y, 4600.0);

        platform.y -= 400.0;
        let applied = platform.applied;
        c.set_scroll_offset(2, point(px(0.0), px(platform.y)), applied);
        for threshold in [None, Some(px(0.0)), Some(px(40.0))] {
            c.apply(follow(threshold)).unwrap();
            platform.settle(&mut c, &mut next_id, &mut cells, &|_| 50.0);
            assert_eq!(platform.y, 4200.0, "threshold {threshold:?}");
            assert_eq!(platform.applied, applied);
        }
    }
}

#[test]
fn bottom_aligned_list_does_not_mount_scrolls_during_native_bounce() {
    let mut c = core();
    estimated_list(&mut c);
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::ListAlignment(crate::ListAlignment::Bottom),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::FollowEnd(Some(px(80.0)), false),
            },
        ],
    );
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    for _ in 0..3 {
        render_binds(&mut c, &mut next_id, &mut cells, 50.0);
        c.commit();
    }
    for offset in [4610.0, 4630.0, 4660.0, 4630.0, 4610.0, 4600.0] {
        c.set_scroll_offset(2, point(px(0.0), px(offset)), u32::MAX);
        if let Some(batch) = c.commit() {
            assert_eq!(scrolled(&batch, offset), offset, "native offset {offset}");
        }
    }
}

/// An empty list following its end gets its rows in the commit that also
/// grows its viewport (a chat's history arriving as a placeholder beside
/// it goes away): the platform must learn the grown content before the
/// scroll to the new end, or the frame's growth clamps that scroll to the
/// old, empty content and the list shows its first rows.
#[test]
fn rows_arriving_as_the_viewport_grows_keep_the_list_at_its_end() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(200.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::FollowEnd(Some(px(48.0)), false),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(0),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    apply(
        &mut c,
        vec![
            style_op(2, &[("height", StyleValue::Number(400.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::Count(100),
            },
        ],
    );
    let batch = c.commit().expect("a batch");
    let at = |wanted: &dyn Fn(&MountItem) -> bool| batch.items.iter().position(wanted);
    let scroll =
        at(&|i| matches!(i, MountItem::ScrollBy { id: 2, .. })).expect("the list follows its end");
    let content =
        at(&|i| matches!(i, MountItem::ScrollContent { id: 2, size } if size.height.0 > 400.0))
            .expect("the grown content");
    let frame = at(&|i| matches!(i, MountItem::Frame { id: 2, .. })).expect("the grown frame");
    assert!(
        content < scroll && scroll < frame,
        "content {content}, scroll {scroll}, frame {frame}: the content grows first, \
         the scroll lands before the viewport grows"
    );
}

/// List 2's scroll view as a platform keeps it: the offset clamped to the
/// content and the viewport whenever one of them changes (see "Platforms
/// clamp scroll offsets to the content" in `docs/dev/pitfalls.md`).
#[derive(Default)]
struct ClampingScroll {
    viewport: f32,
    content: f32,
    offset: f32,
}

impl ClampingScroll {
    fn apply(&mut self, batch: &MountBatch) {
        for item in &batch.items {
            match item {
                MountItem::Frame { id: 2, frame } => self.viewport = frame.size.height.0,
                MountItem::ScrollContent { id: 2, size } => self.content = size.height.0,
                MountItem::ScrollBy { id: 2, dy, .. } => self.offset += dy.0,
                MountItem::Command {
                    id: 2,
                    command: Command::ScrollTo { y, .. },
                } => self.offset = y.0,
                _ => continue,
            }
            self.offset = self
                .offset
                .clamp(0.0, (self.content - self.viewport).max(0.0));
        }
    }
}

/// A phone turned with the keyboard up: the keyboard goes away first and
/// the viewport grows, then the rows wrap at the landscape width and the
/// keyboard comes back. The platform clamps the offset in the first step,
/// at once or as the frame's animation runs, and what it reports by the
/// second commit is behind: the core must not scroll on from there.
#[test]
fn follow_end_survives_a_viewport_growth_reported_late() {
    // The viewport and the last row's height after the turn: the content
    // shorter, as long, and longer than before.
    let turns = [(200.0, 10.0), (200.0, 50.0), (200.0, 90.0), (650.0, 10.0)];
    // The offset reported before the second commit, if any, and where the
    // platform is by then.
    let reports = [
        (None, 4300.0),
        (Some(4500.0), 4400.0),
        (Some(4300.0), 4300.0),
    ];
    for (viewport, last_row) in turns {
        for (reported, at) in reports {
            let (mut c, last) = list_following_its_end(false);
            let mut platform = ClampingScroll {
                viewport: 400.0,
                content: 5000.0,
                offset: 4600.0,
            };
            apply(
                &mut c,
                vec![style_op(2, &[("height", StyleValue::Number(700.0))])],
            );
            platform.apply(&c.commit().expect("the viewport grew"));
            assert_eq!(platform.offset, 4300.0);
            platform.offset = at;
            if let Some(y) = reported {
                c.set_scroll_offset(2, point(px(0.0), px(y)), u32::MAX);
            }

            apply(
                &mut c,
                vec![
                    style_op(2, &[("height", StyleValue::Number(viewport))]),
                    style_op(last, &[("height", StyleValue::Number(last_row))]),
                ],
            );
            platform.apply(&c.commit().expect("the viewport shrank"));
            assert_eq!(
                platform.offset,
                4950.0 + last_row - viewport,
                "viewport {viewport}, last row {last_row}, reported {reported:?}"
            );
        }
    }
}

/// A chat at its end or a few points above it as the software keyboard goes
/// away: the viewport grows, the platform clamps the offset to the nearer
/// end as the frame animates (a scroll would land ahead of it), and the next commit moves the end again (the composer that floats over
/// the list, the list's end padding, grows into the bottom safe area).
/// Whatever the platform reported by then, its clamp counts once.
#[test]
fn a_bottom_aligned_list_survives_a_viewport_growth_reported_late() {
    // The threshold the list follows its end within, and how far above
    // the end it is.
    let places = [
        (None, 0.0),
        (None, 10.0),
        (Some(px(40.0)), 0.0),
        (Some(px(40.0)), 10.0),
        (Some(px(40.0)), 60.0),
        (Some(px(40.0)), 120.0),
    ];
    // The viewport and the end padding after the second commit: the end
    // further, where it was, and nearer.
    let moves = [(716.0, 83.0), (700.0, 83.0), (716.0, 16.0), (750.0, 0.0)];
    for (threshold, above) in places {
        for (viewport, padding) in moves {
            for reported in [None, Some(4450.0), Some(4300.0)] {
                let mut c = bottom_aligned_list(threshold, 4600.0 - above);
                let mut platform = ClampingScroll {
                    viewport: 400.0,
                    content: 5000.0,
                    offset: 4600.0 - above,
                };
                c.apply(style_op(2, &[("height", StyleValue::Number(700.0))]))
                    .unwrap();
                let grown = c.commit().expect("the viewport grew");
                assert_eq!(scrolled(&grown, 0.0), 0.0, "{above} above");
                platform.apply(&grown);
                assert_eq!(platform.offset, 4300.0);
                if let Some(y) = reported {
                    c.set_scroll_offset(2, point(px(0.0), px(y)), u32::MAX);
                }
                apply(
                    &mut c,
                    vec![
                        style_op(2, &[("height", StyleValue::Number(viewport))]),
                        end_padding(padding),
                    ],
                );
                platform.apply(&c.commit().expect("the end moved"));
                assert_eq!(
                    platform.offset,
                    5000.0 + padding - viewport,
                    "threshold {threshold:?}, {above} above, viewport {viewport}, \
                     padding {padding}, reported {reported:?}"
                );
            }
        }
    }
}

/// The same move leaves alone a reader whose place the grown viewport
/// still has room for, and a list a finger holds.
#[test]
fn a_viewport_growth_moves_no_bottom_aligned_list_that_keeps_its_place() {
    for (above, held) in [(500.0, false), (10.0, true)] {
        let start = 4600.0 - above;
        let mut c = bottom_aligned_list(Some(px(40.0)), start);
        if held {
            let scroll = EventPayload::Scroll(point(px(0.0), px(start)));
            assert!(c.component_event(2, EventKind::ScrollDragStart, &scroll));
        }
        for (viewport, padding) in [(700.0, 0.0), (716.0, 83.0)] {
            apply(
                &mut c,
                vec![
                    style_op(2, &[("height", StyleValue::Number(viewport))]),
                    end_padding(padding),
                ],
            );
            let batch = c.commit().expect("the list resized");
            assert_eq!(scrolled(&batch, start), start, "{above} above, held {held}");
        }
    }
}

fn end_padding(bottom: f32) -> Op {
    Op::SetProp {
        id: 2,
        prop: Prop::ListContent(crate::ListContentStyle {
            padding: crate::Edges {
                bottom: px(bottom),
                ..Default::default()
            },
            ..Default::default()
        }),
    }
}

/// List 2 aligned to its bottom with 100 rows of 50 pt in a viewport of
/// 400 pt, following its end within `threshold`, that the user scrolled to
/// `offset`.
fn bottom_aligned_list(threshold: Option<Points>, offset: f32) -> Core<FakeEngine> {
    let mut c = core();
    estimated_list(&mut c);
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::ListAlignment(crate::ListAlignment::Bottom),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::FollowEnd(threshold, false),
            },
        ],
    );
    let (mut next_id, mut cells) = (100, Vec::new());
    let mut platform = ScrollingPlatform::default();
    platform.settle(&mut c, &mut next_id, &mut cells, &|_| 50.0);
    assert_eq!(platform.y, 4600.0, "opens at its end");
    c.set_scroll_offset(2, point(px(0.0), px(offset)), u32::MAX);
    platform.y = offset;
    platform.settle(&mut c, &mut next_id, &mut cells, &|_| 50.0);
    assert_eq!(platform.y, offset);
    c
}

/// A list at its end folded to no height while a row above its viewport
/// grows: the scroll that kept its rows in place counts once.
#[test]
fn a_list_folded_at_its_end_opens_there_without_scrolling_again() {
    let (mut c, _) = list_following_its_end(false);
    let above = cell_showing(&c, 2, 90);
    apply(
        &mut c,
        vec![
            style_op(2, &[("height", StyleValue::Number(0.0))]),
            style_op(above, &[("height", StyleValue::Number(90.0))]),
        ],
    );
    let folded = scrolled(&c.commit().expect("the list folded"), 4600.0);
    apply(
        &mut c,
        vec![style_op(2, &[("height", StyleValue::Number(400.0))])],
    );
    let opened = scrolled(&c.commit().expect("the list opened"), folded);
    assert_eq!((folded, opened), (4640.0, 4640.0));
}

/// An inverted list at its end whose viewport and header grow by as much
/// in one commit (a chat's bottom panel taking the software keyboard's
/// place: the list grows under the panel, and the header that keeps its
/// newest rows clear of it grows with it) keeps its distance from the end
/// without a scroll. The platform must still learn the grown content before
/// the grown frame, or the frame's growth clamps the offset to the old
/// content and the newest rows end up under the panel, with no scroll for
/// the core to send them back with.
#[test]
fn an_inverted_list_whose_viewport_and_header_grow_together_stays_at_its_end() {
    // Twelve rows: the old content (12 × 50 + 60) is shorter than the grown
    // viewport, the offset clamps to 0. Forty: it clamps by the growth.
    for rows in [12, 40] {
        let mut c = core();
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::List,
                },
                style_op(2, &[("height", StyleValue::Number(300.0))]),
                Op::SetProp {
                    id: 2,
                    prop: Prop::EstimatedItemSize(px(50.0)),
                },
                Op::SetProp {
                    id: 2,
                    prop: Prop::Inverted(true),
                },
                Op::SetProp {
                    id: 2,
                    prop: Prop::Count(rows),
                },
                Op::Create {
                    id: 3,
                    tag: Tag::Cell,
                },
                Op::SetProp {
                    id: 3,
                    prop: Prop::Slot(CellSlot::Header),
                },
                style_op(3, &[("height", StyleValue::Number(60.0))]),
                Op::Insert {
                    parent: 2,
                    child: 3,
                    before: None,
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        );
        let mut native = ClampingScroll::default();
        let (mut next_id, mut cells) = (100, Vec::new());
        native.apply(&c.commit().expect("the list"));
        while render_binds(&mut c, &mut next_id, &mut cells, 50.0) > 0 {
            if let Some(batch) = c.commit() {
                native.apply(&batch);
            }
        }
        let content = rows as f32 * 50.0 + 60.0;
        assert_eq!(
            native.offset,
            content - 300.0,
            "{rows} rows: opens at its end"
        );

        apply(
            &mut c,
            vec![
                style_op(2, &[("height", StyleValue::Number(600.0))]),
                style_op(3, &[("height", StyleValue::Number(360.0))]),
            ],
        );
        let batch = c.commit().expect("a batch");
        assert!(
            !batch
                .items
                .iter()
                .any(|i| matches!(i, MountItem::ScrollBy { id: 2, .. })),
            "{rows} rows: the end did not move, nothing scrolls"
        );
        native.apply(&batch);
        assert_eq!(
            native.offset,
            content + 300.0 - 600.0,
            "{rows} rows: the grown content reaches the platform before the grown frame"
        );
    }
}

#[test]
fn follow_end_tracks_streaming_growth_during_a_label_animation() {
    let (mut c, last) = list_following_its_end(false);
    let label = |width| {
        [
            ("width", StyleValue::Number(width)),
            ("height", StyleValue::Number(20.0)),
        ]
    };
    apply(&mut c, styled_view(3, last, &label(40.0)));
    c.commit();
    apply(
        &mut c,
        vec![
            Op::Command {
                id: 3,
                command: Command::LayoutAnimation(crate::LayoutAnimation::LINEAR),
            },
            style_op(3, &label(90.0)),
        ],
    );
    assert_eq!(last_row_resized(&mut c, last, 200.0).1, [150.0]);
    assert_eq!(last_row_resized(&mut c, last, 220.0).1, [20.0]);
}

#[test]
fn follow_end_ignores_single_pixel_rounding_on_fractional_animated_label() {
    for (scale, step_growth) in [(2.0_f32, 22.4_f32), (1.0_f32, 100.4_f32)] {
        let (mut c, last) = list_following_its_end(false);
        at_ratio(&mut c, scale);
        let mut ops = vec![style_op(last, &[("height", StyleValue::Null)])];
        ops.extend(styled_view(
            3,
            last,
            &[("height", StyleValue::Number(50.0))],
        ));
        ops.extend(styled_view(
            4,
            last,
            &[
                ("width", StyleValue::Number(40.0)),
                ("height", StyleValue::Number(18.7)),
            ],
        ));
        apply(&mut c, ops);
        if let Some(batch) = c.commit() {
            let mut offset = 100.0 * 50.0 - 400.0;
            for item in &batch.items {
                if let MountItem::ScrollBy { id: 2, dy, .. } = item {
                    offset += dy.0;
                }
            }
            c.set_scroll_offset(2, point(px(0.0), px(offset)), u32::MAX);
            c.commit();
        }

        // Stream fractional growth above the 18.7pt animated label across multiple commits
        // so its rounded height oscillates by 1 device pixel while its width animates.
        let mut h = 50.0_f32;
        for step in 0..6 {
            h += step_growth;
            let width = if step % 2 == 0 { 90.0 } else { 40.0 };
            apply(
                &mut c,
                vec![
                    style_op(3, &[("height", StyleValue::Number(h))]),
                    Op::Command {
                        id: 4,
                        command: Command::LayoutAnimation(crate::LayoutAnimation::LINEAR),
                    },
                    style_op(
                        4,
                        &[
                            ("width", StyleValue::Number(width)),
                            ("height", StyleValue::Number(18.7)),
                        ],
                    ),
                ],
            );
            let batch = c.commit().unwrap();
            let followed = batch.items.iter().any(|item| {
                matches!(
                    item,
                    MountItem::ScrollBy { id: 2, dy, .. } if dy.0 > 0.0
                )
            }) || !scroll_tos(&batch).is_empty();
            assert!(
                followed,
                "1px rounding jitter on fractional label must not suppress follow_end (scale={scale}, step={step})"
            );
        }
    }
}

#[test]
fn follow_end_keeps_its_place_for_main_axis_reveals_in_rows_and_footer() {
    // Row's own root view grows 50 -> 350 under its own animateLayout.
    {
        let (mut c, last) = list_following_its_end(false);
        apply(
            &mut c,
            styled_view(3, last, &[("height", StyleValue::Number(50.0))]),
        );
        c.commit();
        apply(
            &mut c,
            vec![
                Op::Command {
                    id: 3,
                    command: Command::LayoutAnimation(crate::LayoutAnimation::LINEAR),
                },
                style_op(3, &[("height", StyleValue::Number(350.0))]),
            ],
        );
        assert!(last_row_resized(&mut c, last, 350.0).1.is_empty());
    }
    // Padded closed region (height 0 + 8pt vertical padding = 16pt) reveals to 166pt.
    {
        let (mut c, last) = list_following_its_end(false);
        apply(
            &mut c,
            styled_view(
                3,
                last,
                &[
                    ("height", StyleValue::Number(0.0)),
                    ("paddingTop", StyleValue::Number(8.0)),
                    ("paddingBottom", StyleValue::Number(8.0)),
                ],
            ),
        );
        c.commit();
        apply(
            &mut c,
            vec![
                Op::Command {
                    id: 3,
                    command: Command::LayoutAnimation(crate::LayoutAnimation::LINEAR),
                },
                style_op(
                    3,
                    &[
                        ("height", StyleValue::Number(150.0)),
                        ("paddingTop", StyleValue::Number(8.0)),
                        ("paddingBottom", StyleValue::Number(8.0)),
                    ],
                ),
            ],
        );
        assert!(last_row_resized(&mut c, last, 200.0).1.is_empty());
    }
    // Panel mounted in the same commit as its reveal (previous frame is NaN).
    {
        let (mut c, last) = list_following_its_end(false);
        let mut ops = styled_view(3, last, &[("height", StyleValue::Number(150.0))]);
        ops.push(Op::Command {
            id: 3,
            command: Command::LayoutAnimation(crate::LayoutAnimation::LINEAR),
        });
        apply(&mut c, ops);
        assert!(last_row_resized(&mut c, last, 200.0).1.is_empty());
    }
    // Collapsible region in the list's footer reveals.
    {
        let (mut c, _last) = list_following_its_end(false);
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 3,
                    tag: Tag::Cell,
                },
                Op::SetProp {
                    id: 3,
                    prop: Prop::Slot(CellSlot::Footer),
                },
                Op::Insert {
                    parent: 2,
                    child: 3,
                    before: None,
                },
                Op::Create {
                    id: 4,
                    tag: Tag::View,
                },
                style_op(4, &[("height", StyleValue::Number(30.0))]),
                Op::Insert {
                    parent: 3,
                    child: 4,
                    before: None,
                },
            ],
        );
        let batch = c.commit().unwrap();
        let at = scrolled(&batch, 4600.0);
        c.set_scroll_offset(2, point(px(0.0), px(at)), u32::MAX);
        c.commit();
        apply(
            &mut c,
            vec![
                Op::Command {
                    id: 4,
                    command: Command::LayoutAnimation(crate::LayoutAnimation::LINEAR),
                },
                style_op(4, &[("height", StyleValue::Number(180.0))]),
            ],
        );
        let batch = c.commit().unwrap();
        assert_eq!(scrolled(&batch, at), at);
    }
}

#[test]
fn follow_end_keeps_its_place_while_the_last_row_reveals() {
    // #2218: a scroll to the new end lands at once while the row slides
    // open, so the content above jumps by the row's growth.
    let (after, _) = last_row_grows_at_end(true);
    assert_eq!(after, 100.0 * 50.0 - 400.0);
    // Without its own animation, the row grows and the list follows.
    let (after, end) = last_row_grows_at_end(false);
    assert_eq!(after, end);
}

/// A resize that moves the end of a list following it moves the rows on
/// screen with the same commit. Measurement and anchored overlays read the
/// coordinates of that commit, not the offset the platform had before the
/// anchoring scroll it applies with the batch.
#[test]
fn measuring_a_list_row_follows_its_resize_anchor() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("flexGrow", StyleValue::Number(1.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::FollowEnd(Some(px(80.0)), false),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(100),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: false },
    })
    .unwrap();
    let mut at = scrolled(&c.commit().unwrap(), 0.0);
    for _ in 0..4 {
        render_binds(&mut c, &mut next_id, &mut cells, 50.0);
        if let Some(batch) = c.commit() {
            at = scrolled(&batch, at);
        }
    }
    c.set_scroll_offset(2, point(px(0.0), px(at)), u32::MAX);
    c.commit();
    assert_eq!(at, 100.0 * 50.0 - 480.0, "at the end");
    let last = *cells
        .iter()
        .max_by(|&&a, &&b| {
            let y = |id| c.nodes[c.key(id).unwrap() as usize].frame.origin.y.0;
            y(a).total_cmp(&y(b))
        })
        .unwrap();
    let before = c.measure(last).unwrap().page.y.0;

    // An overlay anchored to the row reads the same coordinates.
    add(&mut c, 900, Tag::Overlay, last, &[]);
    add(
        &mut c,
        901,
        Tag::View,
        900,
        &[
            ("width", StyleValue::Number(120.0)),
            ("height", StyleValue::Number(60.0)),
        ],
    );
    apply(
        &mut c,
        vec![
            overlay_prop(
                900,
                crate::OverlayProp::Anchor(crate::overlay::OverlayAnchor::Node(last)),
            ),
            overlay_prop(
                900,
                crate::OverlayProp::Placement(crate::overlay::Placement::Top),
            ),
            overlay_prop(900, crate::OverlayProp::Offset(px(4.0))),
        ],
    );
    let batch = c.commit().expect("the overlay");
    let overlay_before = frame_of(&batch, 900).unwrap().origin.y.0;
    assert_eq!(overlay_before, before - 60.0 - 4.0);

    c.apply(Op::Command {
        id: last,
        command: Command::Measure { call: 7 },
    })
    .unwrap();
    c.set_viewport(size_pt(320.0, 300.0));
    let batch = c.commit().expect("the resize");
    let scroll_by: f32 = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::ScrollBy { id: 2, dy, .. } => Some(dy.0),
            _ => None,
        })
        .sum();
    assert_eq!(scroll_by, 180.0, "the shorter viewport moves the end");
    let frame_y = c.nodes[c.key(last).unwrap() as usize].frame.origin.y.0;
    // The batch grows the scroll offset by 180 before the platform reports
    // it: the row is 180 points higher in the coordinates the commit mounts.
    assert_eq!(
        c.measure(last).unwrap().page.y.0,
        frame_y - (at + scroll_by)
    );
    assert_eq!(c.measure(last).unwrap().page.y.0, before - scroll_by);
    let answered = js_events(&mut c)
        .into_iter()
        .find_map(|(_, _, payload)| match payload {
            EventPayload::Native { name, data } if &*name == "$return" && data["c"] == 7 => {
                Some(data["v"].clone())
            }
            _ => None,
        })
        .expect("the measure answer");
    assert_eq!(
        answered["pagePosition"]["y"],
        serde_json::json!(before - scroll_by),
        "ref.measure() answers with the batch's coordinates"
    );
    assert_eq!(
        frame_of(&batch, 900).unwrap().origin.y.0,
        overlay_before - scroll_by,
        "the anchored overlay follows the row in the same batch"
    );

    // A report made before the batch reaches the core after it: the
    // instant anchoring scroll it does not count still applies.
    c.set_scroll_offset(2, point(px(0.0), px(at)), 0);
    c.commit();
    assert_eq!(c.measure(last).unwrap().page.y.0, before - scroll_by);

    // Once the platform's report arrives the answer is unchanged.
    c.set_scroll_offset(2, point(px(0.0), px(at + scroll_by)), u32::MAX);
    assert_eq!(c.measure(last).unwrap().page.y.0, before - scroll_by);
}

/// An animated scroll's target is where the list's window goes, not
/// where the rows show. Measurement and anchored overlays follow the
/// offset the platform reports until the animation moves it.
#[test]
fn measuring_a_list_row_does_not_jump_to_an_animated_scrolls_target() {
    let mut c = core();
    estimated_list(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    let end = 100.0 * 50.0 - 400.0;
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: Points::ZERO,
            y: Points(end - 120.0),
            animated: false,
        },
    })
    .unwrap();
    let mut at = scrolled(&c.commit().unwrap(), 0.0);
    for _ in 0..4 {
        render_binds(&mut c, &mut next_id, &mut cells, 50.0);
        if let Some(batch) = c.commit() {
            at = scrolled(&batch, at);
        }
    }
    c.set_scroll_offset(2, point(px(0.0), px(at)), u32::MAX);
    c.commit();
    assert_eq!(at, end - 120.0, "near the end");
    let row = cell_showing(&c, 2, 95);
    let before = c.measure(row).unwrap().page.y.0;
    assert_eq!(before, 95.0 * 50.0 - at);

    add(&mut c, 900, Tag::Overlay, row, &[]);
    add(
        &mut c,
        901,
        Tag::View,
        900,
        &[
            ("width", StyleValue::Number(120.0)),
            ("height", StyleValue::Number(60.0)),
        ],
    );
    apply(
        &mut c,
        vec![
            overlay_prop(
                900,
                crate::OverlayProp::Anchor(crate::overlay::OverlayAnchor::Node(row)),
            ),
            overlay_prop(
                900,
                crate::OverlayProp::Placement(crate::overlay::Placement::Top),
            ),
            overlay_prop(900, crate::OverlayProp::Offset(px(4.0))),
        ],
    );
    let batch = c.commit().expect("the overlay");
    let overlay_before = frame_of(&batch, 900).unwrap().origin.y.0;
    assert_eq!(overlay_before, before - 60.0 - 4.0);

    // 120 pt on to the end, animated. Until the platform reports the
    // animation moving, the row and the overlay are where they were.
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: true },
    })
    .unwrap();
    let batch = c.commit().expect("the scroll");
    assert!(batch.items.iter().any(|item| matches!(
        item,
        MountItem::Command {
            id: 2,
            command: Command::ScrollTo { animated: true, .. }
        }
    )));
    assert_eq!(c.measure(row).unwrap().page.y.0, before);

    // A report made before the command reaches the core after it. It does
    // not count the animated scroll, whose target the list's window already
    // goes to; what shows has not jumped there.
    c.set_scroll_offset(2, point(px(0.0), px(at)), 0);
    if let Some(batch) = c.commit() {
        assert_eq!(frame_of(&batch, 900), None);
    }
    assert_eq!(c.measure(row).unwrap().page.y.0, before);
    assert_eq!(
        c.nodes[c.key(900).unwrap() as usize].frame.origin.y.0,
        overlay_before
    );

    // The animation reports its progress: measurement follows that.
    c.set_scroll_offset(2, point(px(0.0), px(at + 40.0)), u32::MAX);
    let batch = c.commit().expect("the animation's progress");
    assert_eq!(c.measure(row).unwrap().page.y.0, before - 40.0);
    assert_eq!(
        frame_of(&batch, 900).unwrap().origin.y.0,
        overlay_before - 40.0
    );
}

/// Hit testing uses the same committed scroll position as measurement:
/// an instant list scroll is inverted at once, including when a report
/// made before it arrives afterwards.
#[test]
fn hit_testing_a_list_row_follows_its_instant_scroll() {
    let mut c = core();
    estimated_list(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    let row = cell_showing(&c, 2, 2);
    apply(
        &mut c,
        vec![Op::Listen {
            id: row,
            event: EventKind::Press,
            enabled: true,
        }],
    );
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: Points::ZERO,
            y: px(100.0),
            animated: false,
        },
    })
    .unwrap();
    c.commit();
    assert_eq!(c.measure(row).unwrap().page.y.0, 0.0);
    assert_eq!(
        c.press_target(2, point(px(10.0), px(25.0))),
        Some(PressTarget::Press(row, point(px(10.0), px(25.0))))
    );
    c.set_scroll_offset(2, point(px(0.0), px(0.0)), 0);
    c.commit();
    assert_eq!(
        c.press_target(2, point(px(10.0), px(25.0))),
        Some(PressTarget::Press(row, point(px(10.0), px(25.0))))
    );
}

/// `cargo test --release -p nsh-core bench_row_relayout -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_row_relayout() {
    let mut c = core();
    // A gallery-like row: [image] [title / author] in a list cell.
    let row = |s: &[(&str, StyleValue<'_>)]| style(s);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetStyle {
                id: 2,
                style: row(&[
                    ("flexDirection", StyleValue::Str("row")),
                    ("alignItems", StyleValue::Str("center")),
                    ("gap", StyleValue::Number(12.0)),
                    ("padding", StyleValue::Number(8.0)),
                ]),
                patch: StylePatch::default(),
            },
            Op::Create {
                id: 3,
                tag: Tag::Image,
            },
            Op::SetStyle {
                id: 3,
                style: row(&[
                    ("width", StyleValue::Number(48.0)),
                    ("height", StyleValue::Number(48.0)),
                ]),
                patch: StylePatch::default(),
            },
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::SetStyle {
                id: 4,
                style: row(&[("flex", StyleValue::Number(1.0))]),
                patch: StylePatch::default(),
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Create {
                id: 5,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 6,
                text: "Photo #1".into(),
            },
            Op::Insert {
                parent: 5,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            Op::Create {
                id: 7,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 8,
                text: "by Ada".into(),
            },
            Op::Insert {
                parent: 7,
                child: 8,
                before: None,
            },
            Op::Insert {
                parent: 4,
                child: 7,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    let n = 2000;
    let start = std::time::Instant::now();
    for i in 0..n {
        c.apply(Op::SetText {
            id: 6,
            text: format!("Photo #{i}"),
        })
        .unwrap();
        c.apply(Op::SetText {
            id: 8,
            text: format!("by {}", ["Ada", "Ken"][i % 2]),
        })
        .unwrap();
        c.commit();
    }
    eprintln!("row relayout: {:?} per commit", start.elapsed() / n as u32);
}

/// `cargo test --release -p nsh-core bench_cell_relayout -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_cell_relayout() {
    let mut c = Core::new(crate::ApproxTextEngine, size_pt(390.0, 800.0));
    let s = |p: &[(&str, StyleValue<'_>)]| style(p);
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::List,
        },
        Op::SetStyle {
            id: 2,
            style: s(&[("flex", StyleValue::Number(1.0))]),
            patch: StylePatch::default(),
        },
        Op::SetProp {
            id: 2,
            prop: Prop::EstimatedItemSize(px(64.0)),
        },
        Op::SetProp {
            id: 2,
            prop: Prop::Count(1000),
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    for op in std::mem::take(&mut ops) {
        c.apply(op).unwrap();
    }
    c.commit();
    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    // One cell with a gallery row.
    for op in [
        Op::Create {
            id: 10,
            tag: Tag::Cell,
        },
        Op::SetProp {
            id: 10,
            prop: Prop::Slot(CellSlot::Item(0)),
        },
        Op::Insert {
            parent: 2,
            child: 10,
            before: None,
        },
        Op::Create {
            id: 11,
            tag: Tag::View,
        },
        Op::SetStyle {
            id: 11,
            style: s(&[
                ("flexDirection", StyleValue::Str("row")),
                ("alignItems", StyleValue::Str("center")),
                ("gap", StyleValue::Number(12.0)),
                ("paddingHorizontal", StyleValue::Number(16.0)),
                ("paddingVertical", StyleValue::Number(8.0)),
            ]),
            patch: StylePatch::default(),
        },
        Op::Insert {
            parent: 10,
            child: 11,
            before: None,
        },
        Op::Create {
            id: 12,
            tag: Tag::Image,
        },
        Op::SetStyle {
            id: 12,
            style: s(&[
                ("width", StyleValue::Number(48.0)),
                ("height", StyleValue::Number(48.0)),
            ]),
            patch: StylePatch::default(),
        },
        Op::Insert {
            parent: 11,
            child: 12,
            before: None,
        },
        Op::Create {
            id: 13,
            tag: Tag::View,
        },
        Op::SetStyle {
            id: 13,
            style: s(&[
                ("flex", StyleValue::Number(1.0)),
                ("gap", StyleValue::Number(2.0)),
            ]),
            patch: StylePatch::default(),
        },
        Op::Insert {
            parent: 11,
            child: 13,
            before: None,
        },
        Op::Create {
            id: 14,
            tag: Tag::Text,
        },
        Op::CreateText {
            id: 15,
            text: "Photo #1".into(),
        },
        Op::Insert {
            parent: 14,
            child: 15,
            before: None,
        },
        Op::Insert {
            parent: 13,
            child: 14,
            before: None,
        },
        Op::Create {
            id: 16,
            tag: Tag::Text,
        },
        Op::CreateText {
            id: 17,
            text: "by Ada".into(),
        },
        Op::Insert {
            parent: 16,
            child: 17,
            before: None,
        },
        Op::Insert {
            parent: 13,
            child: 16,
            before: None,
        },
        Op::SetProp {
            id: 10,
            prop: Prop::CellIndex(0),
        },
    ] {
        c.apply(op).unwrap();
    }
    c.commit();
    for idle in [0u64, 10] {
        let n = if idle == 0 { 2000 } else { 100 };
        let mut total = std::time::Duration::ZERO;
        for i in 0..n {
            std::thread::sleep(std::time::Duration::from_millis(idle));
            let start = std::time::Instant::now();
            c.apply(Op::SetText {
                id: 15,
                text: format!("Photo #{i}"),
            })
            .unwrap();
            c.apply(Op::SetText {
                id: 17,
                text: format!("by {}", ["Ada", "Ken"][i % 2]),
            })
            .unwrap();
            c.commit();
            total += start.elapsed();
        }
        eprintln!(
            "cell relayout ({idle} ms idle between frames): {:?} per commit",
            total / n as u32
        );
    }
}

#[test]
fn disclosure_controls_follow_only_the_mounted_direct_rows() {
    let mut c = core();
    let (projects, design, docs) = (2, 4, 6);
    let ctrls = |b: &MountBatch| a11y_in(b, projects).map(|a| a.controls.clone());
    let run = |c: &mut Core<FakeEngine>, op| {
        apply(c, vec![op]);
        c.commit().unwrap()
    };
    views(&mut c, &[(projects, ROOT_ID, ""), (docs, ROOT_ID, "")]);
    assert_eq!(
        ctrls(&run(&mut c, controls_op(projects, &[design, docs, docs]))),
        Some(vec![docs])
    );

    views(&mut c, &[(design, ROOT_ID, "")]);
    let expanded = c.commit().unwrap();
    assert_eq!(ctrls(&expanded), Some(vec![design, docs]));
    let set_id = Op::SetProp {
        id: docs,
        prop: Prop::TestId(Some("Docs".into())),
    };
    assert_eq!(ctrls(&run(&mut c, set_id)), None);

    let rm = Op::Remove {
        parent: ROOT_ID,
        child: docs,
    };
    assert_eq!(
        (ctrls(&run(&mut c, rm)), ctrls(&expanded)),
        (Some(vec![design]), Some(vec![design, docs]))
    );
    let ins = Op::Insert {
        parent: ROOT_ID,
        child: docs,
        before: None,
    };
    assert_eq!(ctrls(&run(&mut c, ins)), Some(vec![design, docs]));

    for next in [&[docs, design][..], &[design], &[]] {
        assert_eq!(
            ctrls(&run(&mut c, controls_op(projects, next))),
            Some(next.to_vec())
        );
    }
}

#[test]
fn controls_exclude_parked_list_cells_and_unmounted_overlay_or_fixed_targets() {
    use crate::OverlayProp as O;
    let check = |b: &MountBatch, id, ctrls: &[NodeId]| {
        let a = a11y_in(b, id).expect("ViewProps");
        assert_eq!(a.controls.as_slice(), ctrls);
    };

    let mut c = core();
    thousand_rows(&mut c);
    let (ctrl, r0, r3) = (50, 900, 902);
    views(&mut c, &[(ctrl, ROOT_ID, "")]);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 25);
    c.commit();
    views(&mut c, &[(r0, cells[0], ""), (r3, cells[3], "")]);
    apply(&mut c, vec![controls_op(ctrl, &[r0, r3])]);
    check(&c.commit().unwrap(), ctrl, &[r0, r3]);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Count(3),
        }],
    );
    check(&c.commit().unwrap(), ctrl, &[r0]);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Count(1000),
        }],
    );
    c.commit();
    assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 50.0), 22);
    check(&c.commit().unwrap(), ctrl, &[r0, r3]);
    let cell0_key = c.key(cells[0]).unwrap();
    c.set_left_behind(cell0_key, true);
    check(&c.commit().unwrap(), ctrl, &[r3]);
    assert!(c.commit().is_none());

    let mut c = core();
    let (ctrl, overlay, panel, section, fixed) = (2, 4, 6, 8, 10);
    views(
        &mut c,
        &[
            (ctrl, ROOT_ID, ""),
            (section, ROOT_ID, ""),
            (fixed, section, ""),
        ],
    );
    let mut ops = add_root_node(overlay, Tag::Overlay);
    ops.extend([
        overlay_prop(
            overlay,
            O::Hint(Some(std::time::Duration::from_millis(300))),
        ),
        overlay_prop(overlay, O::Open(Some(true))),
        style_op(fixed, &[("position", StyleValue::Str("fixed"))]),
    ]);
    apply(&mut c, ops);
    views(&mut c, &[(panel, overlay, "")]);
    apply(&mut c, vec![controls_op(ctrl, &[panel, fixed])]);
    check(&c.commit().unwrap(), ctrl, &[panel, fixed]);
    for (open, disp, ctrls) in [
        (false, "none", &[][..]),
        (true, "flex", &[panel, fixed][..]),
    ] {
        apply(
            &mut c,
            vec![
                overlay_prop(overlay, O::Open(Some(open))),
                style_op(section, &[("display", StyleValue::Str(disp))]),
            ],
        );
        check(&c.commit().unwrap(), ctrl, ctrls);
    }
    assert!(c.commit().is_none());
}

#[test]
fn paced_list_buttons_mount_overflow_through_their_ancestors() {
    let (mut c, _, _) = paced_cells();
    let cell = cell_showing(&c, 2, 7);
    // A row outside the viewport gets its layout before its views.
    c.begin_mount_turn();
    c.hold_paced_mounts();
    views(
        &mut c,
        &[
            (3, cell, "absolute left-0 top-0 w-[100px] h-10"),
            (4, 3, "relative h-10"),
            (5, 4, "absolute top-0 -right-8 size-8"),
            (6, 4, "absolute top-0 -right-16 size-8"),
        ],
    );
    c.commit();
    assert!(!c.nodes[c.key(6).unwrap() as usize].created);

    // Scrolling it into sight makes both buttons without a new layout.
    c.begin_mount_turn();
    c.set_scroll_offset(2, point(px(0.0), px(400.0)), 0);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 6), Some(rect(132.0, 0.0, 32.0, 32.0)));
    for id in [3, 4] {
        assert_eq!(
            overflow(&batch, id),
            Some(Some(rect(0.0, 0.0, 164.0, 40.0)))
        );
    }
    assert_eq!(overflow(&batch, cell), None);

    // Resizing used to be the first time these hit areas were sent.
    c.set_viewport(size_pt(321.0, 480.0));
    let batch = c.commit().unwrap();
    assert_eq!(overflow(&batch, 3), None);
    assert_eq!(overflow(&batch, 4), None);
}

#[test]
fn each_root_view_has_its_own_overlay_area_and_presses_beyond_it() {
    use StyleValue::Number;
    // The same 320 × 480 root and trigger as above; another root view
    // (a desktop window of the app's own) is node 900.
    let mut c = core();
    add(&mut c, 2, Tag::View, ROOT_ID, &[("height", Number(420.0))]);
    add(
        &mut c,
        4,
        Tag::View,
        ROOT_ID,
        &[
            ("width", Number(80.0)),
            ("height", Number(40.0)),
            ("marginLeft", Number(120.0)),
        ],
    );
    add(&mut c, 10, Tag::Overlay, 4, &[]);
    add(
        &mut c,
        12,
        Tag::View,
        10,
        &[("width", Number(360.0)), ("height", Number(200.0))],
    );
    apply(
        &mut c,
        vec![
            overlay_prop(
                10,
                crate::OverlayProp::Anchor(crate::overlay::OverlayAnchor::Node(4)),
            ),
            overlay_prop(10, crate::OverlayProp::Align(crate::overlay::Align::Start)),
            overlay_prop(10, crate::OverlayProp::Margin(px(8.0))),
            Op::Listen {
                id: 10,
                event: EventKind::PressOutside,
                enabled: true,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 10), Some(rect(8.0, 220.0, 360.0, 200.0)));

    // Another root view's area leaves this one's overlays where they are:
    // nothing to commit.
    c.set_root_overlay_area(900, Some(rect(-100.0, -50.0, 1280.0, 800.0)));
    assert!(
        c.commit()
            .is_none_or(|batch| frame_of(&batch, 10).is_none())
    );

    // Whether a batch marks the overlay shown beyond its root view.
    let beyond = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|item| match item {
            MountItem::ViewProps { id: 10, props } => Some(props.beyond_root),
            _ => None,
        })
    };

    // Its own, given by root, is `set_overlay_area`'s; the overlay placed
    // in it is marked shown beyond the root view.
    c.set_root_overlay_area(ROOT_ID, Some(rect(-100.0, -50.0, 1280.0, 800.0)));
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 10), Some(rect(120.0, 460.0, 360.0, 200.0)));
    assert_eq!(beyond(&batch), Some(true));

    // A press beyond this root view is outside its overlay; one beyond the
    // other root view is not.
    js_events(&mut c);
    let page = point(px(500.0), px(-20.0));
    assert!(c.presses_beyond_root_of(900, page).is_empty());
    let pressed = c.presses_beyond_root_of(ROOT_ID, page);
    assert_eq!(pressed.len(), 1);
    assert_eq!(pressed[0].0, 10);

    // Back to the root view, and no longer marked.
    c.set_root_overlay_area(ROOT_ID, None);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 10), Some(rect(8.0, 220.0, 360.0, 200.0)));
    assert_eq!(beyond(&batch), Some(false));
}

/// A list in its parent's viewport is a plain view: its props tell the
/// platforms to read its recycled cells in screen order, along its axis.
/// A list of its own is a scroll view, read so already.
#[test]
fn a_list_in_its_parents_viewport_is_read_in_screen_order() {
    let screen_order = |batch: &MountBatch, id: NodeId| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::ViewProps { id: i, props } if *i == id => Some(props.screen_order),
            _ => None,
        })
    };
    let mut c = core();
    page(&mut c, 100.0, &[100]);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 20,
                tag: Tag::List,
            },
            Op::SetProp {
                id: 20,
                prop: Prop::Count(10),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 20,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        screen_order(&batch, 4),
        Some(Some(crate::geometry::Axis::Vertical))
    );
    assert_eq!(screen_order(&batch, 20).flatten(), None);
    // A horizontal one is read along its axis.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 4,
            prop: Prop::Horizontal(true),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        screen_order(&batch, 4),
        Some(Some(crate::geometry::Axis::Horizontal))
    );
}

#[test]
fn a_list_below_a_header_renders_the_rows_in_the_pages_viewport() {
    let mut c = core();
    page(&mut c, 100.0, &[100]);
    let batch = c.commit().unwrap();
    // A plain view that clips its cells, at its full length in the page:
    // the page's content covers it, in the same batch.
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Create {
            id: 4,
            kind: ViewKind::View
        }
    )));
    assert!(!batch.items.iter().any(|i| matches!(
        i,
        MountItem::ScrollConfig { id: 4, .. } | MountItem::ScrollContent { id: 4, .. }
    )));
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::ViewStyle { id: 4, style } if style.overflow_hidden
    )));
    assert_eq!(frame_of(&batch, 4), Some(rect(0.0, 100.0, 320.0, 5000.0)));
    assert_eq!(frame_of(&batch, 9), Some(rect(0.0, 5100.0, 320.0, 10.0)));
    assert_eq!(scroll_content(&batch, 2), Some(5110.0));
    // The rows from the list's start to the viewport's end and a screen
    // more: 0 to 700 of the list.
    assert_eq!(bound_items(&c, 4), (0..=14).collect::<Vec<_>>());
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, cells[3]),
        Some(rect(0.0, 150.0, 320.0, 50.0))
    );

    // The page scrolls: the list's rows follow, 1900 into it.
    c.set_scroll_offset(2, point(px(0.0), px(2000.0)), 0);
    c.commit();
    assert_eq!(bound_items(&c, 4), (30..=54).collect::<Vec<_>>());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    let batch = c.commit().unwrap();
    let cell = cells[bound_slot(&c, 4, 40) as usize];
    assert_eq!(frame_of(&batch, cell), Some(rect(0.0, 2000.0, 320.0, 50.0)));
}

#[test]
fn a_list_far_below_the_viewport_renders_nothing() {
    let mut c = core();
    page(&mut c, 2000.0, &[100]);
    c.commit();
    assert!(bound_items(&c, 4).is_empty());
    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    assert!(binds.is_empty());
    c.set_scroll_offset(2, point(px(0.0), px(1700.0)), 0);
    c.commit();
    assert_eq!(bound_items(&c, 4), (0..=10).collect::<Vec<_>>());
}

/// A list's cells take its rounded cross size, as every other view's frame
/// is rounded: a list at a fractional place and size gives them whole
/// points.
#[test]
fn list_cells_take_the_rounded_cross_size() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(
                2,
                &[
                    ("height", StyleValue::Number(400.0)),
                    ("width", StyleValue::Number(100.6)),
                    ("marginLeft", StyleValue::Number(0.3)),
                ],
            ),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(3),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let first = c.commit().unwrap();
    assert_eq!(frame_of(&first, 2).unwrap().size.width, px(101.0));
    let (mut next, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next, &mut cells, 50.0);
    let batch = c.commit().unwrap();
    assert!(!cells.is_empty());
    for &cell in &cells {
        assert_eq!(frame_of(&batch, cell).unwrap().size.width, px(101.0));
    }
}

#[test]
fn a_far_row_that_keeps_state_in_its_view_is_not_given_up() {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    // A row holding a field, then plain rows down to 2000.
    ops.extend(child_view(4, 2, 50.0, &[]));
    ops.extend([
        Op::Create {
            id: 6,
            tag: Tag::Input,
        },
        Op::Insert {
            parent: 4,
            child: 6,
            before: None,
        },
    ]);
    ops.extend(child_view(8, 2, 50.0, &[]));
    ops.extend(child_view(10, 2, 2000.0, &[]));
    apply(&mut c, ops);
    c.commit().unwrap();
    c.set_scroll_offset(2, point(Points::ZERO, Points(1500.0)), 0);
    let batch = c.commit().unwrap();
    let deleted: Vec<NodeId> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Delete { id } => Some(*id),
            _ => None,
        })
        .collect();
    // The plain row goes; the field's row stays with what it holds.
    assert_eq!(deleted, [8]);
}

/// A row that grows at the end of a long column (a reply streamed in)
/// lays the column out again each time; the culled rows before it keep
/// their frames rather than have them laid out again for each: the culled
/// frames laid out stay as the rows grow.
#[test]
fn culled_rows_keep_their_frames_while_a_row_after_them_grows() {
    let work = |rows: u32| {
        let mut c = culled_rows(rows, 20.0);
        let bottom = rows as f32 * 20.0 - 100.0;
        c.set_scroll_offset(2, point(Points::ZERO, Points(bottom)), 0);
        for _ in 0..200 {
            c.commit();
            if !c.has_paced_mounts() {
                break;
            }
        }
        c.components.cull_frame_work.set(0);
        let last = 10 + 2 * (rows - 1);
        for n in 1..=20 {
            let height = StyleValue::Number(20.0 + n as f32);
            c.apply(style_op(last, &[("height", height)])).unwrap();
            c.commit();
        }
        c.components.cull_frame_work.get()
    };
    let (few, many) = (work(1_000), work(4_000));
    // Four times the rows: about the same work (four times, with every
    // culled row's frame laid out again for each).
    assert!(
        many <= few * 3 / 2 + 20,
        "{few} for 1,000 rows, {many} for 4,000"
    );
}

/// `cargo test --release -p nsh-core --lib bench_a_row_growing_in_a_long_scroll -- --ignored --nocapture`
///
/// A row of a long column in a scroll view grows a point a frame, as a
/// reply streamed in or an image given its size does: at the end of the
/// column, in the middle and at the start, in sight, µs a frame.
#[test]
#[ignore]
fn bench_a_row_growing_in_a_long_scroll() {
    println!("µs a frame a row grows | at the end | in the middle | at the start");
    for rows in [1_000u32, 10_000, 50_000] {
        let mut times = Vec::new();
        for at in [rows - 1, rows / 2, 5] {
            let mut c = core();
            let mut ops = vec![
                Op::Create {
                    id: 2,
                    tag: Tag::Scroll,
                },
                style_op(2, &[("height", StyleValue::Number(480.0))]),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                Op::Create {
                    id: 4,
                    tag: Tag::View,
                },
                Op::Insert {
                    parent: 2,
                    child: 4,
                    before: None,
                },
            ];
            for i in 0..rows {
                let row = 10 + 4 * i;
                ops.extend(child_view(row, 4, 20.0, &[]));
                ops.extend([
                    Op::Create {
                        id: row + 1,
                        tag: Tag::Text,
                    },
                    Op::Insert {
                        parent: row,
                        child: row + 1,
                        before: None,
                    },
                    Op::CreateText {
                        id: row + 2,
                        text: format!("row {i}"),
                    },
                    Op::Insert {
                        parent: row + 1,
                        child: row + 2,
                        before: None,
                    },
                ]);
            }
            apply(&mut c, ops);
            let settle = |c: &mut Core<FakeEngine>| {
                for _ in 0..400 {
                    c.commit();
                    if !c.has_paced_mounts() {
                        break;
                    }
                }
            };
            settle(&mut c);
            let offset = (at as f32 * 20.0 - 240.0).clamp(0.0, rows as f32 * 20.0 - 480.0);
            c.set_scroll_offset(2, point(Points::ZERO, Points(offset)), 0);
            settle(&mut c);
            let frames = 100;
            let start = std::time::Instant::now();
            for n in 1..=frames {
                let height = StyleValue::Number(20.0 + n as f32);
                c.apply(style_op(10 + 4 * at, &[("height", height)]))
                    .unwrap();
                c.commit();
            }
            times.push(start.elapsed().as_secs_f64() * 1e6 / f64::from(frames));
        }
        println!(
            "{rows:>6} rows | {:>10.1} | {:>13.1} | {:>12.1}",
            times[0], times[1], times[2]
        );
    }
}

#[test]
fn placeholders_ask_for_their_rows_as_they_come_near() {
    let mut c = core();
    apply(&mut c, rows_and_placeholders(100));
    let batch = c.commit().unwrap();
    // The rows rendered fill the viewport and the one around it: no row
    // is asked for, and no placeholder gets a view.
    assert_eq!(asked_rows(&mut c), Vec::<NodeId>::new());
    assert!(created_in(&batch).iter().all(|&id| id < 100));
    // Placeholders are sized like the rows rendered beside them.
    assert_eq!(c.measure(100).unwrap().frame, rect(0.0, 500.0, 320.0, 50.0));
    assert_eq!(
        c.measure(100 + 2 * 99).unwrap().frame,
        rect(0.0, 500.0 + 99.0 * 50.0, 320.0, 50.0)
    );
    // Scrolled to 600 in one step: the placeholders within a viewport of
    // it (500 to 800), and as far past it as the scroll's next steps go
    // (eight viewports at most: to 1600), ask for their rows, once, with
    // no view.
    c.set_scroll_offset(2, point(Points::ZERO, Points(600.0)), 0);
    let batch = c.commit();
    assert!(
        batch
            .as_ref()
            .is_none_or(|b| created_in(b).iter().all(|&id| id < 100))
    );
    assert_eq!(
        asked_rows(&mut c),
        (100..=142).step_by(2).collect::<Vec<NodeId>>()
    );
    c.set_scroll_offset(2, point(Points::ZERO, Points(590.0)), 0);
    c.commit();
    assert_eq!(asked_rows(&mut c), Vec::<NodeId>::new());
}

/// A windowed list's spacer stands for all the rows it leaves out: no
/// placeholder is sized by it, or each would add a share of its height.
#[test]
fn placeholders_take_no_size_from_an_invisible_spacer() {
    let mut c = core();
    let mut ops = rows_and_placeholders(6);
    ops.extend(child_view(
        1000,
        2,
        80_000.0,
        &[("visibility", StyleValue::Str("hidden"))],
    ));
    apply(&mut c, ops);
    c.commit();
    assert_eq!(c.measure(100).unwrap().frame, rect(0.0, 500.0, 320.0, 50.0));
    assert_eq!(
        c.measure(1000).unwrap().frame,
        rect(0.0, 800.0, 320.0, 80_000.0)
    );
}

#[test]
fn placeholders_among_absolutely_placed_rows_ask_for_their_rows_at_once() {
    let mut c = core();
    // A 100-high scroll view (2) over a 5000-high column (3) holding ten
    // rows placed absolutely where the view is scrolled to (3000 on), then
    // the placeholders of the rows after them.
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    ops.extend(child_view(3, 2, 5000.0, &[]));
    for i in 0..10u32 {
        let top = StyleValue::Number(3000.0 + 50.0 * i as f32);
        ops.extend(child_view(
            10 + 2 * i,
            3,
            50.0,
            &[("position", StyleValue::Str("absolute")), ("top", top)],
        ));
    }
    for i in 0..20u32 {
        let id = 100 + 2 * i;
        ops.extend([
            Op::Create { id, tag: Tag::View },
            Op::Placeholder { id },
            Op::Insert {
                parent: 3,
                child: id,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    c.set_scroll_offset(2, point(Points::ZERO, Points(3000.0)), 0);
    let batch = c.commit().unwrap();
    // Stacked at the column's top, the placeholders would be far from the
    // viewport: every one asks for its row, and none gets a view.
    assert!(created_in(&batch).iter().all(|&id| id < 100));
    assert_eq!(
        asked_rows(&mut c),
        (100..140).step_by(2).collect::<Vec<NodeId>>()
    );
}

#[test]
fn a_row_replacing_its_placeholder_keeps_the_scroll_view_where_it_is() {
    let mut c = core();
    apply(&mut c, rows_and_placeholders(100));
    c.commit();
    c.set_scroll_offset(2, point(Points::ZERO, Points(600.0)), 0);
    c.commit();
    assert_eq!(asked_rows(&mut c)[0], 100);
    // The first one's row, 80 high instead of 50, above the viewport.
    let mut ops = child_view(1000, 2, 80.0, &[]);
    ops.pop();
    ops.extend([
        Op::Insert {
            parent: 2,
            child: 1000,
            before: Some(100),
        },
        Op::Remove {
            parent: 2,
            child: 100,
        },
        Op::Release { id: 100 },
    ]);
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(created_in(&batch).contains(&1000));
    assert_eq!(frame_of(&batch, 1000), Some(rect(0.0, 500.0, 320.0, 80.0)));
    // What showed stays in place: the scroll view goes down by 30.
    let moved: f32 = page_scrolls(&batch)
        .iter()
        .map(|&(to, v)| if to { v - 600.0 } else { v })
        .sum();
    assert_eq!(moved, 30.0);
}

/// A column whose height changes as a row in it grows (a text a scroll view
/// makes, measured for real) lays that row out again, not the others: their
/// layouts are cached without their parent's height, which they do not
/// read. Four times the rows, the same work.
#[test]
fn rows_keep_their_layouts_as_their_column_grows() {
    let work = |rows: u32| {
        let mut c = core();
        let mut ops = styled_view(2, ROOT_ID, &[]);
        for i in 0..rows {
            let (row, inner) = (10 + 2 * i, 11 + 2 * i);
            ops.extend(styled_view(row, 2, &[]));
            ops.extend(styled_view(
                inner,
                row,
                &[("height", StyleValue::Number(20.0))],
            ));
        }
        apply(&mut c, ops);
        c.commit();
        c.layout.computed = 0;
        apply(
            &mut c,
            vec![style_op(11, &[("height", StyleValue::Number(30.0))])],
        );
        c.commit();
        assert_eq!(
            c.nodes[c.key(12).unwrap() as usize].frame.origin.y,
            px(30.0)
        );
        c.layout.computed
    };
    let (few, many) = (work(100), work(400));
    assert!(
        many <= few + 4,
        "{few} layouts computed for 100 rows, {many} for 400"
    );
}

#[test]
fn a_follower_follows_a_row_of_a_list_where_the_list_scrolled_it() {
    let mut c = core();
    follow_list(&mut c, false);
    let batch = c.commit().unwrap();
    // Under the header (40), the row's view (160 in the list's content).
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 200.0, 3.0, 20.0)));

    // The platform reports the list scrolled: the follower goes with the
    // row, in the commit that follows the report.
    c.set_scroll_offset(20, point(px(0.0), px(100.0)), u32::MAX);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 100.0, 3.0, 20.0)));

    // Half of the view scrolled out of the list's viewport: the follower
    // spans the half the list shows.
    c.set_scroll_offset(20, point(px(0.0), px(170.0)), u32::MAX);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 40.0, 3.0, 10.0)));

    // Wholly out of it: the list shows no part of it, and the follower
    // follows nothing (its style alone places it).
    c.set_scroll_offset(20, point(px(0.0), px(600.0)), u32::MAX);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 0.0, 3.0, 0.0)));

    // Back: it follows the row again.
    c.set_scroll_offset(20, point(px(0.0), px(0.0)), u32::MAX);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 200.0, 3.0, 20.0)));
}

/// A follower outside a list reads the same committed coordinates as
/// measurement and overlays when a resize anchors the list with an instant
/// scroll in the same batch.
#[test]
fn a_follower_follows_a_row_through_the_lists_resize_anchor() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(
                3,
                &[
                    ("flexGrow", StyleValue::Number(1.0)),
                    ("flexDirection", StyleValue::Str("column")),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            style_op(
                8,
                &[
                    ("position", StyleValue::Str("absolute")),
                    ("left", StyleValue::Number(0.0)),
                    ("width", StyleValue::Number(3.0)),
                ],
            ),
            Op::Insert {
                parent: 3,
                child: 8,
                before: None,
            },
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("flexGrow", StyleValue::Number(1.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::FollowEnd(Some(px(80.0)), false),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(100),
            },
            Op::Insert {
                parent: 3,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: false },
    })
    .unwrap();
    let mut at = scrolled(&c.commit().unwrap(), 0.0);
    for _ in 0..4 {
        render_binds(&mut c, &mut next_id, &mut cells, 50.0);
        if let Some(batch) = c.commit() {
            at = scrolled(&batch, at);
        }
    }
    c.set_scroll_offset(2, point(px(0.0), px(at)), u32::MAX);
    c.commit();
    assert_eq!(at, 100.0 * 50.0 - 480.0, "at the end");
    let last = *cells
        .iter()
        .max_by(|&&a, &&b| {
            let y = |id| c.nodes[c.key(id).unwrap() as usize].frame.origin.y.0;
            y(a).total_cmp(&y(b))
        })
        .unwrap();
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 8,
            prop: Prop::Follow(Some(crate::element::FollowTarget::of_node(last))),
        }],
    );
    let batch = c.commit().expect("the follower");
    let before = frame_of(&batch, 8).unwrap();
    assert_eq!(before, rect(0.0, 430.0, 3.0, 50.0));

    c.set_viewport(size_pt(320.0, 300.0));
    let batch = c.commit().expect("the resize");
    let scroll_by: f32 = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::ScrollBy { id: 2, dy, .. } => Some(dy.0),
            _ => None,
        })
        .sum();
    assert_eq!(scroll_by, 180.0);
    assert_eq!(
        frame_of(&batch, 8).unwrap().origin.y.0,
        before.origin.y.0 - scroll_by,
        "the follower moves with the row in the resize batch"
    );
}

#[test]
fn a_follower_lets_go_of_a_row_whose_cell_the_list_gave_up() {
    let mut c = core();
    follow_list(&mut c, false);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 200.0, 3.0, 20.0)));
    // Row 3 goes: its cell is spare, hidden where it was, and shows no row
    // to follow.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 20,
            prop: Prop::Count(2),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 0.0, 3.0, 0.0)));
}

#[test]
fn a_follower_lets_go_of_a_row_left_behind_once_the_items_change() {
    // A list in its parent's viewport (4) in a scroll view (2), with a
    // follower (8) in the scroll view's content: no viewport on the way
    // cuts what it follows.
    use StyleValue::{Number, Str};
    let mut c = core();
    let mut ops = Vec::new();
    for (id, tag, parent, style) in [
        (2, Tag::Scroll, ROOT_ID, vec![("height", Number(400.0))]),
        (
            8,
            Tag::View,
            2,
            vec![
                ("position", Str("absolute")),
                ("left", Number(0.0)),
                ("width", Number(3.0)),
            ],
        ),
        (4, Tag::List, 2, vec![]),
    ] {
        ops.push(Op::Create { id, tag });
        ops.push(style_op(id, &style));
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    ops.extend([
        Op::SetProp {
            id: 4,
            prop: Prop::ListViewport(crate::ListViewport::Parent),
        },
        Op::SetProp {
            id: 4,
            prop: Prop::EstimatedItemSize(px(50.0)),
        },
        Op::SetProp {
            id: 4,
            prop: Prop::Count(100),
        },
    ]);
    apply(&mut c, ops);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 50,
                tag: Tag::View,
            },
            style_op(50, &[("height", Number(20.0)), ("marginTop", Number(10.0))]),
            Op::Insert {
                parent: cells[3],
                child: 50,
                before: None,
            },
            Op::SetProp {
                id: 8,
                prop: Prop::Follow(Some(crate::element::FollowTarget::of_node(50))),
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 160.0, 3.0, 20.0)));
    // Scrolled far down: row 3's cell is left behind, where it showed the
    // row, and the follower stays on it (the scroll view moves both).
    c.set_scroll_offset(2, point(px(0.0), px(2000.0)), u32::MAX);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8), None);
    // Rows change far from it: the cell is spare, though it stays where it
    // was, and shows no row to follow.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 4,
            prop: Prop::Splice(90, 1, 1),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, cells[3]), None, "the cell stays");
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 0.0, 3.0, 0.0)));
}

#[test]
fn a_follower_follows_a_row_through_the_scroll_views_outside_it() {
    let mut c = core();
    follow_list(&mut c, true);
    let batch = c.commit().unwrap();
    // 8, outside the scroll view: under the header (40), the view (100)
    // and the row's view (160). 9, in the scroll view's content: the
    // view and the row's.
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 300.0, 3.0, 20.0)));
    assert_eq!(frame_of(&batch, 9), Some(rect(0.0, 260.0, 3.0, 20.0)));

    // The list scrolls: both go with the row.
    c.set_scroll_offset(20, point(px(0.0), px(100.0)), u32::MAX);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 200.0, 3.0, 20.0)));
    assert_eq!(frame_of(&batch, 9), Some(rect(0.0, 160.0, 3.0, 20.0)));

    // The scroll view scrolls: 8 goes with it; 9 is in what it scrolls,
    // which the platform moves, and stays.
    c.set_scroll_offset(30, point(px(0.0), px(50.0)), u32::MAX);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 150.0, 3.0, 20.0)));
    assert_eq!(frame_of(&batch, 9), None);

    // Out of the scroll view's viewport, though in the list's: 8 follows
    // nothing.
    c.set_scroll_offset(30, point(px(0.0), px(250.0)), u32::MAX);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 0.0, 3.0, 0.0)));
    assert_eq!(frame_of(&batch, 9), None);
}

/// Cells bound with more views than a turn's budget: the cells in sight
/// get theirs at once, the overscan's wait and come over turns, nearest
/// first.
#[test]
fn list_cells_out_of_sight_make_their_views_over_turns() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(400.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(100.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(8),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    c.take_paced_list_binds(usize::MAX, &mut binds);
    // Each cell a column of 40 views (2.5 pt each), as JS renders a row.
    let mut cells = Vec::new();
    let mut ops = Vec::new();
    for (slot, index) in binds.iter().flat_map(|b| b.binds.iter().copied()) {
        let cell = 100 + slot * 100;
        ops.extend([
            Op::Create {
                id: cell,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: cell,
                prop: Prop::Slot(CellSlot::Item(slot)),
            },
            Op::Insert {
                parent: 2,
                child: cell,
                before: None,
            },
        ]);
        ops.push(style_op(cell, &[("height", StyleValue::Number(100.0))]));
        for v in 1..=40 {
            ops.extend(child_view(cell + v, cell, 2.5, &[]));
        }
        ops.push(Op::SetProp {
            id: cell,
            prop: Prop::CellIndex(index),
        });
        cells.push((index, cell));
    }
    assert_eq!(cells.len(), 8);
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let made = created_in(&batch);
    let views_of = |made: &[NodeId], index: u32| {
        let cell = cells.iter().find(|c| c.0 == index).unwrap().1;
        made.iter()
            .filter(|&&id| id > cell && id <= cell + 40)
            .count()
    };
    // Rows 0..4 show (0..400): every view of theirs is in this batch.
    for row in 0..4 {
        assert_eq!(views_of(&made, row), 40, "row {row}");
    }
    let waiting: usize = (4..8).map(|row| 40 - views_of(&made, row)).sum();
    assert!(waiting > 0 && c.has_paced_mounts());
    let last = cells.iter().find(|c| c.0 == 7).unwrap().1 + 40;
    let key = c.key(last).unwrap();
    assert!(!c.nodes[key as usize].created);
    // Later turns: a budget each, the nearer rows first.
    let mut turns = 0;
    let mut first_of = Vec::new();
    while c.has_paced_mounts() {
        let Some(batch) = c.commit() else { break };
        let made = created_in(&batch);
        assert!(made.len() <= super::pace::PACE_VIEWS, "{}", made.len());
        first_of.push((4..8).find(|&row| views_of(&made, row) > 0));
        turns += 1;
        assert!(turns < 20);
    }
    assert!(!c.has_paced_mounts());
    assert!(c.nodes[key as usize].created);
    assert!(first_of.windows(2).all(|w| w[0] <= w[1]), "{first_of:?}");
}

/// The batch of #1500: a list whose rows are long replies, ~420 views
/// each. Prints the views and core time of every commit until the list
/// settles: `cargo test -p nsh-core --release --lib -- --ignored
/// big_rows_bench --nocapture`.
#[test]
#[ignore = "benchmark"]
fn big_rows_bench() {
    const ROWS: u32 = 8;
    const VIEWS: u32 = 420;
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(480.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(240.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(ROWS),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    c.take_paced_list_binds(usize::MAX, &mut binds);
    let mut ops = Vec::new();
    for (slot, index) in binds.iter().flat_map(|b| b.binds.iter().copied()) {
        let cell = 10_000 + slot * 1000;
        ops.extend([
            Op::Create {
                id: cell,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: cell,
                prop: Prop::Slot(CellSlot::Item(slot)),
            },
            Op::Insert {
                parent: 2,
                child: cell,
                before: None,
            },
        ]);
        // Paragraphs of lines: a reply's nested views.
        for p in 0..VIEWS / 21 {
            let para = cell + 1 + p * 21;
            ops.extend(child_view(para, cell, 240.0, &[]));
            for l in 1..=20 {
                ops.extend(child_view(para + l, para, 12.0, &[]));
            }
        }
        ops.push(Op::SetProp {
            id: cell,
            prop: Prop::CellIndex(index),
        });
    }
    apply(&mut c, ops);
    let mut total = 0;
    for turn in 0.. {
        let start = std::time::Instant::now();
        let Some(batch) = c.commit() else { break };
        let took = start.elapsed();
        let made = created_in(&batch).len();
        total += made;
        eprintln!(
            "turn {turn}: {made} views, {} items, core {took:?}",
            batch.items.len()
        );
        if turn > 200 {
            break;
        }
    }
    eprintln!("total {total} views");
}

#[test]
fn a_row_aligned_by_baseline_lines_its_texts_up_by_their_first_baselines() {
    let mut c = Core::new(BaselineEngine, size_pt(320.0, 480.0));
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let text = |id, size: f32| {
        [
            Op::Create { id, tag: Tag::Text },
            Op::SetStyle {
                id,
                style: style(&[("fontSize", StyleValue::Number(size))]),
                patch: Default::default(),
            },
        ]
    };
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        class_op(2, "flex-row items-baseline"),
    ];
    ops.extend(text(3, 30.0));
    ops.extend(text(5, 10.0));
    ops.extend([
        Op::CreateText {
            id: 4,
            text: "Chat".into(),
        },
        Op::CreateText {
            id: 6,
            text: "2 people".into(),
        },
        insert(3, 4),
        insert(5, 6),
        insert(2, 3),
        insert(2, 5),
        insert(ROOT_ID, 2),
    ]);
    for op in ops {
        c.apply(op).unwrap();
    }
    let batch = c.commit().unwrap();
    let top = |id| frame_of(&batch, id).map(|f| f.origin.y.0);
    // The title's baseline is 28.5 below the row's top; the small text's,
    // 9.5 below its own, so it starts 19 down. By their bottom edges (37.5
    // and 12.5 tall) it would start 25 down, its baseline 6 under the title's.
    assert_eq!(top(3), Some(0.0));
    assert_eq!(top(5), Some(19.0));
    // Aligned another way, the texts' layouts cached for baselines are not
    // kept: by their bottom edges, then by baseline again.
    c.apply(style_op(2, &[("alignItems", StyleValue::Str("flex-end"))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 5).map(|f| f.origin.y.0), Some(25.0));
    c.apply(style_op(2, &[("alignItems", StyleValue::Str("baseline"))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 5).map(|f| f.origin.y.0), Some(19.0));
}

#[test]
fn a_row_aligned_by_baseline_propagates_a_nested_texts_first_baseline() {
    let mut c = Core::new(BaselineEngine, size_pt(320.0, 480.0));
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let view = |id| Op::Create { id, tag: Tag::View };
    let text = |id, raw, size: f32, body: &str| {
        [
            Op::Create { id, tag: Tag::Text },
            Op::SetStyle {
                id,
                style: style(&[("fontSize", StyleValue::Number(size))]),
                patch: Default::default(),
            },
            Op::CreateText {
                id: raw,
                text: body.into(),
            },
            insert(id, raw),
        ]
    };
    // Row (2): direct 30pt text (3), a rolling-style nested wrapper (5 -> 6 -> 7: 30pt),
    // a padded multi-level wrapper (9 -> 10 -> 11: 10pt), and a plain flex-row wrapper (13 -> 14: 10pt).
    let mut ops = vec![
        view(2),
        class_op(2, "flex-row items-baseline"),
        view(5),
        class_op(5, "flex-row items-baseline"),
        view(6), // default flex-col (align-items: stretch)
        view(9),
        style_op(
            9,
            &[
                ("flexDirection", StyleValue::Str("row")),
                ("paddingTop", StyleValue::Number(4.0)),
            ],
        ),
        view(10),
        style_op(10, &[("paddingTop", StyleValue::Number(2.0))]),
        view(13),
        class_op(13, "flex-row"),
    ];
    ops.extend(text(3, 4, 30.0, "Heat"));
    ops.extend(text(7, 8, 30.0, "50"));
    ops.extend(text(11, 12, 10.0, "Yes"));
    ops.extend(text(14, 15, 10.0, "now"));
    ops.extend([
        insert(6, 7),
        insert(5, 6),
        insert(10, 11),
        insert(9, 10),
        insert(13, 14),
        insert(2, 3),
        insert(2, 5),
        insert(2, 9),
        insert(2, 13),
        insert(ROOT_ID, 2),
    ]);
    for op in ops {
        c.apply(op).unwrap();
    }
    let batch = c.commit().unwrap();
    let top = |id| frame_of(&batch, id).map(|f| f.origin.y.0);
    // 30pt text: height 37.5, baseline 28.5.
    // Same-size wrapped text (5 -> 6 -> 7) has baseline 28.5 too, so neither shifts
    // (before the fix, 5 fell back to its 37.5 bottom edge, pushing 3 down by 9pt).
    assert_eq!(top(3), Some(0.0));
    assert_eq!(top(5), Some(0.0));
    // Padded wrapper (9 -> 10 -> 11): 4 + 2 + 9.5 = 15.5 baseline -> starts at 28.5 - 15.5 = 13.
    // (Bottom-edge fallback would put it at 28.5 - (4 + 2 + 12.5) = 10.)
    assert_eq!(top(9), Some(13.0));
    // Plain flex-row wrapper without its own items-baseline (13 -> 14): 9.5 baseline -> starts at 19.
    assert_eq!(top(13), Some(19.0));
}

/// A list bound after the turn's budget of views: its cell waits
/// (`pace.rs`), and what the cell holds is placed with it, so the rows
/// that show are made in the turn the cell is, down to their leaves, not
/// behind every view that waits out of sight.
#[test]
fn a_list_bound_after_the_mount_budget_makes_the_rows_that_show_at_once() {
    use crate::prelude::*;

    #[component]
    fn Repro() -> impl IntoElement {
        scroll().horizontal().flex_1().child(
            view()
                .w(px(1000.0))
                .h_full()
                .child(
                    view()
                        .flex_row()
                        .h(px(26.0))
                        .flex_none()
                        .children((0..64).map(|_| view().w(px(10.0)).h(px(26.0)))),
                )
                .child(
                    list(3_usize, |_| {
                        view().h(px(26.0)).test_id("row").child(
                            view().child(
                                view().child(view().w(px(40.0)).h(px(20.0)).test_id("label")),
                            ),
                        )
                    })
                    .estimated_item_size(px(26.0))
                    .flex_1(),
                ),
        )
    }

    let mut c = core();
    c.begin_mount_turn();
    c.mount_root(&crate::element::Root::of::<Repro>());
    // One turn: nothing that shows is left for a later one.
    let items = c.commit().unwrap().items;
    let frames = |test_id: &str| -> Vec<_> {
        items
            .iter()
            .filter_map(|item| match item {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .map(|id| {
                items.iter().rev().find_map(|item| match item {
                    MountItem::Frame { id: i, frame } if *i == id => Some(frame.size),
                    _ => None,
                })
            })
            .collect()
    };
    assert_eq!(frames("row"), vec![Some(size_pt(1000.0, 26.0)); 3]);
    assert_eq!(frames("label"), vec![Some(size_pt(40.0, 20.0)); 3]);
}

#[test]
fn a_list_bound_after_the_mount_budget_gives_its_row_a_frame() {
    use crate::prelude::*;

    #[component]
    fn Repro() -> impl IntoElement {
        scroll().horizontal().flex_1().child(
            view()
                .w(px(1000.0))
                .h_full()
                .child(
                    view()
                        .flex_row()
                        .h(px(26.0))
                        .flex_none()
                        .children((0..64).map(|_| view().w(px(10.0)).h(px(26.0)))),
                )
                .child(
                    list(1_usize, |_| {
                        view()
                            .h(px(26.0))
                            .test_id("row")
                            .child(view().w(px(40.0)).h(px(20.0)).test_id("label"))
                    })
                    .estimated_item_size(px(26.0))
                    .flex_1(),
                ),
        )
    }

    let mut c = core();
    c.begin_mount_turn();
    c.mount_root(&crate::element::Root::of::<Repro>());
    let mut items = c.commit().unwrap().items;
    for _ in 0..50 {
        if !c.has_paced_mounts() {
            break;
        }
        c.begin_mount_turn();
        if let Some(batch) = c.commit() {
            items.extend(batch.items);
        }
    }
    assert!(!c.has_paced_mounts());
    let mut made = vec![ROOT_ID];
    for item in &items {
        match item {
            MountItem::Create { id, .. } => made.push(*id),
            MountItem::Frame { id, .. } => assert!(
                made.contains(id),
                "a paced list cell receives its native frame only after Create: {item:?}"
            ),
            _ => {}
        }
    }
    let row = items
        .iter()
        .find_map(|item| match item {
            MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some("row") => {
                Some(*id)
            }
            _ => None,
        })
        .expect("row created");
    let frame = items
        .iter()
        .rev()
        .find_map(|item| match item {
            MountItem::Frame { id, frame } if *id == row => Some(*frame),
            _ => None,
        })
        .expect("row received a frame");
    assert_eq!(frame.size, size_pt(1000.0, 26.0));
    // The list's cell waited too: its cached logical frame must become
    // its native frame after Create, not just the frames of its children.
    let cell = items
        .iter()
        .find_map(|item| match item {
            MountItem::Insert { parent, child, .. } if *child == row => Some(*parent),
            _ => None,
        })
        .expect("the row is inserted into its cell");
    let frame = items
        .iter()
        .rev()
        .find_map(|item| match item {
            MountItem::Frame { id, frame } if *id == cell => Some(*frame),
            _ => None,
        })
        .expect("the cell received a frame after Create");
    assert_eq!(frame, rect(0.0, 0.0, 1000.0, 26.0));
    // What the row holds, made in a later turn still, is placed too.
    let frame_of = |test_id: &str| {
        let id = items
            .iter()
            .find_map(|item| match item {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect("view created");
        items.iter().rev().find_map(|item| match item {
            MountItem::Frame { id: i, frame } if *i == id => Some(*frame),
            _ => None,
        })
    };
    assert_eq!(
        frame_of("label").expect("label frame").size,
        size_pt(40.0, 20.0)
    );
}

#[test]
fn own_list_explicit_scroll_to_preserves_negative_offset_for_native_insets() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(200.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(Points(40.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(10),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();

    // Explicit native ScrollTo offsets (such as UIKit adjustedContentInset
    // negative top offsets) must pass through intact to the platform.
    apply(
        &mut c,
        vec![Op::Command {
            id: 2,
            command: Command::ScrollTo {
                x: Points::ZERO,
                y: Points(-60.0),
                animated: false,
            },
        }],
    );
    let batch = c.commit().unwrap();
    let sent: Vec<f32> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Command {
                id: 2,
                command: Command::ScrollTo { y, .. },
            } => Some(y.0),
            _ => None,
        })
        .collect();
    assert_eq!(sent, vec![-60.0]);
}

/// Off-screen rows containing unreclaimable controls (e.g. Canvas icons) reclaim
/// their plain sibling views once, stay settled off-screen so `scroll_work` does
/// not grow with row count (vertical and horizontal), and restore plain siblings
/// when scrolled back into view.
#[test]
fn unreclaimable_rows_stay_bounded_and_horizontal_columns_binary_search() {
    for horizontal in [false, true] {
        let measure_work = |rows: u32| {
            let mut c = core();
            let mut ops = vec![
                Op::Create {
                    id: 2,
                    tag: Tag::Scroll,
                },
                style_op(
                    2,
                    &[
                        ("width", StyleValue::Number(200.0)),
                        ("height", StyleValue::Number(200.0)),
                    ],
                ),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ];
            if horizontal {
                ops.push(Op::SetProp {
                    id: 2,
                    prop: Prop::Horizontal(true),
                });
            }
            let wrapper_style: &[(&str, StyleValue)] = if horizontal {
                &[
                    ("flexDirection", StyleValue::Str("row")),
                    ("height", StyleValue::Number(200.0)),
                    ("width", StyleValue::Number(rows as f32 * 40.0)),
                ]
            } else {
                &[
                    ("width", StyleValue::Number(200.0)),
                    ("height", StyleValue::Number(rows as f32 * 40.0)),
                ]
            };
            ops.push(Op::Create {
                id: 4,
                tag: Tag::View,
            });
            ops.push(style_op(4, wrapper_style));
            ops.push(Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            });
            let mut next_id = 10u32;
            let mut first_plain = 0u32;
            let mut first_canvas = 0u32;
            for i in 0..rows {
                let row = next_id;
                let plain = next_id + 1;
                let canvas = next_id + 2;
                next_id += 3;
                if i == 0 {
                    first_plain = plain;
                    first_canvas = canvas;
                }
                let row_style: &[(&str, StyleValue)] = if horizontal {
                    &[
                        ("width", StyleValue::Number(40.0)),
                        ("height", StyleValue::Number(200.0)),
                    ]
                } else {
                    &[
                        ("width", StyleValue::Number(200.0)),
                        ("height", StyleValue::Number(40.0)),
                    ]
                };
                ops.push(Op::Create {
                    id: row,
                    tag: Tag::View,
                });
                ops.push(style_op(row, row_style));
                ops.push(Op::Insert {
                    parent: 4,
                    child: row,
                    before: None,
                });
                ops.push(Op::Create {
                    id: plain,
                    tag: Tag::View,
                });
                ops.push(style_op(
                    plain,
                    &[
                        ("width", StyleValue::Number(16.0)),
                        ("height", StyleValue::Number(16.0)),
                    ],
                ));
                ops.push(Op::Insert {
                    parent: row,
                    child: plain,
                    before: None,
                });
                ops.push(Op::Create {
                    id: canvas,
                    tag: Tag::Canvas,
                });
                ops.push(style_op(
                    canvas,
                    &[
                        ("width", StyleValue::Number(16.0)),
                        ("height", StyleValue::Number(16.0)),
                    ],
                ));
                ops.push(Op::Insert {
                    parent: row,
                    child: canvas,
                    before: None,
                });
            }
            apply(&mut c, ops);
            c.set_content_culling(false);
            c.commit();
            c.set_content_culling(true);
            let far_pos = (rows - 10) as f32 * 40.0;
            let far_pt = if horizontal {
                point(Points(far_pos), Points::ZERO)
            } else {
                point(Points::ZERO, Points(far_pos))
            };
            c.set_scroll_offset(2, far_pt, 0);
            c.commit();
            // Plain sibling inside row 0 was reclaimed while Canvas survived.
            assert!(!c.nodes[c.key(first_plain).unwrap() as usize].created);
            assert!(c.nodes[c.key(first_canvas).unwrap() as usize].created);

            // Subsequent scroll steps touch only the visible window, not settled rows.
            c.components.scroll_work.set(0);
            for step in 1..=10u32 {
                let p = far_pos - step as f32 * 8.0;
                let pt = if horizontal {
                    point(Points(p), Points::ZERO)
                } else {
                    point(Points::ZERO, Points(p))
                };
                c.set_scroll_offset(2, pt, 0);
                c.commit();
            }
            let work = c.components.scroll_work.get();

            // Scrolling back to the start restores the reclaimed plain sibling.
            c.set_scroll_offset(2, point(Points::ZERO, Points::ZERO), 0);
            c.commit();
            assert!(c.nodes[c.key(first_plain).unwrap() as usize].created);
            assert!(c.nodes[c.key(first_canvas).unwrap() as usize].created);
            work
        };

        let few = measure_work(200);
        let many = measure_work(800);
        assert!(
            many <= few * 3 / 2 + 64,
            "horizontal={horizontal}: scroll_work grew with rows ({few} for 200 vs {many} for 800)"
        );
    }
}

#[test]
fn virtual_list_key_at_tracks_large_list_without_hashing_all_rows() {
    use std::cell::Cell;

    use rustc_hash::FxHashMap;

    use crate::prelude::*;

    thread_local! {
        static KEY_AT_CALLS: Cell<usize> = const { Cell::new(0) };
    }

    struct LargeKeyAt;

    impl Component for LargeKeyAt {
        type Props = ();
        type Event = NoEvent;

        fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
            let rows = signal((0..10_000u32).collect::<Vec<_>>());
            let append = move |_: &()| {
                rows.update(|r| r.extend(10_000..10_010));
            };
            let prepend = move |_: &()| {
                rows.update(|r| {
                    for k in (1..=5).rev() {
                        r.insert(0, 20_000 + k);
                    }
                });
            };
            let move_local = move |_: &()| {
                rows.update(|r| {
                    let row = r.remove(10);
                    r.insert(2, row);
                });
            };
            let reverse_all = move |_: &()| {
                rows.update(|r| r.reverse());
            };
            view()
                .flex_1()
                .child(view().h(px(10.0)).on_press(append))
                .child(view().h(px(10.0)).on_press(prepend))
                .child(view().h(px(10.0)).on_press(move_local))
                .child(view().h(px(10.0)).on_press(reverse_all))
                .child(
                    list(
                        move || rows.with(Vec::len),
                        move |at| {
                            text(move || rows.with(|r| format!("row-{}", r[at.index()])))
                                .h(px(40.0))
                        },
                    )
                    .key_at(move |i| {
                        KEY_AT_CALLS.with(|c| c.set(c.get() + 1));
                        rows.with(|r| r[i])
                    })
                    .estimated_item_size(px(40.0))
                    .flex_1(),
                )
        }
    }

    KEY_AT_CALLS.with(|c| c.set(0));
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<LargeKeyAt>(|| ()));
    let batch = c.commit().unwrap();
    // Initial mount hashes only the live cells + 1 reactive probe, never all 10,000 rows.
    let initial_calls = KEY_AT_CALLS.with(Cell::get);
    assert!(
        initial_calls < 200,
        "initial mount hashed {initial_calls} rows (expected < 200)",
    );
    let buttons: Vec<NodeId> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(buttons.len(), 4);

    let mut texts: FxHashMap<NodeId, String> = FxHashMap::default();
    let record = |batch: &MountBatch, texts: &mut FxHashMap<NodeId, String>| {
        for item in &batch.items {
            match item {
                MountItem::Text { id, text, .. } => {
                    texts.insert(*id, text.text.clone());
                }
                MountItem::Delete { id } => {
                    texts.remove(id);
                }
                _ => {}
            }
        }
    };
    record(&batch, &mut texts);
    assert!(texts.values().any(|t| t == "row-0"));
    let row0_node = texts
        .iter()
        .find_map(|(&id, t)| (t == "row-0").then_some(id))
        .unwrap();

    let press = |c: &mut Core<FakeEngine>, idx: usize, texts: &mut FxHashMap<NodeId, String>| {
        KEY_AT_CALLS.with(|c| c.set(0));
        assert!(c.component_event(buttons[idx], EventKind::Press, &EventPayload::None));
        while let Some(batch) = c.commit() {
            record(&batch, texts);
        }
        KEY_AT_CALLS.with(Cell::get)
    };

    // 1. Append: fast path 1 (only live cells checked).
    let append_calls = press(&mut c, 0, &mut texts);
    assert!(append_calls < 200, "append hashed {append_calls} rows");
    assert_eq!(texts.get(&row0_node).map(String::as_str), Some("row-0"));

    // 2. Prepend 5 rows: fast path 2 (uniform shift), existing row-0 keeps its node.
    let prepend_calls = press(&mut c, 1, &mut texts);
    assert!(prepend_calls < 300, "prepend hashed {prepend_calls} rows");
    assert!(texts.values().any(|t| t == "row-20001"));
    assert_eq!(texts.get(&row0_node).map(String::as_str), Some("row-0"));

    // 3. Local move (10 -> 2): windowed match keeps moved row's node.
    let moved_label = "row-5";
    let moved_node = texts
        .iter()
        .find_map(|(&id, t)| (t == moved_label).then_some(id))
        .unwrap();
    let move_calls = press(&mut c, 2, &mut texts);
    assert!(move_calls < 1_000, "local move hashed {move_calls} rows");
    assert_eq!(
        texts.get(&moved_node).map(String::as_str),
        Some(moved_label)
    );

    // 4. Full reverse of 10,015 rows: probes only the local window around live cells.
    let reverse_calls = press(&mut c, 3, &mut texts);
    assert!(
        reverse_calls < 1_000,
        "full reverse hashed {reverse_calls} rows (expected < 1000)"
    );
    assert!(
        texts.values().any(|t| t == "row-10009"),
        "reversed top row must show: {:?}",
        texts.values().take(10).collect::<Vec<_>>()
    );
}

#[test]
fn startup_mount_turn_settles_nested_list_overscan_in_one_frame() {
    let build = |startup: bool| {
        let mut c = core();
        c.set_viewport(Size::new(px(400.0), px(400.0)));
        if startup {
            c.begin_startup_mount_turn();
        } else {
            c.begin_mount_turn();
        }
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::List,
                },
                style_op(2, &[("height", StyleValue::Number(400.0))]),
                Op::SetProp {
                    id: 2,
                    prop: Prop::EstimatedItemSize(px(50.0)),
                },
                Op::SetProp {
                    id: 2,
                    prop: Prop::Count(100),
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        );
        c.commit();
        let mut binds = Vec::new();
        c.take_list_binds(&mut binds);
        c.take_paced_list_binds(usize::MAX, &mut binds);
        let mut ops = Vec::new();
        for (slot, index) in binds.iter().flat_map(|b| b.binds.iter().copied()) {
            let cell = 1000 + slot * 100;
            ops.extend([
                Op::Create {
                    id: cell,
                    tag: Tag::Cell,
                },
                Op::SetProp {
                    id: cell,
                    prop: Prop::Slot(CellSlot::Item(slot)),
                },
                Op::Insert {
                    parent: 2,
                    child: cell,
                    before: None,
                },
                style_op(cell, &[("height", StyleValue::Number(50.0))]),
            ]);
            // 3 nested levels per cell (5 child views per cell):
            // 17 overscan cells * 5 = 85 off-screen views (< STARTUP_PACE_VIEWS, > PACE_VIEWS).
            let row = cell + 1;
            let col = cell + 2;
            ops.extend(child_view(row, cell, 50.0, &[]));
            ops.extend(child_view(col, row, 50.0, &[]));
            for leaf in 3..=5 {
                ops.extend(child_view(cell + leaf, col, 10.0, &[]));
            }
            ops.push(Op::SetProp {
                id: cell,
                prop: Prop::CellIndex(index),
            });
        }
        apply(&mut c, ops);
        c.commit();
        c
    };

    // Startup turn settles all 85 off-screen nested views in Frame 1.
    let c_startup = build(true);
    assert!(
        !c_startup.has_paced_mounts(),
        "startup turn should settle typical list overscan without extra frames"
    );

    // Steady-state turn still paces at PACE_VIEWS per frame and drains cleanly.
    let mut c_steady = build(false);
    assert!(c_steady.has_paced_mounts());
    let mut frames = 0;
    while c_steady.has_paced_mounts() {
        c_steady.begin_mount_turn();
        let batch = c_steady.commit().unwrap();
        assert!(created_in(&batch).len() <= super::pace::PACE_VIEWS);
        frames += 1;
        assert!(frames < 10);
    }
    assert!(frames >= 2);
}

/// `cargo test -p nsh-core --release bench_virtual_list_key_at_vs_keys_1m -- --ignored --nocapture`
#[test]
#[ignore = "benchmark"]
fn bench_virtual_list_key_at_vs_keys_1m() {
    use std::time::Instant;

    use crate::prelude::*;

    const N: u32 = 1_000_000;

    fn make_bench_view(indexed: bool) -> impl IntoElement {
        let rows = signal((0..N).collect::<Vec<_>>());
        let reverse = move |_: &()| rows.update(|r| r.reverse());
        let l = list(
            move || rows.with(Vec::len),
            move |at| text(move || rows.with(|r| format!("r{}", r[at.index()]))).h(px(40.0)),
        )
        .estimated_item_size(px(40.0))
        .flex_1();
        let l = if indexed {
            l.key_at(move |i| rows.with(|r| r[i]))
        } else {
            l.keys(move || rows.get())
        };
        view()
            .flex_1()
            .child(view().h(px(10.0)).on_press(reverse))
            .child(l)
    }

    struct BenchKeys;
    impl Component for BenchKeys {
        type Props = ();
        type Event = NoEvent;
        fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
            make_bench_view(false)
        }
    }

    struct BenchKeyAt;
    impl Component for BenchKeyAt {
        type Props = ();
        type Event = NoEvent;
        fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
            make_bench_view(true)
        }
    }

    for (label, root) in [
        ("keys", crate::element::Root::new::<BenchKeys>(|| ())),
        ("key_at", crate::element::Root::new::<BenchKeyAt>(|| ())),
    ] {
        let mut c = core();
        let t0 = Instant::now();
        c.mount_root(&root);
        let batch = c.commit().unwrap();
        let mount_elapsed = t0.elapsed();
        let button = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
                _ => None,
            })
            .unwrap();
        let t1 = Instant::now();
        assert!(c.component_event(button, EventKind::Press, &EventPayload::None));
        while c.commit().is_some() {}
        let sort_elapsed = t1.elapsed();
        eprintln!("1M virtual_list ({label}): mount={mount_elapsed:?}, reverse={sort_elapsed:?}");
    }
}

#[test]
fn a_group_reader_with_a_long_list_leaves_its_group_after_a_row_is_released() {
    // Its spacing changes, and with it its children's margins.
    group_reader_leaves_after_a_row_is_released("flex flex-col group-hover:space-y-2");
    // What its children inherit changes.
    group_reader_leaves_after_a_row_is_released("text-black group-hover:text-red-500");
}

#[test]
fn list_reports_measured_content_size_change_after_binds() {
    let mut c = core();
    let mut next_id = 10u32;
    let mut cells = Vec::new();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            Op::SetStyle {
                id: 2,
                style: style(&[
                    ("width", StyleValue::Number(300.0)),
                    ("height", StyleValue::Number(200.0)),
                ]),
                patch: Default::default(),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(80.0)),
            },
            Op::Listen {
                id: 2,
                event: EventKind::ContentSizeChange,
                enabled: true,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Splice(0, 0, 1),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let sizes = |c: &mut Core<FakeEngine>| {
        js_events(c)
            .into_iter()
            .filter(|(id, kind, _)| *id == 2 && *kind == EventKind::ContentSizeChange)
            .map(|(_, _, p)| p)
            .collect::<Vec<_>>()
    };
    let size = |width: f64, height: f64| {
        EventPayload::Map(vec![
            ("width", PayloadValue::Number(width)),
            ("height", PayloadValue::Number(height)),
        ])
    };

    // Round 1 still has immediate `list_binds` queued: hold the transient
    // 80 pt estimate instead of emitting it to JS.
    c.commit().unwrap();
    assert!(sizes(&mut c).is_empty());

    // Round 2 binds the real 36 pt row and emits the exact measured height.
    assert_eq!(
        render_list_binds(&mut c, &mut next_id, &mut cells, 36.0, usize::MAX),
        1
    );
    c.commit().unwrap();
    assert_eq!(sizes(&mut c), vec![size(300.0, 36.0)]);

    // Growing the already-bound row in small 20 pt steps emits each new size immediately.
    let cell_id = cells[0];
    for height in [56.0f32, 76.0, 96.0] {
        apply(
            &mut c,
            vec![Op::SetStyle {
                id: cell_id,
                style: style(&[("height", StyleValue::Number(height))]),
                patch: Default::default(),
            }],
        );
        c.commit().unwrap();
        assert_eq!(sizes(&mut c), vec![size(300.0, f64::from(height))]);
    }

    // Re-committing the same height emits nothing.
    apply(
        &mut c,
        vec![Op::SetStyle {
            id: cell_id,
            style: style(&[("height", StyleValue::Number(96.0))]),
            patch: Default::default(),
        }],
    );
    c.commit();
    assert!(sizes(&mut c).is_empty());

    // Detaching and re-attaching the listener reports the current size once.
    apply(
        &mut c,
        vec![Op::Listen {
            id: 2,
            event: EventKind::ContentSizeChange,
            enabled: false,
        }],
    );
    c.commit();
    assert!(sizes(&mut c).is_empty());
    apply(
        &mut c,
        vec![Op::Listen {
            id: 2,
            event: EventKind::ContentSizeChange,
            enabled: true,
        }],
    );
    c.commit();
    assert_eq!(sizes(&mut c), vec![size(300.0, 96.0)]);
}

#[test]
fn list_scroll_commands_take_the_scroll_back_from_the_gesture() {
    use list::ScrollOwnership::{Dragging, Idle};
    let mut c = core();
    estimated_list(&mut c);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::FollowEnd(Some(px(80.0)), false),
        }],
    );
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    let scroll = EventPayload::Scroll(point(px(0.0), px(0.0)));
    // scrollTo under a held finger: the drag keeps its hold.
    assert!(c.component_event(2, EventKind::ScrollDragStart, &scroll));
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: px(0.0),
            y: px(200.0),
            animated: false,
        },
    })
    .unwrap();
    c.commit();
    assert_eq!(ownership_of(&c, 2), Dragging);
    // The finger let go: settling — scrollTo takes the scroll back.
    assert!(c.component_event(2, EventKind::ScrollDragEnd, &scroll));
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: px(0.0),
            y: px(400.0),
            animated: false,
        },
    })
    .unwrap();
    c.commit();
    assert_eq!(ownership_of(&c, 2), Idle);
    // scrollToIndex mirrors scrollTo; scrollToEnd breaks a live drag.
    assert!(c.component_event(2, EventKind::ScrollDragStart, &scroll));
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToIndex {
            index: 10,
            animated: false,
            automatic: false,
            view_position: crate::geometry::Percentage(0.0),
            view_offset: px(0.0),
        },
    })
    .unwrap();
    c.commit();
    assert_eq!(ownership_of(&c, 2), Dragging);
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: false },
    })
    .unwrap();
    c.commit();
    assert_eq!(ownership_of(&c, 2), Idle);
}

#[test]
fn a_row_around_a_text_stops_at_the_text_max_width() {
    for (style, class) in [
        (vec![], None),
        (
            vec![
                ("numberOfLines", StyleValue::Number(1.0)),
                ("textOverflow", StyleValue::Str("ellipsis")),
            ],
            None,
        ),
        (vec![], Some("truncate")),
    ] {
        let (row, text) = row_around_max_width_text(&style, class);
        assert_eq!(text.size.width.0, 120.0, "{style:?}");
        assert_eq!(row.size.width.0, 144.0, "{style:?}");
    }
}

/// The cells of a list with borders lie inside them, as a browser places
/// them, and it scrolls until the end of its content meets the inside of
/// the border there: the platforms scroll it in its whole frame. Its
/// sticky rows stop at the inside of the border before them.
#[test]
fn a_list_keeps_its_cells_inside_its_borders() {
    // (horizontal, right to left, border before and after the rows, across)
    for (horizontal, rtl, before, after, across) in [
        (false, false, 2.0, 10.0, 4.0),
        (true, false, 4.0, 12.0, 2.0),
        (true, true, 12.0, 4.0, 2.0),
    ] {
        let mut c = core();
        let (main, cross) = if horizontal {
            ("width", "height")
        } else {
            ("height", "width")
        };
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::List,
                },
                style_op(
                    2,
                    &[
                        (main, StyleValue::Number(200.0)),
                        (cross, StyleValue::Number(100.0)),
                        (
                            "direction",
                            StyleValue::Str(if rtl { "rtl" } else { "ltr" }),
                        ),
                        ("borderTopWidth", StyleValue::Number(2.0)),
                        ("borderRightWidth", StyleValue::Number(12.0)),
                        ("borderBottomWidth", StyleValue::Number(10.0)),
                        ("borderLeftWidth", StyleValue::Number(4.0)),
                    ],
                ),
                Op::SetProp {
                    id: 2,
                    prop: Prop::Horizontal(horizontal),
                },
                Op::SetProp {
                    id: 2,
                    prop: Prop::EstimatedItemSize(px(50.0)),
                },
                Op::SetProp {
                    id: 2,
                    prop: Prop::Count(10),
                },
                Op::SetProp {
                    id: 2,
                    prop: Prop::StickyIndices(vec![1]),
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        );
        c.commit();
        let (mut next_id, mut cells) = (100, Vec::new());
        render_binds(&mut c, &mut next_id, &mut cells, 50.0);
        if horizontal {
            let wide = [("width", StyleValue::Number(50.0))];
            apply(
                &mut c,
                cells.iter().map(|&id| style_op(id, &wide)).collect(),
            );
        }
        c.apply(Op::Command {
            id: 2,
            command: Command::ScrollToEnd { animated: false },
        })
        .unwrap();
        let batch = c.commit().unwrap();

        let frame = |id| c.nodes[c.key(id).unwrap() as usize].frame;
        let (first, second) = (frame(cells[0]), frame(cells[1]));
        let along = |b: Bounds<Points>| {
            if horizontal {
                b.origin.x.0
            } else {
                b.origin.y.0
            }
        };
        assert_eq!((along(first), along(second)), (before, before + 50.0));
        let (at, size) = if horizontal {
            (first.origin.y.0, first.size.height.0)
        } else {
            (first.origin.x.0, first.size.width.0)
        };
        let borders = if horizontal { 12.0 } else { 16.0 };
        assert_eq!((at, size), (across, 100.0 - borders));

        let length = before + 500.0 + after;
        let content = if horizontal {
            size_pt(length, 100.0)
        } else {
            size_pt(100.0, length)
        };
        let scroll = c.nodes[c.key(2).unwrap() as usize].scroll.as_ref();
        assert_eq!(scroll.unwrap().content, Some(content));
        let to = batch.items.iter().find_map(|i| match i {
            MountItem::Command {
                id: 2,
                command: Command::ScrollTo { x, y, .. },
            } => Some(x.0 + y.0),
            _ => None,
        });
        assert_eq!(to, Some(length - 200.0));

        // Row 1 lies `before` further down its frame than the offset it
        // sticks from.
        let list = c.nodes[c.key(2).unwrap() as usize].list.as_ref().unwrap();
        assert_eq!(list.sticky_range(1, cells[1], 50.0).start, 50.0);
    }
}
