//! `TitleBar`: the row an app draws as its window's title bar when the
//! window's `titleBar` style is `hidden`. Its background spans the row;
//! its content keeps clear of the system's window controls (macOS's
//! traffic lights, Windows' caption buttons, GTK's window buttons) where
//! the row actually meets them, so a bar over one pane of a split view
//! only steps aside on the pane at the window's edge.

use nsh_core::{
    element::{LayoutCurve, LayoutTransition, desktop::current_window},
    geometry::{Edges, Points},
    prelude::*,
};

/// How the bar's content moves aside when the controls come into a bar
/// that keeps its height (macOS's traffic lights in full screen, shown
/// while the pointer is at the top of the screen), and back when they go:
/// as long as the system takes to bring them in.
const MAKE_ROOM: LayoutTransition = LayoutTransition::new(LayoutCurve::EaseOut, 180.0);

/// The props of [`TitleBar`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct TitleBarProps {
    /// What the bar holds (a title, a sidebar toggle, the app's buttons).
    pub children: Prop<Children>,
}

/// Something that moves bars without changing their frame in their
/// parent (a split's panel resized, a dock opened or closed) happened:
/// every [`TitleBar`] measures where it is again.
#[derive(Clone, Copy, Default)]
struct BarsMoved(u32);

/// Tells every [`TitleBar`] that it may have moved inside its window
/// while its own frame in its parent stayed the same: a container whose
/// children move with it (a resizable panel) calls it when it is laid
/// out again.
pub(crate) fn bars_may_have_moved() {
    if let Some(moved) = try_global::<BarsMoved>() {
        moved.update(|m| m.0 = m.0.wrapping_add(1));
    }
}

/// Whether a bar `top` points below the top of the window's content and
/// `height` tall reaches the window controls, which take the window's
/// title bar area: `area.top` from the top.
fn meets_controls(area: Edges<Points>, top: Points, height: Points) -> bool {
    top.0 < area.top.0 && top.0 + height.0 > 0.0
}

/// The insets that keep a bar's content clear of the window controls:
/// `area` is the window's title bar area (the widths its controls take at
/// the left and right edges), `left` and `width` the bar's place across
/// the window's content, `window` that content's width. Only the part of
/// a control's width the bar overlaps counts: a bar that starts past the
/// left controls gets no left inset. Physical edges: the controls sit at
/// the same edge whatever the layout direction.
pub fn title_bar_insets(
    area: Edges<Points>,
    left: Points,
    width: Points,
    window: Points,
) -> (Points, Points) {
    let right_gap = window.0 - (left.0 + width.0);
    (
        Points((area.left.0 - left.0).max(0.0)),
        Points((area.right.0 - right_gap).max(0.0)),
    )
}

/// The row of a window's own title bar (with `titleBar: { style: "hidden" }`).
/// Pressing and dragging it moves the window, double clicking it does what
/// the system's title bar does; the controls inside it still take their
/// presses. It is as tall as the window's title bar area (`titleBar().height`)
/// at least and lays its children out in a row; it adds padding at the
/// left and right edges only where it overlaps the system's window
/// controls, in the current window (`<Window>`), including after entering
/// or leaving full screen. Controls that come and go in a bar that keeps
/// its height (macOS's traffic lights in full screen) move its content
/// aside and back, animated. Colors, borders, gaps and any further padding
/// are the app's `class` and `style`.
#[component]
pub fn TitleBar(props: TitleBarProps, _cx: Scope<NoEvent>) -> impl IntoElement {
    let me = element_ref();
    // Where the bar is in the window: left edge, width, top and height.
    let place = signal((Points::ZERO, Points::ZERO, Points::ZERO, Points::ZERO));
    let window = current_window();
    let area = {
        let window = window.clone();
        computed(move || window.title_bar())
    };
    // The width of the window the bar is in: its own content, not the
    // surface's (which follows the app's primary window).
    let content_width = computed(move || {
        window
            .state()
            .map(|state| state.content_bounds.size.width)
            .unwrap_or_else(|| nsh_core::prelude::window().width)
    });
    let measure = move || {
        spawn(async move {
            if let Some(m) = me.measure().await {
                place.set((m.page.x, m.frame.size.width, m.page.y, m.frame.size.height));
            }
        });
    };
    // A change of the window's width or of its controls moves the bar.
    // A platform may report the window's new state (Windows: maximize,
    // restore) before the surface's new size is laid out, so the bar is
    // measured again when the laid out size changes and once more on the
    // next frame: a bar in a fixed-width pane keeps its frame in its
    // parent, so no `on_layout` of its own corrects a stale place.
    effect(move || {
        let _ = (
            content_width.get(),
            area.get(),
            nsh_core::prelude::window().width,
        );
        untracked(measure);
        spawn(async move {
            next_frame().await;
            measure();
        });
    });
    // A container around it moved it without changing its frame in its
    // parent (a split resized, a dock opened or closed).
    let moved = global::<BarsMoved>();
    effect(move || {
        moved.with(|m| m.0);
        untracked(measure);
    });
    // The controls coming into or out of a bar of the same height move
    // its content: in the commit that moves it.
    let last = stored(untracked(|| area.get()));
    effect(move || {
        let now = area.get();
        untracked(|| {
            let before = last.replace(now);
            if before != now && before.top == now.top && !reduce_motion() {
                me.animate_layout(MAKE_ROOM);
            }
        });
    });
    let insets = computed(move || {
        let (left, width, top, height) = place.get();
        let area = area.get();
        // A bar below the controls (the lower group of a split) keeps
        // clear of nothing, wherever it is across the window.
        if !meets_controls(area, top, height) {
            return (Points::ZERO, Points::ZERO);
        }
        title_bar_insets(area, left, width, content_width.get())
    });
    view()
        .element_ref(&me)
        .flex_row()
        .items_center()
        .flex_shrink(0.0)
        .min_h(move || Length::from(area.get().top))
        .pl(move || Length::from(insets.get().0))
        .pr(move || Length::from(insets.get().1))
        .window_drag(true)
        .on_layout(move |_: &Bounds<Points>| measure())
        .child(props.children)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(left: f32, right: f32) -> Edges<Points> {
        Edges {
            top: Points(28.0),
            right: Points(right),
            bottom: Points::ZERO,
            left: Points(left),
        }
    }

    #[test]
    fn insets_cover_only_the_overlap_with_the_controls() {
        let w = Points(800.0);
        // Full width: both sides (macOS left, Windows right).
        assert_eq!(
            title_bar_insets(area(78.0, 0.0), Points(0.0), w, w),
            (Points(78.0), Points(0.0))
        );
        assert_eq!(
            title_bar_insets(area(0.0, 138.0), Points(0.0), w, w),
            (Points(0.0), Points(138.0))
        );
        // A sidebar 240 wide: the content pane's bar starts past the
        // traffic lights and needs no inset.
        assert_eq!(
            title_bar_insets(area(78.0, 0.0), Points(240.0), Points(560.0), w),
            (Points(0.0), Points(0.0))
        );
        // A sidebar narrower than the controls: the rest of them.
        assert_eq!(
            title_bar_insets(area(78.0, 0.0), Points(50.0), Points(750.0), w),
            (Points(28.0), Points(0.0))
        );
        // The left pane with controls at the right: no inset.
        assert_eq!(
            title_bar_insets(area(0.0, 138.0), Points(0.0), Points(240.0), w),
            (Points(0.0), Points(0.0))
        );
        // Full screen or a system title bar: nothing to avoid.
        assert_eq!(
            title_bar_insets(Edges::default(), Points(0.0), w, w),
            (Points(0.0), Points(0.0))
        );
    }

    #[test]
    fn only_a_bar_that_reaches_the_title_bar_area_meets_the_controls() {
        let a = area(0.0, 138.0);
        // At the top of the window.
        assert!(meets_controls(a, Points(0.0), Points(36.0)));
        // Starting inside the area.
        assert!(meets_controls(a, Points(20.0), Points(36.0)));
        // The lower group of a split: below the controls.
        assert!(!meets_controls(a, Points(28.0), Points(36.0)));
        assert!(!meets_controls(a, Points(400.0), Points(36.0)));
        // No title bar area: no controls to meet.
        assert!(!meets_controls(Edges::default(), Points(0.0), Points(36.0)));
    }
}
