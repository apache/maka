use super::*;

#[test]
fn scroll_reports_content_size() {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(200.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    for i in 0..5u32 {
        ops.push(Op::Create {
            id: 10 + i,
            tag: Tag::View,
        });
        ops.push(style_op(10 + i, &[("height", StyleValue::Number(100.0))]));
        ops.push(Op::Insert {
            parent: 2,
            child: 10 + i,
            before: None,
        });
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let content = batch.items.iter().find_map(|i| match i {
        MountItem::ScrollContent { id: 2, size } => Some(*size),
        _ => None,
    });
    assert_eq!(content, Some(size_pt(320.0, 500.0)));
    // Children are not shrunk to the scroll view's height (the last one,
    // beyond a viewport below it, is laid out but not mounted yet).
    assert_eq!(
        frame_of(&batch, 13).map(|f| (f.origin.y.0, f.size.height.0)),
        Some((300.0, 100.0))
    );
    assert_eq!(frame_of(&batch, 14), None);
    assert_eq!(
        c.measure(14)
            .map(|m| (m.frame.origin.y.0, m.frame.size.height.0)),
        Some((400.0, 100.0))
    );
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::ScrollConfig {
            id: 2,
            horizontal: false,
            ..
        }
    )));
}

/// A scroll view's content extent is its content's own, even below the
/// viewport (#2901): the frame floor made a short list under an iOS large
/// title scroll by the insets UIKit adds around the viewport.
#[test]
fn scroll_content_below_the_viewport_is_the_content() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            style_op(2, &[("height", StyleValue::Number(200.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(3, &[("height", StyleValue::Number(100.0))]),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let content = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ScrollContent { id: 2, size } => Some(*size),
            _ => None,
        })
    };
    let batch = c.commit().unwrap();
    // The row is the content, not the 200-point viewport it lies in.
    assert_eq!(content(&batch), Some(size_pt(320.0, 100.0)));

    // Growing past the viewport reports the grown content.
    apply(
        &mut c,
        vec![style_op(3, &[("height", StyleValue::Number(500.0))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(content(&batch), Some(size_pt(320.0, 500.0)));
}

/// A horizontal scroll view's main axis is its width: content narrower
/// than the viewport is its own extent there too, while the height it
/// spans stays the viewport's.
#[test]
fn horizontal_scroll_content_below_the_viewport_is_the_content() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            style_op(
                2,
                &[
                    ("width", StyleValue::Number(200.0)),
                    ("height", StyleValue::Number(100.0)),
                ],
            ),
            Op::SetProp {
                id: 2,
                prop: Prop::Horizontal(true),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(3, &[("width", StyleValue::Number(50.0))]),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let content = batch.items.iter().find_map(|i| match i {
        MountItem::ScrollContent { id: 2, size } => Some(*size),
        _ => None,
    });
    assert_eq!(content, Some(size_pt(50.0, 100.0)));
}

/// A zoomable scroll view with `centerContent` reports its content's own
/// extent on both axes: an image narrower than the viewport is what it
/// centers, where a viewport-wide extent left it at the leading edge on
/// every platform. Without either prop the cross axis spans the viewport.
#[test]
fn zoomable_centered_scroll_content_is_its_own_extent_on_both_axes() {
    let mut c = core();
    let zoom = |id, prop| Op::SetProp {
        id,
        prop: Prop::Scroll(prop),
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            style_op(
                2,
                &[
                    ("width", StyleValue::Number(300.0)),
                    ("height", StyleValue::Number(240.0)),
                ],
            ),
            zoom(2, ScrollProp::MinZoom(1.0)),
            zoom(2, ScrollProp::MaxZoom(8.0)),
            zoom(2, ScrollProp::CenterContent(true)),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(
                3,
                &[
                    ("width", StyleValue::Number(100.0)),
                    ("height", StyleValue::Number(80.0)),
                ],
            ),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let content = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ScrollContent { id: 2, size } => Some(*size),
            _ => None,
        })
    };
    let batch = c.commit().unwrap();
    assert_eq!(content(&batch), Some(size_pt(100.0, 80.0)));
    // No longer centering, it spans the viewport's width again; centering
    // again, it is its own width, with nothing else changed.
    apply(&mut c, vec![zoom(2, ScrollProp::CenterContent(false))]);
    let batch = c.commit().unwrap();
    assert_eq!(content(&batch), Some(size_pt(300.0, 80.0)));
    apply(&mut c, vec![zoom(2, ScrollProp::CenterContent(true))]);
    let batch = c.commit().unwrap();
    assert_eq!(content(&batch), Some(size_pt(100.0, 80.0)));
    // A view that does not zoom centers nothing.
    apply(&mut c, vec![zoom(2, ScrollProp::MaxZoom(1.0))]);
    let batch = c.commit().unwrap();
    assert_eq!(content(&batch), Some(size_pt(300.0, 80.0)));
}

/// A scroll view's content extent holds its padding once on each side:
/// content that fits with its padding is as long as the view, so it does
/// not scroll, and content past it scrolls to its end padding and no
/// further.
#[test]
fn scroll_content_holds_its_trailing_padding_once() {
    let mut c = padded_scroll(false, 220.0, Vec::new());
    let batch = c.commit().unwrap();
    assert_eq!(scroll_content_size(&batch, 2), Some(size_pt(100.0, 236.0)));

    apply(
        &mut c,
        vec![style_op(3, &[("height", StyleValue::Number(500.0))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(scroll_content_size(&batch, 2), Some(size_pt(100.0, 516.0)));
}

/// So does a horizontal one's, along its width (its trailing padding the
/// right one).
#[test]
fn horizontal_scroll_content_holds_its_trailing_padding_once() {
    let mut c = padded_scroll(true, 220.0, Vec::new());
    let batch = c.commit().unwrap();
    assert_eq!(scroll_content_size(&batch, 2), Some(size_pt(236.0, 100.0)));

    apply(
        &mut c,
        vec![style_op(3, &[("width", StyleValue::Number(500.0))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(scroll_content_size(&batch, 2), Some(size_pt(516.0, 100.0)));
}

/// Right to left, a horizontal scroll view's trailing padding is its left
/// one: each side's padding is still held once.
#[test]
fn right_to_left_scroll_content_holds_its_trailing_padding_once() {
    // A style replaces the one before it: the view's size again, with
    // uneven side padding.
    let rtl = vec![style_op(
        2,
        &[
            ("width", StyleValue::Number(236.0)),
            ("height", StyleValue::Number(100.0)),
            ("direction", StyleValue::Str("rtl")),
            ("paddingVertical", StyleValue::Number(8.0)),
            ("paddingLeft", StyleValue::Number(12.0)),
            ("paddingRight", StyleValue::Number(4.0)),
        ],
    )];
    let mut c = padded_scroll(true, 220.0, rtl);
    let batch = c.commit().unwrap();
    assert_eq!(scroll_content_size(&batch, 2), Some(size_pt(236.0, 100.0)));

    apply(
        &mut c,
        vec![style_op(3, &[("width", StyleValue::Number(500.0))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(scroll_content_size(&batch, 2), Some(size_pt(516.0, 100.0)));
}

/// A scroll view's content extent holds the borders on both sides, as the
/// view it scrolls in does: content as long as the padding box does not
/// scroll, and longer content scrolls until its end meets the border's
/// inner edge.
#[test]
fn scroll_content_holds_its_trailing_border() {
    for horizontal in [false, true] {
        let (main, cross) = if horizontal {
            ("width", "height")
        } else {
            ("height", "width")
        };
        let bordered = vec![style_op(
            2,
            &[
                (main, StyleValue::Number(236.0)),
                (cross, StyleValue::Number(100.0)),
                ("borderTopWidth", StyleValue::Number(2.0)),
                ("borderRightWidth", StyleValue::Number(12.0)),
                ("borderBottomWidth", StyleValue::Number(12.0)),
                ("borderLeftWidth", StyleValue::Number(2.0)),
            ],
        )];
        let size = |main: f32| {
            if horizontal {
                size_pt(main, 100.0)
            } else {
                size_pt(100.0, main)
            }
        };
        let mut c = padded_scroll(horizontal, 222.0, bordered);
        let batch = c.commit().unwrap();
        assert_eq!(scroll_content_size(&batch, 2), Some(size(236.0)));

        apply(
            &mut c,
            vec![style_op(3, &[(main, StyleValue::Number(500.0))])],
        );
        let batch = c.commit().unwrap();
        assert_eq!(scroll_content_size(&batch, 2), Some(size(514.0)));
    }
}

/// An absolutely positioned child reaches the extent with its own box,
/// without the end padding that follows the content in flow, as in CSS: a
/// child 50 points long 300 points into the padding box ends the content
/// at 350.
#[test]
fn scroll_content_ends_at_an_absolute_child_without_padding() {
    let absolute = vec![
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        style_op(
            4,
            &[
                ("position", StyleValue::Str("absolute")),
                ("top", StyleValue::Number(300.0)),
                ("height", StyleValue::Number(50.0)),
                ("width", StyleValue::Number(50.0)),
            ],
        ),
        Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        },
    ];
    let mut c = padded_scroll(false, 20.0, absolute);
    let batch = c.commit().unwrap();
    assert_eq!(scroll_content_size(&batch, 2), Some(size_pt(100.0, 350.0)));
}

/// A scroll view with nothing in it is its padding: an empty content box
/// between its leading and trailing padding, as a CSS scroll container's.
#[test]
fn an_empty_scroll_view_is_its_padding() {
    let mut c = padded_scroll(
        false,
        20.0,
        vec![Op::Remove {
            parent: 2,
            child: 3,
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(scroll_content_size(&batch, 2), Some(size_pt(100.0, 16.0)));
}

/// `scrollsToTop` reaches the scroll view's mounted behavior (iOS sets
/// `UIScrollView.scrollsToTop` from it): on by default, off when the app
/// says so, and on again.
#[test]
fn scrolls_to_top_reaches_the_scroll_behavior() {
    fn behavior(batch: &MountBatch) -> Option<ScrollBehavior> {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::ScrollBehavior { id: 2, behavior } => Some((**behavior).clone()),
            _ => None,
        })
    }
    assert!(ScrollBehavior::default().scrolls_to_top);
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Scroll(ScrollProp::ScrollsToTop(false)),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(behavior(&batch).map(|b| b.scrolls_to_top), Some(false));
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Scroll(ScrollProp::ScrollsToTop(true)),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(behavior(&batch).map(|b| b.scrolls_to_top), Some(true));
}

/// `scrollbarInset` reaches the scroll view's mounted behavior (the platforms
/// keep their indicators within it), negative edges as none, and leaves the
/// content inset alone.
#[test]
fn scrollbar_inset_reaches_the_scroll_behavior() {
    fn behavior(batch: &MountBatch) -> Option<ScrollBehavior> {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::ScrollBehavior { id: 2, behavior } => Some((**behavior).clone()),
            _ => None,
        })
    }
    assert_eq!(
        ScrollBehavior::default().scrollbar_inset,
        EdgeInsets::default()
    );
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Scroll(ScrollProp::ScrollbarInset(EdgeInsets {
                    top: px(8.0),
                    bottom: px(72.0),
                    left: px(-4.0),
                    ..EdgeInsets::default()
                })),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let sent = behavior(&batch).expect("the behavior is mounted");
    assert_eq!(
        sent.scrollbar_inset,
        EdgeInsets {
            top: px(8.0),
            bottom: px(72.0),
            ..EdgeInsets::default()
        }
    );
    assert_eq!(sent.content_inset, EdgeInsets::default());
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Scroll(ScrollProp::ScrollbarInset(EdgeInsets::default())),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        behavior(&batch).map(|b| b.scrollbar_inset),
        Some(EdgeInsets::default())
    );
}

#[test]
fn fading_edge_reaches_the_scroll_behavior() {
    fn behavior(batch: &MountBatch) -> Option<ScrollBehavior> {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::ScrollBehavior { id: 2, behavior } => Some((**behavior).clone()),
            _ => None,
        })
    }
    assert!(ScrollBehavior::default().fading_edge.is_none());
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Scroll(ScrollProp::FadingEdge(crate::FadingEdge {
                    start: px(12.0),
                    end: Points::ZERO,
                })),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let sent = behavior(&batch).expect("the behavior is mounted");
    assert_eq!(
        sent.fading_edge,
        crate::FadingEdge {
            start: px(12.0),
            end: Points::ZERO
        }
    );
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Scroll(ScrollProp::FadingEdge(crate::FadingEdge::default())),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        behavior(&batch).map(|b| b.fading_edge),
        Some(crate::FadingEdge::default())
    );
}

/// `overflow: "hidden"` clips in layout as well as in paint: what a box
/// clips away must not grow an ancestor scroll view's content size. A
/// preview laid out at its design width and scaled down by a transform
/// (transforms do not affect layout) otherwise leaves a vertical scroll
/// view scrollable sideways.
#[test]
fn clipped_overflow_does_not_grow_scroll_content() {
    /// The content width of a 320pt-wide vertical scroll view holding a
    /// 300pt box, itself holding a 400pt-wide absolute child.
    fn content_width(clips: bool) -> f32 {
        let mut c = core();
        let mut boxed = vec![
            ("width", StyleValue::Number(300.0)),
            ("height", StyleValue::Number(100.0)),
        ];
        if clips {
            boxed.push(("overflow", StyleValue::Str("hidden")));
        }
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::Scroll,
                },
                style_op(2, &[("height", StyleValue::Number(200.0))]),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                Op::Create {
                    id: 3,
                    tag: Tag::View,
                },
                style_op(3, &boxed),
                Op::Insert {
                    parent: 2,
                    child: 3,
                    before: None,
                },
                Op::Create {
                    id: 4,
                    tag: Tag::View,
                },
                style_op(
                    4,
                    &[
                        ("position", StyleValue::Str("absolute")),
                        ("left", StyleValue::Number(0.0)),
                        ("top", StyleValue::Number(0.0)),
                        ("width", StyleValue::Number(400.0)),
                        ("height", StyleValue::Number(50.0)),
                    ],
                ),
                Op::Insert {
                    parent: 3,
                    child: 4,
                    before: None,
                },
            ],
        );
        let batch = c.commit().unwrap();
        batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::ScrollContent { id: 2, size } => Some(size.width.0),
                _ => None,
            })
            .expect("scroll content size")
    }
    // Visible: the 400pt child reaches the scroll view, which scrolls to it.
    assert_eq!(content_width(false), 400.0);
    // Clipped: the scroll view keeps its own width, so it does not scroll
    // sideways at all.
    assert_eq!(content_width(true), 320.0);
}

/// A scroll view's content size set twice in one batch (a row relaid in
/// two passes) reaches the platform once, with the last size: a transient
/// smaller size would clamp the offset before the content grows back.
#[test]
fn scroll_content_is_sent_once_per_batch() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            style_op(2, &[("height", StyleValue::Number(200.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    let key = c.key(2).unwrap();
    c.set_scroll_content(key, size_pt(320.0, 277.0));
    c.set_scroll_content(key, size_pt(320.0, 909.0));
    let sizes: Vec<_> = c
        .mount
        .iter()
        .filter_map(|i| match i {
            MountItem::ScrollContent { id: 2, size } => Some(size.height.0),
            _ => None,
        })
        .collect();
    assert_eq!(sizes, [909.0]);
    // The next batch sends its own.
    c.mount.clear();
    c.batches += 1;
    c.set_scroll_content(key, size_pt(320.0, 300.0));
    assert!(matches!(
        c.mount[..],
        [MountItem::ScrollContent { id: 2, .. }]
    ));
}

/// Native scroll commands see the old extent before a shrink and the new
/// extent before growth. A change of cross size must not override that.
#[test]
fn scroll_content_preserves_the_extent_each_scroll_command_needs() {
    for horizontal in [false, true] {
        for absolute in [false, true] {
            for (next_length, shrinking) in [(500.0, true), (900.0, false), (1200.0, false)] {
                let mut c = core();
                apply(
                    &mut c,
                    vec![
                        Op::Create {
                            id: 2,
                            tag: Tag::Scroll,
                        },
                        Op::SetProp {
                            id: 2,
                            prop: Prop::Horizontal(horizontal),
                        },
                        Op::Insert {
                            parent: ROOT_ID,
                            child: 2,
                            before: None,
                        },
                    ],
                );
                c.commit();
                let key = c.key(2).unwrap();
                let dimensions = |length, cross| {
                    if horizontal {
                        size_pt(length, cross)
                    } else {
                        size_pt(cross, length)
                    }
                };
                let old = dimensions(900.0, 320.0);
                let new = dimensions(next_length, 200.0);
                c.set_scroll_content(key, old);
                c.mount.push(if absolute {
                    MountItem::Command {
                        id: 2,
                        command: Command::ScrollTo {
                            x: px(50.0),
                            y: px(50.0),
                            animated: false,
                        },
                    }
                } else {
                    MountItem::ScrollBy {
                        id: 2,
                        dx: px(50.0),
                        dy: px(50.0),
                    }
                });
                c.set_scroll_content(key, new);
                let sizes: Vec<_> = c
                    .mount
                    .iter()
                    .enumerate()
                    .filter_map(|(at, item)| match item {
                        MountItem::ScrollContent { id: 2, size } => Some((at, *size)),
                        _ => None,
                    })
                    .collect();
                if shrinking {
                    assert_eq!(c.mount.len(), 3);
                    assert_eq!(sizes, [(0, old), (2, new)]);
                } else {
                    assert_eq!(c.mount.len(), 2);
                    assert_eq!(sizes, [(0, new)]);
                }
            }
        }
    }
}

/// A `scrollToIndex` clamped to the list's start, in the commit where rows
/// above the viewport changed size: the platform applies the anchoring
/// `ScrollBy` (a mount item) before the `ScrollTo` (a command after them)
/// and may report in between. The core counts its scrolls in that order,
/// so the report does not make it think the list is still away from the
/// start, and it sends no `ScrollBy` that would push the view past it
/// (#3235).
#[test]
fn a_report_between_the_anchoring_scroll_and_a_clamped_scroll_to_index_keeps_the_start() {
    let mut c = core();
    thousand_rows(&mut c);
    let (mut next_id, mut cells) = (100, Vec::new());
    let mut platform = ScrollingPlatform::default();
    let short = |_: u32| 50.0;
    platform.settle(&mut c, &mut next_id, &mut cells, &short);
    // Far down, then back up over rows not measured yet.
    platform.y = 2000.0;
    c.set_scroll_offset(2, point(px(0.0), px(platform.y)), platform.applied);
    platform.settle(&mut c, &mut next_id, &mut cells, &short);
    platform.y = 1200.0;
    c.set_scroll_offset(2, point(px(0.0), px(platform.y)), platform.applied);
    c.commit();
    // Rows above the viewport turn out taller, and the app scrolls to a
    // row whose bottom would sit above the start: clamped to 0.
    render_sized_binds(&mut c, &mut next_id, &mut cells, &|_| 80.0, usize::MAX);
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToIndex {
            index: 1,
            animated: false,
            automatic: false,
            view_position: crate::geometry::Percentage(1.0),
            view_offset: px(-36.0),
        },
    })
    .unwrap();
    let batch = c.commit().unwrap();
    let scrolls = page_scrolls(&batch);
    let by = match scrolls.as_slice() {
        [(false, by), (true, to)] => {
            assert_eq!(*to, 0.0);
            *by
        }
        other => panic!("an anchoring ScrollBy, then the ScrollTo: {other:?}"),
    };
    // The platform applied the `ScrollBy` and reports before the
    // `ScrollTo`.
    platform.y += by;
    platform.applied += 1;
    c.set_scroll_offset(2, point(px(0.0), px(platform.y)), platform.applied);
    let list = c.nodes[c.key(2).unwrap() as usize].list.as_ref().unwrap();
    assert_eq!(list.offset, 0.0, "the ScrollTo is still on its way");
    // The next commit does not chase the start with a relative scroll.
    let batch = c.commit();
    let scrolls = batch.as_ref().map(page_scrolls).unwrap_or_default();
    assert!(scrolls.is_empty(), "{scrolls:?}");
    // The `ScrollTo` lands at the start.
    platform.y = 0.0;
    platform.applied += 1;
    c.set_scroll_offset(2, point(px(0.0), px(platform.y)), platform.applied);
    platform.settle(&mut c, &mut next_id, &mut cells, &|_| 80.0);
    assert_eq!(platform.y, 0.0);
    let list = c.nodes[c.key(2).unwrap() as usize].list.as_ref().unwrap();
    assert_eq!(list.offset, 0.0);
}

#[test]
fn scroll_commands_follow_their_target_as_rows_are_measured() {
    let mut c = core();
    estimated_list(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    // The rows are really 80 pt: the end of the estimated content is too
    // early, and the list follows the end once the last rows measure.
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: false },
    })
    .unwrap();
    let mut at = scrolled(&c.commit().unwrap(), 0.0);
    for _ in 0..4 {
        render_binds(&mut c, &mut next_id, &mut cells, 80.0);
        if let Some(batch) = c.commit() {
            at = scrolled(&batch, at);
        }
    }
    let key = c.key(2).unwrap();
    let content = c.nodes[key as usize]
        .scroll
        .as_ref()
        .unwrap()
        .content
        .unwrap();
    assert_eq!(at, (content.height - Points(400.0)).0);

    // Item 50 in the middle of the viewport.
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToIndex {
            index: 50,
            animated: false,
            automatic: false,
            view_position: crate::geometry::Percentage(0.5),
            view_offset: px(0.0),
        },
    })
    .unwrap();
    at = scrolled(&c.commit().unwrap(), at);
    for _ in 0..4 {
        render_binds(&mut c, &mut next_id, &mut cells, 80.0);
        if let Some(batch) = c.commit() {
            at = scrolled(&batch, at);
        }
    }
    let list = c.nodes[key as usize].list.as_ref().unwrap();
    assert_eq!(list.item_at(50) + 40.0 - at, 200.0);
    assert!(!list.pinned(), "settled");

    // Scrolled by the user, the list stays where it is put.
    c.set_scroll_offset(2, point(px(0.0), px(at - 600.0)), u32::MAX);
    c.commit();
    assert!(render_binds(&mut c, &mut next_id, &mut cells, 120.0) > 0);
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Command { id: 2, .. })),
        "no scroll command after the user scrolled"
    );
}

#[test]
fn other_scroll_keys_leave_the_end_the_end_key_followed() {
    use crate::scroll::KeyMove;
    let mut c = core();
    estimated_list(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 80.0);
    c.commit();
    c.key_scrolled(2, KeyMove::End);
    let target = scroll_tos(&c.commit().unwrap())[0];
    // On its way, Page Up: the platform turns back from where the
    // animation is.
    c.set_scroll_offset(2, point(px(0.0), px(target - 200.0)), 1);
    c.key_scrolled(2, KeyMove::Pages(-1.0));
    c.set_scroll_offset(2, point(px(0.0), px(target - 550.0)), 1);
    for _ in 0..4 {
        render_binds(&mut c, &mut next_id, &mut cells, 80.0);
        if let Some(batch) = c.commit() {
            assert_eq!(scroll_tos(&batch), [0.0; 0], "no scroll back to the end");
        }
    }

    // End and Home in one turn: Home wins.
    c.key_scrolled(2, KeyMove::End);
    c.key_scrolled(2, KeyMove::Start);
    if let Some(batch) = c.commit() {
        assert_eq!(scroll_tos(&batch), [0.0; 0]);
    }
}

#[test]
fn an_app_scroll_after_the_end_key_in_one_turn_wins() {
    use crate::scroll::KeyMove;
    let mut c = core();
    estimated_list(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 80.0);
    c.commit();
    c.key_scrolled(2, KeyMove::End);
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: px(0.0),
            y: px(0.0),
            animated: true,
        },
    })
    .unwrap();
    let tos = scroll_tos(&c.commit().unwrap());
    assert_eq!(
        tos.last(),
        Some(&0.0),
        "the app's scroll comes last: {tos:?}"
    );
    let key = c.key(2).unwrap();
    assert!(!c.nodes[key as usize].list.as_ref().unwrap().pinned());
}

#[test]
fn controls_follow_scroll_culled_and_reclaimed_views() {
    let mut c = core();
    let (scroll, wrapper, ctrl, near_row, far_row) = (2, 4, 6, 10, 88);
    views(&mut c, &[(ctrl, ROOT_ID, "")]);
    let mut ops = add_root_node(scroll, Tag::Scroll);
    ops.push(style_op(scroll, &[("height", StyleValue::Number(100.0))]));
    ops.extend(child_view(wrapper, scroll, 2000.0, &[]));
    for i in 0..40u32 {
        ops.extend(child_view(10 + 2 * i, wrapper, 50.0, &[]));
    }
    ops.push(controls_op(ctrl, &[near_row, far_row]));
    apply(&mut c, ops);

    let first = c.commit().unwrap();
    assert!(created_in(&first).contains(&near_row) && !created_in(&first).contains(&far_row));
    assert_eq!(
        a11y_in(&first, ctrl).map(|a| a.controls.as_slice()),
        Some(&[near_row][..])
    );

    for (y, gone, want) in [(1900.0, near_row, &[far_row][..]), (950.0, far_row, &[])] {
        c.set_scroll_offset(scroll, point(Points::ZERO, Points(y)), 0);
        let b = c.commit().unwrap();
        assert!(
            b.items
                .iter()
                .any(|i| matches!(i, MountItem::Delete { id } if *id == gone))
        );
        assert_eq!(a11y_in(&b, ctrl).map(|a| a.controls.as_slice()), Some(want));
    }
}

/// `ios={{ scrollEdgeElement }}` names the scroll view a view floats over:
/// the platform gets its id and the edge while it is a rendered scroll
/// view, nothing while it names another kind of view or the scroll view
/// is out of the tree, and nothing once it names none.
#[test]
fn scroll_edge_element_names_the_scroll_view_a_view_floats_over() {
    use crate::{ScrollEdge, ScrollEdgeElement, element::ScrollEdgeTarget};
    let mut c = core();
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let floats_over = |target: Option<NodeId>| Op::SetProp {
        id: 4,
        prop: Prop::ScrollEdgeElement(
            target.map(|t| ScrollEdgeTarget::of_node(t, ScrollEdge::Bottom)),
        ),
    };
    let at_bottom = |scroll_view| {
        Some(Some(ScrollEdgeElement {
            scroll_view,
            edge: ScrollEdge::Bottom,
        }))
    };
    // A list and a bar floating over its bottom edge.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            insert(1, 2),
            insert(1, 4),
            insert(1, 6),
            floats_over(Some(2)),
        ],
    );
    assert_eq!(scroll_edge_in(&c.commit().unwrap(), 4), at_bottom(2));
    // Something else changes: the bar's props do not go again.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 6,
            prop: Prop::TestId(Some("other".into())),
        }],
    );
    assert_eq!(c.commit().and_then(|b| scroll_edge_in(&b, 4)), None);
    // A view that is no scroll view names nothing.
    apply(&mut c, vec![floats_over(Some(6))]);
    assert_eq!(scroll_edge_in(&c.commit().unwrap(), 4), Some(None));
    // The scroll view again, then out of the tree, then back.
    apply(&mut c, vec![floats_over(Some(2))]);
    assert_eq!(scroll_edge_in(&c.commit().unwrap(), 4), at_bottom(2));
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 1,
            child: 2,
        }],
    );
    assert_eq!(scroll_edge_in(&c.commit().unwrap(), 4), Some(None));
    apply(&mut c, vec![insert(1, 2)]);
    assert_eq!(scroll_edge_in(&c.commit().unwrap(), 4), at_bottom(2));
    // It names none.
    apply(&mut c, vec![floats_over(None)]);
    assert_eq!(scroll_edge_in(&c.commit().unwrap(), 4), Some(None));
}

/// A scroll view culled far down another one's content is named by a view
/// floating over it: the platform gets its id once its native view is made,
/// after the view that makes it, in the batch that makes it.
#[test]
fn scroll_edge_element_names_a_culled_scroll_view_once_it_is_made() {
    use crate::{ScrollEdge, ScrollEdgeElement, element::ScrollEdgeTarget};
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
    // Rows of 50 in a wrapper, then a scroll view at 1900.
    ops.extend(child_view(4, 2, 2000.0, &[]));
    for i in 0..38u32 {
        ops.extend(child_view(10 + 2 * i, 4, 50.0, &[]));
    }
    ops.extend([
        Op::Create {
            id: 200,
            tag: Tag::Scroll,
        },
        style_op(200, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: 4,
            child: 200,
            before: None,
        },
    ]);
    // A bar floating over its bottom edge.
    ops.extend(child_view(6, ROOT_ID, 40.0, &[]));
    ops.push(Op::SetProp {
        id: 6,
        prop: Prop::ScrollEdgeElement(Some(ScrollEdgeTarget::of_node(200, ScrollEdge::Bottom))),
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(!created_in(&batch).contains(&200));
    assert_eq!(scroll_edge_in(&batch, 6).flatten(), None);
    // Scrolled to it, it is made, and the bar names it after that.
    c.set_scroll_offset(2, point(Points::ZERO, Points(1900.0)), 0);
    let batch = c.commit().unwrap();
    let made = batch
        .items
        .iter()
        .position(|i| matches!(i, MountItem::Create { id: 200, .. }))
        .expect("the scroll view is made");
    let named = batch
        .items
        .iter()
        .rposition(|i| matches!(i, MountItem::ViewProps { id: 6, .. }))
        .expect("the bar's props go again");
    assert!(made < named);
    assert_eq!(
        scroll_edge_in(&batch, 6),
        Some(Some(ScrollEdgeElement {
            scroll_view: 200,
            edge: ScrollEdge::Bottom,
        }))
    );
}

#[test]
fn right_to_left_horizontal_scrolls() {
    let mut c = core();
    let n = |v: f32| StyleValue::Number(v);
    let mut ops = vec![
        Op::SetProp {
            id: ROOT_ID,
            prop: Prop::LayoutDirection(true),
        },
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        Op::SetProp {
            id: 2,
            prop: Prop::Horizontal(true),
        },
        style_op(
            2,
            &[
                ("width", n(150.0)),
                ("height", n(50.0)),
                ("paddingStart", n(10.0)),
            ],
        ),
    ];
    for id in [3, 4] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(Op::SetStyle {
            id,
            style: style(&[("width", n(100.0)), ("height", n(50.0))]),
            patch: StylePatch::default(),
        });
        ops.push(Op::Insert {
            parent: 2,
            child: id,
            before: None,
        });
    }
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // Content: 10 (start padding) + 200; the first child at the right end.
    assert_eq!(
        frame_of(&batch, 3).map(|f| f.origin.x.0),
        Some(210.0 - 10.0 - 100.0)
    );
    assert_eq!(frame_of(&batch, 4).map(|f| f.origin.x.0), Some(0.0));
    // It starts scrolled to its right end.
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Command {
            id: 2,
            command: Command::ScrollTo { x, .. }
        } if x.0 == 60.0
    )));
}

/// A right-to-left horizontal scroll view opens where the app says, its
/// `contentOffset` or a scroll asked for as it mounts, and at its right end
/// otherwise.
#[test]
fn a_right_to_left_scroll_view_opens_at_its_content_offset() {
    let to = |x: f32| Command::ScrollTo {
        x: Points(x),
        y: Points::ZERO,
        animated: false,
    };
    let offset = Op::SetProp {
        id: 2,
        prop: Prop::Scroll(ScrollProp::ContentOffset(point(Points(30.0), Points::ZERO))),
    };
    let asked = Op::Command {
        id: 2,
        command: to(30.0),
    };
    // Content 516 wide in a view of 236.
    for (extra, at) in [
        (None, vec![280.0]),
        (Some(offset), vec![280.0, 30.0]),
        (Some(asked), vec![280.0, 30.0]),
    ] {
        let mut ops = vec![style_op(
            2,
            &[
                ("width", StyleValue::Number(236.0)),
                ("height", StyleValue::Number(100.0)),
                ("direction", StyleValue::Str("rtl")),
                ("padding", StyleValue::Number(8.0)),
            ],
        )];
        ops.extend(extra);
        let batch = padded_scroll(true, 500.0, ops).commit().unwrap();
        let scrolls: Vec<f32> = batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Command {
                    id: 2,
                    command: Command::ScrollTo { x, .. },
                } => Some(x.0),
                _ => None,
            })
            .collect();
        assert_eq!(scrolls, at);
    }
}

/// Content shorter than a right-to-left horizontal scroll view starts at the
/// view's right, as a browser's does, as the view and the content change
/// size, and scrolls only once it is longer.
#[test]
fn short_right_to_left_scroll_content_starts_at_the_right() {
    let sized = |width: f32| {
        style_op(
            2,
            &[
                ("width", StyleValue::Number(width)),
                ("height", StyleValue::Number(100.0)),
                ("direction", StyleValue::Str("rtl")),
                ("paddingRight", StyleValue::Number(8.0)),
            ],
        )
    };
    let child = |width: f32| style_op(3, &[("width", StyleValue::Number(width))]);
    let left = |batch: &MountBatch| frame_of(batch, 3).map(|f| f.origin.x.0);
    let scrolled = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ScrollBy { id: 2, dx, .. } => Some(dx.0),
            _ => None,
        })
    };
    let mut c = padded_scroll(true, 50.0, vec![sized(236.0)]);
    let batch = c.commit().unwrap();
    assert_eq!(scroll_content_size(&batch, 2), Some(size_pt(58.0, 100.0)));
    assert_eq!(left(&batch), Some(236.0 - 8.0 - 50.0));
    // The view grows, then its content.
    apply(&mut c, vec![sized(300.0)]);
    let batch = c.commit().unwrap();
    assert_eq!(left(&batch), Some(300.0 - 8.0 - 50.0));
    assert_eq!(scrolled(&batch), None);
    apply(&mut c, vec![child(100.0)]);
    let batch = c.commit().unwrap();
    assert_eq!(left(&batch), Some(300.0 - 8.0 - 100.0));
    assert_eq!(scrolled(&batch), None);
    // Past the view, it keeps the distance from its right end: what it is
    // longer by lies to the left.
    apply(&mut c, vec![child(400.0)]);
    let batch = c.commit().unwrap();
    assert_eq!(left(&batch), Some(0.0));
    assert_eq!(scrolled(&batch), Some(108.0));
    // And back: a platform clamps its offset to the content, so it scrolls
    // while the content is still long.
    apply(&mut c, vec![child(50.0)]);
    let batch = c.commit().unwrap();
    assert_eq!(left(&batch), Some(300.0 - 8.0 - 50.0));
    let order: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::ScrollBy { id: 2, dx, .. } => Some(("by", dx.0)),
            MountItem::ScrollContent { id: 2, size } => Some(("content", size.width.0)),
            _ => None,
        })
        .collect();
    assert_eq!(order, [("by", -108.0), ("content", 58.0)]);

    // In a view that can zoom, the content lies in its own width, centered
    // by the platform or not: zoom would scale the room beside it.
    let set = |prop| Op::SetProp {
        id: 2,
        prop: Prop::Scroll(prop),
    };
    for center in [false, true] {
        let zoom = set(ScrollProp::MaxZoom(3.0));
        let centered = set(ScrollProp::CenterContent(center));
        let mut c = padded_scroll(true, 50.0, vec![sized(236.0), zoom, centered]);
        let batch = c.commit().unwrap();
        let content = scroll_content_size(&batch, 2).unwrap();
        assert_eq!(content.width, px(58.0), "centered: {center}");
        assert_eq!(left(&batch), Some(0.0), "centered: {center}");
        // It starts at the right once the view cannot zoom, and back.
        apply(&mut c, vec![set(ScrollProp::MaxZoom(1.0))]);
        let batch = c.commit().unwrap();
        assert_eq!(left(&batch), Some(236.0 - 8.0 - 50.0), "centered: {center}");
        apply(&mut c, vec![set(ScrollProp::MaxZoom(3.0))]);
        assert_eq!(left(&c.commit().unwrap()), Some(0.0), "centered: {center}");
    }
}

#[test]
fn host_foreground_is_inherited_without_resizing_the_viewport() {
    use crate::{element::AdaptiveColor, platform::Appearance};

    let mut c = core();
    view_with_classes(&mut c, 2, "w-full h-full");
    for (id, classes) in [(3, ""), (5, "text-[#0000ff]")] {
        apply(
            &mut c,
            vec![
                Op::Create { id, tag: Tag::Text },
                class_op(id, classes),
                Op::CreateText {
                    id: id + 1,
                    text: "hello".into(),
                },
                Op::Insert {
                    parent: id,
                    child: id + 1,
                    before: None,
                },
                Op::Insert {
                    parent: 2,
                    child: id,
                    before: None,
                },
            ],
        );
    }
    let tokens = tokens_with(&[("foreground", AdaptiveColor::rgb(0x111111, 0xeeeeee))]);
    let mut colors = [None; 2];
    for (host, appearance, inherited) in [
        (Some(tokens.clone()), Appearance::Light, Color(0x1111_11ff)),
        (None, Appearance::Light, Color(0x0000_00ff)),
        (Some(tokens.clone()), Appearance::Light, Color(0x1111_11ff)),
        (Some(tokens), Appearance::Dark, Color(0xeeee_eeff)),
    ] {
        c.set_host_tokens(host);
        c.set_appearance(appearance);
        let batch = c.commit().unwrap();
        for item in &batch.items {
            if let MountItem::Text { id, text, .. } = item
                && let Some(index) = [3, 5].iter().position(|at| at == id)
            {
                colors[index] = Some(text.spans[0].style.color);
            }
        }
        assert_eq!(colors, [Some(inherited), Some(Color(0x0000_ffff))]);
        assert_eq!(c.measure(2).unwrap().frame, rect(0.0, 0.0, 320.0, 480.0));
    }
}

#[test]
fn scroll_overflow_shrinks_on_reclaim_and_returns_with_the_row() {
    let mut c = core();
    apply(&mut c, add_root_node(2, Tag::Scroll));
    c.apply(class_op(2, "h-[100px]")).unwrap();
    views(
        &mut c,
        &[
            (3, 2, "w-[100px] h-[4000px]"),
            (4, 3, "h-10"),
            (5, 4, "absolute left-0 top-1 size-8"),
        ],
    );
    c.apply(prop_op(5, Prop::HitSlop(EdgeInsets::all(px(4.0)))))
        .unwrap();
    let check = |batch: &MountBatch| {
        assert_eq!(overflow(batch, 4), Some(Some(rect(-4.0, 0.0, 104.0, 40.0))));
        assert_eq!(
            overflow(batch, 3),
            Some(Some(rect(-4.0, 0.0, 104.0, 4000.0)))
        );
        assert_eq!(overflow(batch, 2), None);
    };
    check(&c.commit().unwrap());
    // The column stays mounted while its only row leaves the window.
    c.set_scroll_offset(2, point(px(0.0), px(3000.0)), 0);
    let away = c.commit().unwrap();
    assert!(
        away.items
            .iter()
            .any(|m| matches!(m, MountItem::Delete { id: 4 }))
    );
    assert_eq!(overflow(&away, 3), Some(None));
    c.set_scroll_offset(2, point(px(0.0), px(0.0)), 0);
    check(&c.commit().unwrap());
}

/// `"nearest"` leaves a view longer than the viewport where it is while it
/// covers the viewport; past one edge, it brings its other edge to the
/// viewport's other edge, as CSSOM View does.
#[test]
fn nearest_keeps_the_viewport_inside_a_longer_view() {
    let mut c = scroll_around_view(0.0, 800.0);
    c.set_scroll_offset(2, point(px(0.0), px(100.0)), u32::MAX);
    c.apply(nearest_into_view()).unwrap();
    assert_eq!(scrolls_of_scroll_view(&mut c), Vec::<f32>::new());
    c.set_scroll_offset(2, point(px(0.0), px(0.0)), u32::MAX);
    c.apply(nearest_into_view()).unwrap();
    assert_eq!(scrolls_of_scroll_view(&mut c), vec![20.0]);
    c.set_scroll_offset(2, point(px(0.0), px(600.0)), u32::MAX);
    c.apply(nearest_into_view()).unwrap();
    assert_eq!(scrolls_of_scroll_view(&mut c), vec![520.0]);
}

/// `reveal` starts from where the commit's earlier scroll commands
/// put the scroll view, not from where the platform last reported it.
#[test]
fn reveal_follows_earlier_scroll_commands() {
    let mut c = scroll_around_view(0.0, 30.0);
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: px(0.0),
            y: px(500.0),
            animated: false,
        },
    })
    .unwrap();
    c.apply(nearest_into_view()).unwrap();
    assert_eq!(scrolls_of_scroll_view(&mut c), vec![500.0, 20.0]);
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: false },
    })
    .unwrap();
    c.apply(nearest_into_view()).unwrap();
    assert_eq!(scrolls_of_scroll_view(&mut c), vec![700.0, 20.0]);
    c.set_scroll_offset(2, point(px(0.0), px(500.0)), u32::MAX);
    c.apply(nearest_into_view()).unwrap();
    c.apply(nearest_into_view()).unwrap();
    assert_eq!(scrolls_of_scroll_view(&mut c), vec![20.0]);
}

/// A scroll from an earlier commit counts until the platform reports it
/// applied: `reveal` starts from where it goes.
#[test]
fn reveal_follows_unreported_scrolls() {
    let mut c = scroll_around_view(0.0, 30.0);
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: px(0.0),
            y: px(500.0),
            animated: true,
        },
    })
    .unwrap();
    assert_eq!(scrolls_of_scroll_view(&mut c), vec![500.0]);
    c.apply(nearest_into_view()).unwrap();
    assert_eq!(scrolls_of_scroll_view(&mut c), vec![20.0]);
    // Reported applied: the report is where it is.
    c.set_scroll_offset(2, point(px(0.0), px(20.0)), u32::MAX);
    c.apply(nearest_into_view()).unwrap();
    assert_eq!(scrolls_of_scroll_view(&mut c), Vec::<f32>::new());
}

/// A zoomed scroll view scrolls over its zoomed content: `reveal` of a view
/// near the content's end goes as far as the platform scrolls, not as far
/// as the content would at scale 1.
#[test]
fn reveal_scrolls_a_zoomed_view_over_its_zoomed_content() {
    let mut c = scroll_around_view(900.0, 60.0);
    c.set_zoom(2, 2.0);
    c.apply(Op::Command {
        id: 6,
        command: Command::Reveal(crate::RevealOptions {
            vertical: crate::ScrollAlignment::Start,
            animated: false,
            ..Default::default()
        }),
    })
    .unwrap();
    // The view starts at 1840 zoomed; the content ends at 2000, 1700 above
    // the viewport's 300.
    assert_eq!(scrolls_of_scroll_view(&mut c), vec![1700.0]);
}

/// `scrollToEnd` goes to the end of the zoomed content and its trailing
/// inset, keeping the cross-axis pan a zoomed scroll view can have.
#[test]
fn scroll_to_end_uses_zoom_and_insets_and_keeps_the_cross_axis() {
    let mut c = scroll_around_view(900.0, 60.0);
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Scroll(ScrollProp::ContentInset(EdgeInsets {
            bottom: px(50.0),
            ..EdgeInsets::default()
        })),
    })
    .unwrap();
    c.commit().unwrap();
    c.set_zoom(2, 2.0);
    c.set_scroll_offset(2, point(px(40.0), px(0.0)), u32::MAX);
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: false },
    })
    .unwrap();
    // 1000 at scale 2, the bottom inset of 50, less the viewport's 300.
    assert_eq!(scroll_offsets_of_scroll_view(&mut c), vec![(40.0, 1750.0)]);
}

/// An unlaid-out scroll view (`Bounds::UNSET` after a remount) has no
/// viewport to project an end from yet.
#[test]
fn scroll_to_end_waits_for_an_unlaid_out_scroll_view() {
    use std::rc::Rc;

    let inherited = Rc::new(Inherited::default());
    let mut node = Node::new(2, Kind::Scroll, &inherited);
    node.frame = Bounds::UNSET;
    let scroll = node.scroll.as_mut().expect("a scroll view");
    scroll.content = Some(size_pt(320.0, 1000.0));
    scroll.behavior.content_inset.top = px(50.0);
    scroll.behavior.content_inset.bottom = px(25.0);

    assert_eq!(scroll_end_offset(&node), None);
    node.frame = rect(0.0, 0.0, 300.0, 300.0);
    assert_eq!(scroll_end_offset(&node), Some((0.0, 725.0)));
}

/// A horizontal `scrollToEnd` uses the zoomed content too: zoomed out far
/// enough, its end clamps at the negative leading inset, not past it.
#[test]
fn horizontal_scroll_to_end_uses_zoom_and_clamps_at_the_leading_inset() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Horizontal(true),
            },
            style_op(
                2,
                &[
                    ("width", StyleValue::Number(300.0)),
                    ("height", StyleValue::Number(100.0)),
                ],
            ),
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(
                4,
                &[
                    ("width", StyleValue::Number(1000.0)),
                    ("height", StyleValue::Number(100.0)),
                ],
            ),
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Scroll(ScrollProp::ContentInset(EdgeInsets {
                    left: px(50.0),
                    right: px(10.0),
                    ..EdgeInsets::default()
                })),
            },
        ],
    );
    c.commit().unwrap();
    c.set_zoom(2, 0.2);
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: false },
    })
    .unwrap();
    // 1000 at scale 0.2 plus the trailing 10 is narrower than the viewport:
    // the end is the leading inset's -50, not -90.
    assert_eq!(scroll_offsets_of_scroll_view(&mut c), vec![(-50.0, 0.0)]);
}

/// `reveal` starts from where the same commit's `scrollToEnd` goes, with
/// zoom and the insets counted there too: the end it projects is the end
/// the command is lowered to.
#[test]
fn reveal_follows_scroll_to_end_projected_with_zoom_and_insets() {
    let mut c = scroll_around_view(900.0, 60.0);
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Scroll(ScrollProp::ContentInset(EdgeInsets {
            bottom: px(50.0),
            ..EdgeInsets::default()
        })),
    })
    .unwrap();
    c.commit().unwrap();
    c.set_zoom(2, 2.0);
    c.set_scroll_offset(2, point(px(40.0), px(0.0)), u32::MAX);
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: false },
    })
    .unwrap();
    c.apply(nearest_into_view()).unwrap();
    // Zoomed, the view covers 1840..1960, inside the viewport's 1750..2050
    // at the end: no second scroll follows the one to the end.
    assert_eq!(scroll_offsets_of_scroll_view(&mut c), vec![(40.0, 1750.0)]);
}

#[test]
fn scroll_to_index_in_a_page_scrolls_the_page_within_its_content() {
    let mut c = core();
    page(&mut c, 100.0, &[100]);
    c.commit();
    c.apply(Op::Command {
        id: 4,
        command: Command::ScrollToIndex {
            index: 10,
            animated: false,
            automatic: false,
            view_position: crate::geometry::Percentage(0.0),
            view_offset: px(0.0),
        },
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(page_scrolls(&batch), [(true, 600.0)]);
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Command { id: 4, .. }))
    );
    // The window followed in the same commit.
    assert_eq!(bound_items(&c, 4).first(), Some(&2));
    // The last row: as far as the page scrolls (5110 - 400).
    c.apply(Op::Command {
        id: 4,
        command: Command::ScrollToIndex {
            index: 99,
            animated: false,
            automatic: false,
            view_position: crate::geometry::Percentage(0.0),
            view_offset: px(0.0),
        },
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(page_scrolls(&batch), [(true, 4710.0)]);
    // The list's end at the viewport's end.
    c.apply(Op::Command {
        id: 4,
        command: Command::ScrollToEnd { animated: false },
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(page_scrolls(&batch), [(true, 4700.0)]);
}

#[test]
fn the_viewport_is_fixed_when_the_list_is_made() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 4,
                tag: Tag::List,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 4,
                before: None,
            },
            // In the batch that makes it: it counts.
            Op::SetProp {
                id: 4,
                prop: Prop::ListViewport(crate::ListViewport::Parent),
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Create {
            id: 4,
            kind: ViewKind::View
        }
    )));
    // Later: ignored.
    c.apply(Op::SetProp {
        id: 4,
        prop: Prop::ListViewport(crate::ListViewport::Own),
    })
    .unwrap();
    let list = c.nodes[c.key(4).unwrap() as usize].list.as_ref().unwrap();
    assert!(list.parent);
    assert_ne!(list.warned & list::ignored::VIEWPORT, 0);
    assert!(c.commit().is_none());
}

#[test]
fn own_lists_have_no_spacer_and_scroll_themselves() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            Op::Create {
                id: 4,
                tag: Tag::List,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::Count(100),
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Create {
            id: 4,
            kind: ViewKind::Scroll
        }
    )));
    // No height of its own in a scroll view: nothing to show.
    assert_eq!(frame_of(&batch, 4).map(|f| f.size.height.0), Some(0.0));
    assert!(c.parent_lists.is_empty());
    let key = c.key(4).unwrap();
    let layout = c.nodes[key as usize].layout.unwrap();
    assert!(c.layout.children(layout).is_empty());
    let key = c.key(2).unwrap();
    assert!(
        c.nodes[key as usize]
            .scroll
            .as_ref()
            .unwrap()
            .dependents
            .is_empty()
    );
}

#[test]
fn a_scroll_view_mounts_its_content_near_its_viewport() {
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
    // Rows of 50 in a wrapper, each with a child: 0..2000.
    ops.extend(child_view(4, 2, 2000.0, &[]));
    for i in 0..40u32 {
        ops.extend(child_view(10 + 4 * i, 4, 50.0, &[]));
        ops.extend(child_view(12 + 4 * i, 10 + 4 * i, 20.0, &[]));
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // The viewport (0..100) and a viewport around it: rows 0..3, each with
    // its child.
    let made = created_in(&batch);
    assert_eq!(made[..3], [2, 4, 10]);
    assert!(made.contains(&12) && made.contains(&22) && made.contains(&24));
    assert!(!made.contains(&26), "{made:?}");
    // Far rows are laid out all the same.
    assert_eq!(
        c.measure(10 + 4 * 30).unwrap().frame.origin.y,
        Points(1500.0)
    );
    // Scrolled to 1000: rows from 900 to 1200 come.
    c.set_scroll_offset(2, point(Points::ZERO, Points(1000.0)), 0);
    let batch = c.commit().unwrap();
    let made = created_in(&batch);
    let rows: Vec<u32> = made
        .iter()
        .filter(|&&id| (id - 10) % 4 == 0)
        .map(|&id| (id - 10) / 4)
        .collect();
    assert_eq!(rows, (18..24).collect::<Vec<_>>());
    // Each in its place, with its frame.
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Insert {
            parent: 4,
            child: 82,
            before: None
        }
    )));
    assert_eq!(frame_of(&batch, 82), Some(rect(0.0, 900.0, 320.0, 50.0)));
    // The rows more than three viewports above (before 700) went: out of
    // their parent, each view destroyed, children first.
    let deleted: Vec<NodeId> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Delete { id } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(deleted[..2], [12, 10]);
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id: 10 }))
    );
    // Rows between stay.
    assert!(!deleted.contains(&(10 + 4 * 15)));
    // Back at the top: made again where they were, with their style.
    c.set_scroll_offset(2, point(Points::ZERO, Points::ZERO), 0);
    let batch = c.commit().unwrap();
    let made = created_in(&batch);
    assert!(made.contains(&10) && made.contains(&12), "{made:?}");
    assert_eq!(frame_of(&batch, 10), Some(rect(0.0, 0.0, 320.0, 50.0)));
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Insert {
            parent: 4,
            child: 10,
            ..
        }
    )));
}

#[test]
fn a_culled_scroll_view_gets_its_extent_when_it_is_made() {
    // A scroll view in another's content is made once that one is placed:
    // it still needs its extent, or it does not scroll.
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(400.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
        Op::Create {
            id: 6,
            tag: Tag::Scroll,
        },
        style_op(6, &[("height", StyleValue::Number(80.0))]),
        Op::Insert {
            parent: 2,
            child: 6,
            before: None,
        },
    ];
    ops.extend(child_view(8, 6, 300.0, &[]));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(created_in(&batch).contains(&6));
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ScrollContent { id: 6, size } if *size == Size::new(px(320.0), px(300.0))))
    );
}

#[test]
fn a_scroll_view_in_a_list_cell_makes_its_content_when_the_cell_is_placed() {
    // A chat row with a code block: a cell holding a scroll view, which
    // culls its content (`cull.rs`). The list gives the scroll view its
    // frame as it places the cell, after culling looked at it in that
    // round. Nothing lays the row out or scrolls again: its content is
    // made all the same (it stayed empty until the next layout, as after
    // a fling that ends on the row).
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
    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    c.take_paced_list_binds(usize::MAX, &mut binds);
    let mut ops = Vec::new();
    let mut contents = Vec::new();
    for (slot, index) in binds.iter().flat_map(|b| b.binds.iter().copied()) {
        let cell = 100 + slot * 100;
        let (scroll, content) = (cell + 1, cell + 2);
        contents.push(content);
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
            Op::Create {
                id: scroll,
                tag: Tag::Scroll,
            },
            style_op(scroll, &[("height", StyleValue::Number(100.0))]),
            Op::Insert {
                parent: cell,
                child: scroll,
                before: None,
            },
        ]);
        ops.extend(child_view(content, scroll, 40.0, &[]));
        ops.push(Op::SetProp {
            id: cell,
            prop: Prop::CellIndex(index),
        });
    }
    assert_eq!(contents.len(), 2);
    apply(&mut c, ops);
    let mut made = Vec::new();
    for _ in 0..20 {
        let Some(batch) = c.commit() else { break };
        made.extend(created_in(&batch));
    }
    for content in contents {
        assert!(
            made.contains(&content),
            "the content of the scroll view in a cell: {content}"
        );
    }
}

#[test]
fn a_fast_scroll_makes_its_content_ahead_by_its_steps() {
    let row = |i: u32| 10 + 2 * i;
    // Rows of 50 under a viewport of 100.
    let mut c = culled_rows(80, 50.0);
    // The user scrolls 200 down: a frame later the platform has moved as
    // far again, and the next. The window reaches three steps further
    // than the viewport and its overscan, to 1000.
    c.set_scroll_offset(2, point(Points::ZERO, Points(200.0)), 0);
    let made = created_in(&c.commit().unwrap());
    assert!(made.contains(&row(19)), "{made:?}");
    assert!(!made.contains(&row(20)), "{made:?}");
    // A jump (a step of more than eight viewports, a scroll bar dragged
    // across) reaches no further than the overscan: to 2200.
    c.set_scroll_offset(2, point(Points::ZERO, Points(2000.0)), 0);
    let made = created_in(&c.commit().unwrap());
    assert!(made.contains(&row(43)), "{made:?}");
    assert!(!made.contains(&row(44)), "{made:?}");
    // Up: the window reaches up, from 1800 - 100 - 3 * 200.
    c.set_scroll_offset(2, point(Points::ZERO, Points(1800.0)), 0);
    let made = created_in(&c.commit().unwrap());
    assert!(made.contains(&row(22)), "{made:?}");
    assert!(!made.contains(&row(21)), "{made:?}");
}

#[test]
fn a_scroll_the_core_sent_makes_nothing_ahead() {
    let row = |i: u32| 10 + 2 * i;
    let mut c = culled_rows(80, 50.0);
    // The core scrolls to 200 (its first issued scroll), and the platform
    // reports it applied: a jump, not the user's motion.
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
    c.set_scroll_offset(2, point(Points::ZERO, Points(200.0)), 1);
    let made = created_in(&c.commit().unwrap());
    assert!(made.contains(&row(7)), "{made:?}");
    assert!(!made.contains(&row(8)), "{made:?}");
}

#[test]
fn where_a_fast_scroll_goes_next_is_made_at_once() {
    let row = |i: u32| 10 + 2 * i;
    // Rows of 2: the views past the viewport are many, and wait for the
    // turn's budget (`pace.rs`), nearest first.
    let mut c = culled_rows(1000, 2.0);
    // Scrolled 200 down: the next step's rows (to 500) show in the next
    // frame and are made at once; those further (to 1000) wait.
    c.set_scroll_offset(2, point(Points::ZERO, Points(200.0)), 0);
    let made = created_in(&c.commit().unwrap());
    assert!(made.contains(&row(249)), "{made:?}");
    assert!(!made.contains(&row(499)), "{made:?}");
}

#[test]
fn what_a_sticky_view_holds_is_made_wherever_it_sticks() {
    // A sticky view shows away from its frame, as far as its scroll view
    // scrolls: what it holds is made with it, and stays while it sticks.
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
    // A header sticking to the top, 3000 of content, a bar sticking to the
    // bottom (its frame at 3040, far below the viewport and its overscan),
    // then 3000 more. Each holds a view.
    ops.extend(child_view(
        3,
        2,
        40.0,
        &[
            ("position", StyleValue::Str("sticky")),
            ("top", StyleValue::Number(0.0)),
        ],
    ));
    ops.extend(child_view(4, 3, 20.0, &[]));
    ops.extend(child_view(5, 2, 3000.0, &[]));
    ops.extend(child_view(
        6,
        2,
        40.0,
        &[
            ("position", StyleValue::Str("sticky")),
            ("bottom", StyleValue::Number(0.0)),
        ],
    ));
    ops.extend(child_view(7, 6, 20.0, &[]));
    ops.extend(child_view(8, 2, 3000.0, &[]));
    apply(&mut c, ops);
    // The bar sticks at the bottom of the viewport: its content is made.
    let made = created_in(&c.commit().unwrap());
    assert!(made.contains(&6) && made.contains(&7), "{made:?}");
    // Scrolled past the bar, far below the header's frame: the header
    // sticks at the top, its content is not given up.
    c.set_scroll_offset(2, point(Points::ZERO, Points(5000.0)), 0);
    let batch = c.commit().unwrap();
    let deleted: Vec<NodeId> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Delete { id } => Some(*id),
            _ => None,
        })
        .collect();
    assert!(
        !deleted.contains(&3) && !deleted.contains(&4),
        "{deleted:?}"
    );
}

#[test]
fn a_visible_scroll_mounts_only_its_nondefault_behavior_once() {
    use crate::ops::ScrollProp;

    for configured in [false, true] {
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
        if configured {
            ops.push(Op::SetProp {
                id: 2,
                prop: Prop::Scroll(ScrollProp::MinZoom(0.5)),
            });
        }
        apply(&mut c, ops);
        for remount in [false, true] {
            if remount {
                c.remount();
            }
            let batch = c.commit().unwrap();
            assert_eq!(created_in(&batch).contains(&2), !remount);
            let behaviors: Vec<_> = batch
                .items
                .iter()
                .filter_map(|item| match item {
                    MountItem::ScrollBehavior { id: 2, behavior } => Some(behavior.as_ref()),
                    _ => None,
                })
                .collect();
            assert_eq!(behaviors.len(), usize::from(configured));
            if configured {
                assert_eq!(behaviors[0].min_zoom, 0.5);
            }
            assert!(c.commit().is_none());
        }
    }
}

#[test]
fn a_culled_scroll_mounts_its_behavior_when_it_enters_the_viewport() {
    use crate::ops::ScrollProp;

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
    ops.extend(child_view(4, 2, 2000.0, &[]));
    ops.extend([
        Op::Create {
            id: 6,
            tag: Tag::Scroll,
        },
        style_op(6, &[("height", StyleValue::Number(100.0))]),
        Op::SetProp {
            id: 6,
            prop: Prop::Scroll(ScrollProp::MinZoom(0.5)),
        },
        Op::SetProp {
            id: 6,
            prop: Prop::Scroll(ScrollProp::MaxZoom(5.0)),
        },
        Op::SetProp {
            id: 6,
            prop: Prop::Scroll(ScrollProp::Paging(true)),
        },
        Op::Insert {
            parent: 2,
            child: 6,
            before: None,
        },
    ]);
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(!created_in(&batch).contains(&6));
    assert!(
        !batch
            .items
            .iter()
            .any(|item| matches!(item, MountItem::ScrollBehavior { .. }))
    );
    c.set_scroll_offset(2, point(Points::ZERO, Points(2000.0)), 0);
    for remount in [false, true] {
        if remount {
            c.remount();
        }
        let batch = c.commit().unwrap();
        assert_eq!(created_in(&batch).contains(&6), !remount);
        let behaviors: Vec<_> = batch
            .items
            .iter()
            .filter_map(|item| match item {
                MountItem::ScrollBehavior { id: 6, behavior } => Some(behavior.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(behaviors.len(), 1, "remount={remount}");
        assert_eq!((behaviors[0].min_zoom, behaviors[0].max_zoom), (0.5, 5.0));
        assert!(behaviors[0].paging);
        assert!(c.commit().is_none());
    }
}

#[test]
fn a_culled_scroll_view_made_for_a_scroll_gets_its_content_size_first() {
    // A scroll view below the viewport of the one it is in is culled; a
    // scroll to it (a `contentOffset` as it comes in a pager) makes it.
    // Its platform view must know its content before it scrolls, or it
    // clamps the offset to an empty content and stays at the top.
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
    ops.extend(child_view(4, 2, 1000.0, &[]));
    ops.extend([
        Op::Create {
            id: 6,
            tag: Tag::Scroll,
        },
        style_op(6, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: 2,
            child: 6,
            before: None,
        },
    ]);
    ops.extend(child_view(8, 6, 300.0, &[]));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(!created_in(&batch).contains(&6));
    c.apply(Op::Command {
        id: 6,
        command: Command::ScrollTo {
            x: Points::ZERO,
            y: Points(100.0),
            animated: false,
        },
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert!(created_in(&batch).contains(&6));
    let at = |wanted: fn(&MountItem) -> bool| batch.items.iter().position(wanted);
    let content = at(|i| matches!(i, MountItem::ScrollContent { id: 6, .. }))
        .expect("the content size of the scroll view made");
    let scroll = at(|i| {
        matches!(
            i,
            MountItem::Command {
                id: 6,
                command: Command::ScrollTo { .. }
            }
        )
    })
    .expect("its scroll, in the same batch");
    assert!(content < scroll, "{:?}", batch.items);
}

#[test]
fn sticky_views_stick_in_the_viewport_of_the_scroll_view_around_them() {
    let mut c = core();
    let sticky = [
        ("position", StyleValue::Str("sticky")),
        ("top", StyleValue::Number(10.0)),
    ];
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(400.0))]),
    ];
    // A 100 pt header, a sticky bar of 40 sticking 10 below the top, then
    // a section of 500 whose heading (0 below its top) sticks within it.
    ops.extend(child_view(3, 2, 100.0, &[]));
    ops.extend(child_view(4, 2, 40.0, &sticky));
    ops.extend(child_view(6, 2, 500.0, &[]));
    ops.extend(child_view(
        7,
        6,
        40.0,
        &[
            ("position", StyleValue::Str("sticky")),
            ("top", StyleValue::Number(0.0)),
        ],
    ));
    ops.extend(child_view(8, 6, 460.0, &[]));
    ops.extend(child_view(5, 2, 2000.0, &[]));
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let pinned = sticky_of(&batch, 2).expect("the scroll view's sticky views");
    // The bar sticks from 90 (its 100 less 10) until its bottom meets the
    // end of the content (2640); the heading from 140 until its bottom
    // meets its section's end (640).
    assert!(
        pinned.contains(&(4, 90.0, 90.0 + 2640.0 - 140.0)),
        "{pinned:?}"
    );
    assert!(pinned.contains(&(7, 140.0, 140.0 + 460.0)), "{pinned:?}");
    // They draw above their later siblings: made in one go, the views go
    // in in that order.
    let order = |parent: NodeId| -> Vec<NodeId> {
        let mut order: Vec<NodeId> = Vec::new();
        for item in &batch.items {
            if let MountItem::Insert {
                parent: p,
                child,
                before,
            } = item
                && *p == parent
            {
                order.retain(|c| c != child);
                let at = before
                    .and_then(|b| order.iter().position(|&c| c == b))
                    .unwrap_or(order.len());
                order.insert(at, *child);
            }
        }
        order
    };
    assert_eq!(order(2), [3, 6, 5, 4]);
    assert_eq!(order(6), [8, 7]);
    // Its insets say where it sticks: it is laid out in the flow.
    assert_eq!(frame_of(&batch, 4), Some(rect(0.0, 100.0, 320.0, 40.0)));
    // A view added later goes below the bar (scrolled to the end, where
    // it is mounted at once).
    c.set_scroll_offset(2, point(Points::ZERO, Points(2240.0)), 0);
    apply(&mut c, child_view(9, 2, 10.0, &[]));
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Insert {
            parent: 2,
            child: 9,
            before: Some(4)
        }
    )));
    // No longer sticky: the scroll view gets the heading alone.
    c.apply(style_op(4, &[("height", StyleValue::Number(40.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(sticky_of(&batch, 2), Some(vec![(7, 140.0, 600.0)]));
}

#[test]
fn zoomable_scroll_views_do_not_pin_sticky_views_or_rows() {
    use StyleValue::{Number, Str};
    let mut c = core();
    let zoom = |id, max| prop_op(id, Prop::Scroll(ScrollProp::MaxZoom(max)));
    let sticky = [("position", Str("sticky")), ("top", Number(0.0))];
    page(&mut c, 100.0, &[20]);
    let mut ops = tagged(5, 3, Tag::Scroll, &[("height", Number(100.0))]);
    ops.extend(child_view(6, 5, 40.0, &sticky));
    ops.extend(child_view(7, 5, 500.0, &[]));
    ops.extend([prop_op(4, Prop::StickyIndices(vec![0])), zoom(5, 2.0)]);
    apply(&mut c, ops);
    let first = c.commit().unwrap();
    assert_eq!(sticky_of(&first, 5), None);
    assert_eq!(sticky_of(&first, 2), None);

    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.apply(zoom(2, 2.0)).unwrap();
    assert_eq!(sticky_of(&c.commit().unwrap(), 2), None);

    apply(&mut c, vec![zoom(2, 1.0), zoom(5, 1.0)]);
    let batch = c.commit().unwrap();
    assert_eq!(sticky_of(&batch, 2), Some(vec![(cells[0], 100.0, 1050.0)]));
    assert_eq!(sticky_of(&batch, 5), Some(vec![(6, 0.0, 500.0)]));

    apply(&mut c, vec![zoom(2, 2.0), zoom(5, 2.0)]);
    let batch = c.commit().unwrap();
    assert_eq!(sticky_of(&batch, 2), Some(vec![]));
    assert_eq!(sticky_of(&batch, 5), Some(vec![]));
}

#[test]
fn sticky_views_in_a_horizontal_scroll_view_stick_at_their_left() {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        Op::SetProp {
            id: 2,
            prop: Prop::Horizontal(true),
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
    ];
    for (id, style) in [
        (3, vec![("width", StyleValue::Number(50.0))]),
        (
            4,
            vec![
                ("width", StyleValue::Number(30.0)),
                ("position", StyleValue::Str("sticky")),
                ("left", StyleValue::Number(0.0)),
                // Not where it sticks in a horizontal scroll view.
                ("top", StyleValue::Number(5.0)),
            ],
        ),
        (5, vec![("width", StyleValue::Number(1000.0))]),
    ] {
        ops.extend([
            Op::Create { id, tag: Tag::View },
            style_op(id, &style),
            Op::Insert {
                parent: 2,
                child: id,
                before: None,
            },
        ]);
    }
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert_eq!(sticky_of(&batch, 2), Some(vec![(4, 50.0, 1050.0)]));
}

#[test]
fn a_bottom_sticky_footer_stays_at_the_viewport_bottom() {
    let mut c = core();
    let batch = scroll_with_footer(
        &mut c,
        &[
            ("position", StyleValue::Str("sticky")),
            ("bottom", StyleValue::Number(0.0)),
        ],
    );
    // Its place at 1100 is below the viewport: it is held at 360 (the
    // viewport's end less its height), never before its containing block's
    // start at 0.
    assert_eq!(sticky_of(&batch, 2), Some(vec![(5, 740.0, -360.0)]));
    assert_eq!(1100.0 + sticky_shift_at(740.0, -360.0, 0.0), 360.0);
    assert_eq!(1100.0 + sticky_shift_at(740.0, -360.0, 300.0), 660.0);
}

#[test]
fn a_bottom_sticky_footer_stays_at_its_place_once_scrolled_to() {
    let mut c = core();
    let batch = scroll_with_footer(
        &mut c,
        &[
            ("position", StyleValue::Str("sticky")),
            ("bottom", StyleValue::Number(0.0)),
        ],
    );
    // Scrolled to its place, and past it, it stays where it is laid out.
    assert_eq!(sticky_of(&batch, 2), Some(vec![(5, 740.0, -360.0)]));
    assert_eq!(sticky_shift_at(740.0, -360.0, 740.0), 0.0);
    assert_eq!(sticky_shift_at(740.0, -360.0, 900.0), 0.0);
}

#[test]
fn a_bottom_sticky_footer_keeps_its_inset_from_the_viewport_bottom() {
    let mut c = core();
    let batch = scroll_with_footer(
        &mut c,
        &[
            ("position", StyleValue::Str("sticky")),
            ("bottom", StyleValue::Number(12.0)),
        ],
    );
    // The same, 12 pt above the viewport's end: 348 for a 40 pt footer.
    assert_eq!(sticky_of(&batch, 2), Some(vec![(5, 752.0, -348.0)]));
    assert_eq!(1100.0 + sticky_shift_at(752.0, -348.0, 0.0), 348.0);
}

#[test]
fn a_bottom_sticky_footer_never_leaves_its_parent() {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(400.0))]),
    ];
    ops.extend(child_view(3, 2, 500.0, &[]));
    // A 2000 pt parent at 500, its footer at 1060.
    ops.extend(child_view(4, 2, 2000.0, &[]));
    ops.extend(child_view(6, 4, 560.0, &[]));
    ops.extend(child_view(
        5,
        4,
        40.0,
        &[
            ("position", StyleValue::Str("sticky")),
            ("bottom", StyleValue::Number(0.0)),
        ],
    ));
    ops.extend(child_view(7, 4, 1400.0, &[]));
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // Held at the viewport's bottom, 360, it would be above its parent at
    // 500: it stops at the parent's start.
    assert_eq!(sticky_of(&batch, 2), Some(vec![(5, 700.0, 140.0)]));
    assert_eq!(1060.0 + sticky_shift_at(700.0, 140.0, 0.0), 500.0);
}

#[test]
fn a_right_sticky_column_stays_at_the_viewport_right() {
    let mut c = core();
    let ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        Op::SetProp {
            id: 2,
            prop: Prop::Horizontal(true),
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
        Op::Create {
            id: 3,
            tag: Tag::View,
        },
        style_op(3, &[("width", StyleValue::Number(50.0))]),
        Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        },
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        style_op(4, &[("width", StyleValue::Number(700.0))]),
        Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        },
        Op::Create {
            id: 5,
            tag: Tag::View,
        },
        style_op(
            5,
            &[
                ("width", StyleValue::Number(30.0)),
                ("position", StyleValue::Str("sticky")),
                ("right", StyleValue::Number(0.0)),
            ],
        ),
        Op::Insert {
            parent: 2,
            child: 5,
            before: None,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // At 750 in a 320 pt viewport, it is held at 290 (the viewport's end
    // less its width), never before its containing block's start at 0.
    assert_eq!(sticky_of(&batch, 2), Some(vec![(5, 460.0, -290.0)]));
    assert_eq!(750.0 + sticky_shift_at(460.0, -290.0, 0.0), 290.0);
}

#[test]
fn top_wins_over_bottom_on_a_sticky_view() {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(400.0))]),
    ];
    ops.extend(child_view(3, 2, 100.0, &[]));
    ops.extend(child_view(
        4,
        2,
        40.0,
        &[
            ("position", StyleValue::Str("sticky")),
            ("top", StyleValue::Number(10.0)),
            ("bottom", StyleValue::Number(20.0)),
        ],
    ));
    ops.extend(child_view(5, 2, 2000.0, &[]));
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // The top inset's range, as without the bottom inset.
    assert_eq!(sticky_of(&batch, 2), Some(vec![(4, 90.0, 2090.0)]));
}

#[test]
fn sticky_views_stick_at_an_animated_top() {
    let mut c = core();
    let mut ops = vec![
        Op::Animation(AnimationOp::CreateValue {
            node: 2,
            value: 40.0,
        }),
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(400.0))]),
    ];
    ops.extend(child_view(3, 2, 100.0, &[]));
    let mut style = Box::<Style>::default();
    let mut patch = StylePatch::default();
    patch
        .set(&mut style, "position", StyleValue::Str("sticky"))
        .unwrap();
    patch
        .set(&mut style, "height", StyleValue::Number(30.0))
        .unwrap();
    style.animated.push((AnimationProp::StickyTop, 2));
    ops.extend([
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        Op::SetStyle {
            id: 4,
            style,
            patch,
        },
        Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        },
    ]);
    ops.extend(child_view(5, 2, 1000.0, &[]));
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // It sticks from its place (the value added by the platforms), and the
    // value is the scroll view's, never the view's own binding.
    assert_eq!(sticky_of(&batch, 2), Some(vec![(4, 100.0, 1100.0)]));
    assert_eq!(sticky_offsets_of(&batch, 2), Some(vec![(4, Some(2))]));
    assert!(!batch.items.iter().any(|i| matches!(
        i,
        MountItem::AnimationBindings { id: 4, bindings } if !bindings.is_empty()
    )));
}

#[test]
fn a_resize_does_not_anchor_virtual_spacers_or_offscreen_rows() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            style_op(2, &[("height", StyleValue::Number(100.0))]),
            Op::Insert {
                parent: 1,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(3, &[("height", StyleValue::Number(120.0))]),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(
                4,
                &[
                    ("height", StyleValue::Number(1000.0)),
                    ("visibility", StyleValue::Str("hidden")),
                ],
            ),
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
                text: "Offscreen row".into(),
            },
            Op::Insert {
                parent: 5,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 5,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    c.set_scroll_offset(2, point(Points::ZERO, Points(240.0)), 0);
    c.set_resizing(true);
    apply(
        &mut c,
        vec![style_op(3, &[("height", StyleValue::Number(420.0))])],
    );
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|item| matches!(item, MountItem::ScrollBy { id: 2, .. }))
    );
}

/// Text above the viewport wrapping onto more lines moves what shows: the
/// scroll view keeps it in place through the drag and the commit after it.
#[test]
fn a_scroll_view_keeps_what_it_shows_through_a_resize() {
    let mut c = Core::new(
        WordsEngine {
            greedy: true,
            ..WordsEngine::default()
        },
        size_pt(200.0, 100.0),
    );
    // Every text measured, near the viewport or not, as a resize finds
    // them (culled content is estimated: `cull.rs`).
    c.set_content_culling(false);
    let text = |id, content, value: &str| {
        vec![
            Op::Create { id, tag: Tag::Text },
            Op::CreateText {
                id: content,
                text: value.into(),
            },
            Op::Insert {
                parent: id,
                child: content,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: id,
                before: None,
            },
        ]
    };
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: 1,
            child: 2,
            before: None,
        },
    ];
    // Far above the viewport, near it and shown.
    ops.extend(text(3, 4, "aaaaaaaaaa bbbbbbbbbb cccccccccc dddddddddd"));
    ops.extend([
        Op::Create {
            id: 5,
            tag: Tag::View,
        },
        style_op(5, &[("height", StyleValue::Number(2000.0))]),
        Op::Insert {
            parent: 2,
            child: 5,
            before: None,
        },
    ]);
    ops.extend(text(6, 7, "eeeeeeeeee ffffffffff gggggggggg hhhhhhhhhh"));
    ops.extend([
        Op::Create {
            id: 8,
            tag: Tag::View,
        },
        style_op(8, &[("height", StyleValue::Number(3000.0))]),
        Op::Insert {
            parent: 2,
            child: 8,
            before: None,
        },
    ]);
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8).unwrap().origin.y, Points(2064.0));
    c.set_scroll_offset(2, point(Points::ZERO, Points(2100.0)), 0);

    let scrolled = |batch: &MountBatch| -> f32 {
        batch
            .items
            .iter()
            .filter_map(|item| match item {
                MountItem::ScrollBy { id: 2, dy, .. } => Some(dy.0),
                _ => None,
            })
            .sum()
    };
    // The text just above wraps now, the far one waits.
    c.set_resizing(true);
    c.set_viewport(size_pt(90.0, 100.0));
    let batch = c.commit().unwrap();
    let moved = frame_of(&batch, 8).unwrap().origin.y.0 - 2064.0;
    assert_eq!(moved, 32.0);
    assert_eq!(scrolled(&batch), moved, "follows what it shows");

    // The far text catches up all at once.
    c.set_resizing(false);
    let batch = c.commit().unwrap();
    assert_eq!(scrolled(&batch), 32.0, "no jump at the end");

    // One resize, outside any burst: wider, the texts take fewer lines.
    c.set_viewport(size_pt(200.0, 100.0));
    let batch = c.commit().unwrap();
    assert_eq!(scrolled(&batch), -64.0, "a single resize too");

    // At the start of the content nothing scrolls.
    c.set_scroll_offset(2, point(Points::ZERO, Points::ZERO), 3);
    c.set_viewport(size_pt(90.0, 100.0));
    let batch = c.commit().unwrap();
    assert_eq!(scrolled(&batch), 0.0);
}

/// Newly inserted text above the viewport (within `OVERSCAN`) is held back for
/// Round 1 and realized at the end of the same commit. When its real baseline
/// or wrapped height disagrees with Round 1's estimate, Round 2 must not
/// anchor against Round 1's transient frame or emit a spurious `ScrollBy`.
#[test]
fn inserting_culled_text_in_overscan_above_viewport_does_not_scroll() {
    /// Engine whose `"x"` sample has a smaller baseline than actual multi-char
    /// text (modeling CJK/fallback glyphs whose real baseline differs from the
    /// cached single-character sample).
    struct FallbackBaselineEngine;

    impl TextEngine for FallbackBaselineEngine {
        type Prepared = AttributedText;
        fn prepare(&self, text: &AttributedText) -> Self::Prepared {
            text.clone()
        }
        fn measure(&self, prepared: &Self::Prepared, _max_width: Option<Points>) -> Size<Points> {
            let size = prepared.spans.first().map_or(14.0, |s| s.style.font_size.0);
            Size::new(
                Points(prepared.text.len() as f32 * size * 0.6),
                Points(size * 1.25),
            )
        }
        fn first_baseline(&self, prepared: &Self::Prepared, _width: Points) -> Option<Points> {
            let size = prepared.spans.first().map_or(14.0, |s| s.style.font_size.0);
            if prepared.text == "x" {
                Some(Points(size * 0.7))
            } else {
                Some(Points(size * 1.0))
            }
        }
        fn layout(&self, _: &Self::Prepared, _: Size<Points>) -> TextLayout {
            TextLayout(Arc::new(()))
        }
        fn lines(&self, _: &TextLayout) -> Vec<crate::TextLine> {
            Vec::new()
        }
    }

    let scrolled = |batch: &MountBatch| -> f32 {
        batch
            .items
            .iter()
            .filter_map(|item| match item {
                MountItem::ScrollBy { id: 2, dy, .. } => Some(dy.0),
                _ => None,
            })
            .sum()
    };

    // Part 1: recreating a Text inside an `items-baseline` row above the
    // viewport (in OVERSCAN) when real baseline differs from the `"x"` sample.
    let mut c = Core::new(FallbackBaselineEngine, size_pt(320.0, 200.0));
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            style_op(2, &[("height", StyleValue::Number(200.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "flex-row items-baseline"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            class_op(4, "text-[16px]"),
            Op::CreateText {
                id: 5,
                text: "Heading".into(),
            },
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(6, &[("height", StyleValue::Number(140.0))]),
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
            Op::Create {
                id: 7,
                tag: Tag::View,
            },
            style_op(7, &[("height", StyleValue::Number(400.0))]),
            Op::Insert {
                parent: 2,
                child: 7,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    // Scroll past row 3 (row 3 is at y=0, within OVERSCAN = 200pt above offset 150).
    c.set_scroll_offset(2, point(Points::ZERO, Points(150.0)), 0);
    c.commit();

    // Repeatedly replace a newly inserted Text inside row 3.
    for step in 0..3u32 {
        let tid = 20 + step * 2;
        let mut ops = Vec::new();
        if step > 0 {
            ops.push(Op::Remove {
                parent: 3,
                child: tid - 2,
            });
        }
        ops.extend([
            Op::Create {
                id: tid,
                tag: Tag::Text,
            },
            class_op(tid, "text-[12px]"),
            Op::CreateText {
                id: tid + 1,
                text: "Detail".into(),
            },
            Op::Insert {
                parent: tid,
                child: tid + 1,
                before: None,
            },
            Op::Insert {
                parent: 3,
                child: tid,
                before: None,
            },
        ]);
        apply(&mut c, ops);
        let batch = c.commit().unwrap();
        assert_eq!(
            scrolled(&batch),
            0.0,
            "step {step} must not emit spurious ScrollBy"
        );
    }

    // Part 2: inserting a wrapping Text in OVERSCAN above the viewport whose
    // real wrapped height differs from `estimate_text` matches culling off.
    let run_wrap = |culling: bool| -> f32 {
        let mut c = Core::new(
            WordsEngine {
                greedy: true,
                ..WordsEngine::default()
            },
            size_pt(120.0, 200.0),
        );
        c.set_content_culling(culling);
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::Scroll,
                },
                style_op(2, &[("height", StyleValue::Number(200.0))]),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                Op::Create {
                    id: 3,
                    tag: Tag::View,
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
                style_op(4, &[("height", StyleValue::Number(140.0))]),
                Op::Insert {
                    parent: 2,
                    child: 4,
                    before: None,
                },
                Op::Create {
                    id: 5,
                    tag: Tag::View,
                },
                style_op(5, &[("height", StyleValue::Number(400.0))]),
                Op::Insert {
                    parent: 2,
                    child: 5,
                    before: None,
                },
            ],
        );
        c.commit().unwrap();
        c.set_scroll_offset(2, point(Points::ZERO, Points(150.0)), 0);
        c.commit();

        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 10,
                    tag: Tag::Text,
                },
                Op::CreateText {
                    id: 11,
                    text: "aaaaaaaa bbbbbbbb cccccccc dddddddd eeeeeeee ffffffff".into(),
                },
                Op::Insert {
                    parent: 10,
                    child: 11,
                    before: None,
                },
                Op::Insert {
                    parent: 3,
                    child: 10,
                    before: None,
                },
            ],
        );
        let batch = c.commit().unwrap();
        scrolled(&batch)
    };
    assert_eq!(run_wrap(true), 0.0);
    assert_eq!(run_wrap(true), run_wrap(false));
}

/// Scrolling into a previously-committed culled Text whose real height differs
/// from its committed estimate still anchors visible content via `ScrollBy`.
#[test]
fn scrolling_to_previously_committed_culled_text_still_anchors() {
    let mut c = Core::new(
        WordsEngine {
            greedy: true,
            ..WordsEngine::default()
        },
        size_pt(100.0, 100.0),
    );
    apply(
        &mut c,
        vec![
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
            // Far below initial viewport (y = 600, beyond OVERSCAN = 100..200)
            // so id=4 stays deferred and committed at its estimated height.
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(3, &[("height", StyleValue::Number(600.0))]),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 5,
                text: "aaaaaaaa bbbbbbbb cccccccc dddddddd eeeeeeee ffffffff".into(),
            },
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(6, &[("height", StyleValue::Number(600.0))]),
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let est_y = c.measure(6).unwrap().frame.origin.y.0;

    // Jump below id=4 (within OVERSCAN above offset 720) so id=4 materializes
    // above the viewport in a later commit and anchors id=6 in place.
    c.set_scroll_offset(2, point(Points::ZERO, Points(720.0)), 0);
    let batch = c.commit().unwrap();
    let real_y = c.measure(6).unwrap().frame.origin.y.0;
    let delta = real_y - est_y;
    assert!(
        delta.abs() > 1.0,
        "expected real height to differ from estimate: {delta}"
    );
    let scrolled: f32 = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::ScrollBy { id: 2, dy, .. } => Some(dy.0),
            _ => None,
        })
        .sum();
    assert!(
        (scrolled - delta).abs() < 0.05,
        "scrolled={scrolled}, delta={delta}"
    );
}

/// When a viewport resize and a newly inserted culled Text in OVERSCAN occur
/// in the same commit, the anchor reconciles against the pre-commit frame so
/// only the true resize delta (and no residual estimation error) is scrolled.
#[test]
fn resize_with_new_culled_text_in_overscan_anchors_only_for_resize() {
    let run = |culling: bool| -> f32 {
        let mut c = Core::new(
            WordsEngine {
                greedy: true,
                ..WordsEngine::default()
            },
            size_pt(200.0, 200.0),
        );
        c.set_content_culling(culling);
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::Scroll,
                },
                style_op(2, &[("height", StyleValue::Number(200.0))]),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                Op::Create {
                    id: 3,
                    tag: Tag::Text,
                },
                Op::CreateText {
                    id: 4,
                    text: "aaaaaaaaaa bbbbbbbbbb cccccccccc dddddddddd".into(),
                },
                Op::Insert {
                    parent: 3,
                    child: 4,
                    before: None,
                },
                Op::Insert {
                    parent: 2,
                    child: 3,
                    before: None,
                },
                Op::Create {
                    id: 5,
                    tag: Tag::View,
                },
                Op::Insert {
                    parent: 2,
                    child: 5,
                    before: None,
                },
                Op::Create {
                    id: 6,
                    tag: Tag::View,
                },
                style_op(6, &[("height", StyleValue::Number(140.0))]),
                Op::Insert {
                    parent: 2,
                    child: 6,
                    before: None,
                },
                Op::Create {
                    id: 7,
                    tag: Tag::View,
                },
                style_op(7, &[("height", StyleValue::Number(600.0))]),
                Op::Insert {
                    parent: 2,
                    child: 7,
                    before: None,
                },
            ],
        );
        c.commit().unwrap();
        c.set_scroll_offset(2, point(Points::ZERO, Points(210.0)), 0);
        c.commit();

        // Same commit: shrink viewport width AND insert a new wrapping Text
        // inside id=5 (above viewport, inside OVERSCAN).
        c.set_viewport(size_pt(100.0, 200.0));
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 10,
                    tag: Tag::Text,
                },
                Op::CreateText {
                    id: 11,
                    text: "aaaaaaaa bbbbbbbb cccccccc dddddddd eeeeeeee ffffffff".into(),
                },
                Op::Insert {
                    parent: 10,
                    child: 11,
                    before: None,
                },
                Op::Insert {
                    parent: 5,
                    child: 10,
                    before: None,
                },
            ],
        );
        let batch = c.commit().unwrap();
        batch
            .items
            .iter()
            .filter_map(|item| match item {
                MountItem::ScrollBy { id: 2, dy, .. } => Some(dy.0),
                _ => None,
            })
            .sum()
    };
    let with_culling = run(true);
    let without_culling = run(false);
    assert!(
        (with_culling - without_culling).abs() < 0.05,
        "with_culling={with_culling}, without_culling={without_culling}"
    );
}

/// When an edge-pinned scroll view moves in Round 1 via `keep_edge_pins` and a
/// previously-committed placeholder settles in Round 2 of the same commit,
/// `keep_resize_anchors` applies an incremental delta to the live offset so
/// `scroll.offset.1` stays in sync with emitted `ScrollBy` and `keep_edge_pins`
/// does not double-scroll.
#[test]
fn edge_pinned_scroll_keeps_offset_in_sync_when_round_two_reconciles_anchor() {
    let mut c = Core::new(
        WordsEngine {
            greedy: true,
            ..WordsEngine::default()
        },
        size_pt(200.0, 100.0),
    );
    apply(
        &mut c,
        vec![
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
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 4,
                text: "aaaaaaaaaa bbbbbbbbbb cccccccccc dddddddddd".into(),
            },
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 2,
                child: 10,
                before: None,
            },
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            Op::Placeholder { id: 5 },
            Op::Insert {
                parent: 10,
                child: 5,
                before: None,
            },
            Op::Create {
                id: 7,
                tag: Tag::View,
            },
            style_op(7, &[("height", StyleValue::Number(200.0))]),
            Op::Insert {
                parent: 2,
                child: 7,
                before: None,
            },
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            style_op(8, &[("height", StyleValue::Number(120.0))]),
            Op::Insert {
                parent: 2,
                child: 8,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let initial_content = scroll_content_size(&batch, 2).unwrap().height.0;
    let initial_offset = initial_content - 100.0;
    // Pin scroll view 2 at its end (edge = End, target = None).
    c.set_scroll_offset(2, point(Points::ZERO, Points(initial_offset)), 0);
    c.commit();

    // Same commit:
    // 1. Narrow viewport -> triggers resize anchoring and wraps id=3 (+32pt).
    // 2. Grow bottom row id=8 (+80pt) -> keep_edge_pins advances offset in Round 1.
    // 3. Insert an 80pt rendered sibling in id=10 -> size_placeholders resizes
    //    earlier-commit placeholder id=5 (44pt -> 80pt) and triggers Round 2.
    c.set_viewport(size_pt(100.0, 100.0));
    apply(
        &mut c,
        vec![
            style_op(8, &[("height", StyleValue::Number(200.0))]),
            Op::Create {
                id: 11,
                tag: Tag::View,
            },
            style_op(11, &[("height", StyleValue::Number(80.0))]),
            Op::Insert {
                parent: 10,
                child: 11,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let final_content = scroll_content_size(&batch, 2).unwrap().height.0;
    let expected_end = final_content - 100.0;
    let scrolled: f32 = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::ScrollBy { id: 2, dy, .. } => Some(dy.0),
            _ => None,
        })
        .sum();
    let key = c.key(2).unwrap();
    let core_offset = c.nodes[key as usize].scroll.as_ref().unwrap().offset.1;
    let platform_offset = initial_offset + scrolled;
    assert!(
        (core_offset - expected_end).abs() < 0.05,
        "core_offset={core_offset}, expected_end={expected_end}"
    );
    assert!(
        (platform_offset - core_offset).abs() < 0.05,
        "platform_offset={platform_offset}, core_offset={core_offset}, scrolled={scrolled}"
    );
}

/// A scroll view with more in sight than a turn's budget: what shows is
/// made at once, the overscan around it [`pace::PACE_VIEWS`] a turn.
#[test]
fn a_scroll_view_makes_its_overscan_over_turns() {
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
    // Rows of 1: 100 in sight, 100 in the overscan, the rest far.
    for i in 0..400u32 {
        ops.extend(child_view(10 + i, 2, 1.0, &[]));
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let made = created_in(&batch);
    for i in 0..100 {
        assert!(made.contains(&(10 + i)), "row {i} shows: {made:?}");
    }
    let overscan = |made: &[NodeId]| made.iter().filter(|&&id| (110..210).contains(&id)).count();
    assert_eq!(overscan(&made), super::pace::PACE_VIEWS);
    assert!(c.has_paced_mounts());
    // The rest of the overscan, a budget a turn, nearest first.
    let mut turns = 0;
    let mut seen = made.len();
    while c.has_paced_mounts() {
        let batch = c.commit().unwrap();
        let made = created_in(&batch);
        assert!(made.len() <= super::pace::PACE_VIEWS);
        assert!(made.windows(2).all(|w| w[0] < w[1]), "{made:?}");
        seen += made.len();
        turns += 1;
        assert!(turns < 10);
    }
    // Nothing far: the window is the same as without pacing.
    assert_eq!(seen, 1 + 200);
    assert_eq!(turns, 3);
}

#[test]
fn a_hero_popped_back_into_a_scrolled_zoomed_scroll_view_starts_where_it_showed() {
    use StyleValue::Number;
    let mut c = core();
    apply_parts(
        &mut c,
        [
            tagged(2, 1, Tag::Stack, &[("flex", Number(1.0))]),
            tagged(3, 2, Tag::Screen, &[]),
            tagged(10, 3, Tag::Scroll, &placed(30.0, 10.0, 200.0, 200.0)),
            shared_view(4, 10, &placed(10.0, 20.0, 40.0, 40.0), "photo", false),
        ],
    );
    c.commit().unwrap();
    c.set_scroll_offset(10, point(px(15.0), px(25.0)), u32::MAX);
    c.set_zoom(10, 2.0);

    let batch = push_hero(&mut c, crate::ScreenAnimation::Shared);
    assert_frames_close(
        &frames_of(&batch, 6),
        &[rect(35.0, 69.0, 80.0, 80.0), rect(0.0, 44.0, 200.0, 200.0)],
    );
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 5,
            },
            Op::Release { id: 6 },
            Op::Release { id: 5 },
        ],
    );
    let batch = c.commit().unwrap();
    assert_frames_close(
        &frames_of(&batch, 4),
        &[rect(-7.5, 7.5, 100.0, 100.0), rect(10.0, 20.0, 40.0, 40.0)],
    );
}

#[test]
fn non_positive_or_non_finite_zoom_reports_are_rejected() {
    let mut c = core();
    apply(&mut c, tagged(2, ROOT_ID, Tag::Scroll, &[]));
    c.commit().unwrap();
    let key = c.key(2).unwrap();
    let zoom = |c: &Core<FakeEngine>| c.nodes[key as usize].scroll.as_deref().unwrap().zoom;
    for scale in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        c.set_zoom(2, scale);
        assert_eq!(zoom(&c), 1.0);
    }
    c.set_zoom(2, 1.5);
    assert_eq!(zoom(&c), 1.5);
    c.set_zoom(2, 0.0);
    assert_eq!(zoom(&c), 1.5);
}

#[test]
fn splice_anchor_keeps_surviving_cell_measured_position_stable_across_apply_and_commit() {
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
                prop: Prop::EstimatedItemSize(Points(50.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(40),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    c.set_scroll_offset(2, point(px(0.0), px(200.0)), 0);
    c.commit();
    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    let mut cell_id = 100u32;
    let mut tracked_cell = None;
    let mut ops = Vec::new();
    for bind in binds {
        for (slot, index) in bind.binds {
            ops.push(Op::Create {
                id: cell_id,
                tag: Tag::Cell,
            });
            ops.push(Op::SetProp {
                id: cell_id,
                prop: Prop::Slot(CellSlot::Item(slot)),
            });
            ops.push(style_op(cell_id, &[("height", StyleValue::Number(50.0))]));
            ops.push(Op::Insert {
                parent: 2,
                child: cell_id,
                before: None,
            });
            ops.push(Op::SetProp {
                id: cell_id,
                prop: Prop::CellIndex(index),
            });
            if index == 5 {
                tracked_cell = Some(cell_id);
            }
            cell_id += 1;
        }
    }
    apply(&mut c, ops);
    c.commit();
    let cell = tracked_cell.expect("item 5 mounted");

    // Item 5 is at y = 250 in content coords with scroll_y = 200 -> page y = 50.
    let before = c.measure(cell).unwrap().page.y.0;
    assert_eq!(before, 50.0);

    // Prepend 2 items above the viewport: between apply(ListDiff) and commit(),
    // cell frames have not shifted yet so measure() must stay at 50.0.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::ListDiff(Rc::new(crate::list_diff::ListDiff::splice(40, 0, 0, 2))),
        }],
    );
    assert_eq!(
        c.measure(cell).unwrap().page.y.0,
        before,
        "pre-commit measure must not shift before update_list moves cell frames"
    );

    // After commit (before platform acks ScrollBy(+100)), cell moved +100 and
    // replay_shown moved +100, so measure() still stays at 50.0.
    c.commit();
    assert_eq!(
        c.measure(cell).unwrap().page.y.0,
        before,
        "post-commit measure before platform ack must stay anchored"
    );
}

#[test]
fn outer_scroll_pending_survives_dependent_swap_and_prunes_on_ack() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            style_op(2, &[("height", StyleValue::Number(200.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::List,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::ListViewport(crate::ListViewport::Parent),
            },
            Op::SetProp {
                id: 4,
                prop: Prop::EstimatedItemSize(Points(40.0)),
            },
            Op::SetProp {
                id: 4,
                prop: Prop::Count(30),
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
        ],
    );
    c.commit();

    // Ask the parent-viewport list to scroll its outer ScrollView so pending is populated.
    apply(
        &mut c,
        vec![Op::Command {
            id: 4,
            command: Command::ScrollToIndex {
                index: 15,
                animated: false,
                automatic: false,
                view_position: crate::geometry::Percentage(0.0),
                view_offset: Points::ZERO,
            },
        }],
    );
    c.commit();
    let key2 = *c.slots.get(2).unwrap();
    let issued = c.nodes[key2 as usize].scroll.as_ref().unwrap().issued;
    assert!(
        !c.nodes[key2 as usize]
            .scroll
            .as_ref()
            .unwrap()
            .pending
            .is_empty(),
        "outer scroll 2 should have pending entry after ScrollToIndex"
    );

    // Swapping out the last dependent list for a replacement list inside the same
    // ScrollView must preserve the in-flight ScrollTo so the replacement virtualizes
    // against the pending target instead of jumping back to 0.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 4,
            },
            Op::Create {
                id: 5,
                tag: Tag::List,
            },
            Op::SetProp {
                id: 5,
                prop: Prop::ListViewport(crate::ListViewport::Parent),
            },
            Op::SetProp {
                id: 5,
                prop: Prop::EstimatedItemSize(Points(40.0)),
            },
            Op::SetProp {
                id: 5,
                prop: Prop::Count(30),
            },
            Op::Insert {
                parent: 2,
                child: 5,
                before: None,
            },
        ],
    );
    c.commit();
    assert!(
        !c.nodes[key2 as usize]
            .scroll
            .as_ref()
            .unwrap()
            .pending
            .is_empty(),
        "swapping dependent list must preserve in-flight ScrollTo in pending"
    );
    let key5 = *c.slots.get(5).unwrap();
    assert!(
        c.nodes[key5 as usize].list.as_ref().unwrap().offset >= 500.0,
        "replacement list should virtualize against preserved in-flight ScrollTo target"
    );

    // Detaching the last dependent list leaves pending until the platform acks it;
    // once set_scroll_offset reports `applied == issued`, pending is pruned even with
    // zero dependents so stale entries cannot linger.
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 5,
        }],
    );
    c.commit();
    assert!(
        c.nodes[key2 as usize]
            .scroll
            .as_ref()
            .unwrap()
            .dependents
            .is_empty()
    );
    c.set_scroll_offset(2, point(px(0.0), px(600.0)), issued);
    assert!(
        c.nodes[key2 as usize]
            .scroll
            .as_ref()
            .unwrap()
            .pending
            .is_empty(),
        "acking set_scroll_offset after last dependent detaches must prune scroll.pending"
    );
}

#[test]
fn outer_scroll_mount_order_matches_issued_sequence_with_combined_to_and_by() {
    // 1. Plain ScrollView with a parent-viewport list: when both an instant/animated
    //    ScrollTo and a negative splice ScrollBy land in the same commit, mount order
    //    always matches issued sequence numbers and plain ScrollView targets clamp.
    let setup = |animated: bool, to_y: f32| {
        let mut c = core();
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::Scroll,
                },
                style_op(2, &[("height", StyleValue::Number(200.0))]),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                Op::Create {
                    id: 4,
                    tag: Tag::List,
                },
                Op::SetProp {
                    id: 4,
                    prop: Prop::ListViewport(crate::ListViewport::Parent),
                },
                Op::SetProp {
                    id: 4,
                    prop: Prop::EstimatedItemSize(Points(40.0)),
                },
                Op::SetProp {
                    id: 4,
                    prop: Prop::Count(30),
                },
                Op::Insert {
                    parent: 2,
                    child: 4,
                    before: None,
                },
            ],
        );
        c.commit();
        // Scroll down so removing items at index 0 triggers a negative reading anchor.
        c.set_scroll_offset(2, point(px(0.0), px(400.0)), 0);
        c.commit();

        // Issue a scroll-to first, then shrink items above the viewport in the same commit
        // (via ask_outer ordering: to first, then by < 0).
        let key2 = *c.slots.get(2).unwrap();
        c.ask_outer(key2, Some((to_y, animated)), 0.0);
        c.ask_outer(key2, None, -120.0);
        // Also shrink list 4 so ScrollContent shrinks in the same batch.
        apply(
            &mut c,
            vec![Op::SetProp {
                id: 4,
                prop: Prop::ListDiff(Rc::new(crate::list_diff::ListDiff::splice(30, 0, 3, 0))),
            }],
        );
        let batch = c.commit().unwrap();
        (c, key2, batch)
    };

    // 1a. Instant ScrollTo(40.0) + negative by (-120.0) with no inset clamps to 0.0
    // consistently across Asked::shown, mounted Command::ScrollTo, pending replay, and measure().
    let (mut c_inst, key2_inst, batch_inst) = {
        let mut c = core();
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::Scroll,
                },
                style_op(2, &[("height", StyleValue::Number(200.0))]),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                Op::Create {
                    id: 4,
                    tag: Tag::List,
                },
                Op::SetProp {
                    id: 4,
                    prop: Prop::ListViewport(crate::ListViewport::Parent),
                },
                Op::SetProp {
                    id: 4,
                    prop: Prop::EstimatedItemSize(Points(40.0)),
                },
                Op::SetProp {
                    id: 4,
                    prop: Prop::Count(30),
                },
                Op::Insert {
                    parent: 2,
                    child: 4,
                    before: None,
                },
            ],
        );
        c.commit();
        c.set_scroll_offset(2, point(px(0.0), px(400.0)), 0);
        c.commit();
        let key2 = *c.slots.get(2).unwrap();
        c.ask_outer(key2, Some((40.0, false)), 0.0);
        c.ask_outer(key2, None, -120.0);
        let pre_commit_y = c.measure(4).unwrap().page.y.0;
        assert_eq!(
            pre_commit_y, 0.0,
            "pre-commit Asked::shown must clamp 40 - 120 to 0.0 (child at content y=0 measures at 0.0)"
        );
        let batch = c.commit().unwrap();
        let post_commit_y = c.measure(4).unwrap().page.y.0;
        assert_eq!(
            post_commit_y, 0.0,
            "post-commit pending replay must match mounted clamped offset 0.0"
        );
        (c, key2, batch)
    };
    let inst_items: Vec<_> = batch_inst
        .items
        .iter()
        .filter(|m| {
            matches!(
                m,
                MountItem::ScrollBy { id: 2, .. }
                    | MountItem::Command {
                        id: 2,
                        command: Command::ScrollTo { .. }
                    }
            )
        })
        .collect();
    assert_eq!(inst_items.len(), 1, "instant to absorbs by: {inst_items:?}");
    assert!(
        matches!(
            inst_items[0],
            MountItem::Command {
                id: 2,
                command: Command::ScrollTo {
                    y,
                    animated: false,
                    ..
                }
            } if y.0 == 0.0
        ),
        "expected clamped ScrollTo(0.0): {inst_items:?}"
    );
    assert_eq!(
        c_inst.nodes[key2_inst as usize]
            .scroll
            .as_ref()
            .unwrap()
            .pending,
        vec![(
            1,
            list::PendingScroll::To {
                offset: 0.0,
                animated: false,
            }
        )]
    );
    let _ = &mut c_inst;

    // 1b. Outer ScrollView with declared 30pt leading inset: a parent-viewport list
    // starting at 0 issuing ScrollTo(-30.0) resolves and mounts -30.0 (not 0.0) and
    // measures child 4 at page y = 30.0.
    {
        let mut c = core();
        let insets = crate::geometry::Edges {
            top: px(30.0),
            right: Points::ZERO,
            bottom: Points::ZERO,
            left: Points::ZERO,
        };
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::Scroll,
                },
                style_op(2, &[("height", StyleValue::Number(200.0))]),
                Op::SetProp {
                    id: 2,
                    prop: Prop::Scroll(crate::ops::ScrollProp::ContentInset(insets)),
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                Op::Create {
                    id: 4,
                    tag: Tag::List,
                },
                Op::SetProp {
                    id: 4,
                    prop: Prop::ListViewport(crate::ListViewport::Parent),
                },
                Op::SetProp {
                    id: 4,
                    prop: Prop::EstimatedItemSize(Points(40.0)),
                },
                Op::SetProp {
                    id: 4,
                    prop: Prop::Count(30),
                },
                Op::Insert {
                    parent: 2,
                    child: 4,
                    before: None,
                },
            ],
        );
        c.commit();
        apply(
            &mut c,
            vec![Op::Command {
                id: 4,
                command: Command::ScrollTo {
                    x: Points::ZERO,
                    y: Points(-30.0),
                    animated: false,
                },
            }],
        );
        let batch = c.commit().unwrap();
        let sent: Vec<f32> = batch
            .items
            .iter()
            .filter_map(|m| match m {
                MountItem::Command {
                    id: 2,
                    command:
                        Command::ScrollTo {
                            y, animated: false, ..
                        },
                } => Some(y.0),
                _ => None,
            })
            .collect();
        assert_eq!(
            sent,
            vec![-30.0],
            "outer leading inset must allow list-generated ScrollTo(-30.0)"
        );
        let key2 = *c.slots.get(2).unwrap();
        assert_eq!(
            c.nodes[key2 as usize].scroll.as_ref().unwrap().pending,
            vec![(
                1,
                list::PendingScroll::To {
                    offset: -30.0,
                    animated: false,
                }
            )]
        );
        assert_eq!(
            c.measure(4).unwrap().page.y.0,
            30.0,
            "child at content y=0 with outer scroll offset -30.0 must measure at page y=30.0"
        );
    }

    // Animated ScrollTo(500.0) + negative by emits ScrollBy BEFORE ScrollContent and
    // animated ScrollTo AFTER ScrollBy, matching pending sequence [By, To(animated: true)].
    let (c_anim, key2_anim, batch_anim) = setup(true, 500.0);
    let scroll_by_pos = batch_anim
        .items
        .iter()
        .position(|m| matches!(m, MountItem::ScrollBy { id: 2, dy, .. } if dy.0 < 0.0))
        .expect("animated case emits ScrollBy");
    let scroll_to_pos = batch_anim
        .items
        .iter()
        .position(|m| {
            matches!(
                m,
                MountItem::Command {
                    id: 2,
                    command: Command::ScrollTo { animated: true, .. }
                }
            )
        })
        .expect("animated case emits animated ScrollTo");
    assert!(
        scroll_by_pos < scroll_to_pos,
        "ScrollBy ({scroll_by_pos}) must precede animated ScrollTo ({scroll_to_pos})"
    );
    let pending = &c_anim.nodes[key2_anim as usize]
        .scroll
        .as_ref()
        .unwrap()
        .pending;
    assert_eq!(pending.len(), 2, "expected [By, To], got {pending:?}");
    assert!(matches!(pending[0], (1, list::PendingScroll::By(dy)) if dy < 0.0));
    assert!(matches!(
        pending[1],
        (2, list::PendingScroll::To { animated: true, .. })
    ));

    // 1c. Outer List (instead of plain ScrollView): instant ScrollTo(40.0) + negative
    //     by (-120.0) with no inset clamps BOTH the mounted ScrollTo AND own.offset /
    //     measured reading position to 0.0 before any native ack.
    {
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
                    prop: Prop::Count(30),
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        );
        c.commit();
        c.set_scroll_offset(2, point(px(0.0), px(400.0)), 0);
        c.commit();
        let key2 = *c.slots.get(2).unwrap();
        c.ask_outer(key2, Some((40.0, false)), 0.0);
        c.ask_outer(key2, None, -120.0);
        assert_eq!(
            c.nodes[key2 as usize].list.as_ref().unwrap().offset,
            0.0,
            "outer list logical offset must clamp 40 - 120 to 0.0 immediately"
        );
        let batch = c.commit().unwrap();
        let sent: Vec<f32> = batch
            .items
            .iter()
            .filter_map(|m| match m {
                MountItem::Command {
                    id: 2,
                    command:
                        Command::ScrollTo {
                            y, animated: false, ..
                        },
                } => Some(y.0),
                _ => None,
            })
            .collect();
        assert_eq!(sent, vec![0.0]);
        assert_eq!(
            c.nodes[key2 as usize].list.as_ref().unwrap().offset,
            0.0,
            "outer list logical offset after commit (pre-ack) must stay 0.0"
        );
        let pos = c.list_scroll_position(2).unwrap();
        assert_eq!(
            (pos.index, pos.offset.0),
            (0, 0.0),
            "outer list list_scroll_position before native ack must be (0, 0.0)"
        );
    }

    // 1d. Outer List (200pt) hosting one cell with a ListViewport::Parent inner list:
    //     truncating the inner list from 30*40 (1200pt) to 10*40 (400pt) and requesting
    //     instant ScrollTo(800) in the same commit must reconcile BOTH the mounted command
    //     and pre-ack reading position / logical offset to the shrunk max (200.0).
    {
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
                    prop: Prop::Count(1),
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
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 50,
                    tag: Tag::Cell,
                },
                Op::SetProp {
                    id: 50,
                    prop: Prop::Slot(CellSlot::Item(0)),
                },
                Op::Insert {
                    parent: 2,
                    child: 50,
                    before: None,
                },
                Op::Create {
                    id: 4,
                    tag: Tag::List,
                },
                Op::SetProp {
                    id: 4,
                    prop: Prop::ListViewport(crate::ListViewport::Parent),
                },
                Op::SetProp {
                    id: 4,
                    prop: Prop::EstimatedItemSize(Points(40.0)),
                },
                Op::SetProp {
                    id: 4,
                    prop: Prop::Count(30),
                },
                Op::Insert {
                    parent: 50,
                    child: 4,
                    before: None,
                },
                Op::SetProp {
                    id: 50,
                    prop: Prop::CellIndex(0),
                },
            ],
        );
        c.commit();

        // Same commit: truncate inner list from 30 -> 10 rows (shrinking outer max 1000 -> 200)
        // and request instant ScrollTo(800) on the inner list.
        apply(
            &mut c,
            vec![
                Op::SetProp {
                    id: 4,
                    prop: Prop::Count(10),
                },
                Op::Command {
                    id: 4,
                    command: Command::ScrollTo {
                        x: Points::ZERO,
                        y: Points(800.0),
                        animated: false,
                    },
                },
            ],
        );
        let batch = c.commit().unwrap();
        let sent: Vec<f32> = batch
            .items
            .iter()
            .filter_map(|m| match m {
                MountItem::Command {
                    id: 2,
                    command:
                        Command::ScrollTo {
                            y, animated: false, ..
                        },
                } => Some(y.0),
                _ => None,
            })
            .collect();
        assert_eq!(
            sent,
            vec![200.0],
            "outer List ScrollTo must clamp against shrunk inner-list bounds (200.0)"
        );
        let key2 = *c.slots.get(2).unwrap();
        assert_eq!(
            c.nodes[key2 as usize].list.as_ref().unwrap().offset,
            200.0,
            "outer List logical offset must reconcile to 200.0 before native ack"
        );
        let pos = c.list_scroll_position(2).unwrap();
        assert_eq!(
            (pos.index, pos.offset.0),
            (0, 200.0),
            "outer List reading position must match mounted 200.0 before native ack"
        );
    }

    // 2. Outer List with a nested ListViewport::Parent list: when outer List emits
    //    Command::ScrollTo in the same commit that the nested list shrinks (asking
    //    ScrollBy < 0), send_outer_scrolls must NOT insert ScrollBy before ScrollTo.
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
                prop: Prop::Count(1),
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
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 50,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: 50,
                prop: Prop::Slot(CellSlot::Item(0)),
            },
            Op::Insert {
                parent: 2,
                child: 50,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::List,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::ListViewport(crate::ListViewport::Parent),
            },
            Op::SetProp {
                id: 4,
                prop: Prop::EstimatedItemSize(Points(40.0)),
            },
            Op::SetProp {
                id: 4,
                prop: Prop::Count(40),
            },
            Op::Insert {
                parent: 50,
                child: 4,
                before: None,
            },
            Op::SetProp {
                id: 50,
                prop: Prop::CellIndex(0),
            },
        ],
    );
    c.commit();
    // Scroll outer list down to 400 so inner list shrink above viewport asks negative ScrollBy.
    c.set_scroll_offset(2, point(px(0.0), px(400.0)), 0);
    c.commit();

    // Same commit: outer list gets Command::ScrollTo while inner list shrinks above viewport.
    apply(
        &mut c,
        vec![
            Op::Command {
                id: 2,
                command: Command::ScrollTo {
                    x: Points::ZERO,
                    y: Points(300.0),
                    animated: false,
                },
            },
            Op::SetProp {
                id: 4,
                prop: Prop::ListDiff(Rc::new(crate::list_diff::ListDiff::splice(40, 0, 3, 0))),
            },
        ],
    );
    let batch = c.commit().unwrap();
    let scroll_to_idx = batch
        .items
        .iter()
        .position(|m| {
            matches!(
                m,
                MountItem::Command {
                    id: 2,
                    command: Command::ScrollTo { .. }
                }
            )
        })
        .expect("outer list ScrollTo emitted");
    if let Some(scroll_by_idx) = batch
        .items
        .iter()
        .position(|m| matches!(m, MountItem::ScrollBy { id: 2, .. }))
    {
        assert!(
            scroll_to_idx < scroll_by_idx,
            "nested ScrollBy ({scroll_by_idx}) overtook outer Command::ScrollTo ({scroll_to_idx}): {:?}",
            batch.items
        );
    }
}

/// `cargo test --release -p nsh-core bench_boundary_relayout_in_scroll_and_flex -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_boundary_relayout_in_scroll_and_flex() {
    use StyleValue::{Number, Str};

    let mut c = Core::new(crate::ApproxTextEngine, size_pt(1280.0, 800.0));
    c.set_tokens(crate::element::tokens::sample());

    // Dashboard shell: Sidebar (240px, 50 nav items) + flex-1 MainCol
    // (fixed TopBar with 4 KPI cards + flex-1 ScrollView with 3,000 rows).
    let mut ops = Vec::with_capacity(30_000);
    ops.extend(styled_view(
        2,
        ROOT_ID,
        &[("flexDirection", Str("row")), ("flex", Number(1.0))],
    ));
    ops.extend(styled_view(3, 2, &[("width", Number(240.0))]));
    let mut next_id: NodeId = 10;
    let mut sidebar_raw = 0;
    for i in 0..50u32 {
        let item = next_id;
        let txt = next_id + 1;
        let raw = next_id + 2;
        next_id += 3;
        if i == 25 {
            sidebar_raw = raw;
        }
        ops.extend(styled_view(
            item,
            3,
            &[
                ("height", Number(36.0)),
                ("paddingHorizontal", Number(12.0)),
            ],
        ));
        ops.extend([
            Op::Create {
                id: txt,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: raw,
                text: format!("Nav Item #{i}"),
            },
            Op::Insert {
                parent: txt,
                child: raw,
                before: None,
            },
            Op::Insert {
                parent: item,
                child: txt,
                before: None,
            },
        ]);
    }

    ops.extend(styled_view(
        4,
        2,
        &[("flex", Number(1.0)), ("minWidth", Number(0.0))],
    ));
    ops.extend(styled_view(
        5,
        4,
        &[
            ("flexDirection", Str("row")),
            ("height", Number(56.0)),
            ("gap", Number(8.0)),
            ("padding", Number(8.0)),
        ],
    ));
    let mut kpi_raw = 0;
    for i in 0..4u32 {
        let card = next_id;
        let txt = next_id + 1;
        let raw = next_id + 2;
        next_id += 3;
        if i == 1 {
            kpi_raw = raw;
        }
        ops.extend(styled_view(
            card,
            5,
            &[
                ("width", Number(160.0)),
                ("height", Number(40.0)),
                ("flexShrink", Number(1.0)),
                ("overflow", Str("hidden")),
            ],
        ));
        ops.extend([
            Op::Create {
                id: txt,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: raw,
                text: format!("KPI #{i}: 100"),
            },
            Op::Insert {
                parent: txt,
                child: raw,
                before: None,
            },
            Op::Insert {
                parent: card,
                child: txt,
                before: None,
            },
        ]);
    }

    ops.push(Op::Create {
        id: 6,
        tag: Tag::Scroll,
    });
    ops.push(style_op(
        6,
        &[("flex", Number(1.0)), ("minHeight", Number(0.0))],
    ));
    ops.push(Op::Insert {
        parent: 4,
        child: 6,
        before: None,
    });

    let mut row_badge_raw = 0;
    let mut row_title_raw = 0;
    for i in 0..3_000u32 {
        let row = next_id;
        let avatar = next_id + 1;
        let col = next_id + 2;
        let title = next_id + 3;
        let title_raw = next_id + 4;
        let badge = next_id + 5;
        let badge_txt = next_id + 6;
        let badge_raw = next_id + 7;
        next_id += 8;
        if i == 1_500 {
            row_title_raw = title_raw;
            row_badge_raw = badge_raw;
        }
        ops.extend(styled_view(
            row,
            6,
            &[
                ("flexDirection", Str("row")),
                ("height", Number(44.0)),
                ("alignItems", Str("center")),
                ("gap", Number(8.0)),
                ("paddingHorizontal", Number(12.0)),
            ],
        ));
        ops.extend(styled_view(
            avatar,
            row,
            &[("width", Number(32.0)), ("height", Number(32.0))],
        ));
        ops.extend(styled_view(
            col,
            row,
            &[("flex", Number(1.0)), ("minWidth", Number(0.0))],
        ));
        ops.extend([
            Op::Create {
                id: title,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: title_raw,
                text: format!("Row #{i} title"),
            },
            Op::Insert {
                parent: title,
                child: title_raw,
                before: None,
            },
            Op::Insert {
                parent: col,
                child: title,
                before: None,
            },
        ]);
        ops.extend(styled_view(
            badge,
            row,
            &[
                ("width", Number(72.0)),
                ("height", Number(24.0)),
                ("flexShrink", Number(1.0)),
                ("overflow", Str("hidden")),
            ],
        ));
        ops.extend([
            Op::Create {
                id: badge_txt,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: badge_raw,
                text: "ACTIVE".into(),
            },
            Op::Insert {
                parent: badge_txt,
                child: badge_raw,
                before: None,
            },
            Op::Insert {
                parent: badge,
                child: badge_txt,
                before: None,
            },
        ]);
    }

    apply(&mut c, ops);
    c.commit();

    let commits = 1_000u32;
    for (name, target_raw) in [
        ("scroll_row_badge", row_badge_raw),
        ("scroll_row_flex1_title", row_title_raw),
        ("topbar_kpi_card", kpi_raw),
        ("sidebar_nav_item", sidebar_raw),
    ] {
        c.layout.computed = 0;
        let start = std::time::Instant::now();
        for i in 0..commits {
            // Alternate text lengths so `measures_as_before` does not short-circuit
            // and the layout boundary path is exercised on every single commit.
            let text = if i % 2 == 0 {
                format!("V{i}")
            } else {
                format!("LongerValue_{i}_updated")
            };
            c.apply(Op::SetText {
                id: target_raw,
                text,
            })
            .unwrap();
            c.commit();
        }
        let elapsed = start.elapsed();
        let total_ms = elapsed.as_secs_f64() * 1e3;
        let us_per = elapsed.as_secs_f64() * 1e6 / commits as f64;
        let layouts_per = c.layout.computed as f64 / commits as f64;
        eprintln!(
            "bench_boundary_relayout/{name}: {total_ms:.2} ms total, {us_per:.2} us/commit, {layouts_per:.2} layouts/commit ({} total)",
            c.layout.computed
        );
    }
}

#[test]
fn an_apps_scroll_to_releases_the_edge_pin() {
    let (mut c, last) = pinned_at_end();
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: Points::ZERO,
            y: Points::ZERO,
            animated: false,
        },
    })
    .unwrap();
    c.commit();
    c.apply(style_op(last, &[("height", StyleValue::Number(300.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ScrollBy { id: 2, .. })),
        "the app's scroll holds"
    );
}

#[test]
fn scroll_event_throttle_sanitizes_non_finite_and_non_positive_values() {
    for ms in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.0, -50.0, 0.0] {
        assert_eq!(scroll_throttle_after_prop(ms), 0.0, "ms={ms}");
    }
    // Finite positive values keep their exact length: how far one reaches
    // is the engine's clock's to decide, not a cap of the prop's.
    for ms in [16.0, 1e22, 3.4e38] {
        assert_eq!(scroll_throttle_after_prop(ms), ms, "ms={ms}");
    }
}

#[test]
fn end_following_lists_mount_the_scroll_lifecycle_for_themselves() {
    use EventKind::{MomentumStart, ScrollDragEnd, ScrollDragStart, ScrollEnd};
    let all = [ScrollDragStart, ScrollDragEnd, MomentumStart, ScrollEnd];
    let events = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Events { id: 2, events } => Some(*events),
            _ => None,
        })
    };
    // A plain list mounts no event mask at all.
    let mut c = core();
    estimated_list(&mut c);
    let batch = c.commit().unwrap();
    assert_eq!(events(&batch), None);
    // `maintainVisibleContentPosition` turns the internal watch on; the
    // JS listeners' mask is unchanged, these bits are the list's own.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::FollowEnd(Some(px(80.0)), false),
        }],
    );
    let batch = c.commit().unwrap();
    let mask = events(&batch).expect("the watch mounts its events");
    assert!(all.iter().all(|e| mask.contains(*e)), "{mask:?}");
    // Off again: the mask drops them.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::FollowEnd(None, false),
        }],
    );
    let batch = c.commit().unwrap();
    let mask = events(&batch).expect("a mask without the watch");
    assert!(all.iter().all(|e| !mask.contains(*e)), "{mask:?}");
    // `alignment="bottom"` watches too; `inverted` turns it back off.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::ListAlignment(crate::ListAlignment::Bottom),
        }],
    );
    let batch = c.commit().unwrap();
    let mask = events(&batch).expect("bottom alignment mounts its events");
    assert!(all.iter().all(|e| mask.contains(*e)), "{mask:?}");
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Inverted(true),
        }],
    );
    let batch = c.commit().unwrap();
    let mask = events(&batch).expect("a mask without the watch");
    assert!(all.iter().all(|e| !mask.contains(*e)), "{mask:?}");
    // A list created already following its end mounts them at once.
    let mut c = core();
    estimated_list(&mut c);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::FollowEnd(Some(px(80.0)), false),
        }],
    );
    let batch = c.commit().unwrap();
    let mask = events(&batch).expect("the first batch mounts its events");
    assert!(all.iter().all(|e| mask.contains(*e)), "{mask:?}");
}

#[test]
fn a_parent_viewport_list_in_overscan_anchors_only_once() {
    use crate::prelude::*;

    #[component]
    fn Transcript() -> impl IntoElement {
        list(30, move |at| {
            view().child(dynamic(move || {
                if at.index() == 12 {
                    view()
                        .child(view().h(px(30.0)))
                        .child(
                            list(1, |_| view().h(px(300.0)))
                                .estimated_item_size(px(50.0))
                                .viewport(crate::ListViewport::Parent),
                        )
                        .into_element()
                } else {
                    view().h(px(80.0)).into_element()
                }
            }))
        })
        .estimated_item_size(px(80.0))
        .h(px(400.0))
    }

    let mut c = core();
    let (id, first) = mount_outer_list::<Transcript>(&mut c);
    let mut platform = ScrollingPlatform::default();
    platform.apply(&first, id, 400.0);
    platform.y = 2000.0;
    let mut shifts = Vec::new();
    let mut corrections = 0;
    // A double correction recycles row 12 and traps the next upward steps.
    for _ in 0..64 {
        let y = platform.y;
        c.set_scroll_offset(id, point(px(0.0), px(y)), platform.applied);
        if let Some(batch) = c.commit() {
            corrections += batch
                .items
                .iter()
                .filter(|item| {
                    matches!(item,
                        MountItem::ScrollBy { id: target, dy, .. } if *target == id && dy.0 == 250.0
                    )
                })
                .count();
            platform.apply(&batch, id, 400.0);
            if platform.y != y {
                shifts.push(platform.y - y);
            }
        }
        if platform.y == 0.0 {
            break;
        }
        platform.y = (platform.y - 48.0).max(0.0);
    }
    assert_eq!(corrections, 1);
    assert_eq!(shifts, [250.0]);
    assert_eq!(platform.y, 0.0);
}

fn mount_outer_list<R: crate::element::Component<Props = ()>>(
    c: &mut Core<FakeEngine>,
) -> (NodeId, MountBatch) {
    c.mount_root(&crate::element::Root::of::<R>());
    let first = c.commit().unwrap();
    let id = first
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Create {
                id,
                kind: ViewKind::Scroll,
            } => Some(*id),
            _ => None,
        })
        .unwrap();
    (id, first)
}

#[test]
fn a_parent_viewport_list_in_a_row_crossing_the_top_anchors_its_own_changes() {
    use crate::prelude::*;
    thread_local! {
        static HEIGHTS: Cell<Option<Signal<(f32, f32, f32)>>> = const { Cell::new(None) };
    }
    #[component]
    fn Nested() -> impl IntoElement {
        let heights = signal((50.0, 50.0, 50.0));
        HEIGHTS.set(Some(heights));
        list(20, move |at| match at.index() {
            0 => view()
                .child(view().h(px(130.0)))
                .child(
                    list(6, move |inner| {
                        view().h(move || match inner.index() {
                            0 => px(heights.get().0),
                            5 => px(heights.get().1),
                            _ => px(50.0),
                        })
                    })
                    .viewport(crate::ListViewport::Parent),
                )
                .into_element(),
            1 => view().h(move || px(heights.get().2)).into_element(),
            _ => view().h(px(50.0)).into_element(),
        })
        .h(px(400.0))
    }
    let mut c = core();
    let (id, first) = mount_outer_list::<Nested>(&mut c);
    let heights = HEIGHTS.take().unwrap();
    let mut platform = ScrollingPlatform::default();
    platform.apply(&first, id, 400.0);
    platform.y = 400.0;
    // The first correction crosses the row's old end at 430. The last
    // inner row and the next outer row are visible when they grow.
    for (sizes, end) in [((150.0, 110.0, 50.0), 500.0), ((10.0, 110.0, 90.0), 360.0)] {
        c.set_scroll_offset(id, point(px(0.0), px(platform.y)), platform.applied);
        c.commit();
        {
            let _entered = c.components.runtime.enter();
            heights.set(sizes);
        }
        platform.apply(&c.commit().unwrap(), id, 400.0);
        assert_eq!(platform.y, end);
    }
}

/// A zoomable scroll view's first `zoomScale` goes out after its behavior
/// (its zoom limits) in the same batch: the platforms make it zoomable from
/// the behavior and drop a zoom to a view that does not zoom. A view first
/// made by the culling after layout (a page of a pager whose frame layout
/// gave in this commit) got its behavior in the next round, after the
/// command.
#[test]
fn a_first_zoom_scale_follows_the_zoom_limits_of_a_page_in_a_pager() {
    use crate::ops::ScrollProp;

    let mut c = core();
    let scroll = |id, prop| Op::SetProp {
        id,
        prop: Prop::Scroll(prop),
    };
    let size = |w: f32, h: f32| {
        [
            ("width", StyleValue::Number(w)),
            ("height", StyleValue::Number(h)),
        ]
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            style_op(2, &size(390.0, 600.0)),
            Op::SetProp {
                id: 2,
                prop: Prop::Horizontal(true),
            },
            scroll(2, ScrollProp::Paging(true)),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::Scroll,
            },
            style_op(4, &size(390.0, 600.0)),
            scroll(4, ScrollProp::MinZoom(1.0 / 3.0)),
            scroll(4, ScrollProp::MaxZoom(4.0 / 3.0)),
            scroll(4, ScrollProp::Zoom(1.0 / 3.0)),
            scroll(4, ScrollProp::CenterContent(true)),
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(6, &size(936.0, 936.0)),
            Op::Insert {
                parent: 4,
                child: 6,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let order: Vec<_> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::ScrollBehavior { id: 4, .. } => Some("behavior"),
            MountItem::Command {
                id: 4,
                command: Command::ZoomTo { .. },
            } => Some("zoom"),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["behavior", "zoom"]);
}

/// `ElementRef::scroll_by` moves a scroll view through the core's own
/// anchoring: the platform gets a relative `ScrollBy` item (which keeps a
/// drag or a glide going) and never the command; the asks of one commit are
/// one scroll, counted once.
#[test]
fn a_scroll_by_command_is_one_relative_scroll_item() {
    let ask = |c: &mut Core<FakeEngine>, id: NodeId, dx: f32, dy: f32| {
        c.apply(Op::Command {
            id,
            command: Command::ScrollBy {
                x: px(dx),
                y: px(dy),
            },
        })
        .unwrap();
    };
    // Every relative scroll of the batch, whichever node it is for.
    let scrolls = |batch: &MountBatch| -> Vec<(NodeId, f32, f32)> {
        assert!(
            !batch.items.iter().any(|i| matches!(
                i,
                MountItem::Command {
                    command: Command::ScrollBy { .. },
                    ..
                }
            )),
            "the command is never mounted"
        );
        batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::ScrollBy { id, dx, dy } => Some((*id, dx.0, dy.0)),
                _ => None,
            })
            .collect()
    };
    for horizontal in [false, true] {
        let mut c = padded_scroll(horizontal, 900.0, Vec::new());
        c.commit().unwrap();
        let key = c.key(2).unwrap();
        let issued = |c: &Core<FakeEngine>| c.nodes[key as usize].scroll.as_ref().unwrap().issued;
        // Only the distance along the view's axis counts.
        let along = |v: f32| {
            if horizontal { (2, v, 0.0) } else { (2, 0.0, v) }
        };
        let start = issued(&c);
        ask(&mut c, 2, 30.0, 30.0);
        assert_eq!(scrolls(&c.commit().unwrap()), [along(30.0)]);
        assert_eq!(issued(&c), start + 1);
        // Two asks of one commit sum.
        ask(&mut c, 2, 20.0, 20.0);
        ask(&mut c, 2, -5.0, -5.0);
        assert_eq!(scrolls(&c.commit().unwrap()), [along(15.0)]);
        assert_eq!(issued(&c), start + 2);
        // A view that does not scroll has nothing to move.
        ask(&mut c, 3, 10.0, 10.0);
        let batch = c.commit();
        assert!(batch.is_none_or(|b| scrolls(&b).is_empty()));
        assert_eq!(issued(&c), start + 2);
    }
}

/// A list keeps its rows in place itself: a `ScrollBy` moves nothing there
/// and never reaches the platform.
#[test]
fn a_list_ignores_a_scroll_by_command() {
    let mut c = core();
    estimated_list(&mut c);
    c.commit();
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollBy {
            x: px(0.0),
            y: px(1000.0),
        },
    })
    .unwrap();
    let items = c.commit().map(|b| b.items).unwrap_or_default();
    assert!(!items.iter().any(|i| matches!(
        i,
        MountItem::ScrollBy { .. }
            | MountItem::Command {
                command: Command::ScrollBy { .. },
                ..
            }
    )));
    let key = c.key(2).unwrap();
    let list = c.nodes[key as usize].list.as_ref().unwrap();
    assert_eq!((list.offset, list.settled()), (0.0, true));
}

/// The relative and the absolute scrolls an app asks of one view in one
/// commit reach the platform in the order it asked them: the last absolute
/// scroll wins over the relative ones before it, and the relative ones
/// after it add to it.
#[test]
fn scroll_by_and_scroll_to_of_one_commit_keep_their_order() {
    let ask = |c: &mut Core<FakeEngine>, command: Command| {
        c.apply(Op::Command { id: 2, command }).unwrap();
    };
    let by = |dy: f32| Command::ScrollBy {
        x: px(0.0),
        y: px(dy),
    };
    let to = |y: f32| Command::ScrollTo {
        x: px(0.0),
        y: px(y),
        animated: false,
    };
    // Where the view ends up when the platform applies the batch in order.
    let ends_at = |batch: &MountBatch| -> f32 {
        batch.items.iter().fold(0.0, |offset, item| match item {
            MountItem::ScrollBy { id: 2, dy, .. } => offset + dy.0,
            MountItem::Command {
                id: 2,
                command: Command::ScrollTo { y, .. },
            } => y.0,
            _ => offset,
        })
    };
    let mut c = padded_scroll(false, 900.0, Vec::new());
    c.commit().unwrap();
    ask(&mut c, by(30.0));
    ask(&mut c, to(200.0));
    assert_eq!(ends_at(&c.commit().unwrap()), 200.0);
    ask(&mut c, to(200.0));
    ask(&mut c, by(30.0));
    assert_eq!(ends_at(&c.commit().unwrap()), 230.0);
    ask(&mut c, by(10.0));
    ask(&mut c, to(100.0));
    ask(&mut c, by(-20.0));
    assert_eq!(ends_at(&c.commit().unwrap()), 80.0);
}

/// A batch without a `ScrollBy` goes out in the order it always had: the
/// scroll of a list in its parent's viewport comes last, so an app's own
/// `ScrollTo` of the view asked before it does not win over it.
#[test]
fn a_batch_without_scroll_by_sends_the_scroll_of_a_list_in_the_viewport_last() {
    let mut c = core();
    page(&mut c, 100.0, &[100]);
    c.commit();
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: px(0.0),
            y: px(200.0),
            animated: false,
        },
    })
    .unwrap();
    c.apply(Op::Command {
        id: 4,
        command: Command::ScrollToIndex {
            index: 15,
            animated: false,
            automatic: false,
            view_position: crate::geometry::Percentage(0.0),
            view_offset: px(0.0),
        },
    })
    .unwrap();
    let batch = c.commit().unwrap();
    // The header and 15 rows of 50 are above the row.
    assert_eq!(page_scrolls(&batch).last(), Some(&(true, 850.0)));
}

/// Where a scroll the core sent lands moves along with the `ScrollBy`s
/// after it: one that ends there landed, one that ends elsewhere is where
/// the user took it, and the end of a scroll before it says nothing.
#[test]
fn a_scroll_lands_where_the_scrolls_after_it_move_its_end() {
    let command = |c: &mut Core<FakeEngine>, command: Command| {
        c.apply(Op::Command { id: 2, command }).unwrap();
        c.commit();
    };
    let to = |y: f32| Command::ScrollTo {
        x: px(0.0),
        y: px(y),
        animated: true,
    };
    let by = |dy: f32| Command::ScrollBy {
        x: px(0.0),
        y: px(dy),
    };
    let at = |y: f32| crate::geometry::point(px(0.0), px(y));
    let mut c = padded_scroll(false, 900.0, Vec::new());
    c.apply(Op::Listen {
        id: 2,
        event: EventKind::ScrollEnd,
        enabled: true,
    })
    .unwrap();
    c.commit().unwrap();
    assert_eq!(c.scroll_landed(2, at(0.0)), None, "nothing was sent");

    command(&mut c, to(200.0));
    assert_eq!(c.scroll_landed(2, at(10.0)), None, "not applied yet");
    c.set_scroll_offset(2, at(0.0), 1);
    assert_eq!(c.scroll_landed(2, at(200.0)), Some(true));
    assert_eq!(c.scroll_landed(2, at(150.0)), Some(false));

    // On its way, the platform may have applied it or not.
    command(&mut c, by(30.0));
    assert_eq!(c.scroll_landed(2, at(200.0)), Some(true));
    assert_eq!(c.scroll_landed(2, at(230.0)), Some(true));
    c.set_scroll_offset(2, at(40.0), 2);
    assert_eq!(c.scroll_landed(2, at(200.0)), Some(false));
    assert_eq!(c.scroll_landed(2, at(230.0)), Some(true));

    // The next one starts over.
    command(&mut c, to(100.0));
    assert_eq!(c.scroll_landed(2, at(230.0)), None);
    c.set_scroll_offset(2, at(230.0), 3);
    assert_eq!(c.scroll_landed(2, at(230.0)), Some(false));
    assert_eq!(c.scroll_landed(2, at(100.0)), Some(true));
}
