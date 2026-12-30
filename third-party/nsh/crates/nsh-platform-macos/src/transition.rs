//! Animated changes of views: `LayoutAnimation` (frames, insertions,
//! removals), style `transition`s and keyframe `animation`s (`spin`,
//! `ping`, `pulse`, `bounce`), run on the display link. How they animate
//! is [`nsh_core::transition`]'s; this module decides which views
//! animate and runs their frames.
//!
//! A view that animates gets a [`Live`] in [`ViewState::live`] and a frame
//! callback ([`Surface::add_frame_callback`]) that runs until nothing is
//! left to animate; other views carry nothing and cost nothing.
//!
//! Frames and styles are animated by writing the in-between values into
//! the view's state (`frame`, `style`) on every frame while [`Live`] keeps
//! the targets: everything that places and decorates the view reads the
//! current value without knowing about transitions, and a change that
//! arrives mid-animation (the mounter replaces the state with the new
//! target and hands the replaced value over as `old`) starts from where
//! the view is, as UIKit's `beginFromCurrentState`. Native animation
//! values ([`ViewState::anim`]) still override the style.
//!
//! Appearing / disappearing views and keyframes do not touch the style:
//! they multiply the opacity ([`Live::opacity`]) and add a transform before
//! the style's ([`Live::extra`], [`apply_extra`]), which [`ViewState`]
//! applies. A view animating out cannot be targeted ([`Live::dying`]).
//!
//! [`ViewState`]: crate::view::ViewState
//! [`ViewState::live`]: crate::view::ViewState::live
//! [`ViewState::anim`]: crate::view::ViewState::anim

use std::rc::Rc;

pub(crate) use nsh_core::transition::Live;
use nsh_core::{
    AttributedText, Bounds, LayoutAnimation, Matrix, Points, SharedResize, Size, TransformKind,
    ViewKind, ViewStyle,
    canvas::Damage,
    transition::{self, CarriedFrame, Extra},
};

use crate::{
    surface::{Next, Surface},
    view::NshView,
};

/// `E · m`: `extra` (scale, then rotation, then the shift), then `m` (row
/// vectors, in the view's local space about its transform origin).
pub(crate) fn apply_extra(extra: Extra, m: Matrix, height: f32) -> Matrix {
    let mut e = Matrix::IDENTITY;
    if extra.scale != 1.0 {
        e = e.mul(&Matrix::of(TransformKind::Scale, extra.scale as f64));
    }
    if extra.rotate.0 != 0.0 {
        e = e.mul(&Matrix::of(
            TransformKind::Rotate,
            extra.rotate.to_degrees() as f64,
        ));
    }
    if extra.shift_y.0 != 0.0 {
        let dy = (extra.shift_y.0 * height) as f64;
        e = e.mul(&Matrix::of(TransformKind::TranslateY, dy));
    }
    e.mul(&m)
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

/// Runs `f` on the view's [`Live`] (made if needed) and makes sure a frame
/// callback runs while something animates.
fn animate(surface: &Rc<Surface>, view: &NshView, f: impl FnOnce(&mut Live)) {
    let start = {
        let mut s = view.state_mut();
        let live = s.live.get_or_insert_with(Box::default);
        f(live);
        if live.ticking() {
            // The callback drops it once idle.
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
        let view = view.clone();
        // Whether only keyframes repeating forever are left, which have no
        // deadline: the agent of `nsh test` does not wait for them, or no
        // step would end.
        let mut looping = false;
        // Whether any tick of this run changed hit-test geometry (frame,
        // transform or clip-path), so settling schedules one coalesced repick.
        let mut geometry_moved = false;
        surface.add_frame_callback(move |surface, now| {
            let next = tick(surface, &view, now * 1000.0, &mut geometry_moved);
            if matches!(next, Next::Frame) != looping {
                looping = !looping;
                surface.cosmetic_frame(looping);
            }
            // A keyframe animation alone on the view may need fewer frames.
            if !matches!(next, Next::Done)
                && let Some(hz) = view.state().live.as_ref().and_then(|l| l.frame_rate())
            {
                surface.cap_frame(hz);
            }
            next
        });
    }
}

/// `view` was inserted into its parent.
pub(crate) fn inserted(surface: &Rc<Surface>, view: &NshView, animation: Option<&LayoutAnimation>) {
    if view.state().live.as_ref().is_some_and(|l| l.dying()) {
        // Back (or moved) before its removal finished animating.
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
    if !view.has_parent() || reduce_motion(surface) || navigated(view) {
        return false;
    }
    if view.state().live.as_ref().is_some_and(|l| l.dying()) {
        // Deleted while its removal animates.
        return true;
    }
    animate(surface, view, |live| live.disappear(t));
    true
}

/// Whether `view` is in the tree only as its removal, or that of a view
/// around it, animates.
pub(crate) fn animating_out(view: &NshView) -> bool {
    view.state().live.as_ref().is_some_and(|l| l.dying()) || ancestor_dying(view)
}

/// `view` is deleted and does not animate out: its animations end with it.
/// A keyframe `animation` repeats for good, and its frame callback would
/// keep the deleted view and the display frames going.
pub(crate) fn deleted(view: &NshView) {
    view.state_mut().live = None;
}

/// The frame a running layout animation of `view` is heading to, if any.
pub(crate) fn frame_target(view: &NshView) -> Option<Bounds<Points>> {
    view.state().live.as_ref()?.frame_target()
}

/// `view`'s frame changed from `old` (the new one is in its state).
///
/// `content`: a shared element's move (`MountItem::FrameContent`), whose
/// children are clipped to its moving frame, or scaled to it, while it
/// animates ([`Live::follow_content`]): [`crate::view::ViewState::clips`]
/// says so, and [`NshView::moved`] scales its container's sublayers.
pub(crate) fn frame_changed(
    surface: &Rc<Surface>,
    view: &NshView,
    old: Bounds<Points>,
    animation: Option<&LayoutAnimation>,
    content: Option<(SharedResize, Size<Points>)>,
) {
    // A view's first frame (from the zero rect) does not animate.
    let update = animation
        .and_then(|a| a.update)
        .filter(|_| old != Bounds::default() && !reduce_motion(surface) && !navigated(view));
    let Some(t) = update else {
        // The new frame applies at once, stopping a running animation.
        let followed = view.state_mut().live.as_deref_mut().is_some_and(|live| {
            let followed = live.clips_content();
            live.stop_frame();
            followed
        });
        // Its children show as its style says again.
        if followed {
            view.moved();
        }
        return;
    };
    // The old frame shows until the first frame of the animation.
    let to = std::mem::replace(&mut view.state_mut().frame, old);
    animate(surface, view, |live| {
        live.move_frame(old, to, t);
        if let Some((resize, size)) = content {
            live.follow_content(resize, size);
        }
    });
    view.moved();
}

/// `view` goes on with a move it took over ([`resume_frame`]), a shared
/// element's: its children follow the frame as [`frame_changed`] says.
/// Nothing when its frame does not animate.
pub(crate) fn follow_content(view: &NshView, resize: SharedResize, size: Size<Points>) {
    if let Some(live) = view.state_mut().live.as_deref_mut() {
        live.follow_content(resize, size);
    }
    view.moved();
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

/// Properties macOS currently animates per frame. Foreground `filter: blur()`
/// is excluded here: `<Image>` bakes filters into decoded pixels in
/// `decor::style_changed` right after this call (deferring it would leave the
/// image stuck on old baked pixels), and non-`Image` views do not render
/// foreground blur on macOS yet (avoiding invisible display-link ticks).
const SUPPORTED_PROPS: nsh_core::TransitionProps =
    nsh_core::TransitionProps(nsh_core::TransitionProps::ALL & !nsh_core::TransitionProps::FILTER);

/// `view`'s style changed from `old` (the new one is in its state).
pub(crate) fn style_changed(surface: &Rc<Surface>, view: &NshView, old: &ViewStyle) {
    let reduce = reduce_motion(surface);
    // The old values show until the first frame of a transition.
    let restyle = {
        let mut s = view.state_mut();
        if s.style.is_none() && old.animation.is_none() {
            None
        } else {
            let was_none = s.style.is_none();
            let restyle =
                transition::restyle_supported(old, s.style_box_mut(), reduce, SUPPORTED_PROPS);
            if was_none && s.style.as_deref() == Some(crate::view::ViewState::default_style()) {
                s.style = None;
            }
            restyle
        }
    };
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
    let recolor = transition::recolor(old, text, view.state().style(), reduce_motion(surface));
    if recolor.starts() {
        animate(surface, view, |live| live.recolor(recolor));
    } else if let Some(live) = view.state_mut().live.as_deref_mut() {
        live.recolor(recolor);
    }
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

/// One frame (`now` in ms, a display frame's or a deadline's) of
/// `view`'s animations: what it has left, its next end in seconds.
fn tick(surface: &Rc<Surface>, view: &NshView, now: f64, geometry_moved: &mut bool) -> Next {
    // A view deleted inside a deleted subtree leaves with its ancestor
    // instead of fading on its own (deletions arrive in any order, so this
    // is decided once the batch is applied).
    let starting_out = view.state().live.as_ref().is_some_and(|l| l.leaving());
    let inherited = starting_out && ancestor_dying(view);

    let (step, deadline, repick) = {
        let mut s = view.state_mut();
        let s = &mut *s;
        if s.live.is_none() {
            return Next::Done;
        }
        let old_frame = s.frame;
        let old_transform = s.transform();
        let old_clip = s.style().clip_path().cloned();
        let Some(mut live) = s.live.take() else {
            return Next::Done;
        };
        let had_frame = live.frame_target().is_some();
        if inherited {
            live.leave_with_ancestor();
        }
        let was_none = s.style.is_none();
        let style = s.style.get_or_insert_with(Box::default);
        let step = if surface.display_frame() {
            live.step_frame(now, &mut s.frame, style)
        } else {
            live.step(now, &mut s.frame, style)
        };
        if was_none && !step.restyled {
            s.style = None;
        }
        let frame_settled = had_frame && live.frame_target().is_none();
        let deadline = live.deadline(now);
        if !live.idle() {
            s.live = Some(live);
        }
        if s.frame != old_frame
            || s.transform() != old_transform
            || s.style().clip_path() != old_clip.as_ref()
        {
            *geometry_moved = true;
        }
        let repick = (step.finished || frame_settled) && *geometry_moved;
        if repick {
            *geometry_moved = false;
        }
        (step, deadline, repick)
    };

    if step.removed {
        view.unparent();
        return Next::Done;
    }
    view.moved();
    if step.resized {
        crate::shader::resized(surface, view);
    }
    if step.restyled {
        // Text and canvas drawings may use the style (tint).
        view.redraw();
    }
    if repick {
        // Re-evaluate hover and cursor once animated geometry lands, so views
        // that slid under (or out from under) a stationary pointer update
        // without mid-animation hit testing.
        crate::input::content_moved(surface, None);
    }
    // Endless keyframes are cosmetic drawing work. While the view cannot
    // be seen, park the run without touching its wall-clock start: logical
    // time continues, no display frame is demanded, and `shown` wakes it at
    // the true phase when the view is visible again.
    if deadline.is_none() && !step.finished && !step.removed && !view.shown() {
        let Ok(mounter) = surface.mounter.try_borrow() else {
            return Next::Frame;
        };
        if mounter.views.get(&view.id()) == Some(view) {
            if let Some(live) = view.state_mut().live.as_deref_mut() {
                live.set_ticking(false);
            }
            mounter.draw_when_shown(view, Damage::All);
        } else {
            // A deleted view leaves the mounter before its removal
            // animation starts. Once only endless keyframes are left, they
            // must not keep it (or display frames) alive.
            view.state_mut().live = None;
        }
        return Next::Done;
    }
    match deadline {
        _ if step.finished => Next::Done,
        Some(ms) => Next::At(ms / 1000.0),
        None => Next::Frame,
    }
}

/// `view` can be seen again after its endless keyframes were parked while
/// hidden: step once at the true wall-clock time, paint that phase at once,
/// and reattach the frame callback.
pub(crate) fn shown(view: &NshView) {
    let parked = view
        .state()
        .live
        .as_ref()
        .is_some_and(|live| !live.ticking() && !live.idle());
    if !parked {
        return;
    }
    let Some(surface) = view.surface() else {
        return;
    };
    let now = surface.now() * 1000.0;
    let step = {
        let mut state = view.state_mut();
        let state = &mut *state;
        let Some(mut live) = state.live.take() else {
            return;
        };
        let was_none = state.style.is_none();
        let style = state.style.get_or_insert_with(Box::default);
        let step = live.step(now, &mut state.frame, style);
        if was_none && !step.restyled {
            state.style = None;
        }
        if !live.idle() {
            state.live = Some(live);
        }
        step
    };
    if step.removed {
        view.unparent();
        return;
    }
    view.moved();
    if step.resized {
        crate::shader::resized(&surface, view);
    }
    if step.restyled {
        view.redraw();
    }
    if !step.finished {
        animate(&surface, view, |_| {});
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::{Style, StyleValue};

    use super::*;

    fn styled(pairs: &[(&str, StyleValue<'_>)]) -> Box<ViewStyle> {
        let mut s = Style::default();
        for &(k, v) in pairs {
            s.set(k, v).unwrap();
        }
        Box::new(s.view)
    }

    #[test]
    fn macos_skips_filter_transition_and_preserves_declared_policy_through_final_frame() {
        let old = styled(&[
            ("opacity", StyleValue::Number(0.2)),
            ("filter", StyleValue::Str("blur(18px)")),
            ("transitionProperty", StyleValue::Str("filter")),
            ("transitionDuration", StyleValue::Number(200.0)),
        ]);
        let mut new = styled(&[
            ("opacity", StyleValue::Number(0.2)),
            ("filter", StyleValue::Str("none")),
            ("transitionProperty", StyleValue::Str("filter")),
            ("transitionDuration", StyleValue::Number(200.0)),
        ]);
        let saved = new.transition;

        assert!(transition::restyle_supported(&old, &mut new, false, SUPPORTED_PROPS).is_none());
        assert!(new.effects.is_none());
        assert_eq!(new.transition, saved);

        // Sibling properties (e.g. opacity) still animate while filter applies
        // immediately, and the final frame keeps the declared transition props.
        let mut both_new = styled(&[
            ("opacity", StyleValue::Number(1.0)),
            ("filter", StyleValue::Str("none")),
            ("transitionProperty", StyleValue::Str("opacity, filter")),
            ("transitionDuration", StyleValue::Number(200.0)),
        ]);
        let both_saved = both_new.transition;
        let restyle = transition::restyle_supported(&old, &mut both_new, false, SUPPORTED_PROPS)
            .expect("opacity transition should start");
        assert_eq!(both_new.opacity, 0.2);
        assert!(both_new.effects.is_none());
        assert_eq!(both_new.transition, both_saved);

        let mut live = Live::default();
        live.restyle(restyle);
        let mut frame = Bounds::default();
        let _ = live.step(0.0, &mut frame, &mut both_new);
        let step = live.step(1000.0, &mut frame, &mut both_new);
        assert!(step.finished);
        assert_eq!(both_new.opacity, 1.0);
        assert!(both_new.effects.is_none());
        assert_eq!(both_new.transition, both_saved);
    }
}
