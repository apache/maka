use serde_json::json;

use super::*;
use crate::{
    Prop, ScrollbarSetting,
    element::{
        AnyElement, BuiltInScrollbar, Component, NoEvent, Props, Registry, Scope, ScrollbarSource,
    },
    prelude::*,
};

/// A bar: a view with a thumb, counting its cleanups.
#[derive(Default)]
struct Bar;

#[derive(Clone, PartialEq, Props)]
struct BarProps {}

thread_local! {
    static BARS_CLEANED: Cell<u32> = const { Cell::new(0) };
}

impl Component for Bar {
    type Props = BarProps;
    type Event = NoEvent;

    fn view(_: BarProps, _: Scope<NoEvent>) -> impl IntoElement {
        cleanup(|| BARS_CLEANED.with(|c| c.set(c.get() + 1)));
        view().child(view().w(px(4.0)).h(px(20.0)))
    }
}

/// Bars for vertical views only: horizontal ones keep the platform's.
fn bars(of: &BuiltInScrollbar) -> Option<AnyElement> {
    (!of.horizontal).then(|| Bar::element(BarProps {}).into_element())
}

/// The app draws every bar with `bars`.
fn app_theme() -> (ScrollbarSource, crate::element::AnyValue) {
    (bars, crate::element::AnyValue::new(()))
}

/// A core whose sets make bars: a scroll view 2 of 300 by 200 with a
/// child 4 of 1000 points, its `scrollbar` `setting`.
fn scroll_view(builtin: bool, setting: Option<ScrollbarSetting>) -> (Core<FakeEngine>, MountBatch) {
    let mut c = core();
    let mut registry = Registry::new();
    registry.scrollbars_from(bars);
    c.set_components(registry);
    c.set_builtin_scrollbars(builtin.then(|| app_theme()));
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(
            2,
            &[
                ("width", StyleValue::Number(300.0)),
                ("height", StyleValue::Number(200.0)),
            ],
        ),
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        style_op(4, &[("height", StyleValue::Number(1000.0))]),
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
    ];
    if let Some(setting) = setting {
        ops.push(Op::SetProp {
            id: 2,
            prop: Prop::Scrollbar(setting),
        });
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    (c, batch)
}

/// The core's children of view 2 (odd ids) that a batch inserts.
fn bars_in(batch: &MountBatch) -> Vec<NodeId> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Insert {
                parent: 2, child, ..
            } if child % 2 == 1 => Some(*child),
            _ => None,
        })
        .collect()
}

fn indicator(batch: &MountBatch) -> Option<bool> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::ScrollConfig {
            id: 2,
            scrollbar_visible,
            ..
        } => Some(*scrollbar_visible),
        _ => None,
    })
}

fn replaced(batch: &MountBatch) -> Option<bool> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::ScrollConfig {
            id: 2, replaced, ..
        } => Some(*replaced),
        _ => None,
    })
}

#[test]
fn views_keep_the_platforms_indicator_until_the_app_draws_bars() {
    let (_, batch) = scroll_view(false, None);
    assert!(bars_in(&batch).is_empty());
    assert_eq!(indicator(&batch), Some(true));
    assert_eq!(replaced(&batch), Some(false));
}

#[test]
fn a_built_in_bar_covers_the_viewport_and_stays_there() {
    let (_, batch) = scroll_view(true, None);
    let [bar] = bars_in(&batch)[..] else {
        panic!("one bar: {:?}", batch.items)
    };
    assert_eq!(indicator(&batch), Some(false), "the bar takes its place");
    assert_eq!(replaced(&batch), Some(true), "on every axis");
    assert_eq!(frame_of(&batch, bar), Some(rect(0.0, 0.0, 300.0, 200.0)));
    let sticky = batch.items.iter().find_map(|i| match i {
        MountItem::StickyCells { id: 2, cells } => Some(cells.clone()),
        _ => None,
    });
    let cells = sticky.expect("the bar is pinned");
    assert_eq!(cells.len(), 1);
    assert_eq!(cells[0].cell, bar);
    assert_eq!((cells[0].start, cells[0].end), (Points::ZERO, Points::ZERO));
    assert_eq!(cells[0].offset, None);
    assert!(cells[0].pinned, "the bar anchors to the viewport");
    // Out of the content's layout: the content size is the child's.
    let content = batch.items.iter().rev().find_map(|i| match i {
        MountItem::ScrollContent { id: 2, size, .. } => Some(*size),
        _ => None,
    });
    assert_eq!(content, Some(size_pt(300.0, 1000.0)));
}

#[test]
fn a_zoomable_scroll_view_keeps_its_platform_indicator() {
    let (mut c, _) = scroll_view(true, None);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Scroll(ScrollProp::MaxZoom(2.0)),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(indicator(&batch), Some(true));
    let sticky = batch.items.iter().find_map(|i| match i {
        MountItem::StickyCells { id: 2, cells } => Some(cells.clone()),
        _ => None,
    });
    assert_eq!(sticky, Some(vec![]));

    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Scroll(ScrollProp::MaxZoom(1.0)),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(indicator(&batch), Some(false));
    assert!(bars_in(&batch).len() == 1);
}

#[test]
fn a_built_in_bar_keeps_within_the_scrollbar_inset() {
    let (mut c, batch) = scroll_view(true, None);
    let [bar] = bars_in(&batch)[..] else {
        panic!("one bar: {:?}", batch.items)
    };
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Scroll(ScrollProp::ScrollbarInset(EdgeInsets {
                top: px(10.0),
                right: px(6.0),
                bottom: px(60.0),
                left: px(0.0),
            })),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, bar),
        Some(rect(0.0, 10.0, 294.0, 130.0)),
        "{:?}",
        batch.items
    );
    // Moving the inset without resizing the bar still moves its frame.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Scroll(ScrollProp::ScrollbarInset(EdgeInsets {
                top: px(20.0),
                right: px(0.0),
                bottom: px(50.0),
                left: px(6.0),
            })),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, bar), Some(rect(6.0, 20.0, 294.0, 130.0)));
    // Back to the whole viewport.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Scroll(ScrollProp::ScrollbarInset(EdgeInsets::default())),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, bar), Some(rect(0.0, 0.0, 300.0, 200.0)));
}

#[test]
fn a_culled_scroll_pins_its_bar_only_after_it_is_created() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.scrollbars_from(bars);
    c.set_components(registry);
    c.set_builtin_scrollbars(Some(app_theme()));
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
    ops.extend(child_view(8, 6, 1000.0, &[]));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(!created_in(&batch).contains(&6));
    assert!(
        !batch
            .items
            .iter()
            .any(|item| matches!(item, MountItem::StickyCells { id: 6, .. })),
        "a scroll view that has no native view cannot pin its bar"
    );
    let key = c.key(6).unwrap();
    let bar = c.nodes[key as usize]
        .scroll
        .as_ref()
        .unwrap()
        .bar
        .as_ref()
        .unwrap()
        .0;
    c.set_scroll_offset(2, point(Points::ZERO, Points(1000.0)), 0);
    for remount in [false, true] {
        if remount {
            c.remount();
        }
        let batch = c.commit().unwrap();
        let pins: Vec<_> = batch
            .items
            .iter()
            .enumerate()
            .filter_map(|(at, item)| match item {
                MountItem::StickyCells { id: 6, cells } => Some((at, cells)),
                _ => None,
            })
            .collect();
        assert_eq!(pins.len(), 1, "remount={remount}");
        assert_eq!(pins[0].1.len(), 1);
        assert_eq!(pins[0].1[0].cell, bar);
        if !remount {
            for id in [6, bar] {
                let made = batch
                    .items
                    .iter()
                    .position(
                        |item| matches!(item, MountItem::Create { id: made, .. } if *made == id),
                    )
                    .expect("the scroll view and its bar are made when they come into view");
                assert!(made < pins[0].0);
            }
        }
        assert!(c.commit().is_none());
    }
}

#[test]
fn what_the_app_appends_goes_below_the_bar() {
    let (mut c, batch) = scroll_view(true, None);
    let [bar] = bars_in(&batch)[..] else {
        panic!("one bar")
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let before = batch.items.iter().find_map(|i| match i {
        MountItem::Insert {
            parent: 2,
            child: 6,
            before,
        } => Some(*before),
        _ => None,
    });
    assert_eq!(before, Some(Some(bar)));
    let key = c.key(2).unwrap();
    let ids: Vec<NodeId> = c.nodes[key as usize]
        .children
        .iter()
        .map(|&k| c.nodes[k as usize].id)
        .collect();
    assert_eq!(ids, [4, 6, bar]);
}

#[test]
fn a_raised_or_sticky_child_still_goes_below_the_bar() {
    let (mut c, batch) = scroll_view(true, None);
    let [bar] = bars_in(&batch)[..] else {
        panic!("one bar")
    };
    let raised = |v: f32| {
        style(&[
            ("zIndex", StyleValue::Number(v)),
            ("position", StyleValue::Str("sticky")),
        ])
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            Op::SetStyle {
                id: 6,
                style: raised(100.0),
                patch: StylePatch::default(),
            },
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let before = batch.items.iter().find_map(|i| match i {
        MountItem::Insert {
            parent: 2,
            child: 6,
            before,
        } => Some(*before),
        _ => None,
    });
    assert_eq!(before, Some(Some(bar)), "the bar draws above it");
}

/// The views of list 2, bottom to top, as the platforms stack them:
/// in the order inserted, then the sticky cells raised on every
/// `StickyCells` and insert. `in_order` raises them in the order the
/// item lists them (iOS, Android), otherwise in the order they are
/// among the children (the desktops), when not all of them are last.
struct Stack {
    views: Vec<NodeId>,
    sticky: Vec<NodeId>,
    in_order: bool,
}

impl Stack {
    fn apply(&mut self, batch: &MountBatch) {
        for item in &batch.items {
            match item {
                MountItem::Insert {
                    parent: 2,
                    child,
                    before,
                } => {
                    self.views.retain(|v| v != child);
                    let at = before
                        .and_then(|b| self.views.iter().position(|&v| v == b))
                        .unwrap_or(self.views.len());
                    self.views.insert(at, *child);
                    self.raise();
                }
                MountItem::Remove { id } => self.views.retain(|v| v != id),
                MountItem::StickyCells { id: 2, cells } => {
                    self.sticky = cells.iter().map(|c| c.cell).collect();
                    self.raise();
                }
                _ => {}
            }
        }
    }

    fn raise(&mut self) {
        let sticky = |v: &NodeId| self.sticky.contains(v);
        let cells: Vec<NodeId> = if self.in_order {
            self.sticky.clone()
        } else {
            let at_end = self.views.iter().rev().take_while(|v| sticky(v)).count();
            let cells: Vec<NodeId> = self.views.iter().copied().filter(sticky).collect();
            if at_end == cells.len() {
                return;
            }
            cells
        };
        for cell in cells {
            if self.views.contains(&cell) {
                self.views.retain(|&v| v != cell);
                self.views.push(cell);
            }
        }
    }
}

#[test]
fn a_lists_sticky_rows_go_below_its_bar() {
    for in_order in [false, true] {
        let mut c = core();
        let mut registry = Registry::new();
        registry.scrollbars_from(bars);
        c.set_components(registry);
        c.set_builtin_scrollbars(Some(app_theme()));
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
                Op::SetProp {
                    id: 2,
                    prop: Prop::StickyIndices(vec![0, 10]),
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        );
        let mut stack = Stack {
            views: Vec::new(),
            sticky: Vec::new(),
            in_order,
        };
        let batch = c.commit().unwrap();
        stack.apply(&batch);
        let [bar] = bars_in(&batch)[..] else {
            panic!("one bar: {:?}", batch.items)
        };
        let (mut next_id, mut cells) = (100, Vec::new());
        for offset in [0.0, 300.0, 600.0, 2000.0, 0.0] {
            c.set_scroll_offset(2, point(px(0.0), px(offset)), u32::MAX);
            if let Some(batch) = c.commit() {
                stack.apply(&batch);
            }
            render_binds(&mut c, &mut next_id, &mut cells, 50.0);
            // Nothing to commit when the window already held the rows.
            if let Some(batch) = c.commit() {
                // Every set the list pins keeps its bar, last (on top).
                for item in &batch.items {
                    if let MountItem::StickyCells { id: 2, cells } = item {
                        assert_eq!(cells.last().map(|c| c.cell), Some(bar), "{cells:?}");
                    }
                }
                stack.apply(&batch);
            }
            assert_eq!(
                stack.views.last(),
                Some(&bar),
                "at {offset}, raised in order: {in_order}: {:?} (sticky {:?})",
                stack.views,
                stack.sticky
            );
            assert!(stack.sticky.len() > 1, "a row sticks: {:?}", stack.sticky);
        }
    }
}

/// A core drawing every bar with `bars`: in a view 2, a multiline (or
/// single-line) input 6 of 300 by 100, 50 down, and a view 8 10 high
/// after it.
fn input_view(multiline: bool) -> (Core<FakeEngine>, MountBatch) {
    let mut c = core();
    let mut registry = Registry::new();
    registry.scrollbars_from(bars);
    c.set_components(registry);
    c.set_builtin_scrollbars(Some(app_theme()));
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &[("paddingTop", StyleValue::Number(50.0))]),
            Op::Create {
                id: 6,
                tag: Tag::Input,
            },
            Op::SetProp {
                id: 6,
                prop: Prop::Multiline(multiline),
            },
            style_op(
                6,
                &[
                    ("width", StyleValue::Number(300.0)),
                    ("height", StyleValue::Number(100.0)),
                ],
            ),
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            style_op(8, &[("height", StyleValue::Number(10.0))]),
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 8,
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
    (c, batch)
}

/// The last config batch `batch` sends input 6.
fn input_config(batch: &MountBatch) -> Option<crate::InputConfig> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::Input { id: 6, config } => Some((**config).clone()),
        _ => None,
    })
}

/// Where a batch inserts the core's views (odd ids) into view 2.
fn bars_beside(batch: &MountBatch) -> Vec<(NodeId, Option<NodeId>)> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Insert {
                parent: 2,
                child,
                before,
            } if child % 2 == 1 => Some((*child, *before)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_multiline_input_gets_a_bar_over_it_in_its_indicators_place() {
    let (c, batch) = input_view(true);
    let [(bar, before)] = bars_beside(&batch)[..] else {
        panic!("one bar: {:?}", batch.items)
    };
    assert_eq!(before, Some(8), "just above the input");
    assert_eq!(frame_of(&batch, bar), frame_of(&batch, 6));
    assert_eq!(frame_of(&batch, bar), Some(rect(0.0, 50.0, 300.0, 100.0)));
    let config = input_config(&batch).expect("the input's config");
    assert!(config.report_scroll && !config.scrollbar_visible);
    // Not one of the view's children, nor pinned as a scroll view's.
    let key = c.key(2).unwrap();
    assert_eq!(c.nodes[key as usize].children.len(), 3);
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::StickyCells { .. }))
    );
}

#[test]
fn a_single_line_input_keeps_no_bar() {
    let (_, batch) = input_view(false);
    assert!(bars_beside(&batch).is_empty());
    let config = input_config(&batch).expect("the input's config");
    assert!(!config.report_scroll && config.scrollbar_visible);
}

#[test]
fn an_input_bar_follows_the_input_and_goes_with_it() {
    let (mut c, batch) = input_view(true);
    let [(bar, _)] = bars_beside(&batch)[..] else {
        panic!("one bar")
    };
    // Moved after view 8: the bar is made again just above it.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 6,
            before: None,
        }],
    );
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { id } if *id == bar))
    );
    let [(moved, before)] = bars_beside(&batch)[..] else {
        panic!("the bar made again: {:?}", batch.items)
    };
    assert_eq!(before, None);
    let key = c.key(2).unwrap();
    let ids: Vec<NodeId> = c.nodes[key as usize]
        .children
        .iter()
        .map(|&k| c.nodes[k as usize].id)
        .collect();
    assert_eq!(ids, [8, 6, moved]);
    assert_eq!(frame_of(&batch, 6), Some(rect(0.0, 60.0, 300.0, 100.0)));
    assert_eq!(frame_of(&batch, moved), frame_of(&batch, 6));
    // Released with the input.
    apply(&mut c, vec![Op::Release { id: 6 }]);
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { id } if *id == moved))
    );
    assert!(c.key(moved).is_err());
}

#[test]
fn an_input_reports_its_scrolling_to_watches() {
    let (mut c, _) = input_view(true);
    c.set_input_scroll(
        6,
        point(px(0.0), px(40.0)),
        size_pt(280.0, 400.0),
        size_pt(280.0, 90.0),
    );
    let report = c.scroll_report(6).expect("a report");
    assert_eq!(report.offset, point(px(0.0), px(40.0)));
    assert_eq!(report.content_size, size_pt(280.0, 400.0));
    assert_eq!(report.size, size_pt(280.0, 90.0));
}

thread_local! {
    static INPUT_WATCHED: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
    static INPUT_HEARD: Cell<Option<f32>> = const { Cell::new(None) };
}

/// A multiline input without a bar of its own, and a scroll bar of the
/// app's (a watch of the input's scrolling) while `INPUT_WATCHED` holds.
#[component]
fn WatchedInput() -> impl IntoElement {
    let watching = signal(true);
    INPUT_WATCHED.with(|w| w.set(Some(watching)));
    let field = element_ref();
    view()
        .child(
            input()
                .element_ref(&field)
                .multiline(true)
                .scrollbar(false)
                .w(px(300.0))
                .h(px(100.0)),
        )
        .child(dynamic(move || {
            if watching.get() {
                watch_scroll(
                    move || field.node(),
                    |e: &ScrollEvent| INPUT_HEARD.with(|h| h.set(Some(e.offset.y.0))),
                );
            }
            view()
        }))
}

/// The config the last batch sent an input, if it sent one.
fn any_input_config(batch: &MountBatch) -> Option<crate::InputConfig> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::Input { config, .. } => Some((**config).clone()),
        _ => None,
    })
}

#[test]
fn a_watched_input_reports_its_scrolling_without_a_bar_of_its_own() {
    INPUT_HEARD.with(|h| h.set(None));
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<WatchedInput>(|| ()));
    let mut batch = c.commit().unwrap();
    let id = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Create {
                id,
                kind: ViewKind::Input,
            } => Some(*id),
            _ => None,
        })
        .expect("the input");
    // The watch finds its target once it is mounted, in a later round.
    while let Some(next) = c.commit() {
        batch.items.extend(next.items);
    }
    let config = any_input_config(&batch).expect("the input's config");
    assert!(config.report_scroll, "watched: its scrolling is reported");
    assert!(!config.scrollbar_visible, "`scrollbar(false)`");
    c.set_input_scroll(
        id,
        point(px(0.0), px(30.0)),
        size_pt(300.0, 400.0),
        size_pt(300.0, 100.0),
    );
    let _ = c.commit();
    assert_eq!(
        INPUT_HEARD.with(Cell::get),
        Some(30.0),
        "the watch hears it"
    );
    // No watch left: the platform stops reporting.
    let watching = INPUT_WATCHED.with(Cell::get).unwrap();
    {
        let _entered = c.components.runtime.enter();
        watching.set(false);
    }
    let mut batch = c.commit().unwrap();
    while let Some(next) = c.commit() {
        batch.items.extend(next.items);
    }
    let config = any_input_config(&batch).expect("the input's config again");
    assert!(!config.report_scroll);
}

#[test]
fn a_theme_of_the_views_own_shows_a_bar_and_false_none() {
    let theme = ScrollbarSetting::Themed(std::sync::Arc::new(json!({ "mode": "always" })));
    let (_, batch) = scroll_view(false, Some(theme));
    assert_eq!(bars_in(&batch).len(), 1);
    assert_eq!(indicator(&batch), Some(false));
    let (_, batch) = scroll_view(true, Some(ScrollbarSetting::Hidden));
    assert!(bars_in(&batch).is_empty());
    assert_eq!(indicator(&batch), Some(false));
}

#[test]
fn turning_bars_off_releases_them_and_brings_the_indicator_back() {
    let (mut c, batch) = scroll_view(true, None);
    let [bar] = bars_in(&batch)[..] else {
        panic!("one bar")
    };
    c.set_builtin_scrollbars(None);
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { id } if *id == bar)),
        "{:?}",
        batch.items
    );
    assert_eq!(indicator(&batch), Some(true));
    assert!(c.decorated.is_empty());
    assert_eq!(BARS_CLEANED.with(Cell::get), 1, "the bar's cleanup ran");
}

#[test]
fn a_scrollbar_turned_off_releases_its_bar_in_the_runtime() {
    let (mut c, batch) = scroll_view(true, Some(ScrollbarSetting::Shown));
    let [bar] = bars_in(&batch)[..] else {
        panic!("one bar")
    };
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Scrollbar(ScrollbarSetting::Hidden),
        }],
    );
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { id } if *id == bar)),
        "{:?}",
        batch.items
    );
    assert_eq!(BARS_CLEANED.with(Cell::get), 1, "the bar's cleanup ran");
}

#[test]
fn a_view_the_set_makes_no_bar_for_keeps_its_indicator() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.scrollbars_from(bars);
    c.set_components(registry);
    c.set_builtin_scrollbars(Some(app_theme()));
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
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(bars_in(&batch).is_empty());
    assert_eq!(indicator(&batch), Some(true));
}

#[test]
fn releasing_the_view_releases_its_bar() {
    let (mut c, batch) = scroll_view(true, None);
    let [bar] = bars_in(&batch)[..] else {
        panic!("one bar")
    };
    apply(&mut c, vec![Op::Release { id: 4 }, Op::Release { id: 2 }]);
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { id } if *id == bar))
    );
    assert!(c.key(bar).is_err());
    assert!(c.decorated.is_empty());
}
