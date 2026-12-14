//! `TitleBar`: its content keeps clear of the window controls where it
//! meets them, wherever it is in the window, in the batch that puts it
//! there, also when a container around it moves it without changing its
//! frame in its parent (a sidebar hidden beside a pane that keeps its
//! width), and with the window's width of that same layout, whatever the
//! window last reported. A batch of its content under the controls is a
//! frame the platform may draw.

use std::cell::Cell;

use nsh_base::title_bar;
use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountBatch, MountItem, NodeId, Size,
    desktop::WindowState,
    element::{Environment, Root},
    geometry::{Bounds, Edges, Points},
    platform::Os,
    prelude::*,
};

thread_local! {
    /// Whether the sidebar starts shown.
    static STARTS_OPEN: Cell<bool> = const { Cell::new(true) };
    /// Whether the sidebar and its pane are at the window's right.
    static AT_RIGHT: Cell<bool> = const { Cell::new(false) };
    /// Whether the pane takes the rest of the window (else 200 points).
    static FLEXIBLE: Cell<bool> = const { Cell::new(false) };
}

/// A sidebar 120 points wide that a press hides, and beside it a pane
/// that moves to the window's edge in its place: 200 points wide, keeping
/// its width (its title bar keeps its frame in it), or taking the rest of
/// the window. The bar holds a title that takes the rest of its row: the
/// title's frame is the room the padding leaves.
#[component]
fn Sidebar() -> impl IntoElement {
    let open = signal(STARTS_OPEN.get());
    let bar = title_bar()
        .test_id("bar")
        .child(view().test_id("title").flex_1().h(px(18.0)));
    let toggle = view()
        .test_id("toggle")
        .absolute()
        .bottom(px(0.0))
        .w(px(20.0))
        .h(px(20.0))
        .on_press(move || open.update(|o| *o = !*o));
    if FLEXIBLE.get() {
        return view()
            .size_full()
            .flex_row()
            .child(when(move || open.get(), || view().w(px(120.0))))
            .child(view().test_id("pane").flex_1().child(bar))
            .child(toggle);
    }
    let inset = move || px(if open.get() { 120.0 } else { 0.0 });
    let pane = view()
        .test_id("pane")
        .absolute()
        .top(px(0.0))
        .w(px(200.0))
        .h(px(300.0))
        .child(bar);
    let pane = if AT_RIGHT.get() {
        pane.right(inset)
    } else {
        pane.left(inset)
    };
    view().size_full().child(pane).child(toggle)
}

/// The views of the app, by test id, from its first batch.
struct Views {
    toggle: NodeId,
    pane: NodeId,
    bar: NodeId,
    title: NodeId,
}

impl Views {
    fn of(batch: &MountBatch) -> Self {
        let id = |name: &str| {
            batch
                .items
                .iter()
                .find_map(|i| match i {
                    MountItem::ViewProps { id, props }
                        if props.test_id.as_deref() == Some(name) =>
                    {
                        Some(*id)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("the view `{name}`"))
        };
        Self {
            toggle: id("toggle"),
            pane: id("pane"),
            bar: id("bar"),
            title: id("title"),
        }
    }
}

/// The frames a batch sent view `id`, in order.
fn frames(batch: &MountBatch, id: NodeId) -> Vec<Bounds<Points>> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Frame { id: of, frame } if *of == id => Some(*frame),
            _ => None,
        })
        .collect()
}

/// Where the batch put the title in the bar and how wide, each time it
/// did: its left padding and the room both paddings leave.
fn titles(batch: &MountBatch, views: &Views) -> Vec<(f32, f32)> {
    frames(batch, views.title)
        .iter()
        .map(|f| (f.origin.x.0, f.size.width.0))
        .collect()
}

/// The app in an 800 x 600 window on `os` whose controls take `area` of
/// its 28 point high title bar; its first batch.
fn start(
    os: Os,
    area: Edges<Points>,
    open: bool,
    at_right: bool,
    flexible: bool,
) -> (Core<ApproxTextEngine>, MountBatch, Views) {
    STARTS_OPEN.set(open);
    AT_RIGHT.set(at_right);
    FLEXIBLE.set(flexible);
    let mut core = Core::new(ApproxTextEngine, Size::new(px(800.0), px(600.0)));
    core.set_environment(Environment {
        os,
        window: Size::new(px(800.0), px(600.0)),
        title_bar: area,
        ..Default::default()
    });
    core.mount_root(&Root::of::<Sidebar>());
    let batch = core.commit().expect("the first frame");
    let views = Views::of(&batch);
    (core, batch, views)
}

/// Controls taking `left` and `right` points of a 28 point high bar.
fn controls(left: f32, right: f32) -> Edges<Points> {
    Edges {
        top: px(28.0),
        right: px(right),
        bottom: px(0.0),
        left: px(left),
    }
}

/// Hides or shows the sidebar; the batch of that.
fn toggle(core: &mut Core<ApproxTextEngine>, views: &Views) -> MountBatch {
    assert!(core.component_event(views.toggle, EventKind::Press, &EventPayload::None));
    core.commit().expect("the pane moves")
}

#[test]
fn the_content_steps_aside_in_the_batch_that_moves_the_bar_to_the_controls() {
    // macOS: the traffic lights take the window's 78 leftmost points.
    let (mut core, batch, views) = start(Os::MacOs, controls(78.0, 0.0), true, false, false);
    // Past the sidebar the bar is clear of the controls, from the start.
    assert_eq!(titles(&batch, &views), [(0.0, 200.0)]);
    assert!(core.commit().is_none(), "settled in the first batch");
    for (hidden, title, pane_x) in [(true, (78.0, 122.0), 0.0), (false, (0.0, 200.0), 120.0)] {
        let batch = toggle(&mut core, &views);
        // The pane moves in this batch; the bar keeps its frame in it.
        let panes = frames(&batch, views.pane);
        assert_eq!(panes.len(), 1, "sidebar hidden: {hidden}");
        assert_eq!(panes[0].origin.x.0, pane_x);
        assert!(
            frames(&batch, views.bar).is_empty(),
            "the bar's own frame stays"
        );
        // The title goes straight to its place: no frame under the
        // controls on the way.
        assert_eq!(titles(&batch, &views), [title], "sidebar hidden: {hidden}");
        assert!(core.commit().is_none(), "nothing left for a later batch");
    }
}

#[test]
fn a_bar_made_at_the_controls_is_clear_of_them_in_its_first_batch() {
    let (mut core, batch, views) = start(Os::MacOs, controls(78.0, 0.0), false, false, false);
    // A view made in this batch: what counts is the frame it ends with.
    assert_eq!(titles(&batch, &views).last(), Some(&(78.0, 122.0)));
    assert!(core.commit().is_none(), "settled in the first batch");
}

#[test]
fn a_bar_in_a_pane_that_takes_the_rest_ends_each_batch_clear_of_the_controls() {
    // The pane grows into the sidebar's place: the bar's own frame changes
    // too. Its first round lays the title out at the bar's start, the
    // next one past the controls, both in the batch; the platform draws
    // the last.
    let (mut core, batch, views) = start(Os::MacOs, controls(78.0, 0.0), true, false, true);
    assert_eq!(titles(&batch, &views).last(), Some(&(0.0, 680.0)));
    assert!(core.commit().is_none());
    for (hidden, title) in [(true, (78.0, 722.0)), (false, (0.0, 680.0))] {
        let batch = toggle(&mut core, &views);
        assert_eq!(
            frames(&batch, views.pane).len(),
            1,
            "sidebar hidden: {hidden}"
        );
        assert_eq!(
            titles(&batch, &views).last(),
            Some(&title),
            "sidebar hidden: {hidden}"
        );
        assert!(core.commit().is_none(), "nothing left for a later batch");
    }
}

#[test]
fn controls_at_the_right_pad_the_bar_that_moves_to_the_right_edge() {
    // Windows: the caption buttons take the window's 138 rightmost points.
    // The pane spans 480 to 680 beside the sidebar: its last 18 points
    // reach the buttons (from 662).
    let (mut core, batch, views) = start(Os::Windows, controls(0.0, 138.0), true, true, false);
    assert_eq!(titles(&batch, &views).last(), Some(&(0.0, 182.0)));
    assert!(core.commit().is_none());
    for (hidden, title, pane_x) in [(true, (0.0, 62.0), 600.0), (false, (0.0, 182.0), 480.0)] {
        let batch = toggle(&mut core, &views);
        let panes = frames(&batch, views.pane);
        assert_eq!(panes.len(), 1, "sidebar hidden: {hidden}");
        assert_eq!(panes[0].origin.x.0, pane_x);
        assert!(
            frames(&batch, views.bar).is_empty(),
            "the bar's own frame stays"
        );
        assert_eq!(titles(&batch, &views), [title], "sidebar hidden: {hidden}");
        assert!(core.commit().is_none(), "nothing left for a later batch");
    }
}

#[test]
fn the_window_width_is_the_one_laid_out_not_the_one_reported() {
    // Windows reports a maximized window's state before laying out its new
    // size, and none during a resize drag: a reported width that is not
    // the laid out one changes nothing.
    let (mut core, batch, views) = start(Os::Windows, controls(0.0, 138.0), false, true, false);
    assert_eq!(titles(&batch, &views).last(), Some(&(0.0, 62.0)));
    for reported in [1920.0, 600.0] {
        let mut state = WindowState::default();
        state.content_bounds = Bounds::new(
            nsh_core::geometry::point(px(0.0), px(0.0)),
            Size::new(px(reported), px(600.0)),
        );
        core.set_environment(Environment {
            os: Os::Windows,
            window: Size::new(px(800.0), px(600.0)),
            title_bar: controls(0.0, 138.0),
            window_state: Some(state),
            ..Default::default()
        });
        let batch = core.commit();
        assert!(
            batch.is_none_or(|b| frames(&b, views.title).is_empty()),
            "reported {reported}: the title stays"
        );
    }
}
