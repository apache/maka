//! Animated changes of views: `LayoutAnimation` (frames, insertions,
//! removals), style `transition`s and keyframe `animation`s (`spin`,
//! `ping`, `pulse`, `bounce`), run on the frame clock. How they animate
//! is [`nsh_core::transition`]'s; this module decides which views
//! animate and runs their frames.
//!
//! A view that animates gets a [`Live`] in [`ViewState::live`] and a frame
//! callback on its surface ([`Surface::add_frame_callback`]) that runs
//! until nothing is left to animate, and tells when what animates next
//! ends ([`Live::deadline`]), so a view animating out is removed on time
//! while the window draws no frames; other views carry nothing and cost
//! nothing.
//!
//! Frames and styles are animated by writing the in-between values into
//! the view's state (`frame`, `style`) on every tick while [`Live`] keeps
//! the targets: everything that draws reads the current value without
//! knowing about transitions, and a change that arrives mid-animation
//! (the mounter replaces the state with the new target and hands the
//! replaced value over as `old`) starts from where the view is, as
//! UIKit's `beginFromCurrentState`. Native animation values
//! ([`ViewState::anim`]) still override the style.
//!
//! Appearing / disappearing views and keyframes do not touch the style:
//! they multiply the opacity ([`Live::opacity`]) and add a transform after
//! the style's ([`Live::extra`], [`apply_extra`]), which [`ViewState`]
//! applies.
//!
//! [`ViewState`]: crate::view::ViewState
//! [`ViewState::live`]: crate::view::ViewState::live
//! [`ViewState::anim`]: crate::view::ViewState::anim

use std::rc::Rc;

use gtk4::{graphene, gsk, prelude::*};
pub(crate) use nsh_core::transition::Live;
use nsh_core::{
    AttributedText, Bounds, LayoutAnimation, Points, SharedResize, Size, ViewKind, ViewStyle,
    transition::{self, CarriedFrame, Extra},
};

use crate::{
    surface::{Next, Surface},
    view::NshView,
};

/// `m` followed by `extra` (in the view's local space).
pub(crate) fn apply_extra(extra: Extra, mut m: gsk::Transform, height: f32) -> gsk::Transform {
    if extra.shift_y.0 != 0.0 {
        m = m.translate(&graphene::Point::new(0.0, extra.shift_y.0 * height));
    }
    if extra.rotate.0 != 0.0 {
        m = m.rotate(extra.rotate.to_degrees());
    }
    if extra.scale != 1.0 {
        m = m.scale(extra.scale, extra.scale);
    }
    m
}

fn reduce_motion(surface: &Surface) -> bool {
    surface.environment.get().reduce_motion
}

/// Views whose frames, appearing and disappearing belong to navigation
/// (stacks, screens, modals, header items) or that are not drawn in their
/// parent.
fn navigated(view: &NshView) -> bool {
    matches!(
        view.kind(),
        ViewKind::Stack
            | ViewKind::Screen
            | ViewKind::Modal
            | ViewKind::HeaderItem
            | ViewKind::InputAccessory
    ) || view
        .parent_view()
        .is_some_and(|p| p.kind() == ViewKind::Stack)
}

/// Runs `f` on the view's [`Live`] (made if needed) and makes sure it
/// ticks while something animates.
fn animate(surface: &Rc<Surface>, view: &NshView, f: impl FnOnce(&mut Live)) {
    let start = {
        let mut s = view.state_mut();
        let live = s.live.get_or_insert_with(Box::default);
        f(live);
        if live.ticking() {
            // The tick drops it once idle.
            false
        } else if live.idle() {
            s.live = None;
            false
        } else {
            live.set_ticking(true);
            true
        }
    };
    if start {
        // Weak: a deleted view's callback does not keep it.
        let view = view.downgrade();
        surface.add_frame_callback(move |surface, now| match view.upgrade() {
            Some(view) => {
                let (next, landed) = tick(&view, now * 1000.0, surface.display_frame());
                if landed {
                    // An image decoded for a frame on the way to its
                    // target checks the size it settled at, once.
                    crate::image::resized(surface, &view);
                }
                next
            }
            None => Next::Done,
        });
    }
}

/// `view` was inserted into its parent.
pub(crate) fn inserted(surface: &Rc<Surface>, view: &NshView, animation: Option<&LayoutAnimation>) {
    if view.state().live.as_ref().is_some_and(|l| l.dying()) {
        // Back (or moved) before its removal finished animating.
        view.set_can_target(true);
        animate(surface, view, Live::revive);
        view.moved();
    }
    let Some(t) = animation.and_then(|a| a.create) else {
        return;
    };
    // Views moved to another place were laid out before; new ones were not.
    if view.state().frame != Bounds::default() || reduce_motion(surface) || navigated(view) {
        return;
    }
    animate(surface, view, |live| live.appear(t));
    view.moved();
}

/// `view` is removed from its parent or deleted: true if it animates out
/// (and detaches itself when done), false to detach it now.
///
/// Removed views are animated, as UIKit's backend does: a view leaving the
/// tree is removed in the commit that configured the animation, while its
/// deletion follows whenever JS releases it.
pub(crate) fn removing(
    surface: &Rc<Surface>,
    view: &NshView,
    animation: Option<&LayoutAnimation>,
) -> bool {
    let Some(t) = animation.and_then(|a| a.delete) else {
        return false;
    };
    if view.parent().is_none() || reduce_motion(surface) || navigated(view) {
        return false;
    }
    if view.state().live.as_ref().is_some_and(|l| l.dying()) {
        // Deleted while its removal animates.
        return true;
    }
    view.set_can_target(false);
    animate(surface, view, |live| live.disappear(t));
    true
}

/// `view` is deleted and does not animate out: its animations end with it.
/// A keyframe `animation` repeats for good, and its frame callback would
/// keep the display frames going for the deleted view.
pub(crate) fn deleted(view: &NshView) {
    view.state_mut().live = None;
}

/// The frame a running layout animation of `view` is heading to, if any.
pub(crate) fn frame_target(view: &NshView) -> Option<Bounds<Points>> {
    view.state().live.as_ref()?.frame_target()
}

/// `view`'s frame changed from `old` (the new one is in its state).
pub(crate) fn frame_changed(
    surface: &Rc<Surface>,
    view: &NshView,
    old: Bounds<Points>,
    animation: Option<&LayoutAnimation>,
) {
    // A view's first frame (from the zero rect) does not animate.
    let update = animation
        .and_then(|a| a.update)
        .filter(|_| old != Bounds::default() && !reduce_motion(surface) && !navigated(view));
    let Some(t) = update else {
        // The new frame applies at once, stopping a running animation.
        if let Some(live) = view.state_mut().live.as_deref_mut() {
            live.stop_frame();
        }
        return;
    };
    // The old frame shows until the first tick.
    let to = std::mem::replace(&mut view.state_mut().frame, old);
    animate(surface, view, |live| live.move_frame(old, to, t));
}

/// `view` goes on with the move `carried` of the view whose place it takes at
/// `start` (`MountItem::FrameFrom`), which its frame already shows.
pub(crate) fn resume_frame(
    surface: &Rc<Surface>,
    view: &NshView,
    carried: CarriedFrame,
    start: Bounds<Points>,
) {
    if !reduce_motion(surface) && !navigated(view) {
        animate(surface, view, |live| live.resume_frame(carried, start));
    }
}

/// The frame move [`frame_changed`] just started is a shared element's
/// (`MountItem::FrameContent`): while it runs, the view's children are
/// clipped to its moving frame (`ViewState::clips`), and with
/// [`SharedResize::Scale`] drawn scaled to it
/// ([`Live::content_scale`]). Nothing when the frame did not animate.
pub(crate) fn follow_content(view: &NshView, resize: SharedResize, size: Size<Points>) {
    if let Some(live) = view.state_mut().live.as_deref_mut() {
        live.follow_content(resize, size);
    }
    view.changed();
}

/// `view`'s style changed from `old` (the new one is in its state).
pub(crate) fn style_changed(surface: &Rc<Surface>, view: &NshView, old: &ViewStyle) {
    let reduce = reduce_motion(surface);
    let restyle = transition::restyle(old, &mut view.state_mut().style, reduce);
    let Some(restyle) = restyle else {
        if let Some(live) = view.state_mut().live.as_deref_mut() {
            live.stop_style();
        }
        return;
    };
    animate(surface, view, |live| live.restyle(restyle));
}

/// `view`'s text changed from `old` (the new one is in its state): its
/// color transitions as its style's `transition` says, drawn over the new
/// runs ([`Live::text_color`]) rather than typeset on every frame.
pub(crate) fn text_changed(
    surface: &Rc<Surface>,
    view: &NshView,
    old: &AttributedText,
    text: &AttributedText,
) {
    let recolor = transition::recolor(old, text, &view.state().style, reduce_motion(surface));
    if recolor.starts() {
        animate(surface, view, |live| live.recolor(recolor));
    } else if let Some(live) = view.state_mut().live.as_deref_mut() {
        live.recolor(recolor);
    }
}

/// Whether `view` animates out after its removal, or an ancestor does and
/// takes it along.
pub(crate) fn animating_out(view: &NshView) -> bool {
    view.state().live.as_ref().is_some_and(|l| l.dying()) || ancestor_dying(view)
}

/// True if an ancestor of `view` is animating out (and takes `view` with
/// it).
fn ancestor_dying(view: &NshView) -> bool {
    let mut parent = view.parent_view();
    while let Some(p) = parent {
        if p.state().live.as_ref().is_some_and(|l| l.dying()) {
            return true;
        }
        parent = p.parent_view();
    }
    false
}

/// One frame (`now` in ms, the frame clock's) of `view`'s animations: what
/// it has left, its next end in seconds, and whether a layout animation of
/// its frame landed on this frame. `drawn`: the frame clock's frame
/// ([`Live::step_frame`]); a deadline's keeps the real time.
fn tick(view: &NshView, now: f64, drawn: bool) -> (Next, bool) {
    // A view deleted inside a deleted subtree leaves with its ancestor
    // instead of fading on its own (deletions arrive in any order, so this
    // is decided once the batch is applied).
    let starting_out = view.state().live.as_ref().is_some_and(|l| l.leaving());
    let inherited = starting_out && ancestor_dying(view);
    let was_draw_extra = view.uses_draw_extra();

    let (step, deadline, frame_moved, style_placed, old_extra, new_extra, landed) = {
        let mut s = view.state_mut();
        let s = &mut *s;
        let Some(mut live) = s.live.take() else {
            return (Next::Done, false);
        };
        let old_frame = s.frame;
        let moving = live.frame_target().is_some();
        let old_extra = live.extra();
        let old_transform = s.style.transform;
        let old_origin = s.style.transform_origin;
        if inherited {
            live.leave_with_ancestor();
        }
        // Finishing clears `ticking`: returning `Done` removes the
        // callback.
        let step = if drawn {
            live.step_frame(now, &mut s.frame, &mut s.style)
        } else {
            live.step(now, &mut s.frame, &mut s.style)
        };
        let landed = moving && live.frame_target().is_none();
        let deadline = live.deadline(now);
        let new_extra = live.extra();
        if !live.idle() {
            s.live = Some(live);
        }
        let frame_moved = s.frame != old_frame;
        let style_placed =
            s.style.transform != old_transform || s.style.transform_origin != old_origin;
        (
            step,
            deadline,
            frame_moved,
            style_placed,
            old_extra,
            new_extra,
            landed,
        )
    };

    if step.removed {
        // A removed view may be inserted again later.
        view.set_can_target(true);
        if let Some(parent) = view.parent() {
            view.unparent();
            parent.queue_allocate();
            parent.queue_draw();
        }
        return (Next::Done, false);
    }
    let is_draw_extra = view.uses_draw_extra();
    if was_draw_extra != is_draw_extra {
        view.sync_overflow();
    }
    if step.resized {
        view.queue_allocate();
        crate::shader::resized(view);
    }
    // Only request a parent layout pass (`moved`) when the frame or the
    // allocation-time transform changed. Pure opacity/color ticks and
    // draw-time keyframe transforms (`uses_draw_extra`) only redraw `view`.
    let old_alloc_extra = if was_draw_extra { None } else { old_extra };
    let new_alloc_extra = if is_draw_extra { None } else { new_extra };
    if frame_moved || style_placed || old_alloc_extra != new_alloc_extra {
        view.moved();
    } else {
        view.changed();
    }
    let next = match deadline {
        _ if step.finished => Next::Done,
        Some(ms) => Next::At(ms / 1000.0),
        // Only keyframes repeating forever: they only draw.
        None => Next::Frame,
    };
    (next, landed)
}

#[cfg(test)]
pub(crate) fn step_for_test(view: &NshView, now: f64) -> bool {
    tick(view, now, false).1
}
