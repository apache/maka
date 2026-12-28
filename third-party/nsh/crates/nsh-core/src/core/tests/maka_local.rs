/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use super::*;

struct ScrollRig {
    c: Core<FakeEngine>,
    list: NodeId,
    y: f32,
    applied: u32,
}

impl ScrollRig {
    fn mount<R: crate::element::Component<Props = ()>>() -> Self {
        let mut c = core();
        c.mount_root(&crate::element::Root::new::<R>(|| ()));
        let list = c
            .commit()
            .unwrap()
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Create {
                    id,
                    kind: ViewKind::Scroll,
                } => Some(*id),
                _ => None,
            })
            .expect("outer list");
        Self {
            c,
            list,
            y: 0.0,
            applied: 0,
        }
    }

    fn commit(&mut self) -> Vec<(bool, f32)> {
        let Some(batch) = self.c.commit() else {
            return Vec::new();
        };
        let mut scrolls = Vec::new();
        for item in &batch.items {
            match item {
                MountItem::ScrollBy { id, dy, .. } if *id == self.list => {
                    self.y += dy.0;
                    self.applied += 1;
                    scrolls.push((false, dy.0));
                }
                MountItem::Command {
                    id,
                    command: Command::ScrollTo { y, .. },
                } if *id == self.list => {
                    self.y = y.0;
                    self.applied += 1;
                    scrolls.push((true, y.0));
                }
                _ => {}
            }
        }
        scrolls
    }

    fn scroll_to(&mut self, y: f32) -> Vec<(bool, f32)> {
        self.y = y;
        self.c
            .set_scroll_offset(self.list, point(px(0.0), px(y)), self.applied);
        self.commit()
    }

    fn update(&mut self, f: impl FnOnce()) -> Vec<(bool, f32)> {
        {
            let _g = self.c.components.runtime.enter();
            f();
        }
        self.commit()
    }
}

#[test]
fn plain_scroll_keeps_2d_zoom_offset_and_does_not_accumulate_pending() {
    let mut s = scroll_around_view(0.0, 30.0);
    s.apply(Op::Listen {
        id: 2,
        event: EventKind::Scroll,
        enabled: true,
    })
    .unwrap();
    s.set_zoom(2, 2.0);
    s.set_scroll_offset(2, point(px(12.0), px(30.0)), 0);
    for _ in 0..100 {
        s.apply(Op::Command {
            id: 2,
            command: Command::ScrollTo {
                x: px(120.0),
                y: px(300.0),
                animated: false,
            },
        })
        .unwrap();
        s.commit();
    }
    // Plain Scroll without parent-viewport lists must neither accumulate
    // unbounded pending entries nor synthesize a hybrid (12, 300) offset.
    let scroll = s.nodes[s.key(2).unwrap() as usize].scroll.as_ref().unwrap();
    assert!(scroll.pending.is_empty());
    s.set_scroll_offset(2, point(px(12.0), px(30.0)), 0);
    let (_, offset, _, _, _) = s.scroll_listener(2).unwrap();
    assert_eq!(offset, point(px(12.0), px(30.0)));
}

#[test]
fn same_batch_scroll_by_and_scroll_to_ack_in_mount_order_with_zero_delta() {
    let mut c = core();
    estimated_list(&mut c);
    c.apply(Op::Listen {
        id: 2,
        event: EventKind::Scroll,
        enabled: true,
    })
    .unwrap();
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    c.set_scroll_offset(2, point(px(0.0), px(1500.0)), 0);
    c.commit();
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();

    // Grow a row strictly above the viewport (+40pt) and request scrollTo(1400)
    // in the same commit: mount emits ScrollBy(+40) before Command::ScrollTo(1400).
    let above = cells
        .iter()
        .copied()
        .find(|&id| c.measure(id).is_some_and(|m| m.frame.origin.y < px(1400.0)))
        .expect("bound cell above viewport");
    c.apply(style_op(above, &[("height", StyleValue::Number(90.0))]))
        .unwrap();
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: px(0.0),
            y: px(1400.0),
            animated: false,
        },
    })
    .unwrap();
    let batch = c.commit().unwrap();
    let ops: Vec<&str> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::ScrollBy { id: 2, .. } => Some("by"),
            MountItem::Command {
                id: 2,
                command: Command::ScrollTo { .. },
            } => Some("to"),
            _ => None,
        })
        .collect();
    assert_eq!(ops, ["by", "to"]);

    // Platform ACKs By(+40) first, then To(1400): neither produces bogus delta.
    let d1 = c.set_scroll_offset(2, point(px(0.0), px(1540.0)), 1);
    assert_eq!(d1.y, px(0.0));
    assert_eq!(c.scroll_listener(2).unwrap().1.y, px(1400.0));
    let d2 = c.set_scroll_offset(2, point(px(0.0), px(1400.0)), 2);
    assert_eq!(d2.y, px(0.0));
    assert_eq!(c.scroll_listener(2).unwrap().1.y, px(1400.0));

    // An own-list ScrollTo beyond max offset clamps to max so the platform's
    // clamped ACK reports zero delta instead of a spurious negative jump.
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: px(0.0),
            y: px(5000.0),
            animated: false,
        },
    })
    .unwrap();
    c.commit();
    let (_, _, content, viewport, _) = c.scroll_listener(2).unwrap();
    let max_offset = content.height - viewport.height;
    let d3 = c.set_scroll_offset(2, point(px(0.0), max_offset), 3);
    assert_eq!(d3.y, px(0.0));
    assert_eq!(c.scroll_listener(2).unwrap().1.y, max_offset);
}

#[test]
fn removing_last_parent_viewport_list_clears_outer_scroll_pending() {
    let mut c = core();
    page(&mut c, 800.0, &[20]);
    c.apply(Op::Listen {
        id: 2,
        event: EventKind::Scroll,
        enabled: true,
    })
    .unwrap();
    c.commit();
    c.set_scroll_offset(2, point(px(0.0), px(180.0)), 0);
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: px(0.0),
            y: px(180.0),
            animated: false,
        },
    })
    .unwrap();
    c.commit();
    // Unmount the only parent-viewport child list before any ACK arrives.
    c.apply(Op::Remove {
        parent: 2,
        child: 4,
    })
    .unwrap();
    c.commit();
    c.set_scroll_offset(2, point(px(0.0), px(240.0)), 1);
    assert_eq!(c.scroll_listener(2).unwrap().1.y, px(240.0));
    c.set_scroll_offset(2, point(px(0.0), px(320.0)), 1);
    assert_eq!(c.scroll_listener(2).unwrap().1.y, px(320.0));
}

fn nested_list_at_offset_350() -> (Core<FakeEngine>, NodeId, NodeId) {
    let mut c = core();
    // Outer own-list (id=2, 1 item holding inner parent-viewport list id=4) + footer (id=5).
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
                prop: Prop::EstimatedItemSize(px(1000.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(1),
            },
            Op::Listen {
                id: 2,
                event: EventKind::Scroll,
                enabled: true,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 5,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: 5,
                prop: Prop::Slot(CellSlot::Footer),
            },
            style_op(5, &[("height", StyleValue::Number(10.0))]),
            Op::Insert {
                parent: 2,
                child: 5,
                before: None,
            },
        ],
    );
    c.commit();
    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    c.take_paced_list_binds(usize::MAX, &mut binds);
    assert_eq!(binds.len(), 1);
    // Bind outer cell 3 containing inner parent-viewport list 4 (20 rows of 50pt).
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: 3,
                prop: Prop::Slot(CellSlot::Item(0)),
            },
            Op::Insert {
                parent: 2,
                child: 3,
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
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 4,
                prop: Prop::Count(20),
            },
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            Op::SetProp {
                id: 3,
                prop: Prop::CellIndex(0),
            },
        ],
    );
    c.commit();
    let (mut next_id, mut inner_cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut inner_cells, 50.0);
    c.commit();
    c.set_scroll_offset(2, point(px(0.0), px(350.0)), 0);
    c.commit();
    render_binds(&mut c, &mut next_id, &mut inner_cells, 50.0);
    c.commit();

    // Locate inner cells for rows 5 (above viewport) and 9 (in viewport).
    let cell_of = |c: &Core<FakeEngine>, target: u32| {
        c.nodes[c.key(4).unwrap() as usize]
            .list
            .as_ref()
            .unwrap()
            .slots
            .iter()
            .find_map(|s| (s.index == Some(target)).then_some(c.nodes[s.cell as usize].id))
            .expect("bound inner cell")
    };
    let row5 = cell_of(&c, 5);
    let row9 = cell_of(&c, 9);

    (c, row5, row9)
}

#[test]
fn animated_scroll_to_end_lands_at_the_resized_end_of_a_nested_list() {
    let (mut c, row5, row9) = nested_list_at_offset_350();
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: true },
    })
    .unwrap();
    let target = scrolled(&c.commit().unwrap(), 350.0);
    assert_eq!(target, 610.0);
    c.set_scroll_offset(2, point(px(0.0), px(360.0)), 1);
    c.commit();
    // Content above and inside the viewport shrinks in the same layout.
    apply(
        &mut c,
        vec![
            style_op(row5, &[("height", StyleValue::Number(20.0))]),
            style_op(row9, &[("height", StyleValue::Number(35.0))]),
        ],
    );
    // ScrollBy moves the destination of a running animation too.
    assert_eq!(scrolled(&c.commit().unwrap(), target), target - 45.0);
}

#[test]
fn nested_parent_viewport_scroll_by_does_not_overtake_outer_scroll_to() {
    let (mut c, row5, row9) = nested_list_at_offset_350();
    // Same commit: row 5 shrinks 50->20 (-30pt), row 9 grows 50->80 (+30pt),
    // footer grows 10->30 (+20pt), and outer list gets instant ScrollTo(330).
    apply(
        &mut c,
        vec![
            style_op(row5, &[("height", StyleValue::Number(20.0))]),
            style_op(row9, &[("height", StyleValue::Number(80.0))]),
            style_op(5, &[("height", StyleValue::Number(30.0))]),
            Op::Command {
                id: 2,
                command: Command::ScrollTo {
                    x: px(0.0),
                    y: px(330.0),
                    animated: false,
                },
            },
        ],
    );
    let batch = c.commit().unwrap();
    // Collect counted scrolls for outer list 2 in exact mount order.
    let ops: Vec<(bool, f32)> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Command {
                id: 2,
                command: Command::ScrollTo { y, .. },
            } => Some((true, y.0)),
            MountItem::ScrollBy { id: 2, dy, .. } if dy.0 != 0.0 => Some((false, dy.0)),
            _ => None,
        })
        .collect();
    assert_eq!(ops, [(true, 330.0), (false, -30.0)]);

    // Execute and ACK both in exact mount order with zero user input:
    // To(330) -> 330, then By(-30) -> 300; both ACKs report 300 with zero delta.
    let mut pos = 350.0f32;
    for (i, &(is_to, val)) in ops.iter().enumerate() {
        pos = if is_to { val } else { pos + val };
        let delta = c.set_scroll_offset(2, point(px(0.0), px(pos)), (i + 1) as u32);
        assert_eq!(delta.y, px(0.0), "ack #{}: pos={pos}", i + 1);
        assert_eq!(c.scroll_listener(2).unwrap().1.y, px(300.0));
    }
}

#[test]
fn font_weight_offset_shifts_text_and_input_with_clamping_and_relayout() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            // Paragraph with body (400), bold (700), and light (200) spans.
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 3,
                text: "body ".into(),
            },
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            style_op(4, &[("fontWeight", StyleValue::Str("bold"))]),
            Op::CreateText {
                id: 5,
                text: "strong ".into(),
            },
            Op::Create {
                id: 6,
                tag: Tag::Text,
            },
            style_op(6, &[("fontWeight", StyleValue::Number(200.0))]),
            Op::CreateText {
                id: 7,
                text: "light".into(),
            },
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            Op::Insert {
                parent: 6,
                child: 7,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            // Heavy heading (800) with font scaling disabled: weight offset still applies.
            Op::Create {
                id: 8,
                tag: Tag::Text,
            },
            style_op(8, &[("fontWeight", StyleValue::Number(800.0))]),
            Op::SetProp {
                id: 8,
                prop: Prop::AllowFontScaling(false),
            },
            Op::CreateText {
                id: 9,
                text: "heading".into(),
            },
            Op::Insert {
                parent: 8,
                child: 9,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 8,
                before: None,
            },
            // Input field (default weight 400).
            Op::Create {
                id: 10,
                tag: Tag::Input,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 10,
                before: None,
            },
        ],
    );
    let initial = c.commit().unwrap();
    let span_weights = |batch: &MountBatch, id: NodeId| {
        batch.items.iter().find_map(|item| match item {
            MountItem::Text { id: i, text, .. } if *i == id => Some(
                text.spans
                    .iter()
                    .map(|s| s.style.font_weight)
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
    };
    let strut_weight = |batch: &MountBatch, id: NodeId| {
        batch.items.iter().find_map(|item| match item {
            MountItem::Text { id: i, text, .. } if *i == id => {
                text.paragraph_strut.map(|s| s.font_weight)
            }
            _ => None,
        })
    };
    let input_weight = |batch: &MountBatch, id: NodeId| {
        batch.items.iter().find_map(|item| match item {
            MountItem::Input { id: i, config } if *i == id => Some(config.style.font_weight),
            _ => None,
        })
    };

    assert_eq!(span_weights(&initial, 2), Some(vec![400, 700, 200]));
    assert_eq!(span_weights(&initial, 8), Some(vec![800]));
    assert_eq!(input_weight(&initial, 10), Some(400));

    // +100 offset preserves hierarchy (body < strong < heading) and updates inputs and non-scaling text.
    c.set_font_weight_offset(100);
    let bold = c.commit().unwrap();
    assert_eq!(span_weights(&bold, 2), Some(vec![500, 800, 300]));
    assert_eq!(strut_weight(&bold, 2), Some(500));
    assert_eq!(span_weights(&bold, 8), Some(vec![900]));
    assert_eq!(input_weight(&bold, 10), Some(500));

    // Setting the same offset again is a no-op (no relayout or remount).
    c.set_font_weight_offset(100);
    assert!(c.commit().is_none());

    // Offset beyond +200 clamps to +200, and individual span weights clamp to 900.
    c.set_font_weight_offset(500);
    let max_clamped = c.commit().unwrap();
    assert_eq!(span_weights(&max_clamped, 2), Some(vec![600, 900, 400]));
    assert_eq!(
        span_weights(&max_clamped, 8),
        None,
        "heading already clamped at 900 does not remount",
    );
    assert_eq!(input_weight(&max_clamped, 10), Some(600));

    // Offset beyond -200 clamps to -200, and individual span weights clamp to 100.
    c.set_font_weight_offset(-500);
    let min_clamped = c.commit().unwrap();
    assert_eq!(span_weights(&min_clamped, 2), Some(vec![200, 500, 100]));
    assert_eq!(span_weights(&min_clamped, 8), Some(vec![600]));
    assert_eq!(input_weight(&min_clamped, 10), Some(200));

    // Resetting to 0 restores all baseline weights.
    c.set_font_weight_offset(0);
    let reset = c.commit().unwrap();
    assert_eq!(span_weights(&reset, 2), Some(vec![400, 700, 200]));
    assert_eq!(span_weights(&reset, 8), Some(vec![800]));
    assert_eq!(input_weight(&reset, 10), Some(400));

    // Extreme u16 font_weight values clamp via i32 without wrapping or overflowing i16.
    let extreme = ResolvedTextStyle {
        font_weight: u16::MAX,
        ..ResolvedTextStyle::default()
    };
    assert_eq!(super::scaled(extreme, 1.0, 200).font_weight, 900);
    assert_eq!(super::scaled(extreme, 1.0, -200).font_weight, 900);
}

#[test]
fn a_page_list_in_an_outer_list_anchors_once_above_and_across_the_viewport_top() {
    use crate::prelude::*;

    type Signals = (
        Signal<f32>,
        Signal<Vec<u32>>,
        Signal<f32>,
        Signal<f32>,
        Signal<f32>,
    );
    thread_local! {
        static SIGNALS: Cell<Option<Signals>> = const { Cell::new(None) };
    }

    #[component]
    fn Nested() -> impl IntoElement {
        let header_h = signal(50.0f32);
        let keys = signal(vec![10u32, 11, 12, 13]);
        let first_h = signal(50.0f32);
        let last_h = signal(50.0f32);
        let outer_1_h = signal(50.0f32);
        SIGNALS.set(Some((header_h, keys, first_h, last_h, outer_1_h)));

        list(20, move |at| match at.index() {
            0 => view()
                .child(view().h(px(20.0)))
                .child(
                    list(
                        move || keys.with(Vec::len),
                        move |inner| {
                            view().h(move || match keys.with(|k| k[inner.index()]) {
                                0 => px(first_h.get()),
                                13 => px(last_h.get()),
                                _ => px(50.0),
                            })
                        },
                    )
                    .keys(move || keys.get())
                    .viewport(crate::ListViewport::Parent),
                )
                .into_element(),
            1 => view().h(move || px(outer_1_h.get())).into_element(),
            _ => view().h(px(50.0)).into_element(),
        })
        .header(
            list(1, move |_| view().h(move || px(header_h.get())))
                .viewport(crate::ListViewport::Parent),
        )
        .h(px(400.0))
    }

    let mut rig = ScrollRig::mount::<Nested>();
    let (header_h, keys, first_h, last_h, outer_1_h) = SIGNALS.take().unwrap();

    // At y = 350, both Header (0..50) and item 0 (50..270) lie wholly above
    // the viewport: resizing Header (+60) and splicing 2 rows at the start of
    // item 0 (+100) each anchor once.
    assert_eq!(rig.scroll_to(350.0), []);
    assert_eq!(rig.update(|| header_h.set(110.0)), [(false, 60.0)]);
    assert_eq!(
        rig.update(|| keys.set(vec![0, 1, 10, 11, 12, 13])),
        [(false, 100.0)]
    );

    // At y = 400, item 0 (110..430) straddles the viewport top. Growing an
    // above-viewport inner row (+100, pushing offset to 500 > 430 before
    // spacer relayout) and a visible inner row (+60) anchors only +100, once.
    assert_eq!(rig.scroll_to(400.0), []);
    assert_eq!(
        rig.update(|| {
            first_h.set(150.0);
            last_h.set(110.0);
        }),
        [(false, 100.0)]
    );

    // At y = 500, item 0 (110..590) straddles 500 and item 1 (590..640) is
    // visible. Shrinking key 0 by -140 moves offset to 360 and pulls item 1
    // to 450..500 (still visible); resizing item 1 (+40) must not anchor.
    assert_eq!(rig.scroll_to(500.0), []);
    assert_eq!(
        rig.update(|| {
            first_h.set(10.0);
            outer_1_h.set(90.0);
        }),
        [(false, -140.0)]
    );
}

#[test]
fn list_motion_keeps_the_last_row_above_the_composer_through_keyboard_motion() {
    const COMPOSER: NodeId = 1000;
    const VIEWPORT: f32 = 480.0;
    const COMPOSER_HEIGHT: f32 = 44.0;
    const GAP: f32 = 8.0;

    let (mut c, last) = list_following_its_end(false);
    let frame = |c: &Core<FakeEngine>, id| c.nodes[c.key(id).unwrap() as usize].frame;
    let cover = |c: &mut Core<FakeEngine>, keyboard: f32, duration| {
        let inset = if keyboard > 0.0 { keyboard } else { 34.0 };
        c.begin_mount_turn();
        let mut environment = env_with_keyboard(keyboard, duration);
        environment.reduce_motion = duration == 0.0;
        c.set_environment(environment);
        apply(
            c,
            vec![
                Op::SetProp {
                    id: 2,
                    prop: Prop::ListContent(crate::ListContentStyle {
                        padding: EdgeInsets {
                            bottom: px(inset + COMPOSER_HEIGHT + GAP),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                },
                style_op(
                    COMPOSER,
                    &[
                        ("position", StyleValue::Str("absolute")),
                        ("bottom", StyleValue::Number(0.0)),
                        ("height", StyleValue::Number(COMPOSER_HEIGHT)),
                        (
                            "marginBottom",
                            if keyboard > 0.0 {
                                StyleValue::Str("env(keyboard-inset-height)")
                            } else {
                                StyleValue::Number(inset)
                            },
                        ),
                    ],
                ),
            ],
        );
        c.commit().unwrap()
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: COMPOSER,
                tag: Tag::View,
            },
            style_op(2, &[("height", StyleValue::Number(VIEWPORT))]),
            Op::Insert {
                parent: ROOT_ID,
                child: COMPOSER,
                before: None,
            },
        ],
    );
    let mut platform = ScrollingPlatform::default();
    platform.apply(&cover(&mut c, 0.0, 0.0), 2, VIEWPORT);
    platform.y = platform.content - VIEWPORT;
    c.set_scroll_offset(2, point(px(0.0), px(platform.y)), u32::MAX);
    c.commit();

    for (keyboard, duration) in [(350.0, 250.0), (0.0, 250.0), (350.0, 0.0), (0.0, 0.0)] {
        // Replay the platform's move: scroll offsets and the size clamp
        // apply immediately; only the keyboard-animated frames interpolate.
        let row_bottom = frame(&c, last).origin.y.0 + frame(&c, last).size.height.0;
        let composer_top = frame(&c, COMPOSER).origin.y.0;
        let (mut row_from, mut row_to) = (row_bottom, row_bottom);
        let (mut composer_from, mut composer_to) = (composer_top, composer_top);
        let batch = cover(&mut c, keyboard, duration);
        let mut animated = false;
        for item in batch.items {
            match item {
                MountItem::LayoutAnimation(a) => {
                    animated = a
                        .update
                        .is_some_and(|t| t.curve == crate::LayoutCurve::Keyboard)
                }
                MountItem::Frame { id, frame } if id == last => {
                    row_to = frame.origin.y.0 + frame.size.height.0;
                    if !animated {
                        row_from = row_to;
                    }
                }
                MountItem::Frame {
                    id: COMPOSER,
                    frame,
                } => {
                    composer_to = frame.origin.y.0;
                    if !animated {
                        composer_from = composer_to;
                    }
                }
                MountItem::ScrollBy { id: 2, dx, dy } => {
                    assert_eq!(dx, Points::ZERO);
                    platform.y += dy.0;
                }
                MountItem::ScrollContent { id: 2, size } => platform.content = size.height.0,
                _ => {}
            }
            platform.y = platform
                .y
                .clamp(0.0, (platform.content - VIEWPORT).max(0.0));
        }
        assert_eq!(composer_from != composer_to, duration > 0.0);
        for progress in [0.0, 0.24, 0.5, 1.0] {
            let row = row_from + (row_to - row_from) * progress - platform.y;
            let composer = composer_from + (composer_to - composer_from) * progress;
            assert!(
                (composer - row - GAP).abs() < 0.01,
                "keyboard {keyboard}, animation {duration} ms, progress {progress}: gap = {}",
                composer - row,
            );
        }
        c.set_scroll_offset(2, point(px(0.0), px(platform.y)), u32::MAX);
        c.commit();
    }
}

#[test]
fn source_reading_keeps_its_place_under_an_unstyled_holder() {
    let mut c = core();
    add(
        &mut c,
        2,
        Tag::List,
        ROOT_ID,
        &[("height", StyleValue::Number(100.0))],
    );
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Count(1),
        }],
    );
    c.commit();
    add(&mut c, 100, Tag::Cell, 2, &[]);
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 100,
                prop: Prop::Slot(CellSlot::Item(0)),
            },
            Op::SetProp {
                id: 100,
                prop: Prop::CellIndex(0),
            },
        ],
    );
    add(
        &mut c,
        3,
        Tag::View,
        100,
        &[("height", StyleValue::Number(40.0))],
    );
    add(&mut c, 4, Tag::View, 100, &[]);
    c.lay_out_through(c.key(4).unwrap());
    add(&mut c, 5, Tag::List, 4, &[]);
    let source_id = "session/message/body";
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 5,
                prop: Prop::ListViewport(crate::ListViewport::Parent),
            },
            Op::SetProp {
                id: 5,
                prop: Prop::Count(1),
            },
            Op::SetProp {
                id: 5,
                prop: Prop::ListSourceRows(Some(Arc::new(crate::ListSourceRows {
                    id: source_id.into(),
                    source_len: 400,
                    projection_len: 400,
                    provisional: false,
                    rows: vec![vec![0..400]].into(),
                }))),
            },
        ],
    );
    c.commit();
    add(&mut c, 101, Tag::Cell, 5, &[]);
    add(&mut c, 6, Tag::Text, 101, &[]);
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 101,
                prop: Prop::Slot(CellSlot::Item(0)),
            },
            Op::SetProp {
                id: 101,
                prop: Prop::CellIndex(0),
            },
            Op::SetProp {
                id: 6,
                prop: Prop::TextSource(Some(Arc::new(crate::TextSource::Literal {
                    id: source_id.into(),
                    offset: 0,
                }))),
            },
            Op::CreateText {
                id: 7,
                text: "R".repeat(400),
            },
            Op::Insert {
                parent: 6,
                child: 7,
                before: None,
            },
        ],
    );
    c.commit();
    c.set_scroll_offset(2, point(px(0.0), px(8.0)), u32::MAX);
    c.commit();

    c.apply(style_op(3, &[("height", StyleValue::Number(88.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|item| matches!(
        item,
        MountItem::ScrollBy { id: 2, dy, .. } if *dy == px(48.0)
    )));
}

#[test]
fn scroll_to_index_keeps_pin_until_nested_parent_list_and_provisional_projection_settle() {
    let mut c = core();
    add(
        &mut c,
        2,
        Tag::List,
        ROOT_ID,
        &[("height", StyleValue::Number(400.0))],
    );
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::Count(5),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(100.0)),
            },
        ],
    );
    c.commit();

    // Mount outer cells 0..=4. Cell 1 wraps a nested parent-viewport list whose
    // content starts unmeasured and provisional (like a TextView waiting for its
    // async parse worker while showing a literal fallback).
    for (slot, (cell_id, body_id, height)) in [
        (100, 200, Some(100.0)),
        (101, 201, None),
        (102, 202, Some(80.0)),
        (103, 203, Some(200.0)),
        (104, 204, Some(200.0)),
    ]
    .into_iter()
    .enumerate()
    {
        add(&mut c, cell_id, Tag::Cell, 2, &[]);
        apply(
            &mut c,
            vec![
                Op::SetProp {
                    id: cell_id,
                    prop: Prop::Slot(CellSlot::Item(slot as u32)),
                },
                Op::SetProp {
                    id: cell_id,
                    prop: Prop::CellIndex(slot as u32),
                },
            ],
        );
        if let Some(h) = height {
            add(
                &mut c,
                body_id,
                Tag::View,
                cell_id,
                &[("height", StyleValue::Number(h))],
            );
        } else {
            add(&mut c, body_id, Tag::List, cell_id, &[]);
            apply(
                &mut c,
                vec![
                    Op::SetProp {
                        id: body_id,
                        prop: Prop::ListViewport(crate::ListViewport::Parent),
                    },
                    Op::SetProp {
                        id: body_id,
                        prop: Prop::Count(1),
                    },
                    Op::SetProp {
                        id: body_id,
                        prop: Prop::EstimatedItemSize(px(40.0)),
                    },
                    Op::SetProp {
                        id: body_id,
                        prop: Prop::ListSourceRows(Some(Arc::new(crate::ListSourceRows {
                            id: "reply-1".into(),
                            source_len: 400,
                            projection_len: 400,
                            provisional: true,
                            rows: vec![vec![0..400]].into(),
                        }))),
                    },
                ],
            );
        }
    }
    c.commit();

    // Jump to item 2 with a 12px leading viewOffset so item 1 overlaps the top of
    // the viewport. Even though every outer cell has a current layout height, the
    // pin must stay active while item 1's nested parent list is still provisional
    // and unmeasured.
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToIndex {
            index: 2,
            animated: false,
            automatic: false,
            view_position: crate::geometry::Percentage(0.0),
            view_offset: px(12.0),
        },
    })
    .unwrap();
    c.commit();
    fn outer<M: TextEngine>(c: &Core<M>) -> &ListState {
        let key = c.key(2).unwrap();
        c.nodes[key as usize].list.as_ref().unwrap()
    }
    assert!(
        outer(&c).pinned(),
        "outer pin must stay active while nested parent list is unsettled"
    );

    // Stage 1: provisional literal row renders and expands item 1 to 300px.
    add(&mut c, 300, Tag::Cell, 201, &[]);
    add(
        &mut c,
        301,
        Tag::View,
        300,
        &[("height", StyleValue::Number(300.0))],
    );
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 300,
                prop: Prop::Slot(CellSlot::Item(0)),
            },
            Op::SetProp {
                id: 300,
                prop: Prop::CellIndex(0),
            },
        ],
    );
    c.commit();
    c.commit();
    assert_eq!(outer(&c).offset, 100.0 + 300.0 - 12.0);
    assert!(
        outer(&c).pinned(),
        "outer pin must stay active while nested ListSourceRows is provisional"
    );

    // Stage 2: async parse replaces the 1-row literal fallback with 2 parsed rows
    // (temporarily shrinking item 1 before the second row is measured, then
    // expanding to 150 + 140 = 290px).
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 201,
                prop: Prop::Count(2),
            },
            Op::SetProp {
                id: 201,
                prop: Prop::ListSourceRows(Some(Arc::new(crate::ListSourceRows {
                    id: "reply-1".into(),
                    source_len: 400,
                    projection_len: 400,
                    provisional: false,
                    rows: vec![vec![0..200], vec![200..400]].into(),
                }))),
            },
            style_op(301, &[("height", StyleValue::Number(150.0))]),
        ],
    );
    c.commit();
    c.commit();
    assert!(
        outer(&c).pinned(),
        "outer pin must stay active until all visible parsed rows are measured"
    );

    // Mount and measure the second parsed row (140px).
    add(&mut c, 302, Tag::Cell, 201, &[]);
    add(
        &mut c,
        303,
        Tag::View,
        302,
        &[("height", StyleValue::Number(140.0))],
    );
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 302,
                prop: Prop::Slot(CellSlot::Item(1)),
            },
            Op::SetProp {
                id: 302,
                prop: Prop::CellIndex(1),
            },
        ],
    );
    c.commit();
    c.commit();
    assert_eq!(outer(&c).offset, 100.0 + 290.0 - 12.0);
    assert!(
        !outer(&c).pinned(),
        "outer pin should release once nested rows and provisional state settle"
    );
}

#[test]
fn scroll_to_index_keeps_pin_when_straddling_cell_parent_list_splices_above_viewport() {
    let mut c = core();
    add(
        &mut c,
        2,
        Tag::List,
        ROOT_ID,
        &[("height", StyleValue::Number(400.0))],
    );
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::Count(5),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(100.0)),
            },
        ],
    );
    c.commit();

    // Cell 1 wraps a nested parent-viewport list plus a 40px footer below it
    // (as a message row does). When the outer list jumps to item 2 with a 12px
    // leading viewOffset, cell 1 straddles the top of the viewport via its
    // footer while the nested list itself lies wholly above the scroll offset
    // (dep.viewport_items() == None) and still binds/measures overscan cells.
    for (slot, (cell_id, body_id, height)) in [
        (100, 200, Some(100.0)),
        (101, 201, None),
        (102, 202, Some(100.0)),
        (103, 203, Some(200.0)),
        (104, 204, Some(200.0)),
    ]
    .into_iter()
    .enumerate()
    {
        add(&mut c, cell_id, Tag::Cell, 2, &[]);
        apply(
            &mut c,
            vec![
                Op::SetProp {
                    id: cell_id,
                    prop: Prop::Slot(CellSlot::Item(slot as u32)),
                },
                Op::SetProp {
                    id: cell_id,
                    prop: Prop::CellIndex(slot as u32),
                },
            ],
        );
        if let Some(h) = height {
            add(
                &mut c,
                body_id,
                Tag::View,
                cell_id,
                &[("height", StyleValue::Number(h))],
            );
        } else {
            add(&mut c, body_id, Tag::List, cell_id, &[]);
            add(
                &mut c,
                211,
                Tag::View,
                cell_id,
                &[("height", StyleValue::Number(40.0))],
            );
            apply(
                &mut c,
                vec![
                    Op::SetProp {
                        id: body_id,
                        prop: Prop::ListViewport(crate::ListViewport::Parent),
                    },
                    Op::SetProp {
                        id: body_id,
                        prop: Prop::Count(1),
                    },
                    Op::SetProp {
                        id: body_id,
                        prop: Prop::EstimatedItemSize(px(58.0)),
                    },
                    Op::SetProp {
                        id: body_id,
                        prop: Prop::ListSourceRows(Some(Arc::new(crate::ListSourceRows {
                            id: "reply-footer".into(),
                            source_len: 400,
                            projection_len: 400,
                            provisional: true,
                            rows: vec![vec![0..400]].into(),
                        }))),
                    },
                ],
            );
        }
    }
    c.commit();

    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToIndex {
            index: 2,
            animated: false,
            automatic: false,
            view_position: crate::geometry::Percentage(0.0),
            view_offset: px(12.0),
        },
    })
    .unwrap();
    c.commit();

    // Provisional 1-row fallback renders at 264px -> cell 1 is 304px (footer 40px).
    add(&mut c, 300, Tag::Cell, 201, &[]);
    add(
        &mut c,
        301,
        Tag::View,
        300,
        &[("height", StyleValue::Number(264.0))],
    );
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 300,
                prop: Prop::Slot(CellSlot::Item(0)),
            },
            Op::SetProp {
                id: 300,
                prop: Prop::CellIndex(0),
            },
        ],
    );
    c.commit();
    c.commit();

    fn outer<M: TextEngine>(c: &Core<M>) -> &ListState {
        let key = c.key(2).unwrap();
        c.nodes[key as usize].list.as_ref().unwrap()
    }
    assert_eq!(outer(&c).offset, 100.0 + 304.0 - 12.0);
    assert!(outer(&c).pinned());

    // Async parse replaces the 1-row literal with 2 parsed rows (ListSplice)
    // and clears provisional in the same commit. The nested list sits above
    // the outer scroll offset (viewport_items == None), so the outer list
    // must keep its pin across the splice temporary shrink (304 -> 156) and
    // overscan measurement (156 -> 296) instead of unpinning before dep updates.
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 201,
                prop: Prop::Splice(0, 1, 2),
            },
            Op::SetProp {
                id: 201,
                prop: Prop::ListSourceRows(Some(Arc::new(crate::ListSourceRows {
                    id: "reply-footer".into(),
                    source_len: 400,
                    projection_len: 400,
                    provisional: false,
                    rows: vec![vec![0..200], vec![200..400]].into(),
                }))),
            },
            style_op(301, &[("height", StyleValue::Number(58.0))]),
        ],
    );
    c.commit();
    assert!(
        outer(&c).pinned(),
        "outer pin must survive nested parent-list splice before overscan cells measure"
    );
    // Item 2 remains pinned at viewOffset 12 during the temporary shrink (58*2 + 40 = 156).
    assert_eq!(outer(&c).offset, 100.0 + 156.0 - 12.0);

    // Mount and measure both newly spliced overscan cells (116 + 140 = 256 -> cell 1 = 296).
    add(&mut c, 302, Tag::Cell, 201, &[]);
    add(
        &mut c,
        303,
        Tag::View,
        302,
        &[("height", StyleValue::Number(140.0))],
    );
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 300,
                prop: Prop::CellIndex(0),
            },
            style_op(301, &[("height", StyleValue::Number(116.0))]),
            Op::SetProp {
                id: 302,
                prop: Prop::Slot(CellSlot::Item(1)),
            },
            Op::SetProp {
                id: 302,
                prop: Prop::CellIndex(1),
            },
        ],
    );
    c.commit();
    c.commit();
    assert_eq!(
        outer(&c).offset,
        100.0 + 296.0 - 12.0,
        "item 2 must stay pinned at viewOffset 12 after straddling cell shrinks and re-expands"
    );
    assert!(
        !outer(&c).pinned(),
        "outer pin should release once nested overscan cells finish measuring"
    );
}

#[test]
fn source_reading_survives_delayed_cell_acknowledgment() {
    source_reading_survives_prepend_and_rich_replacement(true);
}

#[test]
fn source_reading_survives_immediate_cell_acknowledgment() {
    source_reading_survives_prepend_and_rich_replacement(false);
}

fn source_reading_survives_prepend_and_rich_replacement(delayed_ready: bool) {
    let mut c = core();
    let source = |offset| {
        Prop::TextSource(Some(Arc::new(crate::TextSource::Literal {
            id: "session/message/body".into(),
            offset,
        })))
    };
    let shift = |batch: Option<MountBatch>| -> f32 {
        batch.map_or(0.0, |batch| {
            batch
                .items
                .iter()
                .filter_map(|item| match item {
                    MountItem::ScrollBy { id: 2, dy, .. } => Some(dy.0),
                    _ => None,
                })
                .sum()
        })
    };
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
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 100,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: 100,
                prop: Prop::Slot(CellSlot::Item(0)),
            },
            Op::Insert {
                parent: 2,
                child: 100,
                before: None,
            },
            Op::Create {
                id: 10,
                tag: Tag::Text,
            },
            style_op(10, &[("display", StyleValue::Str("none"))]),
            Op::SetProp {
                id: 10,
                prop: source(2560),
            },
            Op::CreateText {
                id: 11,
                text: "R".repeat(2000),
            },
            Op::Insert {
                parent: 10,
                child: 11,
                before: None,
            },
            Op::Insert {
                parent: 100,
                child: 10,
                before: None,
            },
        ],
    );
    if !delayed_ready {
        c.apply(Op::SetProp {
            id: 100,
            prop: Prop::CellIndex(0),
        })
        .unwrap();
    }
    c.commit();
    c.apply(style_op(10, &[("display", StyleValue::Str("flex"))]))
        .unwrap();
    assert_eq!(shift(c.commit()), 0.0);
    if delayed_ready {
        c.apply(Op::SetProp {
            id: 100,
            prop: Prop::CellIndex(0),
        })
        .unwrap();
        assert_eq!(shift(c.commit()), 0.0);
    }
    c.set_scroll_offset(2, point(px(0.0), px(320.0)), 0);
    assert_eq!(shift(c.commit()), 0.0);

    let prefix = format!("{}\n", "*".repeat(1279));
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 10,
                prop: source(1280),
            },
            Op::SetText {
                id: 11,
                text: format!("{prefix}{}", "R".repeat(2000)),
            },
        ],
    );
    assert_eq!(shift(c.commit()), 512.0);

    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Splice(0, 0, 1),
    })
    .unwrap();
    c.set_scroll_offset(2, point(px(0.0), px(336.5)), 0);
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 10,
                prop: source(0),
            },
            Op::SetText {
                id: 11,
                text: format!("{prefix}{prefix}{}", "R".repeat(2000)),
            },
        ],
    );
    assert_eq!(shift(c.commit()), 562.0);
    c.set_scroll_offset(2, point(px(0.0), px(336.5)), 0);
    assert_eq!(shift(c.commit()), 0.0);

    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 100,
                child: 10,
            },
            Op::Release { id: 11 },
            Op::Release { id: 10 },
            Op::Create {
                id: 12,
                tag: Tag::View,
            },
            style_op(12, &[("height", StyleValue::Number(16.0))]),
            Op::Insert {
                parent: 100,
                child: 12,
                before: None,
            },
            Op::Create {
                id: 14,
                tag: Tag::View,
            },
            style_op(14, &[("height", StyleValue::Number(16.0))]),
            Op::Insert {
                parent: 100,
                child: 14,
                before: None,
            },
            Op::Create {
                id: 16,
                tag: Tag::Scroll,
            },
            Op::SetProp {
                id: 16,
                prop: Prop::Native(NativeProp::Scrollable(false)),
            },
            Op::Insert {
                parent: 100,
                child: 16,
                before: None,
            },
            Op::Create {
                id: 20,
                tag: Tag::Text,
            },
            Op::SetProp {
                id: 20,
                prop: source(2560),
            },
            Op::CreateText {
                id: 21,
                text: "R".repeat(2000),
            },
            Op::Insert {
                parent: 20,
                child: 21,
                before: None,
            },
            Op::Insert {
                parent: 16,
                child: 20,
                before: None,
            },
        ],
    );
    assert_eq!(shift(c.commit()), -992.0);

    c.set_viewport(size_pt(160.0, 480.0));
    assert_eq!(shift(c.commit()), 336.0);
    c.set_scroll_offset(2, point(px(0.0), px(754.0)), u32::MAX);
    assert_eq!(shift(c.commit()), 0.0);
}

#[test]
fn on_demand_reading_skips_walks_and_preserves_syntax_gap_and_committed_capture() {
    let mut c = core();
    let shift = |batch: Option<MountBatch>| -> f32 {
        batch.map_or(0.0, |batch| {
            batch
                .items
                .iter()
                .filter_map(|item| match item {
                    MountItem::ScrollBy { id: 2, dy, .. } => Some(dy.0),
                    _ => None,
                })
                .sum()
        })
    };
    let src = |id: &str, offset: u64| {
        Prop::TextSource(Some(Arc::new(crate::TextSource::Literal {
            id: id.into(),
            offset,
        })))
    };

    // Main sourced reader (2) + sourceless sidebar list (3) + external sourced text (10)
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 10,
                tag: Tag::Text,
            },
            Op::SetProp {
                id: 10,
                prop: src("outside/keep", 0),
            },
            Op::CreateText {
                id: 11,
                text: "outside".into(),
            },
            Op::Insert {
                parent: 10,
                child: 11,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 10,
                before: None,
            },
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(200.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::Count(2),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::FollowEnd(Some(px(24.0)), false),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::List,
            },
            style_op(3, &[("height", StyleValue::Number(200.0))]),
            Op::SetProp {
                id: 3,
                prop: Prop::Count(1),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
        ],
    );
    c.commit();

    // Reader cell 0 (timer), reader cell 1 (two sourced blocks A at y=50, B at y=130),
    // and sourceless sidebar cell 300.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 100,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: 100,
                prop: Prop::Slot(CellSlot::Item(0)),
            },
            Op::Insert {
                parent: 2,
                child: 100,
                before: None,
            },
            Op::Create {
                id: 101,
                tag: Tag::View,
            },
            style_op(101, &[("height", StyleValue::Number(40.0))]),
            Op::Insert {
                parent: 100,
                child: 101,
                before: None,
            },
            Op::Create {
                id: 102,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 103,
                text: "Working for 1s".into(),
            },
            Op::Insert {
                parent: 102,
                child: 103,
                before: None,
            },
            Op::Insert {
                parent: 101,
                child: 102,
                before: None,
            },
            Op::SetProp {
                id: 100,
                prop: Prop::CellIndex(0),
            },
            Op::Create {
                id: 200,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: 200,
                prop: Prop::Slot(CellSlot::Item(1)),
            },
            Op::Insert {
                parent: 2,
                child: 200,
                before: None,
            },
            Op::Create {
                id: 201,
                tag: Tag::View,
            },
            style_op(201, &[("height", StyleValue::Number(10.0))]),
            Op::Insert {
                parent: 200,
                child: 201,
                before: None,
            },
            Op::Create {
                id: 202,
                tag: Tag::Text,
            },
            Op::SetProp {
                id: 202,
                prop: src("session/msg", 0),
            },
            Op::CreateText {
                id: 203,
                text: "**bold**".into(),
            },
            Op::Insert {
                parent: 202,
                child: 203,
                before: None,
            },
            Op::Insert {
                parent: 200,
                child: 202,
                before: None,
            },
            Op::Create {
                id: 204,
                tag: Tag::View,
            },
            style_op(204, &[("height", StyleValue::Number(64.0))]),
            Op::Insert {
                parent: 200,
                child: 204,
                before: None,
            },
            Op::Create {
                id: 205,
                tag: Tag::Text,
            },
            Op::SetProp {
                id: 205,
                prop: src("session/other", 0),
            },
            Op::CreateText {
                id: 206,
                text: "second line".into(),
            },
            Op::Insert {
                parent: 205,
                child: 206,
                before: None,
            },
            Op::Insert {
                parent: 200,
                child: 205,
                before: None,
            },
            Op::Create {
                id: 207,
                tag: Tag::View,
            },
            style_op(207, &[("height", StyleValue::Number(400.0))]),
            Op::Insert {
                parent: 200,
                child: 207,
                before: None,
            },
            Op::SetProp {
                id: 200,
                prop: Prop::CellIndex(1),
            },
            Op::Create {
                id: 300,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: 300,
                prop: Prop::Slot(CellSlot::Item(0)),
            },
            Op::Insert {
                parent: 3,
                child: 300,
                before: None,
            },
            Op::Create {
                id: 301,
                tag: Tag::View,
            },
            style_op(301, &[("height", StyleValue::Number(500.0))]),
            Op::Insert {
                parent: 300,
                child: 301,
                before: None,
            },
            Op::SetProp {
                id: 300,
                prop: Prop::CellIndex(0),
            },
        ],
    );
    c.commit();

    // 1. Following end: timer updates + scrolling a sourceless sibling list do 0 walks.
    c.set_scroll_offset(2, point(px(0.0), px(340.0)), u32::MAX);
    c.commit();
    c.source_geometry_walks = 0;
    apply(
        &mut c,
        vec![Op::SetText {
            id: 103,
            text: "Working for 2s".into(),
        }],
    );
    c.commit();
    c.set_scroll_offset(3, point(px(0.0), px(60.0)), u32::MAX);
    c.commit();
    assert_eq!(c.source_geometry_walks, 0);

    // 2. Pin at "**bold**" (byte 0, y=50). Then render rich text that omits leading "**"
    // (offset=2) while shifting it down by +30: literal lookup must project forward
    // across the syntax gap instead of dropping the pin.
    c.set_scroll_offset(2, point(px(0.0), px(45.0)), u32::MAX);
    c.commit();
    assert_eq!(c.source_geometry_walks, 1);
    c.source_geometry_walks = 0;
    apply(
        &mut c,
        vec![
            style_op(201, &[("height", StyleValue::Number(40.0))]),
            Op::SetProp {
                id: 202,
                prop: src("session/msg", 2),
            },
            Op::SetText {
                id: 203,
                text: "bold".into(),
            },
        ],
    );
    assert_eq!(shift(c.commit()), 30.0);
    assert_eq!(c.source_geometry_walks, 0);

    // 3. Pre-commit ListContent padding change + scroll report must capture against
    // the committed frame (showing "second line" at y=160), not the uncommitted shifted A.
    let pad_top = |top: f32| {
        Prop::ListContent(crate::ListContentStyle {
            padding: EdgeInsets {
                top: px(top),
                ..EdgeInsets::default()
            },
            ..crate::ListContentStyle::default()
        })
    };
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: pad_top(80.0),
        }],
    );
    c.set_scroll_offset(2, point(px(0.0), px(155.0)), u32::MAX);
    assert_eq!(shift(c.commit()), 80.0);
}

#[test]
fn on_demand_reading_tracks_nested_parent_list_scroll_toggle_and_pending_splice() {
    let mut c = core();
    let shift = |batch: Option<MountBatch>| -> f32 {
        batch.map_or(0.0, |batch| {
            batch
                .items
                .iter()
                .filter_map(|item| match item {
                    MountItem::ScrollBy { id: 2, dy, .. } => Some(dy.0),
                    _ => None,
                })
                .sum()
        })
    };
    let src = |id: &str| {
        Prop::TextSource(Some(Arc::new(crate::TextSource::Literal {
            id: id.into(),
            offset: 0,
        })))
    };
    let content_pad = |top: f32, bottom: f32| {
        Prop::ListContent(crate::ListContentStyle {
            padding: EdgeInsets {
                top: px(top),
                bottom: px(bottom),
                ..EdgeInsets::default()
            },
            ..crate::ListContentStyle::default()
        })
    };

    // Outer reader (2) -> cell (100) -> disabled Scroll (110) -> parent list (120) -> cell (130)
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
            Op::SetProp {
                id: 2,
                prop: Prop::FollowEnd(Some(px(24.0)), false),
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
            Op::Create {
                id: 100,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: 100,
                prop: Prop::Slot(CellSlot::Item(0)),
            },
            Op::Insert {
                parent: 2,
                child: 100,
                before: None,
            },
            Op::Create {
                id: 110,
                tag: Tag::Scroll,
            },
            style_op(110, &[("height", StyleValue::Number(490.0))]),
            Op::SetProp {
                id: 110,
                prop: Prop::Native(NativeProp::Scrollable(false)),
            },
            Op::Insert {
                parent: 100,
                child: 110,
                before: None,
            },
            Op::SetProp {
                id: 100,
                prop: Prop::CellIndex(0),
            },
        ],
    );
    c.commit();

    apply(
        &mut c,
        vec![
            Op::Create {
                id: 120,
                tag: Tag::List,
            },
            Op::SetProp {
                id: 120,
                prop: Prop::ListViewport(crate::ListViewport::Parent),
            },
            Op::SetProp {
                id: 120,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 120,
                prop: Prop::Count(1),
            },
            Op::SetProp {
                id: 120,
                prop: content_pad(30.0, 10.0),
            },
            Op::Insert {
                parent: 110,
                child: 120,
                before: None,
            },
        ],
    );
    c.commit();

    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    let inner_slot = binds
        .iter()
        .find(|b| b.list == 120)
        .and_then(|b| b.binds.iter().find_map(|&(s, i)| (i == 0).then_some(s)))
        .expect("nested parent list should bind item 0");

    apply(
        &mut c,
        vec![
            Op::Create {
                id: 130,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: 130,
                prop: Prop::Slot(CellSlot::Item(inner_slot)),
            },
            Op::Insert {
                parent: 120,
                child: 130,
                before: None,
            },
            Op::Create {
                id: 131,
                tag: Tag::View,
            },
            style_op(131, &[("height", StyleValue::Number(30.0))]),
            Op::Insert {
                parent: 130,
                child: 131,
                before: None,
            },
            Op::Create {
                id: 132,
                tag: Tag::Text,
            },
            Op::SetProp {
                id: 132,
                prop: src("nested/msg"),
            },
            Op::CreateText {
                id: 133,
                text: "nested anchored text".into(),
            },
            Op::Insert {
                parent: 132,
                child: 133,
                before: None,
            },
            Op::Insert {
                parent: 130,
                child: 132,
                before: None,
            },
            Op::Create {
                id: 134,
                tag: Tag::View,
            },
            style_op(134, &[("height", StyleValue::Number(400.0))]),
            Op::Insert {
                parent: 130,
                child: 134,
                before: None,
            },
        ],
    );
    c.commit();
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 130,
            prop: Prop::CellIndex(0),
        }],
    );
    c.commit();

    // Establish reading pin.
    c.set_scroll_offset(2, point(px(0.0), px(40.0)), u32::MAX);
    assert_eq!(shift(c.commit()), 0.0);

    // 1. Constant-height contentStyle padding + internal reflow on nested parent list.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 120,
            prop: content_pad(10.0, 30.0),
        }],
    );
    assert_eq!(shift(c.commit()), -20.0);
    apply(
        &mut c,
        vec![
            style_op(131, &[("height", StyleValue::Number(45.0))]),
            style_op(134, &[("height", StyleValue::Number(385.0))]),
        ],
    );
    assert_eq!(shift(c.commit()), 15.0);

    // 2. Enabling scrollable on nested vertical Scroll without layout change must drop
    // the outer reader's pin immediately.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 110,
            prop: Prop::Native(NativeProp::Scrollable(true)),
        }],
    );
    assert_eq!(shift(c.commit()), 0.0);
    let k2 = c.key(2).unwrap();
    assert!(
        c.nodes[k2 as usize]
            .list
            .as_ref()
            .unwrap()
            .reading_point()
            .is_none(),
        "enabling nested vertical Scroll must close outer reader pin"
    );
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 110,
            prop: Prop::Native(NativeProp::Scrollable(false)),
        }],
    );
    c.commit();

    // 3. Inverted toggle clears reading pin so intervening reflow does not snap on return.
    c.set_scroll_offset(2, point(px(0.0), px(40.0)), u32::MAX);
    c.commit();
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::Inverted(true),
            },
            style_op(131, &[("height", StyleValue::Number(75.0))]),
            style_op(134, &[("height", StyleValue::Number(355.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::Inverted(false),
            },
        ],
    );
    assert_eq!(shift(c.commit()), 0.0);

    // 4. Collapsing the outer viewport to zero and restoring it reclaims the nested
    // parent list's ready slot and re-establishes the outer reading pin in the same commit.
    apply(
        &mut c,
        vec![style_op(2, &[("height", StyleValue::Number(0.0))])],
    );
    c.commit();
    apply(
        &mut c,
        vec![style_op(2, &[("height", StyleValue::Number(200.0))])],
    );
    c.commit();
    assert!(
        c.nodes[k2 as usize]
            .list
            .as_ref()
            .unwrap()
            .reading_point()
            .is_some(),
        "restoring viewport must reacquire reading pin when nested ready slot is reclaimed"
    );
    apply(
        &mut c,
        vec![
            style_op(131, &[("height", StyleValue::Number(95.0))]),
            style_op(134, &[("height", StyleValue::Number(335.0))]),
        ],
    );
    assert_eq!(shift(c.commit()), 20.0);
}

#[test]
fn automatic_list_targets_wait_for_native_idle_and_resume_only_the_latest() {
    use crate::tailwind::state::{FOCUS_WITHIN, FOCUSED, HOVERED};
    let mut c = core();
    estimated_list(&mut c);
    add(&mut c, 4, Tag::View, 2, &[]);
    add(&mut c, 6, Tag::View, 2, &[]);
    c.commit();
    let request = |c: &mut Core<FakeEngine>, index, automatic| {
        c.apply(Op::Command {
            id: 2,
            command: Command::ScrollToIndex {
                index,
                animated: false,
                automatic,
                view_position: crate::geometry::Percentage(0.5),
                view_offset: px(0.0),
            },
        })
        .unwrap();
        c.commit().map_or(0.0, |batch| scrolled(&batch, 0.0))
    };
    assert_eq!(request(&mut c, 20, true), 0.0);
    c.set_states(2, HOVERED);
    assert_eq!(c.commit().map_or(0.0, |b| scrolled(&b, 0.0)), 0.0);
    assert_eq!(request(&mut c, 40, true), 0.0);
    assert_eq!(request(&mut c, 60, true), 0.0);
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Splice(90, 1, 1),
    })
    .unwrap();
    c.commit();
    assert_eq!(request(&mut c, 60, true), 0.0);
    c.set_states(2, 0);
    assert_eq!(scrolled(&c.commit().unwrap(), 0.0), 2825.0);
    c.set_states(2, HOVERED);
    c.commit();
    c.set_scroll_offset(2, point(px(0.0), px(1000.0)), u32::MAX);
    assert_eq!(c.commit().map_or(1000.0, |b| scrolled(&b, 1000.0)), 1000.0);
    c.set_states(2, 0);
    assert_eq!(scrolled(&c.commit().unwrap(), 1000.0), 2825.0);
    c.set_states(2, FOCUS_WITHIN);
    c.set_states(4, FOCUSED);
    assert_eq!(request(&mut c, 30, true), 0.0);
    c.set_states(4, 0);
    assert_eq!(c.commit().map_or(0.0, |b| scrolled(&b, 0.0)), 0.0);
    c.set_states(6, FOCUSED);
    assert_eq!(c.commit().map_or(0.0, |b| scrolled(&b, 0.0)), 0.0);
    c.set_states(2, 0);
    assert_eq!(scrolled(&c.commit().unwrap(), 0.0), 1325.0);
    c.set_states(2, HOVERED | FOCUS_WITHIN);
    assert_eq!(request(&mut c, 10, false), 325.0);
}

#[test]
fn automatic_page_list_targets_wait_for_the_lists_native_idle() {
    use crate::tailwind::state::HOVERED;
    let mut c = core();
    page(&mut c, 100.0, &[100]);
    c.commit();
    for index in [10, 20] {
        c.apply(Op::Command {
            id: 4,
            command: Command::ScrollToIndex {
                index,
                animated: false,
                automatic: true,
                view_position: crate::geometry::Percentage(0.0),
                view_offset: px(0.0),
            },
        })
        .unwrap();
        assert!(
            c.commit()
                .is_none_or(|batch| page_scrolls(&batch).is_empty())
        );
        assert!(c.commands.is_empty());
    }
    c.set_states(2, 0);
    assert!(
        c.commit()
            .is_none_or(|batch| page_scrolls(&batch).is_empty())
    );
    c.set_states(4, HOVERED);
    assert!(
        c.commit()
            .is_none_or(|batch| page_scrolls(&batch).is_empty())
    );
    c.set_states(4, 0);
    let batch = c.commit().unwrap();
    assert_eq!(page_scrolls(&batch), [(true, 1100.0)]);
}

#[test]
fn input_text_does_not_extend_its_ancestor_scroll_view() {
    for dimension in ["height", "maxHeight"] {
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
                        ("height", StyleValue::Number(128.0)),
                    ],
                ),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                Op::Create {
                    id: 3,
                    tag: Tag::Input,
                },
                Op::SetProp {
                    id: 3,
                    prop: Prop::Multiline(true),
                },
                Op::SetProp {
                    id: 3,
                    prop: Prop::Value("x".repeat(280)),
                },
                Op::Listen {
                    id: 3,
                    event: EventKind::ContentSizeChange,
                    enabled: true,
                },
                style_op(
                    3,
                    &[
                        ("width", StyleValue::Number(160.0)),
                        (dimension, StyleValue::Number(64.0)),
                        ("padding", StyleValue::Number(8.0)),
                        ("borderWidth", StyleValue::Number(2.0)),
                    ],
                ),
                Op::Insert {
                    parent: 2,
                    child: 3,
                    before: None,
                },
                Op::Create {
                    id: 4,
                    tag: Tag::View,
                },
                style_op(4, &[("height", StyleValue::Number(96.0))]),
                Op::Insert {
                    parent: 2,
                    child: 4,
                    before: None,
                },
            ],
        );
        let content = |batch: &MountBatch| {
            batch.items.iter().find_map(|item| match item {
                MountItem::ScrollContent { id: 2, size } => Some(*size),
                _ => None,
            })
        };
        let batch = c.commit().unwrap();
        assert_eq!(frame_of(&batch, 3), Some(rect(0.0, 0.0, 160.0, 64.0)));
        assert_eq!(frame_of(&batch, 4), Some(rect(0.0, 64.0, 200.0, 96.0)));
        assert_eq!(content(&batch), Some(size_pt(200.0, 160.0)), "{dimension}");
    }
}

#[test]
fn instant_outer_jump_tracks_rows_measured_above_its_target() {
    use crate::prelude::*;

    thread_local! {
        static FIRST: Cell<Option<Signal<f32>>> = const { Cell::new(None) };
    }
    #[component]
    fn Rows() -> impl IntoElement {
        let first = signal(50.0);
        FIRST.set(Some(first));
        list(20, move |at| {
            view().h(move || px(if at.index() == 0 { first.get() } else { 50.0 }))
        })
        .h(px(400.0))
    }

    let mut rig = ScrollRig::mount::<Rows>();
    let first = FIRST.take().unwrap();
    let view = rig.c.key(rig.list).unwrap();
    rig.c.ask_outer(view, Some((200.0, false)), 0.0);
    rig.update(|| first.set(150.0));
    assert_eq!(rig.y, 300.0);
}

#[test]
fn a_scroll_to_and_back_in_one_commit_ends_on_their_sum() {
    for animated in [false, true] {
        let mut c = core();
        page(&mut c, 2000.0, &[100]);
        c.commit();
        c.set_scroll_offset(2, point(px(0.0), px(500.0)), 0);
        c.commit();
        let view = c.key(2).unwrap();
        c.ask_outer(view, Some((1000.0, animated)), -100.0);
        let batch = c.commit().unwrap();
        let expected = if animated {
            vec![(false, -100.0), (true, 900.0)]
        } else {
            vec![(true, 900.0)]
        };
        assert_eq!(page_scrolls(&batch), expected, "animated: {animated}");
    }
}

#[test]
fn list_cell_descendants_restore_after_hidden_reparent() {
    for (tag, position) in [
        (Tag::View, "relative"),
        (Tag::Text, "relative"),
        (Tag::View, "absolute"),
        (Tag::Text, "absolute"),
    ] {
        let mut c = core();
        add(
            &mut c,
            2,
            Tag::View,
            ROOT_ID,
            &[("display", StyleValue::Str("none"))],
        );
        add(
            &mut c,
            4,
            Tag::View,
            2,
            &[("position", StyleValue::Str(position))],
        );
        add(
            &mut c,
            6,
            Tag::List,
            ROOT_ID,
            &[("height", StyleValue::Number(100.0))],
        );
        apply(
            &mut c,
            vec![
                Op::SetProp {
                    id: 6,
                    prop: Prop::EstimatedItemSize(px(20.0)),
                },
                Op::SetProp {
                    id: 6,
                    prop: Prop::Count(1),
                },
            ],
        );
        c.commit();
        let (mut next_id, mut cells) = (100, Vec::new());
        render_binds(&mut c, &mut next_id, &mut cells, 20.0);
        add(
            &mut c,
            200,
            tag,
            cells[0],
            &[("height", StyleValue::Number(20.0))],
        );
        if tag == Tag::Text {
            apply(
                &mut c,
                vec![
                    Op::CreateText {
                        id: 202,
                        text: "hello".into(),
                    },
                    Op::Insert {
                        parent: 200,
                        child: 202,
                        before: None,
                    },
                ],
            );
        }
        c.commit();
        let child = c.key(200).unwrap();
        let cell = c.key(cells[0]).unwrap();
        let shown = c.nodes[child as usize].frame;
        let shown_cell = c.nodes[cell as usize].frame;
        assert_eq!(shown.size, size_pt(320.0, 20.0));
        for _ in 0..2 {
            c.apply(Op::Insert {
                parent: 4,
                child: 6,
                before: None,
            })
            .unwrap();
            c.commit();
            assert_eq!(c.nodes[child as usize].frame, Bounds::default());
            assert_eq!(c.nodes[cell as usize].frame, Bounds::default());
            c.apply(Op::Insert {
                parent: ROOT_ID,
                child: 6,
                before: None,
            })
            .unwrap();
            c.commit();
            assert_eq!(
                c.nodes[child as usize].frame, shown,
                "{tag:?} in {position}"
            );
            assert_eq!(c.nodes[cell as usize].frame, shown_cell);
        }
    }
}

#[test]
fn displays_none_emits_hidden_view_style_on_mount_and_toggle() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &[("display", StyleValue::Str("none"))]),
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
        ],
    );
    let mounted = c.commit().unwrap();
    assert_eq!(hidden_in(&mounted, 2).0, Some(true));
    assert_eq!(hidden_in(&mounted, 3).0, None);

    apply(
        &mut c,
        vec![
            style_op(2, &[("display", StyleValue::Str("flex"))]),
            style_op(3, &[("display", StyleValue::Str("none"))]),
        ],
    );
    let toggled = c.commit().unwrap();
    assert_eq!(hidden_in(&toggled, 2).0, Some(false));
    assert_eq!(hidden_in(&toggled, 3).0, Some(true));

    apply(
        &mut c,
        vec![style_op(3, &[("display", StyleValue::Str("flex"))])],
    );
    let restored = c.commit().unwrap();
    assert_eq!(hidden_in(&restored, 3).0, Some(false));
}

#[test]
fn locale_change_rebuilds_existing_text_and_input_locales() {
    use crate::element::Environment;
    use crate::platform::Locale;

    let en = Locale::parse("en-US").unwrap();
    let ja = Locale::parse("ja").unwrap();
    let zh_hk = Locale::parse("zh-HK").unwrap();

    let mut c = core();
    c.set_environment(Environment {
        locale: en,
        ..Default::default()
    });
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::SetText {
                id: 2,
                text: "直骨海刃".into(),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::Input,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
        ],
    );
    let initial = c.commit().expect("initial batch");
    let text_locale = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|item| match item {
            MountItem::Text { id: 2, text, .. } => text.locale,
            _ => None,
        })
    };
    let input_locale = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|item| match item {
            MountItem::Input { id: 3, config } => config.locale,
            _ => None,
        })
    };
    assert_eq!(text_locale(&initial), Some(en));
    assert_eq!(input_locale(&initial), Some(en));

    // Switching locale at runtime must rebuild AttributedText.locale and InputConfig.locale
    // on existing nodes without requiring any text or prop change.
    c.set_environment(Environment {
        locale: ja,
        ..Default::default()
    });
    let after_ja = c.commit().expect("ja locale batch");
    assert_eq!(text_locale(&after_ja), Some(ja));
    assert_eq!(input_locale(&after_ja), Some(ja));

    // Switching again to zh-HK propagates the exact regional Han tag.
    c.set_environment(Environment {
        locale: zh_hk,
        ..Default::default()
    });
    let after_hk = c.commit().expect("zh-HK locale batch");
    assert_eq!(text_locale(&after_hk), Some(zh_hk));
    assert_eq!(input_locale(&after_hk), Some(zh_hk));
}

#[test]
fn a_dialog_returns_to_the_current_item_and_not_a_recycled_cell() {
    let mut c = core();
    let frame = at(0.0, 0.0, 44.0, 44.0);
    apply_parts(
        &mut c,
        [
            shared_view(2, 1, &frame, "one", false),
            shared_view(3, 1, &frame, "two", false),
        ],
    );
    c.commit().unwrap();
    let show = |name: &str| {
        prop_op(
            4,
            Prop::Screen(ScreenProp::ZoomTransition(Some(name.into()))),
        )
    };
    let pair = |items: &[MountItem]| {
        items.iter().rev().find_map(|m| match m {
            MountItem::ModalConfig { id: 4, config } => {
                Some((config.zoom_source, config.zoom_target))
            }
            _ => None,
        })
    };
    apply_parts(
        &mut c,
        [
            tagged(4, 1, Tag::Modal, &[]),
            vec![show("one")],
            shared_view(6, 4, &frame, "one", false),
        ],
    );
    let batch = c.commit().unwrap();
    let created = batch
        .items
        .iter()
        .position(|m| matches!(m, MountItem::Create { id: 6, .. }))
        .unwrap();
    assert_eq!(pair(&batch.items[created + 1..]), Some((Some(2), Some(6))));
    apply(
        &mut c,
        vec![
            show("two"),
            prop_op(6, Prop::SharedElement(Some("two".into()))),
        ],
    );
    assert_eq!(pair(&c.commit().unwrap().items), Some((Some(3), Some(6))));
    apply(
        &mut c,
        vec![prop_op(3, Prop::SharedElement(Some("three".into())))],
    );
    assert_eq!(pair(&c.commit().unwrap().items), Some((None, Some(6))));
    apply(&mut c, shared_view(5, 1, &frame, "two", false));
    assert_eq!(pair(&c.commit().unwrap().items), Some((Some(5), Some(6))));

    // A target inside a nested different sharedScope must not match the
    // default-scope dialog zoom.
    apply_parts(
        &mut c,
        [
            tagged(7, 4, Tag::View, &[]),
            vec![
                prop_op(7, Prop::SharedScope(Some("other".into()))),
                Op::Remove {
                    parent: 4,
                    child: 6,
                },
                Op::Insert {
                    parent: 7,
                    child: 6,
                    before: None,
                },
            ],
        ],
    );
    assert_eq!(pair(&c.commit().unwrap().items), Some((Some(5), None)));
    apply(&mut c, shared_view(8, 4, &frame, "two", false));
    assert_eq!(pair(&c.commit().unwrap().items), Some((Some(5), Some(8))));
}

#[test]
fn scrolling_past_first_row_of_shared_source_html_table_does_not_bounce_back() {
    use crate::prelude::*;
    use crate::text_source::{TextSource, TextSourceKind, TextSourceSegment};

    thread_local! {
        static TOP_HEIGHT: Cell<Option<Signal<f32>>> = const { Cell::new(None) };
    }

    #[component]
    fn HtmlTableReader() -> impl IntoElement {
        let top_h = signal(200.0f32);
        TOP_HEIGHT.set(Some(top_h));
        let shared_source = |label: &str| {
            Some(std::sync::Arc::new(TextSource::Mapped {
                id: "msg-1".into(),
                segments: vec![TextSourceSegment {
                    start: 0,
                    end: label.encode_utf16().count() as u32,
                    source_start: 100,
                    source_end: 200,
                    kind: TextSourceKind::Replacement,
                }],
            }))
        };
        list(1, move |_| {
            view()
                .flex_col()
                .child(view().h(move || px(top_h.get())))
                .child(
                    // Multi-row HTML table: header and body cells share one
                    // Replacement range `[100, 200)`.
                    view()
                        .flex_col()
                        .child(
                            view()
                                .h(px(40.0))
                                .child(text("Header").text_source(shared_source("Header"))),
                        )
                        .child(
                            view()
                                .h(px(40.0))
                                .child(text("Value").text_source(shared_source("Value"))),
                        ),
                )
                .child(view().h(px(1200.0)))
        })
        .h(px(400.0))
        .follow_end(px(24.0))
    }

    let mut rig = ScrollRig::mount::<HtmlTableReader>();
    // Scroll down past the header row (200..240) so the body row (240..280) is first visible.
    let scrolls = rig.scroll_to(220.0);
    assert!(
        scrolls.is_empty(),
        "scrolling down onto a later row of a shared-source HTML table must not bounce upward: {scrolls:?}"
    );
    assert_eq!(rig.y, 220.0);

    // Continued downward scrolling must progress smoothly without snapping back.
    let scrolls2 = rig.scroll_to(250.0);
    assert!(
        scrolls2.is_empty(),
        "unexpected bounce on continued downward scroll: {scrolls2:?}"
    );
    assert_eq!(rig.y, 250.0);

    // Growth strictly above the table still anchors cleanly via Pin::Reading.
    let anchor = rig.update(|| {
        TOP_HEIGHT.get().unwrap().set(260.0);
    });
    assert_eq!(rig.y, 310.0, "expected +60pt anchor shift, got {anchor:?}");
}

#[test]
fn mid_table_with_culled_header_and_no_trailing_paragraph_does_not_bounce_back() {
    use crate::prelude::*;
    use crate::text_source::{TextSource, TextSourceKind, TextSourceSegment};

    thread_local! {
        static MID_TOP: Cell<Option<Signal<f32>>> = const { Cell::new(None) };
    }

    #[component]
    fn MidCulledHeaderReader() -> impl IntoElement {
        let top_h = signal(100.0f32);
        MID_TOP.set(Some(top_h));
        let shared_source = |label: &str| {
            Some(std::sync::Arc::new(TextSource::Mapped {
                id: "msg-mid".into(),
                segments: vec![TextSourceSegment {
                    start: 0,
                    end: label.encode_utf16().count() as u32,
                    source_start: 100,
                    source_end: 200,
                    kind: TextSourceKind::Replacement,
                }],
            }))
        };
        list(1, move |_| {
            let mut root = view().flex_col().child(view().h(move || px(top_h.get())));
            // Spend the PACE_AFTER (64) + PACE_VIEWS (32) per-turn budget above the table
            // so the off-screen Header stays genuinely uncreated (`!created`).
            for _ in 0..120 {
                root = root.child(view().h(px(10.0)));
            }
            let mut table = view().flex_col().child(
                view()
                    .h(px(40.0))
                    .child(text("Header").text_source(shared_source("Header"))),
            );
            // Keep enough uncreated spacer views closer to MidRow than Header so
            // scrolling to MidRow and subsequent layout updates keep Header `!created`.
            for _ in 0..110 {
                table = table.child(view().h(px(10.0)));
            }
            root.child(
                table
                    .child(
                        view()
                            .h(px(40.0))
                            .child(text("MidRow").text_source(shared_source("MidRow"))),
                    )
                    .child(view().h(px(600.0))),
            )
        })
        .h(px(400.0))
    }

    let mut rig = ScrollRig::mount::<MidCulledHeaderReader>();
    let find_text_key = |c: &Core<FakeEngine>, needle: &str| -> Key {
        c.source_texts
            .iter()
            .copied()
            .find(|&k| {
                c.nodes[k as usize]
                    .layout
                    .and_then(|l| c.layout.get_node_context(l))
                    .is_some_and(|cx| matches!(cx, LeafContext::Text(cx) if cx.text.text == needle))
            })
            .expect("sourced text node")
    };
    let header_key = find_text_key(&rig.c, "Header");
    let mid_key = find_text_key(&rig.c, "MidRow");
    assert!(
        !rig.c.nodes[header_key as usize].created,
        "Header must be genuinely held/culled past PACE_AFTER"
    );

    // Jump straight to MidRow (2440..2480) with NO trailing paragraph in view.
    let scrolls = rig.scroll_to(2440.0);
    assert!(
        scrolls.is_empty(),
        "scrolling to mid-table with culled header must not bounce upward: {scrolls:?}"
    );
    assert_eq!(rig.y, 2440.0);
    assert!(
        !rig.c.nodes[header_key as usize].created,
        "Header must remain culled when jumping to MidRow"
    );
    assert!(
        rig.c.nodes[mid_key as usize].created,
        "MidRow must be realized once visible in viewport"
    );

    let list_key = rig.c.key(rig.list).unwrap();
    // First update after MidRow is created: `lists.rs:924` runs `first_visible_source`
    // with `flush = true` and must still skip MidRow while Header is culled.
    let update1 = rig.update(|| {
        MID_TOP.get().unwrap().set(140.0);
    });
    assert!(
        update1.iter().all(|&(_, dy)| dy >= 0.0),
        "first update must not bounce upward to culled Header: {update1:?}"
    );
    assert!(
        !rig.c.nodes[header_key as usize].created,
        "Header must remain culled across the first update"
    );
    assert!(
        rig.c.nodes[list_key as usize]
            .list
            .as_ref()
            .unwrap()
            .reading_point()
            .is_none(),
        "flush=true capture must not establish a bogus Pin::Reading past culled Header"
    );

    // Second update: if a bogus pin had been established in update1, `reading_position`
    // would uncull Header here and emit a large negative ScrollBy bounce.
    let update2 = rig.update(|| {
        MID_TOP.get().unwrap().set(180.0);
    });
    assert!(
        update2.iter().all(|&(_, dy)| dy >= 0.0),
        "second update must not bounce upward to culled Header: {update2:?}"
    );
    assert!(
        rig.y >= 2440.0,
        "viewport must not jump upward across repeated updates: y={}",
        rig.y
    );
    assert!(
        rig.c.nodes[list_key as usize]
            .list
            .as_ref()
            .unwrap()
            .reading_point()
            .is_none(),
        "reading_point must stay None while Header remains culled"
    );
}

#[test]
fn top_of_tall_shared_source_table_with_culled_tail_still_anchors() {
    use crate::prelude::*;
    use crate::text_source::{TextSource, TextSourceKind, TextSourceSegment};

    thread_local! {
        static TOP_GUARD: Cell<Option<Signal<f32>>> = const { Cell::new(None) };
    }

    #[component]
    fn TopVisibleCulledTailReader() -> impl IntoElement {
        let top_h = signal(100.0f32);
        TOP_GUARD.set(Some(top_h));
        let shared_source = |label: &str| {
            Some(std::sync::Arc::new(TextSource::Mapped {
                id: "msg-top".into(),
                segments: vec![TextSourceSegment {
                    start: 0,
                    end: label.encode_utf16().count() as u32,
                    source_start: 100,
                    source_end: 200,
                    kind: TextSourceKind::Replacement,
                }],
            }))
        };
        list(1, move |_| {
            let mut table = view().flex_col().child(
                view()
                    .h(px(40.0))
                    .child(text("Header").text_source(shared_source("Header"))),
            );
            // Push Tail past PACE_AFTER (64) + PACE_VIEWS (32) and far below the viewport
            // so Tail stays genuinely uncreated while Header is visible at the top.
            for _ in 0..140 {
                table = table.child(view().h(px(20.0)));
            }
            table = table.child(
                view()
                    .h(px(40.0))
                    .child(text("Tail").text_source(shared_source("Tail"))),
            );
            view()
                .flex_col()
                .child(view().h(move || px(top_h.get())))
                .child(table)
        })
        .h(px(400.0))
    }

    let mut rig = ScrollRig::mount::<TopVisibleCulledTailReader>();
    let find_text_key = |c: &Core<FakeEngine>, needle: &str| -> Key {
        c.source_texts
            .iter()
            .copied()
            .find(|&k| {
                c.nodes[k as usize]
                    .layout
                    .and_then(|l| c.layout.get_node_context(l))
                    .is_some_and(|cx| matches!(cx, LeafContext::Text(cx) if cx.text.text == needle))
            })
            .expect("sourced text node")
    };
    let header_key = find_text_key(&rig.c, "Header");
    let tail_key = find_text_key(&rig.c, "Tail");

    // Immediately after mount, Header (100..140) is realized while Tail is genuinely culled.
    assert!(
        rig.c.nodes[header_key as usize].created,
        "Header must be visible and created"
    );
    assert!(
        !rig.c.nodes[tail_key as usize].created,
        "Tail must be genuinely culled past PACE_AFTER"
    );

    // Pre-commit capture (`flush = false`) must accept Header even while Tail
    // (sharing the same SourcePoint further down) is still `!created`.
    rig.y = 80.0;
    rig.c
        .set_scroll_offset(rig.list, point(px(0.0), px(80.0)), rig.applied);
    assert!(
        !rig.c.nodes[tail_key as usize].created,
        "Tail must still be culled during pre-commit capture"
    );
    let list_key = rig.c.key(rig.list).unwrap();
    assert_eq!(
        rig.c.nodes[list_key as usize]
            .list
            .as_ref()
            .unwrap()
            .reading_point()
            .map(|p| p.byte),
        Some(100),
        "culled later Tail must not invalidate visible Header anchor"
    );
    let scrolls = rig.commit();
    assert!(scrolls.is_empty(), "unexpected scroll: {scrolls:?}");

    // Growing content above Header must still anchor cleanly via Header despite culled Tail.
    let anchor = rig.update(|| {
        TOP_GUARD.get().unwrap().set(160.0);
    });
    assert_eq!(rig.y, 140.0, "expected +60pt anchor shift, got {anchor:?}");
}

#[test]
fn shared_source_provider_rows_align_capture_with_target_row_geometry() {
    use crate::text_source::{TextSource, TextSourceKind, TextSourceSegment};

    let build_provider_case = |row0_has_text: bool| {
        let mut c = core();
        let source_id = "provider-shared-doc";
        add(
            &mut c,
            2,
            Tag::List,
            ROOT_ID,
            &[("height", StyleValue::Number(400.0))],
        );
        apply(
            &mut c,
            vec![Op::SetProp {
                id: 2,
                prop: Prop::Count(1),
            }],
        );
        c.commit();

        add(&mut c, 100, Tag::Cell, 2, &[]);
        apply(
            &mut c,
            vec![
                Op::SetProp {
                    id: 100,
                    prop: Prop::Slot(CellSlot::Item(0)),
                },
                Op::SetProp {
                    id: 100,
                    prop: Prop::CellIndex(0),
                },
            ],
        );
        add(
            &mut c,
            3,
            Tag::View,
            100,
            &[("height", StyleValue::Number(40.0))],
        );
        add(&mut c, 5, Tag::List, 100, &[]);
        apply(
            &mut c,
            vec![
                Op::SetProp {
                    id: 5,
                    prop: Prop::ListViewport(crate::ListViewport::Parent),
                },
                Op::SetProp {
                    id: 5,
                    prop: Prop::Count(3),
                },
                Op::SetProp {
                    id: 5,
                    prop: Prop::ListSourceRows(Some(Arc::new(crate::ListSourceRows {
                        id: source_id.into(),
                        source_len: 300,
                        projection_len: 300,
                        provisional: false,
                        rows: vec![vec![100..200], vec![100..200], vec![200..300]].into(),
                    }))),
                },
            ],
        );
        c.commit();

        let shared = |label: &str| {
            Some(Arc::new(TextSource::Mapped {
                id: source_id.into(),
                segments: vec![TextSourceSegment {
                    start: 0,
                    end: label.encode_utf16().count() as u32,
                    source_start: 100,
                    source_end: 200,
                    kind: TextSourceKind::Replacement,
                }],
            }))
        };

        // Row 0 (y = 40..80): either carries shared-source Header text or is an empty spacer.
        add(
            &mut c,
            101,
            Tag::Cell,
            5,
            &[("height", StyleValue::Number(40.0))],
        );
        apply(
            &mut c,
            vec![
                Op::SetProp {
                    id: 101,
                    prop: Prop::Slot(CellSlot::Item(0)),
                },
                Op::SetProp {
                    id: 101,
                    prop: Prop::CellIndex(0),
                },
            ],
        );
        if row0_has_text {
            add(&mut c, 11, Tag::Text, 101, &[]);
            apply(
                &mut c,
                vec![
                    Op::SetProp {
                        id: 11,
                        prop: Prop::TextSource(shared("Header")),
                    },
                    Op::CreateText {
                        id: 12,
                        text: "Header".into(),
                    },
                    Op::Insert {
                        parent: 11,
                        child: 12,
                        before: None,
                    },
                ],
            );
        }

        // Row 1 (y = 80..120): carries shared-source Body text `[100, 200)`.
        add(
            &mut c,
            102,
            Tag::Cell,
            5,
            &[("height", StyleValue::Number(40.0))],
        );
        add(&mut c, 13, Tag::Text, 102, &[]);
        apply(
            &mut c,
            vec![
                Op::SetProp {
                    id: 102,
                    prop: Prop::Slot(CellSlot::Item(1)),
                },
                Op::SetProp {
                    id: 102,
                    prop: Prop::CellIndex(1),
                },
                Op::SetProp {
                    id: 13,
                    prop: Prop::TextSource(shared("Body")),
                },
                Op::CreateText {
                    id: 14,
                    text: "Body".into(),
                },
                Op::Insert {
                    parent: 13,
                    child: 14,
                    before: None,
                },
            ],
        );

        // Row 2 (y = 120..1200): distinct source range `[200, 300)` so the list is scrollable.
        add(
            &mut c,
            103,
            Tag::Cell,
            5,
            &[("height", StyleValue::Number(1080.0))],
        );
        add(&mut c, 15, Tag::Text, 103, &[]);
        apply(
            &mut c,
            vec![
                Op::SetProp {
                    id: 103,
                    prop: Prop::Slot(CellSlot::Item(2)),
                },
                Op::SetProp {
                    id: 103,
                    prop: Prop::CellIndex(2),
                },
                Op::SetProp {
                    id: 15,
                    prop: Prop::TextSource(Some(Arc::new(TextSource::Literal {
                        id: source_id.into(),
                        offset: 200,
                    }))),
                },
                Op::CreateText {
                    id: 16,
                    text: "After".into(),
                },
                Op::Insert {
                    parent: 15,
                    child: 16,
                    before: None,
                },
            ],
        );
        c.commit();
        c
    };

    // Case 1: Row 0 mounted with shared text; scrolling onto Row 1 must not bounce
    // upward and growth above the provider must anchor cleanly.
    {
        let mut c = build_provider_case(true);
        c.set_scroll_offset(2, point(px(0.0), px(85.0)), u32::MAX);
        let batch = c.commit();
        assert!(
            batch
                .as_ref()
                .is_none_or(|b| !b.items.iter().any(
                    |item| matches!(item, MountItem::ScrollBy { id: 2, dy, .. } if dy.0 < 0.0)
                )),
            "shared-source provider rows must not bounce upward on scroll"
        );
        let reader_key = c.key(2).unwrap();
        assert_eq!(
            c.nodes[reader_key as usize]
                .list
                .as_ref()
                .unwrap()
                .reading_point()
                .map(|p| p.byte),
            Some(100)
        );
        c.apply(style_op(3, &[("height", StyleValue::Number(80.0))]))
            .unwrap();
        let batch = c.commit().unwrap();
        assert!(batch.items.iter().any(|item| matches!(
            item,
            MountItem::ScrollBy { id: 2, dy, .. } if *dy == px(40.0)
        )));
    }

    // Case 2: Row 0 is mounted without valid text geometry for `[100, 200)`.
    // Capture must skip Row 1's `[100, 200)` and pin cleanly onto Row 2 (`byte == 200`)
    // instead of pinning and immediately dropping via `SourcePosition::Closed`.
    {
        let mut c = build_provider_case(false);
        c.set_scroll_offset(2, point(px(0.0), px(85.0)), u32::MAX);
        let batch = c.commit();
        assert!(
            batch
                .as_ref()
                .is_none_or(|b| !b.items.iter().any(
                    |item| matches!(item, MountItem::ScrollBy { id: 2, dy, .. } if dy.0 < 0.0)
                )),
            "empty target row must not trigger upward bounce"
        );
        let reader_key = c.key(2).unwrap();
        assert_eq!(
            c.nodes[reader_key as usize]
                .list
                .as_ref()
                .unwrap()
                .reading_point()
                .map(|p| p.byte),
            Some(200),
            "capture must skip shared-range point when provider target row lacks geometry"
        );
        c.apply(style_op(3, &[("height", StyleValue::Number(80.0))]))
            .unwrap();
        let batch = c.commit().unwrap();
        assert!(batch.items.iter().any(|item| matches!(
            item,
            MountItem::ScrollBy { id: 2, dy, .. } if *dy == px(40.0)
        )));
    }
}
