//! `ToastStack`: measures its toasts and lays them out as overlapping
//! layers or, expanded, a list, moving them with springs.

use nsh_core::{TouchEvent, TouchPhase, TransformKind, element::Spring, prelude::*};

use super::ToastMotion;

/// The edge of the viewport a [`ToastStack`]'s geometry is anchored to:
/// the newest toast nearest it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum Anchor {
    /// The top left corner.
    TopLeft,
    /// The middle of the top edge.
    TopCenter,
    /// The top right corner.
    #[default]
    TopRight,
    /// The bottom left corner.
    BottomLeft,
    /// The middle of the bottom edge.
    BottomCenter,
    /// The bottom right corner.
    BottomRight,
    /// The middle of the left edge.
    LeftCenter,
    /// The middle of the right edge.
    RightCenter,
}

impl Anchor {
    /// Anchored to the bottom: the stack grows upward.
    fn bottom(self) -> bool {
        matches!(
            self,
            Anchor::BottomLeft | Anchor::BottomCenter | Anchor::BottomRight
        )
    }
}

/// The props of [`ToastStack`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct ToastStackProps {
    /// Its motion tokens (Sonner's by default; fields left out keep theirs).
    #[prop(default)]
    pub motion: Prop<ToastMotion>,
    /// The edge its geometry is anchored to (default `"topRight"`): the
    /// newest toast is nearest it. The app places the stack itself (an
    /// `Overlay` at that edge, inside the safe area).
    #[prop(default)]
    pub placement: Prop<Anchor>,
    /// Escape is heard while it holds toasts (`onCancel`; default true).
    /// The back button (and VoiceOver's escape gesture) is not: it goes to
    /// a dialog, the page or the app's back listeners, as if no toast were
    /// shown.
    #[prop(default = true)]
    pub close_on_escape: Prop<bool>,
    /// The toasts, oldest first: each child is an item, keyed by its node.
    pub children: Prop<Children>,
}

/// The events of a [`ToastStack`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum ToastStackEvent {
    /// Interaction expanded or collapsed it: the pointer on it, or a finger
    /// down on it. While expanded, pass `paused` to the manager's
    /// `advance`.
    #[args(expanded)]
    ExpandedChange(bool),
    /// Escape while it holds toasts: dismiss the newest.
    Cancel,
}

/// Whether a [`ToastStack`] is expanded, as `gpui-base`'s
/// `ToastStackState` (Rust; TS: `onExpandedChange`): made with the view,
/// given to the stack with [`ToastStackElement::state`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToastStackState {
    expanded: Signal<bool>,
}

impl ToastStackState {
    /// A state of the current owner, collapsed.
    pub fn new() -> Self {
        Self {
            expanded: signal(false),
        }
    }

    /// Interaction expanded the stack (tracked).
    pub fn is_expanded(&self) -> bool {
        self.expanded.get()
    }
}

impl Default for ToastStackState {
    fn default() -> Self {
        Self::new()
    }
}

impl ToastStackElement {
    /// Keeps `state` up to date with the stack (its `onExpandedChange`).
    pub fn state(self, state: ToastStackState) -> Self {
        self.on_expanded_change(move |expanded: &bool| state.expanded.set(*expanded))
    }
}

/// An item of the stack: its key, its place, its measured height.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Item {
    key: u64,
    index: usize,
    height: Points,
}

/// The stack's height collapsed and expanded, for items of `heights`
/// (oldest first), as `gpui-base`'s.
fn stack_heights(heights: &[Points], gap: Points, peek: Points) -> (Points, Points) {
    let count = heights.len();
    let expanded =
        heights.iter().map(|h| h.0).sum::<f32>() + gap.0 * count.saturating_sub(1) as f32;
    let front = heights.last().map_or(0.0, |h| h.0);
    let collapsed = heights
        .iter()
        .enumerate()
        .map(|(i, h)| h.0 + peek.0 * (count - 1 - i) as f32)
        .fold(front + peek.0 * count.saturating_sub(1) as f32, f32::max);
    (Points(collapsed), Points(expanded))
}

/// How far item `index` of `heights` is from the anchored edge, collapsed
/// and expanded.
fn distance(heights: &[Points], index: usize, gap: Points, peek: Points) -> (Points, Points) {
    let count = heights.len();
    let rank = count.saturating_sub(1 + index) as f32;
    let newer: f32 = heights
        .get(index + 1..)
        .unwrap_or(&[])
        .iter()
        .map(|h| h.0)
        .sum();
    (Points(peek.0 * rank), Points(newer + gap.0 * rank))
}

/// A critically damped spring whose response is `duration` (no overshoot:
/// a height or an opacity past its target reads as a glitch).
fn spring_of(motion: ToastMotion) -> Spring {
    Spring::new((motion.duration.as_secs_f32() * 1000.0).max(10.0))
}

/// A deep toast stack, as `gpui-base`'s `ToastStack`: it measures its
/// toasts (its children, oldest first) and lays them out from its
/// `placement`'s edge, the newest nearest it. Collapsed, they overlap as
/// layers `collapsedPeek` apart, each narrower by `collapsedScaleStep` and
/// only `collapsedVisible` shown; expanded (the pointer on it, a finger
/// down on it: `onExpandedChange`), they are a list `expandedGap` apart.
/// Arrivals, departures and expansion move them with springs of the
/// motion's `duration`. It hears Escape, not the back button, while it
/// holds toasts (`onCancel`). It looks like nothing: its `class` and
/// `style` give its width; the app places it.
///
/// In a terminal only the newest toast shows, on the status line: the
/// viewport's bottom row, whatever the stack's place; a newer toast
/// replaces it there, nothing expands or moves, and the stack takes no
/// Cell of its own.
#[component]
pub fn ToastStack(props: ToastStackProps, cx: Scope<ToastStackEvent>) -> impl IntoElement {
    if crate::terminal::is_terminal() {
        return terminal_stack(props, cx).into_element();
    }
    let hovered = signal(false);
    let touched = signal(false);
    let expanded = computed(move || hovered.get() || touched.get());
    {
        let was = stored(false);
        effect(move || {
            let now = expanded.get();
            if was.replace(now) != now {
                untracked(|| cx.emit(ToastStackEvent::ExpandedChange(now)));
            }
        });
    }
    let items = signal(Vec::<Item>::new());
    let next = stored(0u64);
    // The measured heights, oldest first.
    let heights = computed(move || {
        let mut all = items.get();
        crate::sort::sort_by_key(&mut all, |i| i.index);
        all.into_iter().map(|i| i.height).collect::<Vec<_>>()
    });
    let height = move || {
        let m = props.motion.get();
        let (collapsed, full) =
            heights.with(|h| stack_heights(h, m.expanded_gap, m.collapsed_peek));
        if expanded.get() { full } else { collapsed }
    };
    let any = move || !props.children.get().is_empty();

    view()
        .relative()
        .style_with(move |s| s.h(height()))
        .on_mouse_enter(move |_: &MouseEvent| {
            if untracked(any) {
                hovered.set(true);
            }
        })
        .on_mouse_move(move |_: &MouseEvent| {
            if untracked(any) && !hovered.get_untracked() {
                hovered.set(true);
            }
        })
        .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
        // Observed, never claimed: the toasts' presses and swipes go on.
        .on_touch(move |e: &TouchEvent| match e.phase {
            TouchPhase::Start => {
                if untracked(any) {
                    touched.set(true);
                }
            }
            TouchPhase::End | TouchPhase::Cancel => touched.set(false),
            TouchPhase::Move => {}
        })
        .children_each(props.children, move |child, at| {
            let key = next.with(|n| *n);
            next.replace(key + 1);
            items.update(|v| {
                v.push(Item {
                    key,
                    index: untracked(|| at.index()),
                    height: Points::ZERO,
                })
            });
            effect(move || {
                let index = at.index();
                untracked(|| {
                    if items.with(|v| v.iter().any(|i| i.key == key && i.index != index)) {
                        items.update(|v| {
                            if let Some(i) = v.iter_mut().find(|i| i.key == key) {
                                i.index = index;
                            }
                        });
                    }
                });
            });
            cleanup(move || {
                let _ = items.try_get().map(|mut v| {
                    v.retain(|i| i.key != key);
                    if v.is_empty() {
                        let _ = hovered.try_set(false);
                        let _ = touched.try_set(false);
                    }
                    items.try_set(v);
                });
            });
            let y = animated_value(0.0);
            let scale_x = animated_value(1.0);
            let opacity = animated_value(1.0);
            let shown = signal(true);
            let first = stored(true);
            effect(move || {
                let m = props.motion.get();
                let bottom = props.placement.get().bottom();
                let open = expanded.get();
                let (index, count) = (at.index(), at.count());
                let (collapsed, full) = heights.with(|h| {
                    // Heights not measured yet count as nothing.
                    let mut h = h.clone();
                    h.resize(count, Points::ZERO);
                    distance(&h, index, m.expanded_gap, m.collapsed_peek)
                });
                let rank = count.saturating_sub(1 + index);
                let visible = m.collapsed_visible.max(1);
                let d = if open { full } else { collapsed };
                let ty = if bottom { -d.0 } else { d.0 };
                let sx = if open {
                    1.0
                } else {
                    1.0 - m.collapsed_scale_step * rank.min(visible - 1) as f32
                };
                let on = open || rank < visible;
                untracked(|| {
                    shown.set(on);
                    let op = if on { 1.0 } else { 0.0 };
                    if first.replace(false) || reduce_motion() {
                        y.set(ty);
                        scale_x.set(sx);
                        opacity.set(op);
                    } else {
                        let spring = spring_of(m);
                        y.spring(ty, spring);
                        scale_x.spring(sx, spring);
                        opacity.spring(op, spring);
                    }
                });
            });
            view()
                .absolute()
                .left_0()
                .right_0()
                .style_with(move |s| {
                    if props.placement.get().bottom() {
                        s.bottom_0()
                    } else {
                        s.top_0()
                    }
                })
                .bind_translate_y(&y)
                .bind_transform(TransformKind::ScaleX, &scale_x)
                .bind_opacity(&opacity)
                .pointer_events(move || {
                    if shown.get() {
                        PointerEvents::BoxNone
                    } else {
                        PointerEvents::None
                    }
                })
                .on_layout(move |frame: &Bounds<Points>| {
                    let h = frame.size.height;
                    if items.with_untracked(|v| v.iter().any(|i| i.key == key && i.height != h)) {
                        items.update(|v| {
                            if let Some(i) = v.iter_mut().find(|i| i.key == key) {
                                i.height = h;
                            }
                        });
                    }
                })
                .child(child)
        })
        // Escape, only while it holds toasts: an overlay of no size, so
        // nothing else loses it to an empty stack. Back is not its: a
        // toast is not modal, so back goes past it to the page.
        .child(when(
            move || any() && props.close_on_escape.get(),
            move || {
                overlay()
                    .size_0()
                    .pointer_events(PointerEvents::None)
                    .focusable(false)
                    .escape_only(true)
                    .on_cancel(move || cx.emit(ToastStackEvent::Cancel))
            },
        ))
        .into_element()
}

/// A terminal's stack: its newest toast on the status line
/// ([`crate::status_line`]), the bottom row, which a newer one takes over.
/// The mounted row keeps its place in the root's safe area. Nothing
/// stacks, expands or moves: the others stay mounted, hidden, so the stack
/// knows how many it holds. The stack itself takes no Cell where the app
/// places it, and it hears Escape (not the back button) while it holds a
/// toast.
fn terminal_stack(props: ToastStackProps, cx: Scope<ToastStackEvent>) -> impl IntoElement {
    let held = signal(0usize);
    let any = move || held.get() > 0;
    let on_line = crate::status_line::claim(crate::status_line::Claim::Toast, any);
    view()
        .size_0()
        .child(
            crate::status_line::row()
                // Keep its overlay placement while empty, so the root's
                // safe area stays put as toasts come and go.
                .style_when(move || !on_line.get(), |s| s.invisible())
                .children_each(props.children, move |child, at| {
                    held.update(|n| *n += 1);
                    cleanup(move || {
                        let _ = held.try_get().map(|n| held.try_set(n.saturating_sub(1)));
                    });
                    view()
                        .flex_1()
                        .min_w_0()
                        .flex_row()
                        .items_center()
                        .pointer_events(PointerEvents::BoxNone)
                        .style_when(move || at.index() + 1 != at.count(), |s| s.hidden())
                        .child(child)
                }),
        )
        .child(when(
            move || any() && props.close_on_escape.get(),
            move || {
                overlay()
                    .size_0()
                    .pointer_events(PointerEvents::None)
                    .focusable(false)
                    .escape_only(true)
                    .on_cancel(move || cx.emit(ToastStackEvent::Cancel))
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_geometry_anchors_the_newest_and_takes_any_heights() {
        let heights = [Points(40.0), Points(60.0), Points(80.0)];
        let (gap, peek) = (Points(12.0), Points(12.0));
        assert_eq!(
            stack_heights(&heights, gap, peek),
            (Points(104.0), Points(204.0))
        );
        let at = |i| distance(&heights, i, gap, peek);
        assert_eq!(at(0), (Points(24.0), Points(164.0)));
        assert_eq!(at(1), (Points(12.0), Points(92.0)));
        assert_eq!(at(2), (Points(0.0), Points(0.0)));
    }
}
