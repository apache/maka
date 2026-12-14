//! `Collapsible`: with `reveal`, opening and closing animate the frames the
//! region moves natively (a clipped region springing between zero and the
//! content's height, what follows it moving along; the commit's other
//! frames change at once), and the content stays in the tree until the
//! region has closed; without it, or with reduced motion, the content comes
//! and goes at once. On a manual clock, so time moves only when the test
//! says.

use std::sync::{Arc, Mutex};

use nsh_base::collapsible;
use nsh_core::{LayoutCurve, MountItem, NodeId, Size, element::Spring, prelude::*};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    reveal: bool,
    /// A board of fixed height after it, whose row the trigger's press
    /// grows too (live data landing in the same commit).
    board: bool,
    /// The reveal's spring: the default's without one.
    spring: Option<Spring>,
}

/// A 20-point trigger over a 30-point content, in a region; a view after
/// it moves as the region opens and closes.
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let open = signal(false);
    let tick = signal(false);
    let board = props.board;
    view()
        .child(
            view().test_id("region").child(
                collapsible()
                    .open(open)
                    .reveal(props.reveal)
                    .reveal_spring(props.spring)
                    .content(view().test_id("details").h(px(30.0)).child(text("Details")))
                    .child(
                        view()
                            .test_id("trigger")
                            .h(px(20.0))
                            .on_press(move || {
                                open.update(|o| *o = !*o);
                                tick.update(|t| *t = !*t);
                            })
                            .child(text("Summary")),
                    ),
            ),
        )
        .child(view().test_id("after").h(px(20.0)).child(text("After")))
        .child(when(
            move || board,
            move || {
                view().test_id("board").h(px(40.0)).child(
                    view()
                        .test_id("row")
                        .style_with(move |s| s.h(px(if tick.get() { 20.0 } else { 10.0 }))),
                )
            },
        ))
}

/// The items of each step's batches, by step.
type Seen = Arc<Mutex<Vec<(String, Vec<MountItem>)>>>;

struct App {
    app: Headless,
    seen: Seen,
}

fn start(reveal: bool, reduce_motion: bool) -> App {
    start_with(
        HarnessProps {
            reveal,
            board: false,
            spring: None,
        },
        reduce_motion,
    )
}

fn start_with(props: HarnessProps, reduce_motion: bool) -> App {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props.clone()
        }))
    };
    config.environment.reduce_motion = reduce_motion;
    let mut app = Headless::start(config).expect("the engine starts");
    let seen: Seen = Arc::default();
    let into = seen.clone();
    app.observe(move |step, batch| {
        into.lock()
            .unwrap()
            .push((step.to_owned(), batch.items.clone()));
    });
    app.first_render().unwrap();
    app.wait_for("Summary").unwrap();
    App { app, seen }
}

impl App {
    /// Presses the trigger and returns the items of the batches that came.
    fn toggle(&mut self) -> Vec<MountItem> {
        self.seen.lock().unwrap().clear();
        self.app.press("id:trigger").unwrap();
        self.items()
    }

    /// Presses the trigger and returns the batches that came.
    fn toggle_batches(&mut self) -> Vec<Vec<MountItem>> {
        self.seen.lock().unwrap().clear();
        self.app.press("id:trigger").unwrap();
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, items)| items.clone())
            .collect()
    }

    /// The items that came since the last toggle.
    fn items(&self) -> Vec<MountItem> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .flat_map(|(_, items)| items.iter().cloned())
            .collect()
    }

    /// The view with test id `test_id`, from every batch so far.
    fn id(&self, all: &[MountItem], test_id: &str) -> NodeId {
        all.iter()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no view {test_id}"))
    }
}

/// The last frame `items` give `id`: its y and height.
fn frame(items: &[MountItem], id: NodeId) -> Option<(f32, f32)> {
    items.iter().rev().find_map(|i| match i {
        MountItem::Frame { id: at, frame } if *at == id => {
            Some((frame.origin.y.0, frame.size.height.0))
        }
        _ => None,
    })
}

/// Whether `items` animate the commit's frames with the reveal's default
/// spring.
fn reveals(items: &[MountItem]) -> bool {
    reveals_on(items, Spring::new(180.0))
}

/// Whether `items` animate the commit's frames with `spring`.
fn reveals_on(items: &[MountItem], spring: Spring) -> bool {
    items.iter().any(|i| {
        matches!(i, MountItem::LayoutAnimation(a)
            if a.create.is_none()
                && a.delete.is_none()
                && a.update.is_some_and(|u| u.curve == LayoutCurve::Spring(spring)))
    })
}

/// Whether `items` take the view `id`, or a view around it (as `inserts`
/// placed them), out of the tree. While the region is closed its content is
/// clipped away, so the screen does not show it whether it is there or not:
/// the batches say.
fn detaches(items: &[MountItem], inserts: &[MountItem], id: NodeId) -> bool {
    let mut chain = vec![id];
    while chain.len() < 64 {
        let at = *chain.last().unwrap();
        let parent = inserts.iter().rev().find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == at => Some(*parent),
            _ => None,
        });
        match parent {
            Some(parent) => chain.push(parent),
            None => break,
        }
    }
    items.iter().any(
        |i| matches!(i, MountItem::Remove { id } | MountItem::Delete { id } if chain.contains(id)),
    )
}

/// Whether the last frame `batches` give `id` animates (`None`: they give
/// it none): the platforms animate a frame with the last layout animation
/// before it in its batch.
fn frame_motion(batches: &[Vec<MountItem>], id: NodeId) -> Option<bool> {
    let mut found = None;
    for items in batches {
        let mut animated = false;
        for item in items {
            match item {
                MountItem::LayoutAnimation(a) => animated = a.update.is_some(),
                MountItem::Frame { id: at, .. } if *at == id => found = Some(animated),
                _ => {}
            }
        }
    }
    found
}

fn any_layout_animation(items: &[MountItem]) -> bool {
    items
        .iter()
        .any(|i| matches!(i, MountItem::LayoutAnimation(_)))
}

#[test]
fn a_reveal_keeps_the_content_until_the_region_has_closed() {
    let mut app = start(true, false);
    let first: Vec<MountItem> = app.items();
    let after = app.id(&first, "after");
    let region = app.id(&first, "region");
    assert_eq!(
        frame(&first, region).map(|f| f.1),
        Some(20.0),
        "the trigger"
    );
    assert!(!app.app.shows("Details"), "collapsed: no content");
    assert_eq!(
        frame(&first, after).map(|f| f.0),
        Some(20.0),
        "after the trigger"
    );

    // Open: the commit's frames spring, the content in at once (clipped).
    let opened = app.toggle();
    assert!(reveals(&opened), "the opening commit animates its frames");
    assert!(app.app.shows("Details"));
    assert_eq!(
        frame(&opened, after).map(|f| f.0),
        Some(50.0),
        "below the content"
    );
    assert_eq!(
        frame(&opened, region).map(|f| f.1),
        Some(50.0),
        "and the content"
    );
    // Small: the animation, the content's views and texts, the frames that
    // move (the clip, the region, the view after it).
    assert!(opened.len() <= 24, "{} items: {opened:#?}", opened.len());

    // Close: the frames spring back and the content stays meanwhile.
    let closed = app.toggle();
    assert!(reveals(&closed), "the closing commit animates its frames");
    assert_eq!(
        frame(&closed, after).map(|f| f.0),
        Some(20.0),
        "back under the trigger"
    );
    assert_eq!(
        frame(&closed, region).map(|f| f.1),
        Some(20.0),
        "the trigger"
    );
    // Made in the first render or on opening (a fill of the harness's).
    let inserts: Vec<MountItem> = first.iter().chain(&opened).cloned().collect();
    let details = app.id(&inserts, "details");
    assert!(
        !detaches(&closed, &inserts, details),
        "kept while the region closes"
    );
    assert!(!app.app.shows("Details"), "clipped by the closed region");
    assert!(closed.len() <= 10, "{} items: {closed:#?}", closed.len());
    app.seen.lock().unwrap().clear();
    app.app
        .run_for(std::time::Duration::from_millis(200))
        .unwrap();
    assert!(!detaches(&app.items(), &inserts, details), "still closing");
    app.seen.lock().unwrap().clear();
    app.app
        .run_for(std::time::Duration::from_millis(100))
        .unwrap();
    let removed = app.items();
    assert!(
        detaches(&removed, &inserts, details),
        "out once closed: {removed:#?}"
    );
    assert!(
        !any_layout_animation(&removed),
        "taking it out animates nothing"
    );
}

#[test]
fn a_reveal_animates_only_the_frames_it_moves() {
    let mut app = start_with(
        HarnessProps {
            reveal: true,
            board: true,
            spring: None,
        },
        false,
    );
    let first = app.items();
    let (after, board, row) = (
        app.id(&first, "after"),
        app.id(&first, "board"),
        app.id(&first, "row"),
    );
    for step in ["open", "close"] {
        let batches = app.toggle_batches();
        assert_eq!(
            frame_motion(&batches, after),
            Some(true),
            "{step}: moved along"
        );
        assert_eq!(
            frame_motion(&batches, board),
            Some(true),
            "{step}: moved along"
        );
        assert_eq!(
            frame_motion(&batches, row),
            Some(false),
            "{step}: a row of the board changed in the same commit, at once: {batches:#?}"
        );
    }
}

#[test]
fn a_reveal_moves_on_the_apps_spring() {
    // Underdamped (a ratio of about 0.72): it settles in about 384 ms,
    // where the default settles in about 265.
    let spring = Spring {
        stiffness: 620.0,
        damping: 36.0,
        ..Spring::default()
    };
    let mut app = start_with(
        HarnessProps {
            reveal: true,
            board: false,
            spring: Some(spring),
        },
        false,
    );
    let first = app.items();
    let opened = app.toggle();
    assert!(reveals_on(&opened, spring), "opens on it: {opened:#?}");
    assert!(!reveals(&opened), "not on the default");
    let closed = app.toggle();
    assert!(reveals_on(&closed, spring), "closes on it");
    let inserts: Vec<MountItem> = first.iter().chain(&opened).cloned().collect();
    let details = app.id(&inserts, "details");
    app.seen.lock().unwrap().clear();
    app.app
        .run_for(std::time::Duration::from_millis(300))
        .unwrap();
    assert!(
        !detaches(&app.items(), &inserts, details),
        "kept while its spring has not settled"
    );
    app.seen.lock().unwrap().clear();
    app.app
        .run_for(std::time::Duration::from_millis(100))
        .unwrap();
    assert!(detaches(&app.items(), &inserts, details), "out once it has");
}

#[test]
fn with_reduced_motion_the_apps_spring_does_not_move() {
    let mut app = start_with(
        HarnessProps {
            reveal: true,
            board: false,
            spring: Some(Spring {
                stiffness: 620.0,
                damping: 36.0,
                ..Spring::default()
            }),
        },
        true,
    );
    let opened = app.toggle();
    assert!(app.app.shows("Details"));
    assert!(!any_layout_animation(&opened), "no motion");
    let closed = app.toggle();
    assert!(!app.app.shows("Details"), "out at once");
    assert!(!any_layout_animation(&closed), "no motion");
}

#[test]
fn opening_again_while_it_closes_keeps_the_content() {
    let mut app = start(true, false);
    app.toggle();
    app.toggle();
    app.app
        .run_for(std::time::Duration::from_millis(100))
        .unwrap();
    let reopened = app.toggle();
    assert!(reveals(&reopened));
    app.app
        .run_for(std::time::Duration::from_millis(400))
        .unwrap();
    assert!(app.app.shows("Details"), "open: the closing's end is void");
}

#[test]
fn with_reduced_motion_a_reveal_closes_at_once() {
    let mut app = start(true, true);
    let opened = app.toggle();
    assert!(app.app.shows("Details"));
    assert!(!any_layout_animation(&opened), "no motion");
    let closed = app.toggle();
    assert!(!app.app.shows("Details"), "out at once");
    assert!(!any_layout_animation(&closed), "no motion");
}

#[test]
fn without_reveal_the_content_comes_and_goes_at_once() {
    let mut app = start(false, false);
    let opened = app.toggle();
    assert!(app.app.shows("Details"));
    assert!(!any_layout_animation(&opened));
    let closed = app.toggle();
    assert!(!app.app.shows("Details"), "out at once");
    assert!(!any_layout_animation(&closed));
}

#[derive(Clone, PartialEq, Props)]
struct InteractiveProps {
    block_parent: bool,
}

#[component]
fn InteractiveHarness(props: InteractiveProps) -> impl IntoElement {
    let open = signal(false);
    let hits = signal(0u32);
    view()
        .when(props.block_parent, |v| {
            v.pointer_events(PointerEvents::None)
        })
        .child(
            view().test_id("region").child(
                collapsible()
                    .open(open)
                    .reveal(true)
                    .content(
                        view()
                            .test_id("inside-action")
                            .h(px(30.0))
                            .on_press(move || hits.update(|n| *n += 1))
                            .child(text("InsideAction")),
                    )
                    .child(
                        view()
                            .test_id("trigger")
                            .h(px(20.0))
                            .on_press(move || open.update(|o| *o = !*o))
                            .child(text("Summary")),
                    ),
            ),
        )
        .child(text(move || format!("hits:{}", hits.get())))
}

fn start_interactive(block_parent: bool) -> App {
    let config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<InteractiveHarness>(
            move || InteractiveProps { block_parent },
        ))
    };
    let mut app = Headless::start(config).expect("the engine starts");
    let seen: Seen = Arc::default();
    let into = seen.clone();
    app.observe(move |step, batch| {
        into.lock()
            .unwrap()
            .push((step.to_owned(), batch.items.clone()));
    });
    app.first_render().unwrap();
    app.wait_for("Summary").unwrap();
    App { app, seen }
}

fn reveal_wrapper(items: &[MountItem], region: NodeId) -> Option<NodeId> {
    items.iter().rev().find_map(|i| match i {
        MountItem::Insert { parent, child, .. } if *parent == region => Some(*child),
        _ => None,
    })
}

fn view_props_for(items: &[MountItem], id: NodeId) -> Option<(bool, PointerEvents)> {
    items.iter().rev().find_map(|i| match i {
        MountItem::ViewProps { id: at, props } if *at == id => {
            Some((props.accessibility.hidden, props.pointer_events))
        }
        _ => None,
    })
}

#[test]
fn closing_reveal_hides_accessibility_and_pointer_events_at_once() {
    let mut app = start_interactive(false);
    let first = app.items();
    let region = app.id(&first, "region");
    // The second child of `region`'s collapsible root is the reveal wrapper
    // (after `props.children`), so take the last inserted child under `region`.
    let collapsible_root = first
        .iter()
        .find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *parent == region => Some(*child),
            _ => None,
        })
        .expect("collapsible root");
    let wrapper = reveal_wrapper(&first, collapsible_root).expect("reveal wrapper");
    assert_eq!(
        view_props_for(&first, wrapper),
        Some((true, PointerEvents::None)),
        "closed at first"
    );

    let opened = app.toggle();
    assert_eq!(
        view_props_for(&opened, wrapper),
        Some((false, PointerEvents::Auto)),
        "interactive while open"
    );
    assert!(
        app.app
            .screen()
            .press_target("id:inside-action")
            .unwrap()
            .is_some()
    );

    // Closing: before advancing the clock, the content is still mounted for
    // the spring reveal, but immediately hidden from a11y and pointer hits.
    let closed = app.toggle();
    assert_eq!(
        view_props_for(&closed, wrapper),
        Some((true, PointerEvents::None)),
        "immediately non-interactive while closing"
    );
    assert_eq!(
        app.app.screen().press_target("id:inside-action").unwrap(),
        None,
        "no ghost press while closing"
    );

    // Re-opening mid-close restores both.
    let reopened = app.toggle();
    assert_eq!(
        view_props_for(&reopened, wrapper),
        Some((false, PointerEvents::Auto)),
        "restored when reopened"
    );
    assert!(
        app.app
            .screen()
            .press_target("id:inside-action")
            .unwrap()
            .is_some()
    );
}

#[test]
fn opening_reveal_does_not_override_blocked_ancestor_pointer_events() {
    #[derive(Clone, PartialEq, Props)]
    struct OpenBlockedProps {}

    #[component]
    fn OpenBlocked(_: OpenBlockedProps) -> impl IntoElement {
        let hits = signal(0u32);
        view()
            .child(
                view()
                    .relative()
                    .h(px(60.0))
                    .child(view().test_id("behind").absolute().inset_0())
                    .child(
                        view()
                            .test_id("blocked-outer")
                            .pointer_events(PointerEvents::None)
                            .child(
                                collapsible()
                                    .open(true)
                                    .reveal(true)
                                    .content(
                                        view()
                                            .test_id("blocked-action")
                                            .h(px(30.0))
                                            .on_press(move || hits.update(|n| *n += 1))
                                            .child(text("BlockedAction")),
                                    )
                                    .child(view().h(px(20.0)).child(text("Header"))),
                            ),
                    ),
            )
            .child(text(move || format!("hits:{}", hits.get())))
    }

    let config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<OpenBlocked>(|| {
            OpenBlockedProps {}
        }))
    };
    let mut blocked_app = Headless::start(config).expect("engine starts");
    let seen: Seen = Arc::default();
    let into = seen.clone();
    blocked_app.observe(move |step, batch| {
        into.lock()
            .unwrap()
            .push((step.to_owned(), batch.items.clone()));
    });
    blocked_app.first_render().unwrap();
    blocked_app.wait_for("BlockedAction").unwrap();
    let items: Vec<MountItem> = seen
        .lock()
        .unwrap()
        .iter()
        .flat_map(|(_, items)| items.iter().cloned())
        .collect();
    let outer_pointer = items.iter().rev().find_map(|i| match i {
        MountItem::ViewProps { props, .. } if props.test_id.as_deref() == Some("blocked-outer") => {
            Some(props.pointer_events)
        }
        _ => None,
    });
    assert_eq!(
        outer_pointer,
        Some(PointerEvents::None),
        "ancestor must stay PointerEvents::None rather than BoxNone"
    );
    assert!(
        blocked_app.press("id:blocked-action").is_err(),
        "open reveal must not receive pointer hits under a PointerEvents::None ancestor"
    );
    blocked_app.wait_for("text:hits:0").unwrap();
}

#[test]
fn overdamped_reveal_spring_does_not_panic_and_uses_fallback_timeout() {
    // Heavily overdamped: in f32, `(zeta * zeta - 1.0).sqrt() == zeta`, so
    // `zeta - root == 0.0` and `Spring::settle_ms()` returns `f32::INFINITY`.
    let spring = Spring {
        stiffness: 100.0,
        damping: 1e6,
        mass: 1.0,
        ..Spring::default()
    };
    assert!(!spring.settle_ms().is_finite());

    let mut app = start_with(
        HarnessProps {
            reveal: true,
            board: false,
            spring: Some(spring),
        },
        false,
    );
    let first = app.items();
    let opened = app.toggle();
    assert!(app.app.shows("Details"));

    let closed = app.toggle();
    let inserts: Vec<MountItem> = first.iter().chain(&opened).cloned().collect();
    let details = app.id(&inserts, "details");
    assert!(!detaches(&closed, &inserts, details), "kept while closing");

    // Non-finite settle times fall back to 1000 ms.
    app.seen.lock().unwrap().clear();
    app.app
        .fast_forward(std::time::Duration::from_millis(900))
        .unwrap();
    assert!(
        !detaches(&app.items(), &inserts, details),
        "still mounted before the 1 s fallback timeout"
    );
    app.seen.lock().unwrap().clear();
    app.app
        .fast_forward(std::time::Duration::from_millis(200))
        .unwrap();
    assert!(
        detaches(&app.items(), &inserts, details),
        "unmounted once the 1 s fallback timeout elapses"
    );
}

#[test]
fn very_low_damping_reveal_spring_caps_close_timeout_at_ten_seconds() {
    // Very low damping produces a huge finite `settle_ms()` (~1.38e34 ms)
    // that saturates `as u64` to `u64::MAX` if unclamped.
    let spring = Spring {
        stiffness: 1.0,
        damping: 1e-30,
        mass: 1.0,
        ..Spring::default()
    };
    assert!(spring.settle_ms().is_finite() && spring.settle_ms() > 10_000.0);

    let mut app = start_with(
        HarnessProps {
            reveal: true,
            board: false,
            spring: Some(spring),
        },
        false,
    );
    let first = app.items();
    let opened = app.toggle();
    assert!(app.app.shows("Details"));

    let closed = app.toggle();
    let inserts: Vec<MountItem> = first.iter().chain(&opened).cloned().collect();
    let details = app.id(&inserts, "details");
    assert!(!detaches(&closed, &inserts, details), "kept while closing");

    // Huge finite settle times are capped at 10 s.
    app.seen.lock().unwrap().clear();
    app.app
        .fast_forward(std::time::Duration::from_millis(9_900))
        .unwrap();
    assert!(
        !detaches(&app.items(), &inserts, details),
        "still mounted before the 10 s cap"
    );
    app.seen.lock().unwrap().clear();
    app.app
        .fast_forward(std::time::Duration::from_millis(200))
        .unwrap();
    assert!(
        detaches(&app.items(), &inserts, details),
        "unmounted once the 10 s cap elapses"
    );
}

#[test]
fn zero_settle_reveal_spring_unmounts_without_fallback_delay() {
    // Non-positive damping causes `Spring::settle_ms()` to return `0.0`,
    // which must stay `0 ms` rather than falling back to 1 s.
    let spring = Spring {
        stiffness: 100.0,
        damping: 0.0,
        mass: 1.0,
        ..Spring::default()
    };
    assert_eq!(spring.settle_ms(), 0.0);

    let mut app = start_with(
        HarnessProps {
            reveal: true,
            board: false,
            spring: Some(spring),
        },
        false,
    );
    let first = app.items();
    let opened = app.toggle();
    assert!(app.app.shows("Details"));

    app.toggle();
    app.app
        .fast_forward(std::time::Duration::from_millis(10))
        .unwrap();
    let inserts: Vec<MountItem> = first.iter().chain(&opened).cloned().collect();
    let details = app.id(&inserts, "details");
    assert!(
        detaches(&app.items(), &inserts, details),
        "0 ms settle time stays 0 ms instead of falling back to 1 s"
    );
}
