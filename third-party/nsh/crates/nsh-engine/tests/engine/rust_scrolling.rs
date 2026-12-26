//! How a Rust component's scroll views and lists scroll on the engine:
//! their behavior props reach the platform (and follow what they read),
//! a list's sticky rows, keyboard dismissal, scroll and pull values go
//! with its configuration, its own pull to refresh with its behavior, and
//! the zoom and pulls the platform reports reach the listeners.

use std::time::Duration;

use crossbeam_channel::Receiver;
use nsh_core::{
    ApproxTextEngine, EventKind, EventPayload, KeyboardDismissMode, MountBatch, MountItem, NodeId,
    ScrollBehavior, SnapAlignment,
    element::{Root, ScrollEvent},
    geometry::point,
    prelude::*,
};
use nsh_engine::{Engine, EngineConfig, LocalEngine};

use crate::ChannelSink;

/// Snapping cards, a zooming view and a list with a sticky first row,
/// and a button locking the first two.
#[component]
fn Scrolling() -> impl IntoElement {
    let unlocked = signal(true);
    let offset = animated_value(0.0);
    let pulled = animated_value(0.0);
    let log = signal(String::from("idle"));
    view()
        .flex_1()
        .child(
            scroll()
                .horizontal()
                .h(px(120.0))
                .snap_interval(px(232.0))
                .snap_alignment(SnapAlignment::Center)
                .deceleration(0.99)
                .disable_interval_momentum(true)
                .scrollable(move || unlocked.get())
                .child(view().w(px(2000.0)).h(px(100.0))),
        )
        .child(
            scroll()
                .h(px(200.0))
                .zoom_range(0.5, 5.0)
                .bounces_zoom(move || unlocked.get())
                .on_scroll(move |e: &ScrollEvent| {
                    log.set(format!("{:.2}x at {}", e.zoom_scale, e.offset.x.0))
                })
                .child(view().size(px(400.0))),
        )
        .child(
            list(
                || 50_usize,
                |at| text(format!("row {}", at.index())).h(px(40.0)),
            )
            .estimated_item_size(px(40.0))
            .h(px(300.0))
            .sticky_header_indices([0])
            .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
            .scroll_value(&offset)
            .pull_value(&pulled)
            .refresh_indicator(Some(px(72.0)))
            .on_refresh(move |_: &()| log.set("refreshing".into())),
        )
        .child(text("Lock").on_press(move |_: &()| unlocked.set(false)))
        .child(text(move || log.get()))
}

/// What the platform was sent about scrolling, by node.
#[derive(Default)]
struct Seen {
    texts: Vec<(NodeId, String)>,
    behaviors: Vec<(NodeId, ScrollBehavior)>,
    configs: Vec<(NodeId, MountItem)>,
    sticky: Vec<NodeId>,
    values: Vec<nsh_core::animation::NodeId>,
}

impl Seen {
    fn drain(&mut self, rx: &Receiver<MountBatch>) {
        while let Ok(batch) = rx.recv_timeout(Duration::from_millis(300)) {
            for item in batch.items {
                match item {
                    MountItem::Text { id, ref text, .. } => {
                        self.texts.retain(|t| t.0 != id);
                        self.texts.push((id, text.text.clone()));
                    }
                    MountItem::ScrollBehavior { id, ref behavior } => {
                        self.behaviors.retain(|b| b.0 != id);
                        self.behaviors.push((id, (**behavior).clone()));
                    }
                    MountItem::ScrollConfig { id, .. } => self.configs.push((id, item)),
                    MountItem::StickyCells { id, ref cells } if !cells.is_empty() => {
                        self.sticky.push(id)
                    }
                    MountItem::Animation(nsh_core::animation::AnimationOp::CreateValue {
                        node,
                        ..
                    }) => self.values.push(node),
                    _ => {}
                }
            }
        }
    }

    fn text(&self, text: &str) -> NodeId {
        self.texts
            .iter()
            .find(|t| t.1 == text)
            .unwrap_or_else(|| panic!("no {text}: {:?}", self.texts))
            .0
    }

    fn shows(&self, text: &str) -> bool {
        self.texts.iter().any(|t| t.1 == text)
    }

    /// The scroll views' behaviors, in the order they were made.
    fn behaviors(&self) -> Vec<(NodeId, ScrollBehavior)> {
        let mut all = self.behaviors.clone();
        all.sort_by_key(|b| b.0);
        all
    }
}

fn start() -> (Engine, Receiver<MountBatch>, Seen) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let engine = Engine::start(
        EngineConfig::new(Root::of::<Scrolling>()),
        || ApproxTextEngine,
        ChannelSink(tx),
    )
    .unwrap();
    crate::wait_until(|| !rx.is_empty());
    let mut seen = Seen::default();
    seen.drain(&rx);
    (engine, rx, seen)
}

#[test]
fn rust_scroll_views_and_lists_send_how_they_scroll() {
    let (engine, rx, mut seen) = start();
    let [(cards, snapping), (zoom, zooming), ..] = &seen.behaviors()[..] else {
        panic!("scroll behaviors: {:?}", seen.behaviors);
    };
    let (cards, zoom) = (*cards, *zoom);
    assert_eq!(
        (
            snapping.snap_interval,
            snapping.snap_alignment,
            snapping.deceleration,
            snapping.one_step,
            snapping.enabled
        ),
        (px(232.0), SnapAlignment::Center, 0.99, true, true)
    );
    assert_eq!((zooming.min_zoom, zooming.max_zoom), (0.5, 5.0));
    assert!(zooming.bounces_zoom);

    // The list: its sticky row, how dragging dismisses the keyboard and the
    // value its offset feeds.
    let (list, config) = seen
        .configs
        .iter()
        .find(|(id, _)| seen.sticky.contains(id))
        .expect("the list's configuration and sticky row");
    let MountItem::ScrollConfig {
        keyboard_dismiss,
        scroll_value,
        pull_value,
        ..
    } = config
    else {
        unreachable!()
    };
    assert_eq!(*keyboard_dismiss, KeyboardDismissMode::Interactive);
    assert_eq!(*scroll_value, seen.values.first().copied());
    assert!(scroll_value.is_some());
    assert_eq!(*pull_value, seen.values.get(1).copied());
    assert!(pull_value.is_some());
    let list = *list;
    // It draws its own refresh indicator, 72 tall.
    let behaviors = seen.behaviors();
    let refresh = &behaviors.iter().find(|b| b.0 == list).unwrap().1;
    assert_eq!(refresh.refresh_indicator, Some(px(72.0)));

    // The props follow what they read.
    engine
        .control()
        .dispatch_event(seen.text("Lock"), EventKind::Press, EventPayload::None);
    seen.drain(&rx);
    let behaviors = seen.behaviors();
    let of = |id| &behaviors.iter().find(|b| b.0 == id).unwrap().1;
    assert!(!of(cards).enabled, "scrolling turned off");
    assert!(!of(zoom).bounces_zoom);

    // The zoom the platform reports comes with the next scroll event.
    engine.control().zoom(zoom, 2.0);
    engine
        .control()
        .scroll(zoom, point(px(40.0), px(30.0)), u32::MAX);
    seen.drain(&rx);
    assert!(seen.shows("2.00x at 40"), "{:?}", seen.texts);

    // A pull reaches the list's listener.
    engine
        .control()
        .dispatch_event(list, EventKind::Refresh, EventPayload::None);
    seen.drain(&rx);
    assert!(seen.shows("refreshing"), "{:?}", seen.texts);
}

#[derive(Clone, PartialEq, Props)]
struct ThrottleProps {
    ms: f32,
}

/// A scroll view reporting its offsets into a text, with `ms` as its
/// `scrollEventThrottle`.
#[component]
fn ThrottledScroll(props: ThrottleProps) -> impl IntoElement {
    let offset = signal(0.0);
    view()
        .flex_1()
        .child(
            scroll()
                .h(px(100.0))
                .event_throttle(props.ms)
                .on_scroll(move |e: &ScrollEvent| offset.set(e.offset.y.0))
                .child(view().h(px(1000.0))),
        )
        .child(text(move || format!("{}", offset.get())))
}

/// The nonempty offset texts and pump deadlines two scroll reports produce.
fn two_scrolls_with_throttle(ms: f32) -> (Vec<String>, Vec<Option<nsh_core::time::Instant>>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let root = Root::new::<ThrottledScroll>(move || ThrottleProps { ms });
    let mut engine =
        LocalEngine::start(EngineConfig::new(root), ApproxTextEngine, ChannelSink(tx)).unwrap();
    let drain = |rx: &Receiver<MountBatch>, texts: &mut Vec<String>| {
        while let Ok(batch) = rx.try_recv() {
            for item in batch.items {
                if let MountItem::Text { text, .. } = item
                    && !text.text.is_empty()
                {
                    texts.push(text.text.clone());
                }
            }
        }
    };
    let mut id = None;
    while let Ok(batch) = rx.try_recv() {
        for item in batch.items {
            if let MountItem::ScrollBehavior { id: scroll, .. } = item {
                id = Some(scroll);
            }
        }
    }
    let id = id.expect("the scroll view mounted");
    let mut texts = Vec::new();
    let mut deadlines = Vec::new();
    for y in [10.0, 20.0] {
        engine.control().scroll(id, point(px(0.0), px(y)), u32::MAX);
        deadlines.push(engine.pump());
        drain(&rx, &mut texts);
    }
    (texts, deadlines)
}

#[test]
fn scroll_event_throttle_infinity_does_not_panic() {
    let (texts, _) = two_scrolls_with_throttle(f32::INFINITY);
    assert_eq!(texts, ["10", "20"]);
}

#[test]
fn scroll_event_throttle_duration_overflow_does_not_panic() {
    let (texts, deadlines) = two_scrolls_with_throttle(3.4e38);
    assert_eq!(texts, ["10"]);
    assert_eq!(deadlines.len(), 2);
    assert!(deadlines[1].is_none());
}

#[test]
fn scroll_event_throttle_instant_overflow_does_not_panic() {
    let (texts, deadlines) = two_scrolls_with_throttle(1e22);
    assert_eq!(texts, ["10"]);
    let throttle = Duration::try_from_secs_f32(1e22 / 1000.0).unwrap();
    if nsh_core::time::now().checked_add(throttle).is_none() {
        assert_eq!(deadlines.len(), 2);
        assert!(deadlines[1].is_none());
    }
}

#[component]
fn ListContentSizeApp() -> impl IntoElement {
    let row_h = signal(40.0f32);
    let list_seen = signal(Vec::<String>::new());
    view()
        .flex_1()
        .child(view().test_id("grow-rows").on_press(move || {
            row_h.update(|h| *h += 25.0);
        }))
        .child(
            list(|| 2usize, move |_at| view().h(move || px(row_h.get())))
                .estimated_item_size(|| px(90.0))
                .w(px(260.0))
                .h(px(120.0))
                .on_content_size_change(move |size: &nsh_core::geometry::Size<Points>| {
                    list_seen.update(|v| {
                        v.push(format!(
                            "{}x{}",
                            size.width.0.round(),
                            size.height.0.round()
                        ))
                    });
                }),
        )
        .child(text(move || format!("list:{}", list_seen.get().join(","))))
}

#[test]
fn rust_list_on_content_size_change_reports_growth() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let root = Root::new::<ListContentSizeApp>(|| ());
    let mut engine =
        LocalEngine::start(EngineConfig::new(root), ApproxTextEngine, ChannelSink(tx)).unwrap();
    let drain = |rx: &Receiver<MountBatch>| {
        let mut texts = Vec::new();
        let mut grow_id = None;
        while let Ok(batch) = rx.try_recv() {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props }
                        if props.test_id.as_deref() == Some("grow-rows") =>
                    {
                        grow_id = Some(id);
                    }
                    MountItem::Text { text, .. } => texts.push(text.text.clone()),
                    _ => {}
                }
            }
        }
        (texts, grow_id)
    };
    engine.pump();
    let (initial, grow_id) = drain(&rx);
    let grow_id = grow_id.expect("grow-rows view mounted");
    assert_eq!(
        initial
            .iter()
            .rfind(|t| t.starts_with("list:"))
            .map(String::as_str),
        Some("list:260x80"),
        "{initial:?}"
    );

    engine.control().dispatch_event(
        grow_id,
        nsh_core::EventKind::Press,
        nsh_core::EventPayload::None,
    );
    engine.pump();
    let (after, _) = drain(&rx);
    assert_eq!(
        after
            .iter()
            .rfind(|t| t.starts_with("list:"))
            .map(String::as_str),
        Some("list:260x80,260x130"),
        "{after:?}"
    );
}
