//! What animates on one view, without the view: `LayoutAnimation`
//! (frames, insertions, removals), style `transition`s (a text's color
//! included) and keyframe `animation`s (`spin`, `ping`, `pulse`,
//! `bounce`), stepped by a desktop backend's frame clock (Windows, GPUI,
//! Linux and macOS share it).
//!
//! A backend keeps a [`Live`] beside a view that animates and runs a
//! frame callback while it has something to do; other views carry
//! nothing and cost nothing. The backend tells [`Live`] what changed
//! ([`Live::appear`], [`Live::disappear`], [`Live::move_frame`],
//! [`restyle`], [`recolor`]) and calls [`Live::step_frame`] on every
//! display frame (and [`Live::step`] at a deadline while none is drawn)
//! with the view's frame and style, which it writes the in-between values
//! into: everything that draws reads the current value without knowing
//! about transitions, and a change that arrives mid-animation starts from
//! where the view is, as UIKit's `beginFromCurrentState`. On a spring that
//! interrupts a spring it also goes on at the speed each value moves at
//! ([`Timing::take_over`]), so a panel sent back halfway slows down and
//! turns instead of stopping dead; along a curve it starts from rest.
//!
//! A text's color is not in its style but in its typeset runs, which a
//! new color replaces (laid out again, not measured again): while its
//! transition runs, the backend draws the text in [`Live::text_color`]
//! over the runs' colors, as it does an animated color, so no frame
//! typesets it again. iOS, whose other transitions are Core Animation's,
//! steps the same [`TextColor`] on a display link of its own.
//!
//! A view that takes the place of one on its way (a shared element sent
//! back, `MountItem::FrameFrom`) goes on with that one's move: the backend
//! takes it from the old view's [`Live`] ([`CarriedFrames`]) and gives it to
//! the new one's ([`Live::resume_frame`]), which the next move takes over
//! from as if it were its own.
//!
//! A shared element's move (`MountItem::FrameContent`) also says how the
//! view's children follow the frame while it moves: clipped to it
//! ([`Live::clips_content`]), and maybe scaled to it
//! ([`Live::content_scale`]), which the backend applies where it clips and
//! places the children.
//!
//! Appearing / disappearing views and keyframes do not touch the style:
//! they multiply the opacity ([`Live::opacity`]) and add a transform to the
//! style's ([`Live::extra`]), which the backend applies in its own matrix
//! type. Which views animate (navigation, reduced motion), the frame
//! callbacks and detaching a view that finished animating out stay in the
//! backends.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use crate::{
    AttributedText, Bounds, BoxShadow, Color, Corners, Edges, Effects, Filter, FrameCarry,
    Gradient, KeyframeAnimation, Keyframes, LayoutCurve, LayoutProperty, LayoutTransition, NodeId,
    Points, SharedResize, Transform, TransformKind, Transition, TransitionProps, ViewStyle,
    animation::first_frame_stall,
    element::spring_carry,
    geometry::{Percentage, Point, Radians, Size, deg},
};

/// What animates on one view, and the values drawing reads.
#[non_exhaustive]
pub struct Live {
    /// A frame callback steps it.
    ticking: bool,
    /// A frame moving to its new place.
    frame: Option<FrameTrack>,
    /// Style values moving to the new style's.
    style: Option<StyleTrack>,
    /// A text's color moving to its new one.
    color: TextColor,
    /// Appearing or disappearing.
    presence: Option<Presence>,
    /// A keyframe animation.
    keyframes: Option<KeyframeRun>,
    /// The view was removed and stays only while it animates out.
    dying: bool,
    /// Opacity multiplier (appearing / disappearing, keyframes).
    opacity: f32,
    /// Transform added to the style's.
    extra: Extra,
}

impl Default for Live {
    fn default() -> Self {
        Live {
            ticking: false,
            frame: None,
            style: None,
            color: TextColor::default(),
            presence: None,
            keyframes: None,
            dying: false,
            opacity: 1.0,
            extra: Extra::NONE,
        }
    }
}

/// What one [`Live::step`] did.
#[non_exhaustive]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    /// The view finished animating out: the backend detaches it.
    pub removed: bool,
    /// Nothing is left to animate (or the view was removed): the frame
    /// callback stops ([`Live::ticking`] is false again).
    pub finished: bool,
    /// The frame's size changed.
    pub resized: bool,
    /// The style or text color transition moved (or ended).
    pub restyled: bool,
}

impl Live {
    /// The opacity multiplier of appearing, disappearing and keyframes.
    pub fn opacity(&self) -> f32 {
        self.opacity
    }

    /// The transform to add to the style's, if any.
    pub fn extra(&self) -> Option<Extra> {
        (self.extra != Extra::NONE).then_some(self.extra)
    }

    /// True while the view animates out after its removal: it is drawn but
    /// takes no pointer.
    pub fn dying(&self) -> bool {
        self.dying
    }

    /// The color a running text color transition draws the text in, over
    /// its runs' own: a text view draws all of it (decoration lines
    /// included) in this color while it is `Some`.
    pub fn text_color(&self) -> Option<Color> {
        self.color.value()
    }

    /// True when nothing animates.
    pub fn idle(&self) -> bool {
        self.frame.is_none()
            && self.style.is_none()
            && !self.color.running()
            && self.presence.is_none()
            && self.keyframes.is_none()
    }

    /// When this `Live` is actively animating only a pure 2D translation,
    /// returns `Some((target_dx, target_dy))` — the remaining point delta from
    /// `current.transform` to the style track's resting target (`(0, 0)` when
    /// only a same-size frame move or vertical-shift keyframe runs).
    /// Returns `None` if idle or if any active track changes opacity, color,
    /// size, non-transform style properties, scale, rotation, skew, or
    /// perspective.
    #[doc(hidden)]
    pub fn pure_translation(&self, current: &ViewStyle) -> Option<(Points, Points)> {
        if self.idle()
            || self.color.running()
            || self.presence.is_some()
            || self.opacity != 1.0
            || self.extra.scale != 1.0
            || self.extra.rotate.0 != 0.0
        {
            return None;
        }
        if self
            .keyframes
            .as_ref()
            .is_some_and(|run| !matches!(run.animation.keyframes, Keyframes::Bounce))
        {
            return None;
        }
        if let Some(ft) = &self.frame
            && ft.from.size != ft.to.size
        {
            return None;
        }
        let (cur_tx, cur_ty) = pure_2d_translation(&current.transform)?;
        let (mut dx, mut dy) = (0.0f32, 0.0f32);
        if let Some(st) = &self.style {
            let non_transform = TransitionProps(st.groups.props() & !TransitionProps::TRANSFORM);
            if differs(&st.from, &st.to, non_transform) {
                return None;
            }
            let _ = pure_2d_translation(&st.from.transform)?;
            let (to_tx, to_ty) = pure_2d_translation(&st.to.transform)?;
            dx += to_tx - cur_tx;
            dy += to_ty - cur_ty;
        }
        Some((Points(dx), Points(dy)))
    }

    /// When what animates next ends (ms, the clock [`Live::step`] is
    /// given), or `now` when a change has to be stepped to start: what a
    /// surface that draws no frames (a hidden window) steps it at, so a
    /// view animating out is removed on time without frames. `None` while
    /// nothing animates, or only keyframes that repeat forever.
    pub fn deadline(&self, now: f64) -> Option<f64> {
        let keyframes = self.keyframes.as_ref().and_then(|run| {
            let n = run.animation.iterations?;
            let length = run.animation.delay.max(0.0) + n as f32 * run.animation.duration.max(0.0);
            Some(run.start.map_or(now, |start| start + length as f64))
        });
        [
            self.frame.as_ref().map(|t| t.timing.end(now)),
            self.style.as_ref().and_then(|t| t.groups.deadline(now)),
            self.color.0.as_ref().map(|t| t.timing.end(now)),
            self.presence.as_ref().map(|p| p.timing.end(now)),
            keyframes,
        ]
        .into_iter()
        .flatten()
        .reduce(f64::min)
        // A millisecond past it: a step there finds it ended whatever the
        // rounding of the time elapsed.
        .map(|t| t + 1.0)
    }

    /// The highest frame rate its animations need, in Hz: a keyframe
    /// animation's `animationFrameRate` while it is all that runs; `None`
    /// (the screen's highest) while a transition, a layout animation or an
    /// uncapped keyframe animation runs.
    pub fn frame_rate(&self) -> Option<f32> {
        let keyframes_alone = self.frame.is_none()
            && self.style.is_none()
            && !self.color.running()
            && self.presence.is_none();
        let run = self.keyframes.as_ref().filter(|_| keyframes_alone)?;
        crate::style::frame_rate(run.animation.frame_rate)
    }

    /// True while a frame callback steps it.
    pub fn ticking(&self) -> bool {
        self.ticking
    }

    /// Records whether a frame callback steps it (the backend sets it when
    /// it starts one; [`Live::step`] clears it when it finishes).
    pub fn set_ticking(&mut self, ticking: bool) {
        self.ticking = ticking;
    }

    /// The view is back (or moved) before its removal finished animating.
    pub fn revive(&mut self) {
        self.dying = false;
        self.presence = None;
        // The next step adds a keyframe animation's values again.
        self.opacity = 1.0;
        self.extra = Extra::NONE;
    }

    /// The view was inserted: it appears as `t` describes.
    pub fn appear(&mut self, t: LayoutTransition) {
        let presence = Presence {
            property: t.property,
            from: 0.0,
            to: 1.0,
            value: 0.0,
            timing: Timing::layout(&t),
        };
        self.opacity = presence.opacity();
        self.extra = presence.extra();
        self.presence = Some(presence);
    }

    /// The view was removed: it disappears as `t` describes, from where an
    /// appearance got to, and is [`Live::dying`] until done.
    pub fn disappear(&mut self, t: LayoutTransition) {
        let value = self.presence.as_ref().map_or(1.0, |p| p.value);
        let mut timing = Timing::layout(&t);
        if let Some(old) = self.presence.as_ref().filter(|p| p.property == t.property) {
            timing.take_over(&old.timing, |mix| {
                mix.number(old.from, old.to);
            });
        }
        self.dying = true;
        self.presence = Some(Presence {
            property: t.property,
            from: value,
            to: 0.0,
            value,
            timing,
        });
    }

    /// The frame a running layout animation is heading to, if any.
    pub fn frame_target(&self) -> Option<Bounds<Points>> {
        self.frame.as_ref().map(|t| t.to)
    }

    /// Stops a running layout animation (the new frame applies at once).
    pub fn stop_frame(&mut self) {
        self.frame = None;
    }

    /// The frame moves from `from` to `to` as `t` describes (the view shows
    /// `from` until the first step). `from` is where the view is, which a
    /// running move has brought it to.
    pub fn move_frame(&mut self, from: Bounds<Points>, to: Bounds<Points>, t: LayoutTransition) {
        let mut timing = Timing::layout(&t);
        if let Some(old) = &self.frame {
            timing.take_over(&old.timing, |mix| {
                mix_rect(old.from, old.to, mix);
            });
        }
        self.frame = Some(FrameTrack {
            from,
            to,
            timing,
            content: None,
        });
    }

    /// The view goes on with the move `carried` of another, whose place it
    /// takes at `start` (where it would be had that move ended): it shows
    /// [`CarriedFrame::shown`] and moves on to `start`, or to where
    /// [`Live::move_frame`] sends it next, at the speeds it has.
    pub fn resume_frame(&mut self, carried: CarriedFrame, start: Bounds<Points>) {
        self.frame = Some(FrameTrack {
            from: beside(start, carried.from),
            to: start,
            timing: carried.timing,
            content: None,
        });
    }

    /// The frame move just started ([`Live::move_frame`]) is a shared
    /// element's (`MountItem::FrameContent`): until it ends, the view's
    /// children are clipped to its moving bounds ([`Live::clips_content`]),
    /// and with [`SharedResize::Scale`] drawn scaled from `size`, the size
    /// they are laid out at, to them ([`Live::content_scale`]). Nothing
    /// without a frame move.
    pub fn follow_content(&mut self, resize: SharedResize, size: Size<Points>) {
        if let Some(track) = &mut self.frame {
            track.content = Some((resize, size));
        }
    }

    /// True while a shared element's move clips the view's children to its
    /// bounds, whatever its `overflow` says ([`Live::follow_content`]).
    pub fn clips_content(&self) -> bool {
        self.frame.as_ref().is_some_and(|t| t.content.is_some())
    }

    /// While a shared element's move scales the view's children
    /// ([`SharedResize::Scale`]): their scale and where their top left
    /// corner goes in the view, at its frame size `size` (the current one),
    /// as [`SharedResize::scale_to`] places them. Applied after their own
    /// place and transforms, before the view's.
    pub fn content_scale(&self, size: Size<Points>) -> Option<(f32, Point<Points>)> {
        match self.frame.as_ref()?.content? {
            (SharedResize::Scale, content) => SharedResize::scale_to(content, size),
            _ => None,
        }
    }

    /// Stops a running style transition.
    pub fn stop_style(&mut self) {
        self.style = None;
    }

    /// Starts what [`restyle`] found, from the style a running transition
    /// shows.
    pub fn restyle(&mut self, mut restyle: Restyle) {
        if let (Some(old), Some(new)) = (&self.style, &mut restyle.track) {
            let same_tracks = new.to.additional_transitions.is_some()
                && old.to.transition == new.to.transition
                && old.to.additional_transitions == new.to.additional_transitions;
            for group in new.groups.as_mut_slice() {
                if let Some(previous) = old
                    .groups
                    .as_slice()
                    .iter()
                    .find(|g| g.props == group.props)
                {
                    if same_tracks && !differs(&old.to, &new.to, group.props) {
                        group.timing = previous.timing.clone();
                        mix_style(
                            &mut new.from,
                            &old.from,
                            &old.to,
                            group.props,
                            &mut Mix::at(0.0),
                        );
                    } else {
                        group.timing.take_over(&previous.timing, |mix| {
                            mix_style(&mut old.to.clone(), &old.from, &old.to, previous.props, mix);
                        });
                    }
                }
            }
        }
        self.style = restyle.track;
        if let Some(animation) = restyle.keyframes {
            self.keyframes = animation.map(|animation| KeyframeRun {
                animation,
                start: None,
            });
            if self.keyframes.is_none() {
                self.opacity = self.presence.as_ref().map_or(1.0, Presence::opacity);
                self.extra = self.presence.as_ref().map_or(Extra::NONE, Presence::extra);
            }
        }
    }

    /// Starts, keeps or stops a text color transition, as [`recolor`]
    /// found ([`TextColor::recolor`]).
    pub fn recolor(&mut self, recolor: Recolor) {
        self.color.recolor(recolor);
    }

    /// True if the view is removed and has not begun to animate out: a
    /// view deleted inside a deleted subtree leaves with its ancestor
    /// ([`Live::leave_with_ancestor`]) instead of fading on its own.
    pub fn leaving(&self) -> bool {
        self.dying
            && self
                .presence
                .as_ref()
                .is_some_and(|p| p.timing.start.is_none())
    }

    /// An ancestor animates out and takes the view with it.
    pub fn leave_with_ancestor(&mut self) {
        self.presence = None;
        self.dying = false;
    }

    /// [`Live::step`] for a display frame: a transition whose first step
    /// came long before this frame (the UI thread held right after it, as
    /// by laying out the change that started it) counts from about this
    /// frame instead of having its beginning gone by unseen, as an
    /// animated value does ([`Graph::tick_frame`]). Steps at a deadline
    /// while no frames are drawn ([`Live::deadline`]) use [`Live::step`]:
    /// they keep the real time, so a transition ends on time whatever
    /// another one's deadline stepped it at. Keyframes count from their
    /// first step either way.
    ///
    /// [`Graph::tick_frame`]: crate::animation::Graph::tick_frame
    pub fn step_frame(
        &mut self,
        now: f64,
        frame: &mut Bounds<Points>,
        style: &mut Box<ViewStyle>,
    ) -> Step {
        for timing in [
            self.frame.as_mut().map(|t| &mut t.timing),
            self.color.0.as_mut().map(|t| &mut t.timing),
            self.presence.as_mut().map(|p| &mut p.timing),
        ]
        .into_iter()
        .flatten()
        {
            timing.commit_first_frame(now);
        }
        if let Some(track) = &mut self.style {
            for group in track.groups.as_mut_slice() {
                group.timing.commit_first_frame(now);
            }
        }
        self.step(now, frame, style)
    }

    /// One frame at `now` (ms): writes the animated frame and style into
    /// `frame` and `style` and updates [`Live::opacity`] and
    /// [`Live::extra`].
    pub fn step(
        &mut self,
        now: f64,
        frame: &mut Bounds<Points>,
        style: &mut Box<ViewStyle>,
    ) -> Step {
        let mut step = Step::default();

        if let Some(track) = &mut self.frame
            && let Some((p, done)) = track.timing.at(now)
        {
            let next = if done {
                track.to
            } else {
                mix_rect(track.from, track.to, &mut track.timing.mix(p))
            };
            step.resized = next.size.width.0 != frame.size.width.0
                || next.size.height.0 != frame.size.height.0;
            *frame = next;
            if done {
                self.frame = None;
            }
        }

        if let Some(track) = &mut self.style {
            let StyleTrack { from, to, groups } = track;
            let finished = match groups {
                Groups::One(group) => group.timing.at(now).is_some_and(|(p, done)| {
                    step.restyled = true;
                    if !done {
                        let mix = &mut group.timing.mix(p);
                        mix_style(style, from, to, group.props, mix);
                    }
                    done
                }),
                Groups::Many(groups) => {
                    groups.retain_mut(|group| {
                        let Some((p, done)) = group.timing.at(now) else {
                            return true;
                        };
                        step.restyled = true;
                        let mix = &mut group.timing.mix(p);
                        mix_style(style, from, to, group.props, mix);
                        !done
                    });
                    groups.is_empty()
                }
            };
            if finished {
                *style = std::mem::take(to);
                self.style = None;
            }
        }

        if self.color.step(now) {
            step.restyled = true;
        }

        let (mut opacity, mut extra) = (1.0, Extra::NONE);
        if let Some(presence) = &mut self.presence {
            let at = presence.timing.at(now);
            if let Some((p, done)) = at {
                presence.value = if done {
                    presence.to
                } else {
                    let mix = &mut presence.timing.mix(p);
                    mix.number(presence.from, presence.to)
                };
            }
            if at.is_some_and(|(_, done)| done) {
                step.removed = self.dying;
                self.presence = None;
            } else {
                opacity = presence.opacity();
                extra = presence.extra();
            }
        }

        if let Some(run) = &mut self.keyframes {
            let start = *run.start.get_or_insert(now);
            match keyframes_at(&run.animation, (now - start) as f32) {
                Some((o, e)) => {
                    opacity *= o;
                    extra = Extra {
                        rotate: extra.rotate + e.rotate,
                        scale: extra.scale * e.scale,
                        shift_y: extra.shift_y + e.shift_y,
                    };
                }
                None => self.keyframes = None,
            }
        }
        self.opacity = opacity;
        self.extra = extra;

        step.finished = step.removed || self.idle();
        if step.finished {
            self.ticking = false;
        }
        step
    }
}

const REDUCED: u8 = TransitionProps::OPACITY | TransitionProps::COLORS;

fn reduced_animation(a: KeyframeAnimation) -> Option<KeyframeAnimation> {
    match a.keyframes {
        Keyframes::Pulse | Keyframes::Spin => Some(KeyframeAnimation {
            keyframes: Keyframes::Pulse,
            ..a
        }),
        Keyframes::Bounce | Keyframes::Ping => None,
    }
}

pub(crate) fn reduce_motion(style: &mut ViewStyle) {
    style.animation = style.animation.and_then(reduced_animation);
    if let Some(first) = &mut style.transition {
        first.properties.0 &= REDUCED;
    }
    if let Some(more) = &mut style.additional_transitions {
        for t in Arc::make_mut(more) {
            t.properties.0 &= REDUCED;
        }
    }
}

fn ms_to_duration(ms: f64) -> std::time::Duration {
    if !ms.is_finite() || ms <= 0.0 {
        return std::time::Duration::ZERO;
    }
    // `ms` is finite and positive, so `try_from_secs_f64` only fails when
    // the duration exceeds `Duration::MAX`.
    std::time::Duration::try_from_secs_f64(ms / 1000.0).unwrap_or(std::time::Duration::MAX)
}

pub(crate) fn settle_time(style: &ViewStyle) -> std::time::Duration {
    let transition = style
        .transitions()
        .filter(|t| t.properties.0 != 0)
        .map(|t| f64::from(t.run_ms()) + f64::from(t.delay.max(0.0)))
        .fold(0.0, f64::max);
    let keyframes = style.animation.as_ref().map_or(0.0, |a| {
        a.iterations.map_or(0.0, |n| {
            f64::from(a.delay.max(0.0)) + f64::from(n) * f64::from(a.duration.max(0.0))
        })
    });
    ms_to_duration(transition).max(ms_to_duration(keyframes))
}

/// What a style change starts, from [`restyle`] for [`Live::restyle`].
#[non_exhaustive]
pub struct Restyle {
    track: Option<StyleTrack>,
    /// The new keyframe animation, when it changed.
    keyframes: Option<Option<KeyframeAnimation>>,
}

/// A view's style changed from `old` to `style`: what it starts (a
/// transition of the values its `transition` names, a new keyframe
/// animation), or `None` when the new values apply at once (stop a running
/// transition with [`Live::stop_style`]). A transition writes the old
/// values into `style`, which shows them until the first step.
pub fn restyle(
    old: &ViewStyle,
    style: &mut Box<ViewStyle>,
    reduce_motion: bool,
) -> Option<Restyle> {
    restyle_supported(
        old,
        style,
        reduce_motion,
        TransitionProps(TransitionProps::ALL),
    )
}

/// Like [`restyle`], but restricts animated properties to `supported` without
/// altering `style.transition` so final-frame writes keep the declared policy.
#[doc(hidden)]
pub fn restyle_supported(
    old: &ViewStyle,
    style: &mut Box<ViewStyle>,
    reduce_motion: bool,
    supported: TransitionProps,
) -> Option<Restyle> {
    // Keyframes restart only when the animation itself changes, as in CSS.
    let keyframes_changed = style.animation != old.animation;
    let supported = if reduce_motion {
        supported.0 & REDUCED
    } else {
        supported.0
    };
    let groups = Groups::changed(old, style, supported);
    if groups.is_none() && !keyframes_changed {
        return None;
    }
    let keyframes = keyframes_changed.then(|| {
        if reduce_motion {
            style.animation.and_then(reduced_animation)
        } else {
            style.animation
        }
    });
    let track = groups.map(|groups| {
        let track = StyleTrack {
            from: Box::new(old.clone()),
            to: style.clone(),
            groups,
        };
        mix_style(
            style,
            old,
            &track.to,
            TransitionProps(track.groups.props()),
            &mut Mix::at(0.0),
        );
        track
    });
    Some(Restyle { track, keyframes })
}

/// What a text's new content does to a transition of its color, from
/// [`recolor`] for [`Live::recolor`] or [`TextColor::recolor`].
#[non_exhaustive]
pub struct Recolor(Recoloring);

enum Recoloring {
    /// The color transitions.
    Start {
        from: Color,
        to: Color,
        timing: Timing,
    },
    /// The color is the same: a transition running to it goes on.
    Keep(Color),
    /// The new colors apply at once.
    Stop,
}

impl Default for Recolor {
    /// The new colors apply at once.
    fn default() -> Self {
        Recolor(Recoloring::Stop)
    }
}

impl Recolor {
    /// True if it starts a transition (the view needs a [`Live`] and a
    /// frame callback); otherwise it only matters to a [`Live`] the view
    /// already has.
    pub fn starts(&self) -> bool {
        matches!(self.0, Recoloring::Start { .. })
    }
}

/// A text's color moving to a new one, as [`recolor`] found: what
/// [`Live`] steps for the desktop backends, and what a backend that keeps
/// no [`Live`] (iOS) steps on its own frame clock. While it runs, the
/// text view draws all of its text in [`TextColor::value`] over its runs'
/// own colors, so no frame lays the text out again.
#[non_exhaustive]
#[derive(Default)]
pub struct TextColor(Option<ColorTrack>);

impl TextColor {
    /// The color to draw the whole text in (decoration lines included)
    /// while the transition runs; `None` draws the runs' own colors.
    pub fn value(&self) -> Option<Color> {
        self.0.as_ref().map(|c| c.value)
    }

    /// True while a transition runs: something steps it on every frame.
    pub fn running(&self) -> bool {
        self.0.is_some()
    }

    /// Starts, keeps or stops the transition. A new one starts from the
    /// color on screen, mid-transition included, as CSS reverses a
    /// transition from where it is.
    pub fn recolor(&mut self, recolor: Recolor) {
        match recolor.0 {
            Recoloring::Start {
                from,
                to,
                mut timing,
            } => {
                let from = self.value().unwrap_or(from);
                if let Some(old) = &self.0 {
                    timing.take_over(&old.timing, |mix| {
                        mix.color(old.from, old.to);
                    });
                }
                self.0 = Some(ColorTrack {
                    from,
                    to,
                    value: from,
                    timing,
                });
            }
            Recoloring::Keep(to) => {
                if self.0.as_ref().is_some_and(|c| c.to != to) {
                    self.0 = None;
                }
            }
            Recoloring::Stop => self.0 = None,
        }
    }

    /// [`TextColor::step`] for a display frame: a transition whose first
    /// step came long before it counts from about this frame
    /// ([`Live::step_frame`]).
    pub fn step_frame(&mut self, now: f64) -> bool {
        if let Some(track) = &mut self.0 {
            track.timing.commit_first_frame(now);
        }
        self.step(now)
    }

    /// One frame at `now` (ms, any clock that only goes forward; the
    /// first frame starts the transition): true if [`TextColor::value`]
    /// changed, the text is drawn again. A transition that ends stops
    /// running, and the runs' own colors (the new ones) draw again.
    pub fn step(&mut self, now: f64) -> bool {
        let Some(track) = &mut self.0 else {
            return false;
        };
        let Some((p, done)) = track.timing.at(now) else {
            return false;
        };
        if done {
            self.0 = None;
        } else {
            track.value = track.timing.mix(p).color(track.from, track.to);
        }
        true
    }
}

/// A text view's content changed from `old` to `text`, its style being
/// `style`: whether its color transitions. It does when the style's
/// `transition` covers colors (`transition-colors`, `color`) and the text
/// is drawn in one color before and after
/// ([`AttributedText::uniform_color`]), as an element's `color`
/// transitions in CSS; a text of several colors takes its new ones at
/// once. The content may change with it: the color is drawn over the new
/// runs, which are not measured or typeset again.
pub fn recolor(
    old: &AttributedText,
    text: &AttributedText,
    style: &ViewStyle,
    _reduce_motion: bool,
) -> Recolor {
    let transition = style
        .transitions()
        .find(|t| t.properties.has(TransitionProps::COLORS) && t.run_ms() + t.delay > 0.0)
        .copied();
    // Most texts have no transition: their runs are not looked at.
    let Some((t, to)) = transition.and_then(|t| Some((t, text.uniform_color()?))) else {
        return Recolor::default();
    };
    Recolor(match old.uniform_color() {
        Some(from) if from == to => Recoloring::Keep(to),
        Some(from) => Recoloring::Start {
            from,
            to,
            timing: Timing::transition(&t),
        },
        None => Recoloring::Stop,
    })
}

/// A rotation, scale and vertical shift around the transform origin, which
/// appearing, disappearing and keyframes add to the style's transform.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Extra {
    /// Rotation.
    pub rotate: Radians,
    /// Uniform scale.
    pub scale: f32,
    /// Vertical shift, a fraction of the view's height.
    pub shift_y: Percentage,
}

impl Extra {
    /// No transform.
    pub const NONE: Extra = Extra {
        rotate: Radians(0.0),
        scale: 1.0,
        shift_y: Percentage(0.0),
    };
}

impl Default for Extra {
    fn default() -> Self {
        Extra::NONE
    }
}

/// An easing curve, from progress in time to progress in value.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Curve {
    Linear,
    /// Cubic Bézier `x1, y1, x2, y2`.
    Bezier([f32; 4]),
    /// A spring with this damping ratio that settles within the duration.
    Spring(f32),
    /// A spring's physics, over the time it settles in.
    Physical(crate::element::Spring),
}

impl Curve {
    fn of(curve: LayoutCurve) -> Curve {
        match curve {
            LayoutCurve::Linear => Curve::Linear,
            // UIKit's curves.
            LayoutCurve::EaseIn => Curve::Bezier([0.42, 0.0, 1.0, 1.0]),
            LayoutCurve::EaseOut => Curve::Bezier([0.0, 0.0, 0.58, 1.0]),
            LayoutCurve::EaseInEaseOut | LayoutCurve::Keyboard => {
                Curve::Bezier([0.42, 0.0, 0.58, 1.0])
            }
            LayoutCurve::FittedSpring { damping_ratio } => Curve::Spring(damping_ratio),
            LayoutCurve::Spring(spring) => Curve::Physical(spring),
            LayoutCurve::Bezier(points) => Curve::Bezier(points),
        }
    }

    fn at(self, x: f32) -> f32 {
        match self {
            Curve::Linear => x,
            Curve::Bezier(b) => cubic_bezier(b, x),
            Curve::Spring(damping) => spring(damping, x),
            Curve::Physical(spring) => spring.progress(x * spring.settle_ms()),
        }
    }

    /// The damping ratio and natural angular frequency (radians per
    /// millisecond) of a spring that takes `duration` ms; `None` for the
    /// curves, and a spring that is there at once.
    fn oscillator(self, duration: f32) -> Option<(f32, f32)> {
        match self {
            Curve::Spring(damping) if duration > 0.0 => {
                let (zeta, w) = fitted_spring(damping);
                Some((zeta, w / duration))
            }
            Curve::Physical(spring) => spring
                .oscillator()
                .map(|(zeta, omega)| (zeta, omega / 1000.0)),
            _ => None,
        }
    }
}

/// CSS `cubic-bezier(x1, y1, x2, y2)` at `x` in `0..=1`.
fn cubic_bezier([x1, y1, x2, y2]: [f32; 4], x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    // Polynomial coefficients of B(t) = ((a t + b) t + c) t.
    let (cx, cy) = (3.0 * x1, 3.0 * y1);
    let (bx, by) = (3.0 * (x2 - x1) - cx, 3.0 * (y2 - y1) - cy);
    let (ax, ay) = (1.0 - cx - bx, 1.0 - cy - by);
    let sample_x = |t: f32| ((ax * t + bx) * t + cx) * t;
    let slope_x = |t: f32| (3.0 * ax * t + 2.0 * bx) * t + cx;
    // Newton's method converges in a few steps on most curves; bisection
    // catches the flat ones.
    let mut t = x;
    let mut solved = false;
    for _ in 0..8 {
        let err = sample_x(t) - x;
        if err.abs() < 1e-6 {
            solved = true;
            break;
        }
        let d = slope_x(t);
        if d.abs() < 1e-6 {
            break;
        }
        t -= err / d;
    }
    if !solved || !(0.0..=1.0).contains(&t) {
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        t = x;
        for _ in 0..32 {
            let v = sample_x(t);
            if (v - x).abs() < 1e-6 {
                break;
            }
            if v < x {
                lo = t;
            } else {
                hi = t;
            }
            t = (lo + hi) / 2.0;
        }
    }
    ((ay * t + by) * t + cy) * t
}

/// A damped spring from 0 to 1 at `x` (the fraction of the duration), its
/// stiffness chosen so that it settles by the end, as UIKit's
/// `usingSpringWithDamping` fits a spring into the given duration.
fn spring(damping: f32, x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let (zeta, w) = fitted_spring(damping);
    if zeta == 1.0 {
        return 1.0 - (1.0 + w * x) * (-w * x).exp();
    }
    let wd = w * (1.0 - zeta * zeta).sqrt();
    let envelope = (-zeta * w * x).exp();
    1.0 - envelope * ((wd * x).cos() + zeta * w / wd * (wd * x).sin())
}

/// [`spring`]'s damping ratio and its natural angular frequency (radians
/// per duration), so that it settles by the end.
fn fitted_spring(damping: f32) -> (f32, f32) {
    let zeta = damping.clamp(0.05, 1.0);
    let zeta = if zeta > 0.999 { 1.0 } else { zeta };
    // At 1 radian per second, as many radians as it takes seconds.
    let unit = crate::element::Spring::from_stiffness(1.0).damping_ratio(zeta);
    (zeta, unit.settle_ms() / 1000.0)
}

/// When a change runs and how it eases.
#[derive(Debug, Clone)]
struct Timing {
    /// Frame time (ms) of the first step.
    start: Option<f64>,
    /// Frame time (ms) of the last step; before the first one, of the last
    /// step of the change it took over from ([`Timing::take_over`]).
    last: Option<f64>,
    /// Its only step so far is its first ([`Timing::commit_first_frame`]).
    first_frame: bool,
    delay: f32,
    duration: f32,
    curve: Curve,
    /// How fast the values moved when it started: empty at rest.
    speeds: Speeds,
}

impl Timing {
    fn new(delay: f32, duration: f32, curve: Curve) -> Self {
        Timing {
            start: None,
            last: None,
            first_frame: false,
            delay: delay.max(0.0),
            duration: duration.max(0.0),
            curve,
            speeds: Speeds::new(),
        }
    }

    fn layout(t: &LayoutTransition) -> Self {
        Timing::new(t.delay_ms, t.run_ms(), Curve::of(t.curve))
    }

    fn transition(t: &Transition) -> Self {
        let curve = match t.spring {
            Some(spring) => Curve::Physical(spring),
            None => Curve::Bezier(t.easing),
        };
        Timing::new(t.delay, t.run_ms(), curve)
    }

    /// It replaces `old` on its way: on a spring that takes over from a
    /// spring, the values go on from `old`'s last frame at the speeds they
    /// had there, which `mix` interpolates `old`'s two ends for. Anything
    /// else starts from rest on its first step: a curve has no speed to
    /// start with, and after a delay the values have stood still.
    ///
    /// It lasts as long as from rest: what the starting speed adds fades with
    /// the same envelope, to a few thousandths of how far it carries a value.
    fn take_over(&mut self, old: &Timing, mix: impl FnOnce(&mut Mix)) {
        if self.delay > 0.0 {
            return;
        }
        let (Some(_), Some((zeta, omega)), Some(_)) = (
            self.curve.oscillator(self.duration),
            old.curve.oscillator(old.duration),
            old.last,
        ) else {
            return;
        };
        let elapsed = old.elapsed();
        let Some((p, false)) = progress(old.curve, old.delay, old.duration, elapsed) else {
            return;
        };
        // The rates of the two terms of a damped oscillator's motion, from
        // its equation: x'' = -2 ζ ω x' - ω² x.
        let carry = spring_carry(zeta, omega, (elapsed - old.delay).max(0.0));
        let mut rates = Rates {
            p: omega * omega * carry,
            carry: 1.0 - p - 2.0 * zeta * omega * carry,
            speeds: Speeds::new(),
        };
        mix(&mut Mix {
            p,
            speeds: Some(MixSpeeds {
                started: &old.speeds,
                carry,
                next: (0, 0),
                now: Some(&mut rates),
            }),
        });
        self.speeds = rates.speeds;
        self.last = old.last;
    }

    /// How long it had run (ms) at its last step.
    fn elapsed(&self) -> f32 {
        match (self.start, self.last) {
            (Some(start), Some(last)) => (last - start) as f32,
            _ => 0.0,
        }
    }

    /// Interpolates its values at its last step, `p` of the way.
    #[inline]
    fn mix(&self, p: f32) -> Mix<'_> {
        let mut mix = Mix::at(p);
        if !self.speeds.is_empty()
            && let Some((zeta, omega)) = self.curve.oscillator(self.duration)
        {
            mix.speeds = Some(MixSpeeds {
                started: &self.speeds,
                // Without a delay ([`Timing::take_over`]).
                carry: spring_carry(zeta, omega, self.elapsed().max(0.0)),
                next: (0, 0),
                now: None,
            });
        }
        mix
    }

    /// When it ends (ms), `now` before its first step.
    fn end(&self, now: f64) -> f64 {
        self.start
            .map_or(now, |start| start + (self.delay + self.duration) as f64)
    }

    /// A display frame at `now` (ms) comes after its first step: when that
    /// took long ([`first_frame_stall`]), it counts from about this frame
    /// ([`Live::step_frame`]). Only the display frame right after the
    /// first step does: one that follows a deadline's step goes by the
    /// clock.
    fn commit_first_frame(&mut self, now: f64) {
        if std::mem::take(&mut self.first_frame)
            && let (Some(start), Some(last)) = (self.start, self.last)
        {
            self.start = Some(start + stall(last, now));
        }
    }

    /// Eased progress at `now` (ms): `None` while delayed, then the value
    /// and whether it finished. The first step starts it: now, or where it
    /// took over ([`Timing::take_over`]) at that change's last step, or
    /// about a frame ago if that is long gone.
    fn at(&mut self, now: f64) -> Option<(f32, bool)> {
        let first = self.start.is_none();
        let start = *self
            .start
            .get_or_insert_with(|| self.last.map_or(now, |last| last + stall(last, now)));
        self.last = Some(now);
        // A step at its start's time (the same frame again) leaves it its
        // first.
        self.first_frame = first || start == now;
        progress(self.curve, self.delay, self.duration, (now - start) as f32)
    }
}

/// How much later (ms) a change that began at `last` counts from when its
/// next step comes at `now`: 0 unless that took long ([`first_frame_stall`]).
fn stall(last: f64, now: f64) -> f64 {
    first_frame_stall(last / 1000.0, now / 1000.0, None).map_or(0.0, |by| by * 1000.0)
}

/// Eased progress `elapsed` ms after a change began.
fn progress(curve: Curve, delay: f32, duration: f32, elapsed: f32) -> Option<(f32, bool)> {
    let t = elapsed - delay;
    if t < 0.0 {
        return None;
    }
    if duration <= 0.0 || t >= duration {
        return Some((1.0, true));
    }
    Some((curve.at(t / duration), false))
}

struct FrameTrack {
    from: Bounds<Points>,
    to: Bounds<Points>,
    timing: Timing,
    /// A shared element's move: how its content follows the frame, and
    /// the size it is laid out at ([`Live::follow_content`]).
    content: Option<(SharedResize, Size<Points>)>,
}

/// The frame move of a view on its way, for the view that takes its place
/// ([`Live::resume_frame`]).
pub struct CarriedFrame {
    /// Where it started and where it shows, from where it goes (`x`, `y`,
    /// width, height).
    from: [f32; 4],
    shown: [f32; 4],
    timing: Timing,
}

impl CarriedFrame {
    /// Where the view shows, taking the other's place at `start`.
    pub fn shown(&self, start: Bounds<Points>) -> Bounds<Points> {
        beside(start, self.shown)
    }
}

/// The frame moves the batch being applied hands on
/// (`MountItem::FrameFrom`), by the view that goes on with each.
#[derive(Default)]
pub struct CarriedFrames(FxHashMap<NodeId, CarriedFrame>);

impl CarriedFrames {
    /// View `id` goes on with the move of the view that shows at `shown` and
    /// animates as `live` says, its numbers carried over as `by` says.
    /// Nothing when that one does not move.
    pub fn carry(
        &mut self,
        id: NodeId,
        by: FrameCarry,
        shown: Bounds<Points>,
        live: Option<&Live>,
    ) {
        let Some(track) = live.and_then(|live| live.frame.as_ref()) else {
            return;
        };
        let mut timing = track.timing.clone();
        let mut speeds = [0.0; 4];
        for &((_, i), speed) in &timing.speeds {
            if let Some(s) = speeds.get_mut(usize::from(i)) {
                *s = speed;
            }
        }
        if !timing.speeds.is_empty() {
            timing.speeds = (0u16..)
                .zip(by.carry(speeds))
                .map(|(i, s)| ((0, i), s))
                .collect();
        }
        let shown = by.carry(apart(shown, track.to));
        if let Some(first) = self.0.get_mut(&id) {
            for (sum, off) in first.shown.iter_mut().zip(shown) {
                *sum += off;
            }
            return;
        }
        let from = by.carry(apart(track.from, track.to));
        self.0.insert(
            id,
            CarriedFrame {
                from,
                shown,
                timing,
            },
        );
    }

    /// The move view `id` goes on with, for its next frame.
    pub fn take(&mut self, id: NodeId) -> Option<CarriedFrame> {
        if self.0.is_empty() {
            return None;
        }
        self.0.remove(&id)
    }

    /// The batch is applied.
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// How far `a` is from `b`: `x`, `y`, width, height.
fn apart(a: Bounds<Points>, b: Bounds<Points>) -> [f32; 4] {
    [
        a.origin.x.0 - b.origin.x.0,
        a.origin.y.0 - b.origin.y.0,
        a.size.width.0 - b.size.width.0,
        a.size.height.0 - b.size.height.0,
    ]
}

/// The frame `by` ([`apart`]) from `frame`.
fn beside(frame: Bounds<Points>, by: [f32; 4]) -> Bounds<Points> {
    Bounds {
        origin: Point {
            x: Points(frame.origin.x.0 + by[0]),
            y: Points(frame.origin.y.0 + by[1]),
        },
        size: Size {
            width: Points((frame.size.width.0 + by[2]).max(0.0)),
            height: Points((frame.size.height.0 + by[3]).max(0.0)),
        },
    }
}

struct StyleTrack {
    from: Box<ViewStyle>,
    to: Box<ViewStyle>,
    groups: Groups,
}

struct Group {
    props: TransitionProps,
    timing: Timing,
}

enum Groups {
    One(Group),
    Many(Vec<Group>),
}

impl Groups {
    fn changed(old: &ViewStyle, style: &ViewStyle, supported: u8) -> Option<Self> {
        let mut active = style.transitions().filter_map(|t| {
            let props = TransitionProps(t.properties.0 & supported);
            (props.0 != 0 && t.run_ms() + t.delay > 0.0 && differs(old, style, props)).then(|| {
                Group {
                    props,
                    timing: Timing::transition(t),
                }
            })
        });
        let first = active.next()?;
        if *old == ViewStyle::default() {
            return None;
        }
        Some(match active.next() {
            None => Self::One(first),
            Some(second) => Self::Many([first, second].into_iter().chain(active).collect()),
        })
    }

    fn deadline(&self, now: f64) -> Option<f64> {
        self.as_slice()
            .iter()
            .map(|g| g.timing.end(now))
            .reduce(f64::min)
    }

    fn as_mut_slice(&mut self) -> &mut [Group] {
        match self {
            Self::One(g) => std::slice::from_mut(g),
            Self::Many(groups) => groups,
        }
    }

    fn as_slice(&self) -> &[Group] {
        match self {
            Self::One(g) => std::slice::from_ref(g),
            Self::Many(groups) => groups,
        }
    }

    fn props(&self) -> u8 {
        self.as_slice().iter().fold(0, |bits, g| bits | g.props.0)
    }
}

struct ColorTrack {
    from: Color,
    to: Color,
    /// The color on screen.
    value: Color,
    timing: Timing,
}

struct Presence {
    property: LayoutProperty,
    /// Visibility at the start and end (0 hidden, 1 shown).
    from: f32,
    to: f32,
    /// The current visibility.
    value: f32,
    timing: Timing,
}

impl Presence {
    fn opacity(&self) -> f32 {
        match self.property {
            LayoutProperty::Opacity => self.value.clamp(0.0, 1.0),
            LayoutProperty::Scale => 1.0,
        }
    }

    fn extra(&self) -> Extra {
        match self.property {
            LayoutProperty::Opacity => Extra::NONE,
            LayoutProperty::Scale => Extra {
                // Not quite zero: a singular matrix cannot be inverted for
                // picking.
                scale: self.value.max(0.01),
                ..Extra::NONE
            },
        }
    }
}

struct KeyframeRun {
    animation: KeyframeAnimation,
    start: Option<f64>,
}

/// The opacity multiplier and extra transform of `animation`, `elapsed` ms
/// after it was set; `None` once a finite animation ended. During the delay
/// the view shows its own values, as CSS without `animation-fill-mode`.
fn keyframes_at(animation: &KeyframeAnimation, elapsed: f32) -> Option<(f32, Extra)> {
    let t = elapsed - animation.delay;
    if t < 0.0 {
        return Some((1.0, Extra::NONE));
    }
    let d = animation.duration;
    if d <= 0.0 || animation.iterations.is_some_and(|n| t >= n as f32 * d) {
        return None;
    }
    let frac = (t % d) / d;
    let ease = |x: f32| cubic_bezier(animation.easing, x);
    let mut extra = Extra::NONE;
    let mut opacity = 1.0;
    match animation.keyframes {
        Keyframes::Spin => extra.rotate = deg(360.0 * ease(frac)),
        Keyframes::Ping => {
            // 75%, 100% { transform: scale(2); opacity: 0 }
            let q = if frac < 0.75 { ease(frac / 0.75) } else { 1.0 };
            extra.scale = 1.0 + q;
            opacity = 1.0 - q;
        }
        Keyframes::Pulse => {
            // 50% { opacity: .5 }
            let q = if frac < 0.5 {
                ease(frac * 2.0)
            } else {
                1.0 - ease(frac * 2.0 - 1.0)
            };
            opacity = 1.0 - 0.5 * q;
        }
        Keyframes::Bounce => {
            // 0%, 100% { translateY(-25%) } eased in, 50% { none } eased
            // out; the animation's own easing does not apply.
            extra.shift_y = Percentage(if frac < 0.5 {
                -0.25 * (1.0 - cubic_bezier([0.8, 0.0, 1.0, 1.0], frac * 2.0))
            } else {
                -0.25 * cubic_bezier([0.0, 0.0, 0.2, 1.0], frac * 2.0 - 1.0)
            });
        }
    }
    Some((opacity, extra))
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Which number of a change: its [`TransitionProps`] group (0 where there
/// is only one) and its place in it, the same for the change that takes
/// over.
type Channel = (u8, u16);

/// The speeds, per ms, of the numbers that move.
type Speeds = Vec<(Channel, f32)>;

/// Interpolates a change's numbers, each by how far along the change is,
/// plus how far the speed it started at has carried it.
pub(crate) struct Mix<'a> {
    /// How much of the way is behind (past 1 it overshoots).
    p: f32,
    /// `None` for a change from rest that nothing replaces: its numbers
    /// need no telling apart.
    speeds: Option<MixSpeeds<'a>>,
}

/// The speeds of the numbers a [`Mix`] interpolates, one after the other in
/// an order that depends only on what they belong to.
struct MixSpeeds<'a> {
    /// The speeds they started at, those of the numbers to come: a long clip
    /// path has hundreds, which must not search the whole list each.
    started: &'a [(Channel, f32)],
    /// [`spring_carry`] by now.
    carry: f32,
    /// The number that comes next.
    next: Channel,
    /// Notes their speeds now.
    now: Option<&'a mut Rates>,
}

/// How fast [`Mix::p`] and [`MixSpeeds::carry`] change (per ms), and the
/// speeds that gives the numbers interpolated.
struct Rates {
    p: f32,
    carry: f32,
    speeds: Speeds,
}

impl Mix<'_> {
    /// `t` of the way, from rest.
    pub(crate) fn at(t: f32) -> Self {
        Mix { p: t, speeds: None }
    }

    /// The numbers of `group` come next.
    fn group(&mut self, group: u8) {
        if let Some(speeds) = &mut self.speeds {
            speeds.next = (group, 0);
            // Noted in the order they are asked for, group by group.
            if let Some(i) = speeds.started.iter().position(|((g, _), _)| *g == group) {
                speeds.started = &speeds.started[i..];
            }
        }
    }

    /// Passes over `n` numbers that do not change.
    fn skip(&mut self, n: u16) {
        if let Some(speeds) = &mut self.speeds {
            speeds.next.1 += n;
        }
    }

    /// Forgets the speeds noted in `group`, whose numbers do not move after
    /// all.
    fn forget(&mut self, group: u8) {
        if let Some(rates) = self.speeds.as_mut().and_then(|s| s.now.as_deref_mut()) {
            rates.speeds.retain(|((g, _), _)| *g != group);
        }
    }

    #[inline]
    pub(crate) fn number(&mut self, a: f32, b: f32) -> f32 {
        lerp(a, b, self.p) + self.carried(b - a, true)
    }

    pub(crate) fn points(&mut self, a: Points, b: Points) -> Points {
        Points(self.number(a.0, b.0))
    }

    /// How far the speed the next number started at has carried it, the
    /// way it goes being `way` long. `moving`: it follows `p` (a color's
    /// parts do not overshoot).
    #[inline]
    fn carried(&mut self, way: f32, moving: bool) -> f32 {
        match &mut self.speeds {
            None => 0.0,
            Some(speeds) => speeds.carried(way, moving),
        }
    }

    /// Interpolates colors in premultiplied RGBA, as CSS does, so that
    /// transparent ends do not pass through black.
    pub(crate) fn color(&mut self, a: Color, b: Color) -> Color {
        if a == b {
            self.skip(4);
            return a;
        }
        let t = self.p.clamp(0.0, 1.0);
        let parts = |c: Color| {
            let (r, g, b, a) = c.to_f64();
            let a = a as f32;
            [r as f32 * a, g as f32 * a, b as f32 * a, a]
        };
        let (pa, pb) = (parts(a), parts(b));
        let p: [f32; 4] = std::array::from_fn(|i| {
            lerp(pa[i], pb[i], t) + self.carried(pb[i] - pa[i], t == self.p)
        });
        let alpha = p[3];
        if alpha <= 0.0 {
            return Color::TRANSPARENT;
        }
        let channel = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
        Color::rgba(
            channel(p[0] / alpha),
            channel(p[1] / alpha),
            channel(p[2] / alpha),
            channel(alpha),
        )
    }
}

impl MixSpeeds<'_> {
    /// [`Mix::carried`].
    fn carried(&mut self, way: f32, moving: bool) -> f32 {
        let channel = self.next;
        self.next.1 += 1;
        // One that is where it goes stays there.
        if way == 0.0 {
            return 0.0;
        }
        while self
            .started
            .first()
            .is_some_and(|(c, _)| c.0 == channel.0 && c.1 < channel.1)
        {
            self.started = &self.started[1..];
        }
        let started = self
            .started
            .first()
            .filter(|(c, _)| *c == channel)
            .map_or(0.0, |(_, speed)| *speed);
        if let Some(rates) = self.now.as_deref_mut() {
            let p = if moving { rates.p } else { 0.0 };
            let speed = way * p + started * rates.carry;
            if speed != 0.0 && speed.is_finite() {
                rates.speeds.push((channel, speed));
            }
        }
        started * self.carry
    }
}

/// Total `(tx, ty)` when `t` evaluates to a pure 2D translation (no scale,
/// rotation, skew, perspective, or unresolved size fractions).
fn pure_2d_translation(t: &Transform) -> Option<(f32, f32)> {
    let mut tx = 0.0f32;
    let mut ty = 0.0f32;
    for op in t.ops() {
        match op.kind {
            TransformKind::TranslateX => tx += op.value,
            TransformKind::TranslateY => ty += op.value,
            _ if op.value == op.kind.identity() => {}
            _ => return None,
        }
    }
    Some((tx, ty))
}

/// Interpolates `TransformKind::Perspective` in reciprocal space (`-1 / d` is
/// linear), which is what CSS Transforms 2's matrix interpolation gives for
/// `perspective()` (§14, §13.1.2), with `none` / `0.0` at `1 / d = 0`.
/// Interpolating `d` linearly from `0.0` produces `d = to * t`, shrinking the
/// camera distance toward zero at the start or end of a transition and
/// exploding or inverting 3D projections.
fn mix_perspective(a: f32, b: f32, mix: &mut Mix) -> f32 {
    let finite = |v: f32| if v > 0.0 && v.is_finite() { v } else { 0.0 };
    let reciprocal = |v: f32| match finite(v) {
        0.0 => 0.0,
        v => 1.0 / f64::from(v),
    };
    let (pa, pb) = (reciprocal(a), reciprocal(b));
    let carried = mix.carried((pb - pa) as f32, true);
    if a == b || (carried == 0.0 && mix.p == 0.0) {
        return a;
    }
    if carried == 0.0 && mix.p == 1.0 {
        return b;
    }
    let p = pa + (pb - pa) * f64::from(mix.p) + f64::from(carried);
    if p > 0.0 {
        let d = (1.0 / p) as f32;
        if d.is_finite() { d } else { 0.0 }
    } else {
        0.0
    }
}

/// Interpolates transform lists entry by entry when their kinds match (an
/// empty list stands for the identity of the other); `None` when they
/// cannot be interpolated and the new list applies at once.
fn mix_transform(a: &Transform, b: &Transform, mix: &mut Mix) -> Option<Transform> {
    let (ao, bo) = (a.ops(), b.ops());
    let same_kinds = ao.iter().map(|o| o.kind).eq(bo.iter().map(|o| o.kind));
    if !(ao.is_empty() || bo.is_empty() || same_kinds) {
        return None;
    }
    let kinds = if ao.is_empty() { bo } else { ao };
    let mut out = Transform::IDENTITY;
    for (i, op) in kinds.iter().enumerate() {
        let va = ao.get(i).map_or(op.kind.identity(), |o| o.value);
        let vb = bo.get(i).map_or(op.kind.identity(), |o| o.value);
        let v = if op.kind == TransformKind::Perspective {
            mix_perspective(va, vb, mix)
        } else {
            mix.number(va, vb)
        };
        out.push(op.kind, v);
    }
    Some(out)
}

/// A shadow that draws nothing, to interpolate against `s`.
fn none_like(s: &BoxShadow) -> BoxShadow {
    BoxShadow {
        offset_x: Points::ZERO,
        offset_y: Points::ZERO,
        blur: Points::ZERO,
        spread: Points::ZERO,
        color: Color::TRANSPARENT,
        inset: s.inset,
    }
}

/// Interpolates box shadow lists, the shorter padded with empty shadows
/// (CSS); `None` when an inset and an outer shadow meet.
fn mix_box_shadows(a: &[BoxShadow], b: &[BoxShadow], mix: &mut Mix) -> Option<Vec<BoxShadow>> {
    if a.iter().zip(b).any(|(a, b)| a.inset != b.inset) {
        return None;
    }
    let n = a.len().max(b.len());
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let (sa, sb) = match (a.get(i), b.get(i)) {
            (Some(x), Some(y)) => (*x, *y),
            (Some(x), None) => (*x, none_like(x)),
            (None, Some(y)) => (none_like(y), *y),
            (None, None) => unreachable!("i < the longer length"),
        };
        out.push(BoxShadow {
            offset_x: mix.points(sa.offset_x, sb.offset_x),
            offset_y: mix.points(sa.offset_y, sb.offset_y),
            blur: mix.points(sa.blur, sb.blur).max(Points::ZERO),
            spread: mix.points(sa.spread, sb.spread),
            color: mix.color(sa.color, sb.color),
            inset: sa.inset,
        });
    }
    Some(out)
}

fn box_shadows(s: &ViewStyle) -> &[BoxShadow] {
    s.effects.as_deref().map_or(&[], |e| &e.box_shadows)
}

/// Only a lone `blur()` (or `none`) has a scalar radius here; other filter
/// lists apply at once.
fn blur_radius(style: &ViewStyle) -> Option<Points> {
    match style
        .effects
        .as_deref()
        .map_or(&[][..], |e| e.filters.as_slice())
    {
        [] => Some(Points::ZERO),
        [Filter::Blur(radius)] => Some(*radius),
        _ => None,
    }
}

fn mask_images(s: &ViewStyle) -> &[Gradient] {
    s.effects.as_deref().map_or(&[], |e| &e.mask_images)
}

/// The mask layers between `a` and `b`, layer by layer; `None` when they do
/// not interpolate (a different number of layers, or one pair that
/// [`Gradient::lerp`] cannot mix) and `b` applies at once. To or from
/// `none` (no layers) it changes at once, as in CSS.
fn mix_masks(a: &[Gradient], b: &[Gradient], mix: &mut Mix) -> Option<Vec<Gradient>> {
    if a.is_empty() || a.len() != b.len() {
        return None;
    }
    let mixed: Option<_> = a.iter().zip(b).map(|(a, b)| a.mix(b, mix)).collect();
    if mixed.is_none() {
        mix.forget(TransitionProps::MASK);
    }
    mixed
}

/// Whether the selected property groups have an interpolable change.
fn differs(a: &ViewStyle, b: &ViewStyle, props: TransitionProps) -> bool {
    (props.has(TransitionProps::COLORS)
        && (a.background_color != b.background_color
            || a.borders.colors != b.borders.colors
            || a.tint_color != b.tint_color))
        || (props.has(TransitionProps::OPACITY) && a.opacity != b.opacity)
        || (props.has(TransitionProps::TRANSFORM) && a.transform != b.transform)
        || (props.has(TransitionProps::SHADOW) && box_shadows(a) != box_shadows(b))
        || (props.has(TransitionProps::FILTER)
            && matches!((blur_radius(a), blur_radius(b)), (Some(a), Some(b)) if a != b))
        // To or from `none`, or another kind of shape, it changes at once,
        // as in CSS.
        || (props.has(TransitionProps::CLIP_PATH)
            && matches!((a.clip_path(), b.clip_path()),
                (Some(a), Some(b)) if a != b && a.interpolates(b)))
        || (props.has(TransitionProps::MASK) && {
            let (ma, mb) = (mask_images(a), mask_images(b));
            ma != mb && mix_masks(ma, mb, &mut Mix::at(0.0)).is_some()
        })
        || (props.has(TransitionProps::SHAPE)
            && (a.border_radius != b.border_radius
                || a.corner_radius != b.corner_radius
                || a.borders.widths != b.borders.widths))
}

/// Writes the values between `from` and `to` that `props` animates into
/// `out` (a copy of `to`).
fn mix_style(
    out: &mut ViewStyle,
    from: &ViewStyle,
    to: &ViewStyle,
    props: TransitionProps,
    mix: &mut Mix,
) {
    if props.has(TransitionProps::COLORS) {
        mix.group(TransitionProps::COLORS);
        out.background_color = mix.color(from.background_color, to.background_color);
        out.borders.colors =
            std::array::from_fn(|i| mix.color(from.borders.colors[i], to.borders.colors[i]));
        if let (Some(a), Some(b)) = (from.tint_color, to.tint_color) {
            out.tint_color = Some(mix.color(a, b));
        }
    }
    if props.has(TransitionProps::OPACITY) {
        mix.group(TransitionProps::OPACITY);
        out.opacity = mix.number(from.opacity, to.opacity).clamp(0.0, 1.0);
    }
    if props.has(TransitionProps::TRANSFORM) {
        mix.group(TransitionProps::TRANSFORM);
        if let Some(transform) = mix_transform(&from.transform, &to.transform, mix) {
            out.transform = transform;
        }
    }
    if props.has(TransitionProps::SHADOW) {
        mix.group(TransitionProps::SHADOW);
        let (sa, sb) = (box_shadows(from), box_shadows(to));
        if sa != sb
            && let Some(shadows) = mix_box_shadows(sa, sb, mix)
        {
            Arc::make_mut(out.effects.get_or_insert_with(Default::default)).box_shadows = shadows;
        }
    }
    if props.has(TransitionProps::FILTER)
        && let (Some(a), Some(b)) = (blur_radius(from), blur_radius(to))
        && a != b
    {
        mix.group(TransitionProps::FILTER);
        // Preserve other effects already interpolated, including box shadows.
        let radius = mix.points(a, b).max(Points::ZERO);
        if radius > Points::ZERO {
            Arc::make_mut(out.effects.get_or_insert_with(Default::default)).filters =
                vec![Filter::Blur(radius)];
        } else if let Some(effects) = out.effects.as_mut() {
            Arc::make_mut(effects).filters.clear();
            if **effects == Effects::default() {
                out.effects = None;
            }
        }
    }
    if props.has(TransitionProps::CLIP_PATH)
        && let (Some(a), Some(b)) = (from.clip_path(), to.clip_path())
        && a != b
    {
        mix.group(TransitionProps::CLIP_PATH);
        if let Some(clip) = a.mix(b, mix) {
            let effects = Arc::make_mut(out.effects.get_or_insert_with(Default::default));
            effects.clip_path = Some(clip);
        }
    }
    if props.has(TransitionProps::MASK) {
        let (ma, mb) = (mask_images(from), mask_images(to));
        mix.group(TransitionProps::MASK);
        if ma != mb
            && let Some(masks) = mix_masks(ma, mb, mix)
        {
            let effects = Arc::make_mut(out.effects.get_or_insert_with(Default::default));
            effects.mask_images = masks;
        }
    }
    if props.has(TransitionProps::SHAPE) {
        mix.group(TransitionProps::SHAPE);
        out.border_radius = mix
            .points(from.border_radius, to.border_radius)
            .max(Points::ZERO);
        let (ca, cb) = (from.corner_radius.to_array(), to.corner_radius.to_array());
        out.corner_radius = Corners::from(std::array::from_fn(|i| match (ca[i], cb[i]) {
            (None, None) => {
                mix.skip(1);
                None
            }
            (a, b) => Some(
                mix.points(
                    a.unwrap_or(from.border_radius),
                    b.unwrap_or(to.border_radius),
                )
                .max(Points::ZERO),
            ),
        }));
        let (wa, wb) = (from.borders.widths.to_array(), to.borders.widths.to_array());
        out.borders.widths = Edges::from(std::array::from_fn(|i| {
            mix.points(wa[i], wb[i]).max(Points::ZERO)
        }));
    }
}

fn mix_rect(a: Bounds<Points>, b: Bounds<Points>, mix: &mut Mix) -> Bounds<Points> {
    Bounds {
        origin: Point {
            x: mix.points(a.origin.x, b.origin.x),
            y: mix.points(a.origin.y, b.origin.y),
        },
        size: Size {
            width: mix.points(a.size.width, b.size.width).max(Points::ZERO),
            height: mix.points(a.size.height, b.size.height).max(Points::ZERO),
        },
    }
}

#[cfg(test)]
pub(crate) mod motion_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        LayoutAnimation, TransformKind,
        element::Spring,
        geometry::{point, size},
    };

    fn lerp_color(a: Color, b: Color, t: f32) -> Color {
        Mix::at(t).color(a, b)
    }

    fn lerp_rect(a: Bounds<Points>, b: Bounds<Points>, t: f32) -> Bounds<Points> {
        mix_rect(a, b, &mut Mix::at(t))
    }

    fn lerp_transform(a: &Transform, b: &Transform, t: f32) -> Option<Transform> {
        mix_transform(a, b, &mut Mix::at(t))
    }

    /// Most tests step with [`Live::step`] and [`Timing::at`], which keep
    /// the real time (a deadline's steps), so a first step followed by one
    /// far later times by the clock; [`Live::step_frame`]'s first-frame
    /// stall has tests of its own.
    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    /// A 100 pt glide to the right over `ms`, linear, and where it starts.
    fn glide(ms: f32) -> (Live, Bounds<Points>) {
        let from = Bounds::new(
            point(Points(0.0), Points(0.0)),
            size(Points(100.0), Points(50.0)),
        );
        let to = Bounds::new(point(Points(100.0), Points(0.0)), from.size);
        let mut live = Live::default();
        live.move_frame(from, to, LayoutTransition::new(LayoutCurve::Linear, ms));
        (live, from)
    }

    fn foreground_style(filter: &str) -> Box<ViewStyle> {
        let mut style = crate::Style::default();
        style.set("filter", crate::StyleValue::Str(filter)).unwrap();
        style
            .set("transitionProperty", crate::StyleValue::Str("filter"))
            .unwrap();
        style
            .set("transitionDuration", crate::StyleValue::Number(280.0))
            .unwrap();
        style
            .set("transitionTimingFunction", crate::StyleValue::Str("linear"))
            .unwrap();
        Box::new(style.view)
    }

    #[test]
    fn a_shared_move_clips_and_scales_its_content_until_it_settles() {
        let from = Bounds::new(
            point(Points(0.0), Points(0.0)),
            size(Points(120.0), Points(80.0)),
        );
        let to = Bounds::new(
            point(Points(200.0), Points(0.0)),
            size(Points(340.0), Points(400.0)),
        );
        let mut live = Live::default();
        // Without a frame move it does nothing.
        live.follow_content(SharedResize::Scale, to.size);
        assert!(!live.clips_content());
        live.move_frame(from, to, LayoutTransition::new(LayoutCurve::Linear, 100.0));
        assert!(
            !live.clips_content(),
            "a plain layout animation does not clip"
        );
        live.follow_content(SharedResize::Scale, to.size);
        assert!(live.clips_content());
        let (mut frame, mut style) = (from, Box::default());
        live.step(0.0, &mut frame, &mut style);
        live.step(50.0, &mut frame, &mut style);
        // Halfway: 230 × 240, the content (340 × 400) scaled to its width
        // and centered.
        assert_eq!(frame.size, size(Points(230.0), Points(240.0)));
        let (k, at) = live.content_scale(frame.size).unwrap();
        assert!(close(k, 230.0 / 340.0));
        assert!(close(at.x.0, 0.0));
        assert!(close(at.y.0, (240.0 - 400.0 * k) / 2.0));
        assert!(live.step(100.0, &mut frame, &mut style).finished);
        assert_eq!(frame, to);
        assert!(!live.clips_content(), "the content shows as its style says");
        assert_eq!(live.content_scale(frame.size), None);
    }

    #[test]
    fn a_clipping_shared_move_does_not_scale() {
        let (mut live, from) = glide(100.0);
        live.follow_content(SharedResize::Clip, from.size);
        assert!(live.clips_content());
        assert_eq!(live.content_scale(size(Points(50.0), Points(50.0))), None);
        // A move without content replaces it.
        live.move_frame(
            from,
            from,
            LayoutTransition::new(LayoutCurve::Linear, 100.0),
        );
        assert!(!live.clips_content());
    }

    #[test]
    fn foreground_blur_reaches_none_in_280ms() {
        let old = foreground_style("blur(18px)");
        let mut style = foreground_style("none");
        let mut live = Live::default();
        live.restyle(restyle(&old, &mut style, false).unwrap());
        let mut frame = Bounds::default();
        assert_eq!(blur_radius(&style), Some(Points(18.0)));
        live.step(0.0, &mut frame, &mut style);
        live.step(140.0, &mut frame, &mut style);
        assert!(close(blur_radius(&style).unwrap().0, 9.0));
        assert!(live.step(280.0, &mut frame, &mut style).finished);
        assert!(style.effects.is_none());
    }

    #[test]
    fn foreground_blur_reverses_from_the_displayed_radius() {
        let old = foreground_style("blur(18px)");
        let mut style = foreground_style("blur(0px)");
        let mut live = Live::default();
        live.restyle(restyle(&old, &mut style, false).unwrap());
        let mut frame = Bounds::default();
        live.step(0.0, &mut frame, &mut style);
        live.step(140.0, &mut frame, &mut style);
        let mut reversed = foreground_style("blur(18px)");
        live.restyle(restyle(&style, &mut reversed, false).unwrap());
        assert!(close(blur_radius(&reversed).unwrap().0, 9.0));
        live.step(140.0, &mut frame, &mut reversed);
        live.step(280.0, &mut frame, &mut reversed);
        assert!(close(blur_radius(&reversed).unwrap().0, 13.5));
        assert!(live.step(420.0, &mut frame, &mut reversed).finished);
        assert_eq!(blur_radius(&reversed), Some(Points(18.0)));
    }

    #[test]
    fn foreground_blur_skips_motion_when_reduced_or_unchanged() {
        let mut initial = foreground_style("blur(18px)");
        assert!(restyle(&ViewStyle::default(), &mut initial, false).is_none());
        assert_eq!(blur_radius(&initial), Some(Points(18.0)));
        let old = foreground_style("blur(18px)");
        let mut style = foreground_style("none");
        assert!(restyle(&old, &mut style, true).is_none());
        assert_eq!(blur_radius(&style), Some(Points::ZERO));
        let old = foreground_style("none");
        let mut style = foreground_style("blur(0px)");
        assert!(restyle(&old, &mut style, false).is_none());
        let mut style = foreground_style("brightness(0.5) blur(18px)");
        assert!(restyle(&old, &mut style, false).is_none());
    }

    #[test]
    fn foreground_blur_preserves_sibling_effects_and_zero_clears_effects() {
        let mut from = crate::Style::default();
        from.set("boxShadow", crate::StyleValue::Str("0 2px 4px #000000"))
            .unwrap();
        from.set("filter", crate::StyleValue::Str("blur(16px)"))
            .unwrap();
        from.set("transitionProperty", crate::StyleValue::Str("all"))
            .unwrap();
        from.set("transitionDuration", crate::StyleValue::Number(200.0))
            .unwrap();
        from.set("transitionTimingFunction", crate::StyleValue::Str("linear"))
            .unwrap();

        let mut to = crate::Style::default();
        to.set("boxShadow", crate::StyleValue::Str("0 10px 20px #000000"))
            .unwrap();
        to.set("filter", crate::StyleValue::Str("none")).unwrap();
        to.set("transitionProperty", crate::StyleValue::Str("all"))
            .unwrap();
        to.set("transitionDuration", crate::StyleValue::Number(200.0))
            .unwrap();
        to.set("transitionTimingFunction", crate::StyleValue::Str("linear"))
            .unwrap();

        let mut style = Box::new(to.view);
        let mut live = Live::default();
        live.restyle(restyle(&from.view, &mut style, false).unwrap());
        let mut frame = Bounds::default();
        live.step(0.0, &mut frame, &mut style);
        live.step(100.0, &mut frame, &mut style);
        assert!(close(blur_radius(&style).unwrap().0, 8.0));
        let shadow = &style.effects.as_ref().unwrap().box_shadows[0];
        assert!(close(shadow.offset_y.0, 6.0));
        assert!(close(shadow.blur.0, 12.0));

        // Transitioning from `none` to `blur(18px)` starts with `effects: None`
        // at t = 0 instead of attaching a zero-radius blur layer during a delay.
        let mut delayed = foreground_style("blur(18px)");
        delayed.transition.as_mut().unwrap().delay = 100.0;
        let old_none = foreground_style("none");
        let _ = restyle(&old_none, &mut delayed, false).unwrap();
        assert!(delayed.effects.is_none());
    }

    #[test]
    fn bezier_matches_css() {
        let ease = [0.25, 0.1, 0.25, 1.0];
        assert_eq!(cubic_bezier(ease, 0.0), 0.0);
        assert_eq!(cubic_bezier(ease, 1.0), 1.0);
        // Reference values of CSS `ease`.
        assert!(
            close(cubic_bezier(ease, 0.5), 0.8024),
            "{}",
            cubic_bezier(ease, 0.5)
        );
        assert!(
            close(cubic_bezier(ease, 0.25), 0.4094),
            "{}",
            cubic_bezier(ease, 0.25)
        );
        assert!(close(cubic_bezier([0.0, 0.0, 1.0, 1.0], 0.37), 0.37));
        let in_out = [0.42, 0.0, 0.58, 1.0];
        let mut last = 0.0;
        for i in 1..=100 {
            let v = cubic_bezier(in_out, i as f32 / 100.0);
            assert!(v >= last, "monotonic");
            last = v;
        }
        assert!(close(cubic_bezier(in_out, 0.5), 0.5));
        // A flat start (x1 = 1) still solves.
        assert!(cubic_bezier([0.8, 0.0, 1.0, 1.0], 0.5) < 0.3);
    }

    #[test]
    fn spring_settles_and_overshoots() {
        assert_eq!(spring(0.4, 0.0), 0.0);
        assert_eq!(spring(0.4, 1.0), 1.0);
        let max = (1..100)
            .map(|i| spring(0.4, i as f32 / 100.0))
            .fold(0.0, f32::max);
        assert!(max > 1.1, "a loose spring overshoots: {max}");
        assert!((spring(0.4, 0.99) - 1.0).abs() < 0.01);
        // A critically damped spring does not overshoot.
        assert!((1..100).all(|i| spring(1.0, i as f32 / 100.0) <= 1.0));
        assert!((spring(1.0, 0.98) - 1.0).abs() < 0.01);
    }

    /// `spring` released at rest at 0 toward 1, stepped by semi-implicit
    /// Euler at 10 µs: where it is after each of `steps` milliseconds.
    fn integrate(spring: Spring, steps: usize) -> Vec<f64> {
        let (k, c, m) = (
            f64::from(spring.stiffness),
            f64::from(spring.damping),
            f64::from(spring.mass),
        );
        let (mut x, mut v) = (0.0_f64, 0.0_f64);
        let mut out = Vec::new();
        for _ in 0..steps {
            for _ in 0..100 {
                v += (-k * (x - 1.0) - c * v) / m * 1e-5;
                x += v * 1e-5;
            }
            out.push(x);
        }
        out
    }

    /// A spring of these physics: stiffness, damping coefficient, mass.
    fn physics(stiffness: f32, damping: f32, mass: f32) -> Spring {
        Spring {
            stiffness,
            damping,
            mass,
            ..Spring::default()
        }
    }

    /// M3 Expressive's fast spatial spring (stiffness 800, damping ratio
    /// 0.6, mass 1), its damping as a coefficient: 2 · 0.6 · √800.
    const FAST_SPATIAL: Spring = Spring {
        stiffness: 800.0,
        damping: 33.941_124,
        mass: 1.0,
        velocity: None,
        frame_rate: None,
    };

    #[test]
    fn a_physical_spring_follows_its_physics() {
        let critical = physics(400.0, 40.0, 1.0);
        let overdamped = physics(100.0, 40.0, 2.0);
        for spring in [FAST_SPATIAL, critical, overdamped] {
            assert_eq!(spring.progress(0.0), 0.0, "{spring:?}");
            for (ms, expected) in integrate(spring, 600).into_iter().enumerate() {
                let found = f64::from(spring.progress((ms + 1) as f32));
                assert!(
                    (found - expected).abs() < 1e-3,
                    "{spring:?} at {ms} ms: {found} vs {expected}"
                );
            }
        }
        // Underdamped, it overshoots; critically damped or overdamped, it does not.
        assert!((1..400).any(|ms| FAST_SPATIAL.progress(ms as f32) > 1.0));
        for spring in [critical, overdamped] {
            assert!(
                (1..2000).all(|ms| spring.progress(ms as f32) <= 1.0),
                "{spring:?}"
            );
        }
    }

    #[test]
    fn a_physical_spring_settles_within_a_thousandth_by_its_settling_time() {
        // ln(1000) / (0.6 · √800) s.
        assert!(
            (FAST_SPATIAL.settle_ms() - 407.03).abs() < 0.1,
            "{}",
            FAST_SPATIAL.settle_ms()
        );
        let springs = [
            FAST_SPATIAL,
            physics(400.0, 40.0, 1.0),
            physics(100.0, 40.0, 2.0),
            physics(1400.0, 67.35, 1.0),
        ];
        for spring in springs {
            let settle = spring.settle_ms();
            let zeta = spring.damping / (2.0 * (spring.stiffness * spring.mass).sqrt());
            // Underdamped, its decay is 1/1000 there: the swing is within 1/1000 of 1/√(1-ζ²).
            let bound = if zeta < 0.999 {
                1e-3 / (1.0 - zeta * zeta).sqrt()
            } else {
                1e-3
            };
            for ms in [settle, settle + 50.0, settle * 2.0] {
                let off = (spring.progress(ms) - 1.0).abs();
                assert!(off <= bound * 1.01, "{spring:?} at {ms} ms: {off}");
            }
            // Not long before: it is still more than a thousandth away somewhere.
            let earlier =
                (0..100).any(|i| (spring.progress(settle * 0.7 + i as f32) - 1.0).abs() > 1e-3);
            assert!(earlier, "{spring:?} settled long before {settle} ms");
        }
    }

    /// How far a move along `curve` is from its target just before it ends:
    /// what it jumps on its last step.
    fn last_step(curve: LayoutCurve) -> f32 {
        let transition = LayoutTransition::new(curve, 300.0);
        let mut t = Timing::layout(&transition);
        t.at(0.0);
        let (value, done) = t.at(f64::from(transition.run_ms()) - 0.01).unwrap();
        assert!(!done, "{curve:?}");
        (value - 1.0).abs()
    }

    #[test]
    fn a_spring_comes_to_rest_without_a_jump() {
        // The default spring (its damping ratio is 0.997), which jumped 0.75%.
        let jump = last_step(LayoutCurve::Spring(Spring::default()));
        assert!(jump < 1.05e-3, "{jump}");
        // Whatever the damping: 0.05 to 3.
        for i in 5..300 {
            let damping_ratio = i as f32 / 100.0;
            let spring = Spring::from_stiffness(170.0).damping_ratio(damping_ratio);
            let jump = last_step(LayoutCurve::Spring(spring));
            assert!(jump < 2e-3, "{damping_ratio}: {jump}");
            let jump = last_step(LayoutCurve::FittedSpring { damping_ratio });
            assert!(jump < 2e-3, "{damping_ratio}, fitted: {jump}");
        }
        // Close to 1, where the overshoot is too small to see: a thousandth.
        for i in 950..1000 {
            let damping_ratio = i as f32 / 1000.0;
            let spring = Spring::from_stiffness(170.0).damping_ratio(damping_ratio);
            let jump = last_step(LayoutCurve::Spring(spring));
            assert!(jump < 1.05e-3, "{damping_ratio}: {jump}");
        }
    }

    #[test]
    fn a_spring_does_not_outlast_its_motion() {
        // Damping ratio, and the settling time at a natural frequency of 1 rad/s.
        for (damping_ratio, seconds) in [
            // ln(1000) / ζ, with the overshoot in it.
            (0.3, 23.026),
            (0.6, 11.513),
            (0.85, 8.127),
            (0.9, 7.675),
            // When it comes within a thousandth, past which it overshoots by less.
            (0.95, 7.613),
            (0.97, 8.308),
            (0.99, 8.942),
            (0.997, 9.147),
            (1.0, 9.233),
            // The slow root.
            (1.1, 11.591),
            (2.0, 26.058),
        ] {
            let spring = Spring::from_stiffness(1.0).damping_ratio(damping_ratio);
            let off = spring.settle_ms() / 1000.0 / seconds;
            assert!((0.995..1.02).contains(&off), "{damping_ratio}: {off}");
        }
    }

    #[test]
    fn a_spring_that_never_settles_is_there_at_once() {
        for spring in [
            physics(800.0, 0.0, 1.0),
            physics(0.0, 30.0, 1.0),
            physics(800.0, 30.0, 0.0),
            physics(f32::NAN, 30.0, 1.0),
            physics(f32::INFINITY, 30.0, 1.0),
        ] {
            assert_eq!(spring.progress(10.0), 1.0, "{spring:?}");
            assert_eq!(spring.settle_ms(), 0.0, "{spring:?}");
            let mut t = Timing::layout(&LayoutTransition::spring(spring));
            assert_eq!(t.at(0.0), Some((1.0, true)), "{spring:?}");
        }
    }

    #[test]
    fn a_layout_spring_moves_by_its_physics_and_ends_when_it_settles() {
        let transition = LayoutTransition::spring(FAST_SPATIAL);
        assert_eq!(transition.curve, LayoutCurve::Spring(FAST_SPATIAL));
        assert_eq!(transition.duration_ms, FAST_SPATIAL.settle_ms());
        assert_eq!(transition.delay_ms, 0.0);
        let mut t = Timing::layout(&transition);
        assert_eq!(t.at(1000.0), Some((0.0, false)));
        for ms in [16.0_f32, 100.0, 250.0, 400.0] {
            let (value, done) = t.at(1000.0 + f64::from(ms)).unwrap();
            assert!(
                close(value, FAST_SPATIAL.progress(ms)) && !done,
                "{ms} ms: {value}"
            );
        }
        assert_eq!(
            t.at(1000.0 + f64::from(transition.duration_ms)),
            Some((1.0, true))
        );
    }

    #[test]
    fn a_layout_spring_times_itself_whatever_its_duration() {
        let settle = FAST_SPATIAL.settle_ms();
        for duration in [100.0, 2000.0] {
            let transition = LayoutTransition::new(LayoutCurve::Spring(FAST_SPATIAL), duration);
            assert_eq!(transition.run_ms(), settle);
            let mut t = Timing::layout(&transition);
            t.at(0.0);
            assert!(
                close(t.at(100.0).unwrap().0, FAST_SPATIAL.progress(100.0)),
                "{duration}"
            );
            assert_eq!(t.at(f64::from(settle)), Some((1.0, true)), "{duration}");
        }
        // Other curves keep their duration.
        assert_eq!(
            LayoutTransition::new(LayoutCurve::Linear, 100.0).run_ms(),
            100.0
        );
    }

    #[test]
    fn a_spring_is_made_as_gpui_base_makes_one() {
        // `Spring::new(response)`: one undamped swing in `response`, critically damped.
        let spring = Spring::new(280.0);
        let omega = std::f32::consts::TAU / 0.28;
        assert!(close(spring.stiffness, omega * omega) && close(spring.mass, 1.0));
        assert!(close(spring.damping, 2.0 * omega));
        assert!((1..2000).all(|ms| spring.progress(ms as f32) <= 1.0));
        // `with_damping(0.85)`: ln 1000 / (0.85 · 2π / 0.28 s), what `Tabs` waited by hand.
        let move_ = spring.damping_ratio(0.85);
        assert!(
            (move_.settle_ms() - 362.2).abs() < 0.1,
            "{}",
            move_.settle_ms()
        );
        assert!((1..400).any(|ms| move_.progress(ms as f32) > 1.0));
        // From a stiffness token, at another mass: the ratio holds.
        let mut heavy = Spring::from_stiffness(800.0);
        heavy.mass = 2.0;
        let heavy = heavy.damping_ratio(0.6);
        assert!(close(heavy.damping / (2.0 * (800.0_f32 * 2.0).sqrt()), 0.6));
        assert!(close(
            Spring::from_stiffness(800.0).damping_ratio(0.6).damping,
            FAST_SPATIAL.damping
        ));
        // A critically damped 180 ms response settles where `Collapsible` waited by hand.
        assert!(
            (Spring::new(180.0).settle_ms() - 264.5).abs() < 0.5,
            "{}",
            Spring::new(180.0).settle_ms()
        );
    }

    #[test]
    fn progress_waits_for_delay() {
        assert_eq!(progress(Curve::Linear, 100.0, 200.0, 50.0), None);
        assert_eq!(
            progress(Curve::Linear, 100.0, 200.0, 200.0),
            Some((0.5, false))
        );
        assert_eq!(
            progress(Curve::Linear, 100.0, 200.0, 300.0),
            Some((1.0, true))
        );
        assert_eq!(progress(Curve::Linear, 0.0, 0.0, 0.0), Some((1.0, true)));
    }

    /// A view scaled from `from` to `to` with `easing` on its transforms:
    /// the scales it shows every 10 ms until the transition ends.
    fn scales(
        easing: [f32; 4],
        spring: Option<crate::element::Spring>,
        from: f32,
        to: f32,
    ) -> Vec<f32> {
        let styled = |scale: f32| {
            let mut transform = Transform::IDENTITY;
            let _ = transform.push(crate::transform::TransformKind::Scale, scale);
            ViewStyle {
                transform,
                transition: Some(Transition {
                    properties: TransitionProps(TransitionProps::TRANSFORM),
                    duration: 200.0,
                    delay: 0.0,
                    easing,
                    spring,
                }),
                ..ViewStyle::default()
            }
        };
        let old = styled(from);
        let mut style = Box::new(styled(to));
        let mut live = Live::default();
        live.restyle(restyle(&old, &mut style, false).expect("it transitions"));
        let mut frame = Bounds::default();
        let mut out = Vec::new();
        for i in 0..200 {
            let step = live.step(f64::from(i) * 10.0, &mut frame, &mut style);
            out.push(style.transform.ops()[0].value);
            if step.finished {
                break;
            }
        }
        out
    }

    #[test]
    fn a_clip_path_opens_out_of_a_corner() {
        use crate::{ClipInset, ClipPath, geometry::percentage};
        let clipped = |clip: Option<ClipPath>, properties: u8| {
            let mut style = transitioning(properties);
            style.effects = crate::effects::shared(crate::Effects {
                clip_path: clip,
                ..Default::default()
            });
            style
        };
        let shut: ClipPath = ClipInset::new()
            .bottom(percentage(1.0))
            .left(percentage(1.0))
            .rounded(Points(12.0))
            .into();
        let open: ClipPath = ClipInset::new().rounded(Points(12.0)).into();
        let old = clipped(Some(shut.clone()), TransitionProps::CLIP_PATH);
        let mut style = Box::new(clipped(Some(open.clone()), TransitionProps::CLIP_PATH));
        let mut live = Live::default();
        live.restyle(restyle(&old, &mut style, false).expect("it transitions"));
        // The old shape shows until the first frame, then each edge moves
        // on its own (linear, 150 ms): from the top right corner.
        assert_eq!(style.clip_path(), Some(&shut));
        let mut frame = Bounds::default();
        live.step(1000.0, &mut frame, &mut style);
        live.step(1075.0, &mut frame, &mut style);
        let Some(ClipPath::Inset(half)) = style.clip_path().cloned() else {
            panic!("no inset");
        };
        assert_eq!(half.fractions.left, percentage(0.5));
        assert_eq!(half.fractions.bottom, percentage(0.5));
        assert_eq!(half.fractions.top, percentage(0.0));
        let (rect, radii) = half.resolve(size(Points(200.0), Points(100.0)));
        assert_eq!(
            rect,
            Bounds::new(
                point(Points(100.0), Points(0.0)),
                size(Points(100.0), Points(50.0))
            )
        );
        assert_eq!(radii.top_right, Points(12.0));
        let step = live.step(1200.0, &mut frame, &mut style);
        assert!(step.finished);
        assert_eq!(style.clip_path(), Some(&open));

        // Not named, or to and from `none`, it changes at once, as in CSS.
        let mut style = Box::new(clipped(Some(open.clone()), TransitionProps::SHAPE));
        assert!(
            restyle(
                &clipped(Some(shut.clone()), TransitionProps::SHAPE),
                &mut style,
                false
            )
            .is_none()
        );
        let mut style = Box::new(clipped(Some(open.clone()), TransitionProps::ALL));
        let mut old = clipped(None, TransitionProps::ALL);
        old.opacity = 0.5;
        let restyled = restyle(&old, &mut style, false).expect("the opacity transitions");
        assert_eq!(style.clip_path(), Some(&open));
        drop(restyled);
    }

    #[test]
    fn a_polygon_clip_path_moves_point_by_point() {
        use crate::ClipPath;
        let clipped = |clip: &ClipPath| {
            let mut style = transitioning(TransitionProps::CLIP_PATH);
            style.effects = crate::effects::shared(crate::Effects {
                clip_path: Some(clip.clone()),
                ..Default::default()
            });
            style
        };
        let shape = |css: &str| crate::css::clip_path(css).unwrap();
        let corner = |cut: f32| {
            shape(&format!(
                "polygon(0 0, calc(100% - {cut}px) 0, 100% {cut}px, 100% 100%)"
            ))
        };
        let (from, to) = (corner(0.0), corner(20.0));
        let mut style = Box::new(clipped(&to));
        let mut live = Live::default();
        live.restyle(restyle(&clipped(&from), &mut style, false).expect("it transitions"));
        let mut frame = Bounds::default();
        live.step(1000.0, &mut frame, &mut style);
        live.step(1075.0, &mut frame, &mut style);
        assert_eq!(style.clip_path(), Some(&corner(10.0)), "halfway");
        assert!(live.step(1200.0, &mut frame, &mut style).finished);
        assert_eq!(style.clip_path(), Some(&to));

        // Another shape, fill rule or number of points applies at once, as
        // in CSS.
        for other in [
            "inset(0)",
            "polygon(evenodd, 0 0, 100% 0, 100% 0, 100% 100%)",
            "polygon(0 0, 100% 0, 100% 100%)",
        ] {
            let other = shape(other);
            assert_eq!(other.lerp(&to, 0.5), None);
            let mut style = Box::new(clipped(&to));
            assert!(restyle(&clipped(&other), &mut style, false).is_none());
            assert_eq!(style.clip_path(), Some(&to));
        }
    }

    #[test]
    fn a_mask_fades_in_stop_by_stop() {
        use crate::geometry::DefiniteLength;
        let masked = |mask: &str, properties: u8| {
            let mut style = transitioning(properties);
            style.effects = crate::effects::shared(crate::Effects {
                mask_images: crate::css::gradients(mask).unwrap_or_default(),
                ..Default::default()
            });
            style
        };
        let masks = |s: &ViewStyle| mask_images(s).to_vec();
        // #3033: a fade that grows in from the bottom edge.
        let whole = "linear-gradient(to bottom, black 100%, transparent 100%)";
        let faded = "linear-gradient(to bottom, black 40%, transparent 100%)";
        let old = masked(whole, TransitionProps::MASK);
        let mut style = Box::new(masked(faded, TransitionProps::MASK));
        let target = masks(&style);
        let mut live = Live::default();
        live.restyle(restyle(&old, &mut style, false).expect("it transitions"));
        // The old mask shows until the first frame, then each stop moves on
        // its own (linear, 150 ms).
        assert_eq!(masks(&style), masks(&old));
        let mut frame = Bounds::default();
        live.step(1000.0, &mut frame, &mut style);
        live.step(1075.0, &mut frame, &mut style);
        let half = &mask_images(&style)[0];
        let at = |i: usize| match half.stops[i].position {
            Some(DefiniteLength::Fraction(p)) => p.0,
            other => panic!("{other:?}"),
        };
        assert!(close(at(0), 0.7), "{}", at(0));
        assert!(close(at(1), 1.0), "{}", at(1));
        assert_eq!(half.stops[0].color, Color::BLACK);
        assert_eq!(half.stops[1].color, Color::TRANSPARENT);
        let step = live.step(1200.0, &mut frame, &mut style);
        assert!(step.finished);
        assert_eq!(masks(&style), target);

        // Alpha moves too, in premultiplied RGBA: no grey halfway.
        let a = crate::css::gradient("linear-gradient(black, black)").unwrap();
        let b = crate::css::gradient("linear-gradient(black, transparent)").unwrap();
        let mid = a.lerp(&b, 0.5).unwrap();
        assert_eq!(mid.stops[1].color, Color::rgba(0, 0, 0, 128));
        // The angle moves, and lengths with lengths.
        let a = crate::css::gradient("linear-gradient(0deg, black 10px, transparent)").unwrap();
        let b = crate::css::gradient("linear-gradient(90deg, black 30px, transparent)").unwrap();
        let mid = a.lerp(&b, 0.5).unwrap();
        assert_eq!(mid.kind, crate::GradientKind::Linear { angle: deg(45.0) });
        assert_eq!(mid.stops[0].position, Some(Points(20.0).into()));

        // Gradients that do not match change at once, as in CSS's discrete
        // interpolation: another stop count, another kind, a fraction to a
        // length, or to and from `none`; and so does a mask not named.
        for (from, to) in [
            (
                whole,
                "linear-gradient(to bottom, black, black 50%, transparent)",
            ),
            (whole, "radial-gradient(black 40%, transparent)"),
            (
                whole,
                "linear-gradient(to bottom, black 20px, transparent 100%)",
            ),
            ("none", faded),
            (faded, "none"),
        ] {
            let mut style = Box::new(masked(to, TransitionProps::ALL));
            assert!(
                restyle(&masked(from, TransitionProps::ALL), &mut style, false).is_none(),
                "{from} -> {to}"
            );
        }
        let mut style = Box::new(masked(faded, TransitionProps::OPACITY));
        assert!(restyle(&masked(whole, TransitionProps::OPACITY), &mut style, false).is_none());
    }

    #[test]
    fn a_style_transition_runs_on_a_spring() {
        let spring = crate::element::Spring {
            stiffness: 620.0,
            damping: 36.0,
            ..crate::element::Spring::default()
        };
        let shown = scales(Transition::EASE, Some(spring), 0.95, 1.0);
        // It passes its target (by 3.7% of the travel) and settles on it, in
        // the time the spring takes, not the transition's 200 ms.
        let peak = shown.iter().copied().fold(f32::MIN, f32::max);
        assert!(peak > 1.001 && peak < 1.003, "{peak}");
        assert_eq!(*shown.last().unwrap(), 1.0);
        let ms = (shown.len() - 1) * 10;
        assert!((380..=390).contains(&ms), "{ms}");
        // Its exit waits as long.
        let t = Transition {
            properties: TransitionProps(TransitionProps::ALL),
            duration: 200.0,
            delay: 20.0,
            easing: Transition::EASE,
            spring: Some(spring),
        };
        assert!((t.run_ms() - spring.settle_ms()).abs() < f32::EPSILON);
    }

    #[test]
    fn a_bezier_past_one_overshoots() {
        let shown = scales([0.3, 1.25, 0.6, 1.0], None, 0.95, 1.0);
        let peak = shown.iter().copied().fold(f32::MIN, f32::max);
        assert!(peak > 1.0, "{peak}");
        assert_eq!(*shown.last().unwrap(), 1.0);
        assert_eq!(shown.len(), 21);
    }

    #[test]
    fn presets_time_as_configured() {
        let mut t = Timing::layout(&LayoutAnimation::EASE_IN_EASE_OUT.update.unwrap());
        assert_eq!(t.at(1000.0), Some((0.0, false)));
        assert!(close(t.at(1150.0).unwrap().0, 0.5));
        assert_eq!(t.at(1300.0), Some((1.0, true)));
        let mut t = Timing::layout(&LayoutAnimation::LINEAR.create.unwrap());
        t.at(0.0);
        assert!(close(t.at(125.0).unwrap().0, 0.25));
        assert_eq!(t.at(500.0), Some((1.0, true)));
        let spring = LayoutAnimation::SPRING;
        let mut t = Timing::layout(&spring.update.unwrap());
        t.at(0.0);
        // The frame overshoots at some point before settling at 700 ms.
        let over = (1..70).any(|i| t.at(i as f64 * 10.0).unwrap().0 > 1.0);
        assert!(over);
        assert_eq!(t.at(700.0), Some((1.0, true)));
        assert_eq!(spring.create.unwrap().property, LayoutProperty::Opacity);
        assert_eq!(Curve::of(spring.delete.unwrap().curve), Curve::Linear);
    }

    #[test]
    fn rects_interpolate_and_never_go_negative() {
        let a = Bounds {
            origin: Point {
                x: Points(0.0),
                y: Points(10.0),
            },
            size: Size {
                width: Points(100.0),
                height: Points(40.0),
            },
        };
        let b = Bounds {
            origin: Point {
                x: Points(50.0),
                y: Points(20.0),
            },
            size: Size {
                width: Points(0.0),
                height: Points(80.0),
            },
        };
        let r = lerp_rect(a, b, 0.5);
        assert_eq!(
            (r.origin.x.0, r.origin.y.0, r.size.width.0, r.size.height.0),
            (25.0, 15.0, 50.0, 60.0)
        );
        // A spring past its end does not make a negative size.
        assert_eq!(lerp_rect(a, b, 1.2).size.width.0, 0.0);
    }

    #[test]
    fn presence_values() {
        let p = Presence {
            property: LayoutProperty::Scale,
            from: 0.0,
            to: 1.0,
            value: 0.0,
            timing: Timing::new(0.0, 100.0, Curve::Linear),
        };
        assert_eq!(p.opacity(), 1.0);
        assert_eq!(p.extra().scale, 0.01);
        let p = Presence {
            property: LayoutProperty::Opacity,
            value: 0.4,
            ..p
        };
        assert_eq!(p.opacity(), 0.4);
        assert_eq!(p.extra(), Extra::NONE);
    }

    #[test]
    fn colors_interpolate_premultiplied() {
        let red = Color::rgba(255, 0, 0, 255);
        let blue = Color::rgba(0, 0, 255, 255);
        assert_eq!(lerp_color(red, blue, 0.5), Color::rgba(128, 0, 128, 255));
        // From transparent the color stays red while it fades in.
        assert_eq!(
            lerp_color(Color::TRANSPARENT, red, 0.5),
            Color::rgba(255, 0, 0, 128)
        );
        assert_eq!(lerp_color(red, blue, 1.0), blue);
    }

    #[test]
    fn transforms_interpolate_by_position() {
        let mut a = Transform::IDENTITY;
        a.push(TransformKind::TranslateX, 10.0);
        a.push(TransformKind::Scale, 1.0);
        let mut b = Transform::IDENTITY;
        b.push(TransformKind::TranslateX, 30.0);
        b.push(TransformKind::Scale, 2.0);
        let m = lerp_transform(&a, &b, 0.5).unwrap();
        assert_eq!(m.ops()[0].value, 20.0);
        assert_eq!(m.ops()[1].value, 1.5);
        // From none: each entry's identity.
        let m = lerp_transform(&Transform::IDENTITY, &b, 0.5).unwrap();
        assert_eq!(m.ops()[0].value, 15.0);
        assert_eq!(m.ops()[1].value, 1.5);
        let mut c = Transform::IDENTITY;
        c.push(TransformKind::Rotate, 90.0);
        assert!(lerp_transform(&a, &c, 0.5).is_none());
    }

    #[test]
    fn perspective_interpolates_reciprocally() {
        let mut persp = Transform::IDENTITY;
        persp.push(TransformKind::Perspective, 800.0);
        persp.push(TransformKind::RotateY, 45.0);

        // From identity (`d = ∞`, represented by 0.0): `a[11] = -1/d` ramps
        // linearly from `0` to `-1/800` instead of shrinking `d` toward 0.
        let at_0 = lerp_transform(&Transform::IDENTITY, &persp, 0.0).unwrap();
        assert_eq!(at_0.ops()[0].value, 0.0);

        let at_early = lerp_transform(&Transform::IDENTITY, &persp, 0.01).unwrap();
        assert!(
            (at_early.ops()[0].value - 80_000.0).abs() < 1.0,
            "expected d = 800 / 0.01 = 80000, got {}",
            at_early.ops()[0].value
        );
        let m_early = crate::Matrix::of(
            TransformKind::Perspective,
            f64::from(at_early.ops()[0].value),
        );
        assert!(
            (m_early.0[11] - (-0.01_f64 / 800.0)).abs() < 1e-7,
            "a[11] must be -0.01/800, got {}",
            m_early.0[11]
        );

        let at_half = lerp_transform(&Transform::IDENTITY, &persp, 0.5).unwrap();
        assert!(
            close(at_half.ops()[0].value, 1600.0),
            "expected d = 1600, got {}",
            at_half.ops()[0].value
        );

        let at_1 = lerp_transform(&Transform::IDENTITY, &persp, 1.0).unwrap();
        assert_eq!(at_1.ops()[0].value, 800.0);

        // Two finite perspectives interpolate in 1/d: lerp(1/400, 1/1200, 0.5) = 1/600.
        let mut p400 = Transform::IDENTITY;
        p400.push(TransformKind::Perspective, 400.0);
        let mut p1200 = Transform::IDENTITY;
        p1200.push(TransformKind::Perspective, 1200.0);
        let mid = lerp_transform(&p400, &p1200, 0.5).unwrap();
        assert!(
            (mid.ops()[0].value - 600.0).abs() < 1e-3,
            "expected d = 600, got {}",
            mid.ops()[0].value
        );

        // Equal finite perspectives preserve exact value without round-trip drift.
        let mut p49 = Transform::IDENTITY;
        p49.push(TransformKind::Perspective, 49.0);
        assert_eq!(
            lerp_transform(&p49, &p49, 0.37).unwrap().ops()[0].value,
            49.0
        );
    }

    #[test]
    fn perspective_lerp_clamps_undershoot_and_overflow() {
        let mut persp = Transform::IDENTITY;
        persp.push(TransformKind::Perspective, 800.0);
        let mut p400 = Transform::IDENTITY;
        p400.push(TransformKind::Perspective, 400.0);

        // Spring undershoot past identity clamps at 0.0 (identity), never negative.
        let undershoot = lerp_transform(&Transform::IDENTITY, &persp, -0.05).unwrap();
        assert_eq!(undershoot.ops()[0].value, 0.0);
        let overshoot_past_none = lerp_transform(&p400, &Transform::IDENTITY, 1.2).unwrap();
        assert_eq!(overshoot_past_none.ops()[0].value, 0.0);

        // Spring overshoot past target stays smooth and finite.
        let overshoot = lerp_transform(&Transform::IDENTITY, &persp, 1.1).unwrap();
        assert!((overshoot.ops()[0].value - (800.0 / 1.1)).abs() < 1e-3);

        // Subnormal t whose reciprocal overflows f32 falls back to identity (0.0), never inf.
        let tiny = lerp_transform(&Transform::IDENTITY, &persp, 1e-38).unwrap();
        assert!(tiny.ops()[0].value.is_finite() && tiny.ops()[0].value == 0.0);
    }

    #[test]
    fn perspective_live_transition_ramps_projective_term_monotonically() {
        // End-to-end Live transition (e.g. a child under `perspective-normal`
        // transitioning from flat IDENTITY to composed parent perspective + rotateY):
        // projective term `a[11] = -1/d` must ramp monotonically from 0 to -1/500.
        let mut tilted_transform = Transform::IDENTITY;
        for (kind, value) in [
            (TransformKind::TranslateX, -40.0),
            (TransformKind::TranslateY, -20.0),
            (TransformKind::Perspective, 500.0),
            (TransformKind::TranslateX, 40.0),
            (TransformKind::TranslateY, 20.0),
            (TransformKind::RotateY, 45.0),
        ] {
            tilted_transform.push(kind, value);
        }
        let make_style = |transform: Transform| ViewStyle {
            transform,
            transition: Some(Transition {
                properties: TransitionProps(TransitionProps::TRANSFORM),
                duration: 200.0,
                delay: 0.0,
                easing: [0.0, 0.0, 1.0, 1.0],
                spring: None,
            }),
            ..ViewStyle::default()
        };
        let old = make_style(Transform::IDENTITY);
        let mut style = Box::new(make_style(tilted_transform));
        let mut live = Live::default();
        live.restyle(restyle(&old, &mut style, false).expect("transform transitions"));
        let mut frame = Bounds::default();
        let mut prev_a11 = 0.0_f64;
        for step_ms in [0.0, 2.0, 20.0, 100.0, 180.0, 200.0] {
            live.step(step_ms, &mut frame, &mut style);
            let p_op = style
                .transform
                .ops()
                .iter()
                .find(|op| op.kind == TransformKind::Perspective)
                .expect("perspective op");
            let a11 = crate::Matrix::of(TransformKind::Perspective, f64::from(p_op.value)).0[11];
            assert!(
                a11 <= prev_a11 + 1e-9 && a11 >= -1.0 / 500.0 - 1e-6,
                "a[11] at {step_ms}ms must ramp monotonically in [-0.002, 0], got {a11} (prev {prev_a11})"
            );
            prev_a11 = a11;
        }
        assert!((prev_a11 - (-1.0 / 500.0)).abs() < 1e-6);
    }

    #[test]
    fn style_lerp_touches_only_its_groups() {
        let from = ViewStyle {
            opacity: 0.0,
            background_color: Color::rgba(0, 0, 0, 255),
            ..ViewStyle::default()
        };
        let to = ViewStyle {
            opacity: 1.0,
            background_color: Color::rgba(255, 255, 255, 255),
            border_radius: Points(10.0),
            ..ViewStyle::default()
        };
        let mut out = to.clone();
        mix_style(
            &mut out,
            &from,
            &to,
            TransitionProps(TransitionProps::OPACITY),
            &mut Mix::at(0.5),
        );
        assert_eq!(out.opacity, 0.5);
        assert_eq!(out.background_color, to.background_color);
        assert_eq!(out.border_radius, Points(10.0));
        assert!(differs(
            &from,
            &to,
            TransitionProps(TransitionProps::COLORS)
        ));
        assert!(!differs(&from, &to, TransitionProps(0)));
    }

    #[test]
    fn box_shadows_pad_with_none() {
        let s = BoxShadow {
            offset_x: Points(0.0),
            offset_y: Points(10.0),
            blur: Points(20.0),
            spread: Points(0.0),
            color: Color::rgba(0, 0, 0, 100),
            inset: false,
        };
        let out = mix_box_shadows(&[], &[s], &mut Mix::at(0.5)).unwrap();
        assert_eq!(out[0].offset_y, Points(5.0));
        assert_eq!(out[0].blur, Points(10.0));
        assert_eq!(out[0].color, Color::rgba(0, 0, 0, 50));
        let inset = BoxShadow { inset: true, ..s };
        assert!(mix_box_shadows(&[inset], &[s], &mut Mix::at(0.5)).is_none());
    }

    #[test]
    fn keyframes() {
        let anim = |keyframes, iterations| KeyframeAnimation {
            keyframes,
            duration: 1000.0,
            delay: 0.0,
            easing: [0.0, 0.0, 1.0, 1.0],
            iterations,
            frame_rate: None,
        };
        let spin = anim(Keyframes::Spin, None);
        assert!(close(
            keyframes_at(&spin, 250.0).unwrap().1.rotate.to_degrees(),
            90.0
        ));
        assert!(close(
            keyframes_at(&spin, 1250.0).unwrap().1.rotate.to_degrees(),
            90.0
        ));
        let ping = anim(Keyframes::Ping, Some(1));
        let (o, e) = keyframes_at(&ping, 375.0).unwrap();
        assert!(close(o, 0.5) && close(e.scale, 1.5));
        assert!(close(keyframes_at(&ping, 900.0).unwrap().0, 0.0));
        assert!(keyframes_at(&ping, 1000.0).is_none());
        let pulse = anim(Keyframes::Pulse, None);
        assert!(close(keyframes_at(&pulse, 500.0).unwrap().0, 0.5));
        assert!(close(keyframes_at(&pulse, 0.0).unwrap().0, 1.0));
        let bounce = anim(Keyframes::Bounce, None);
        assert!(close(
            keyframes_at(&bounce, 0.0).unwrap().1.shift_y.0,
            -0.25
        ));
        assert!(close(
            keyframes_at(&bounce, 500.0).unwrap().1.shift_y.0,
            0.0
        ));
        // Delayed: the view's own values.
        let delayed = KeyframeAnimation {
            delay: 300.0,
            ..spin
        };
        assert_eq!(keyframes_at(&delayed, 100.0), Some((1.0, Extra::NONE)));
    }

    #[test]
    fn keyframes_alone_ask_for_their_frame_rate() {
        let spin = KeyframeAnimation::new(Keyframes::Spin);
        let restyle = |animation| Restyle {
            track: None,
            keyframes: Some(animation),
        };
        let mut live = Live::default();
        assert_eq!(live.frame_rate(), None);
        live.restyle(restyle(Some(spin)));
        assert_eq!(live.frame_rate(), None);
        live.restyle(restyle(Some(spin.frame_rate(30.0))));
        assert_eq!(live.frame_rate(), Some(30.0));
        // With a layout animation running beside it: the screen's highest.
        live.appear(LayoutTransition::new(LayoutCurve::Linear, 300.0));
        assert_eq!(live.frame_rate(), None);
    }

    #[test]
    fn a_view_appears_and_disappears() {
        let t = LayoutAnimation::LINEAR.create.unwrap();
        let mut live = Live::default();
        live.appear(t);
        assert_eq!(live.opacity(), 0.0);
        let (mut frame, mut style) = (Bounds::default(), Box::default());
        live.step(0.0, &mut frame, &mut style);
        let step = live.step(250.0, &mut frame, &mut style);
        assert!(!step.finished && close(live.opacity(), 0.5));
        live.disappear(t);
        assert!(live.dying() && live.leaving());
        live.step(1000.0, &mut frame, &mut style);
        assert!(close(live.opacity(), 0.5));
        let step = live.step(2000.0, &mut frame, &mut style);
        assert!(step.removed && step.finished && !live.ticking());
    }

    #[test]
    fn scale_appear_keeps_full_opacity_before_first_step() {
        let t = LayoutTransition {
            property: LayoutProperty::Scale,
            delay_ms: 100.0,
            ..LayoutTransition::new(LayoutCurve::Linear, 200.0)
        };
        let mut live = Live::default();
        live.appear(t);
        assert_eq!(live.opacity(), 1.0);
        assert_eq!(live.extra().unwrap().scale, 0.01);

        let (mut frame, mut style) = (Bounds::default(), Box::default());
        live.step(0.0, &mut frame, &mut style);
        assert_eq!(live.opacity(), 1.0);
        assert_eq!(live.extra().unwrap().scale, 0.01);

        // During delay, opacity remains 1.0 and scale stays at its start value.
        live.step(50.0, &mut frame, &mut style);
        assert_eq!(live.opacity(), 1.0);
        assert_eq!(live.extra().unwrap().scale, 0.01);

        // Halfway through the 200ms transition (at 100ms + 100ms), scale is 0.5 and opacity stays 1.0.
        let step = live.step(200.0, &mut frame, &mut style);
        assert!(!step.finished);
        assert_eq!(live.opacity(), 1.0);
        assert!(close(live.extra().unwrap().scale, 0.5));

        let step = live.step(300.0, &mut frame, &mut style);
        assert!(step.finished);
        assert_eq!(live.opacity(), 1.0);
        assert_eq!(live.extra(), None);
    }

    #[test]
    fn a_view_animating_out_is_removed_at_its_deadline() {
        let t = LayoutAnimation::LINEAR.create.unwrap();
        let mut live = Live::default();
        let (mut frame, mut style) = (Bounds::default(), Box::default());
        assert_eq!(live.deadline(0.0), None);
        live.appear(t);
        live.step(0.0, &mut frame, &mut style);
        live.disappear(t);
        // Not started: step now, which starts it.
        assert_eq!(live.deadline(100.0), Some(101.0));
        live.step(100.0, &mut frame, &mut style);
        let end = live.deadline(100.0).expect("it animates out");
        assert!(close(end as f32, 100.0 + t.duration_ms + 1.0), "{end}");
        let step = live.step(end, &mut frame, &mut style);
        assert!(step.removed && step.finished);
        assert_eq!(live.deadline(end), None);
    }

    #[test]
    fn keyframes_that_repeat_forever_give_no_deadline() {
        let mut live = Live::default();
        let spin = |iterations| KeyframeAnimation {
            keyframes: Keyframes::Spin,
            duration: 1000.0,
            delay: 0.0,
            easing: [0.0, 0.0, 1.0, 1.0],
            iterations,
            frame_rate: None,
        };
        live.keyframes = Some(KeyframeRun {
            animation: spin(None),
            start: Some(0.0),
        });
        assert_eq!(live.deadline(10.0), None);
        live.keyframes = Some(KeyframeRun {
            animation: spin(Some(2)),
            start: Some(0.0),
        });
        assert_eq!(live.deadline(10.0), Some(2001.0));
    }

    fn text(colors: &[Color]) -> AttributedText {
        let mut text = AttributedText::default();
        for &color in colors {
            let style = crate::ResolvedTextStyle {
                color,
                ..Default::default()
            };
            text.push("Tab", style);
        }
        text
    }

    fn transitioning(properties: u8) -> ViewStyle {
        ViewStyle {
            transition: Some(crate::Transition {
                properties: TransitionProps(properties),
                duration: 150.0,
                delay: 0.0,
                easing: [0.0, 0.0, 1.0, 1.0],
                spring: None,
            }),
            ..ViewStyle::default()
        }
    }

    #[test]
    fn independent_tracks_finish_and_reverse_from_the_displayed_value() {
        let mut style = crate::Style::default();
        style
            .set(
                "transition",
                crate::StyleValue::Str(
                    "opacity 150ms linear, transform 250ms cubic-bezier(0, 0, 1, 1) 50ms",
                ),
            )
            .unwrap();
        let old = style.view;
        let mut next = Box::new(old.clone());
        next.opacity = 0.0;
        next.transform
            .push(TransformKind::TranslateX, 100.0)
            .unwrap();
        assert_eq!(settle_time(&next).as_millis(), 300);
        let mut live = Live::default();
        let mut frame = Bounds::default();
        live.restyle(restyle(&old, &mut next, false).unwrap());
        live.step(0.0, &mut frame, &mut next);
        assert_eq!(live.deadline(0.0), Some(151.0));
        live.step_frame(16.0, &mut frame, &mut next);
        live.step_frame(50.0, &mut frame, &mut next);
        assert!(close(next.opacity, 2.0 / 3.0));
        assert_eq!(pure_2d_translation(&next.transform).unwrap().0, 0.0);
        assert!(!live.step_frame(150.0, &mut frame, &mut next).finished);
        assert_eq!(next.opacity, 0.0);
        assert!(close(pure_2d_translation(&next.transform).unwrap().0, 40.0));
        assert_eq!(live.deadline(150.0), Some(301.0));
        let mut back = Box::new(old.clone());
        live.restyle(restyle(&next, &mut back, false).unwrap());
        assert!(close(pure_2d_translation(&back.transform).unwrap().0, 40.0));
        live.step(150.0, &mut frame, &mut back);
        assert!(live.step(450.0, &mut frame, &mut back).finished);
        assert_eq!(*back, old);
    }

    #[test]
    fn changing_only_opacity_does_not_restart_a_moving_transform() {
        let mut style = crate::Style::default();
        style
            .set(
                "transition",
                crate::StyleValue::Str("opacity 100ms linear, transform 200ms linear"),
            )
            .unwrap();
        let old = style.view;
        let mut target = Box::new(old.clone());
        target
            .transform
            .push(TransformKind::TranslateX, 100.0)
            .unwrap();
        let mut shown = target.clone();
        let mut live = Live::default();
        let mut frame = Bounds::default();
        live.restyle(restyle(&old, &mut shown, false).unwrap());
        live.step(0.0, &mut frame, &mut shown);
        live.step(50.0, &mut frame, &mut shown);
        target.opacity = 0.0;
        live.restyle(restyle(&shown, &mut target, false).unwrap());
        live.step(50.0, &mut frame, &mut target);
        live.step(150.0, &mut frame, &mut target);
        assert_eq!(target.opacity, 0.0);
        assert!(close(
            pure_2d_translation(&target.transform).unwrap().0,
            75.0
        ));
        assert!(live.step(200.0, &mut frame, &mut target).finished);
    }

    #[test]
    fn reduced_motion_keeps_fades_and_loading_feedback_without_movement() {
        let old = transitioning(TransitionProps::ALL);
        let mut next = Box::new(old.clone());
        next.opacity = 0.0;
        next.transform
            .push(TransformKind::TranslateX, 100.0)
            .unwrap();
        next.border_radius = Points(8.0);
        next.animation = Some(KeyframeAnimation::new(Keyframes::Spin));
        let mut live = Live::default();
        let mut frame = Bounds::default();
        live.restyle(restyle(&old, &mut next, true).unwrap());
        live.step(0.0, &mut frame, &mut next);
        live.step(75.0, &mut frame, &mut next);
        assert_eq!(next.opacity, 0.5);
        assert_eq!(pure_2d_translation(&next.transform).unwrap().0, 100.0);
        assert_eq!(next.border_radius, Points(8.0));
        live.step(500.0, &mut frame, &mut next);
        assert_eq!(live.opacity(), 0.5);
        assert!(live.extra().is_none());
        next.animation = Some(KeyframeAnimation::new(Keyframes::Bounce));
        live.restyle(restyle(&old, &mut next, true).unwrap());
        assert!(live.step(1000.0, &mut frame, &mut next).restyled);
        assert!(live.step(1150.0, &mut frame, &mut next).finished);
        assert_eq!(live.opacity(), 1.0);
    }

    #[test]
    fn outline_snaps_even_while_the_border_transitions() {
        let mut old = transitioning(TransitionProps::ALL);
        let red = Color(0xff0000ff);
        old.borders.colors[0] = red;
        let mut next = Box::new(old.clone());
        next.outline.color = red;
        next.outline.width = Points(3.0);
        assert!(restyle(&old, &mut next, false).is_none());
        assert!(restyle(&next, &mut Box::new(old.clone()), false).is_none());

        next.borders.colors[0] = Color(0x0000ffff);
        next.borders.widths.top = Points(4.0);
        let mut live = Live::default();
        live.restyle(restyle(&old, &mut next, false).unwrap());
        let mut frame = Bounds::default();
        live.step(0.0, &mut frame, &mut next);
        live.step(75.0, &mut frame, &mut next);
        assert_eq!(next.outline.width, Points(3.0));
        assert_eq!(next.outline.color, red);
        assert_eq!(next.borders.widths.top, Points(2.0));
        assert_eq!(next.borders.colors[0], Color(0x800080ff));
    }

    #[test]
    fn a_text_color_transitions() {
        let (red, blue) = (Color::rgba(255, 0, 0, 255), Color::rgba(0, 0, 255, 255));
        // `transition-colors duration-150`, linear.
        let style = transitioning(TransitionProps::COLORS);
        let recolor = recolor(&text(&[red]), &text(&[blue]), &style, false);
        assert!(recolor.starts());
        let mut live = Live::default();
        live.recolor(recolor);
        // The old color shows until the first frame.
        assert_eq!(live.text_color(), Some(red));
        let (mut frame, mut shown) = (Bounds::default(), Box::default());
        live.step(1000.0, &mut frame, &mut shown);
        assert_eq!(live.text_color(), Some(red));
        let step = live.step(1060.0, &mut frame, &mut shown);
        assert!(step.restyled && !step.finished);
        assert_eq!(live.text_color(), Some(Color::rgba(153, 0, 102, 255)));
        // Back to red mid-way: from the color on screen.
        live.recolor(super::recolor(
            &text(&[blue]),
            &text(&[red]),
            &transitioning(TransitionProps::ALL),
            false,
        ));
        assert_eq!(live.text_color(), Some(Color::rgba(153, 0, 102, 255)));
        live.step(2000.0, &mut frame, &mut shown);
        live.step(2060.0, &mut frame, &mut shown);
        assert_eq!(live.text_color(), Some(Color::rgba(194, 0, 61, 255)));
        // New content in the color it is heading to: it goes on.
        let mut longer = text(&[red]);
        longer.push(" 2", longer.spans[0].style);
        live.recolor(super::recolor(
            &text(&[red]),
            &longer,
            &transitioning(TransitionProps::COLORS),
            false,
        ));
        assert!(live.text_color().is_some());
        // Done: the runs' own color draws again.
        let step = live.step(2150.0, &mut frame, &mut shown);
        assert!(step.restyled && step.finished && live.idle());
        assert_eq!(live.text_color(), None);
    }

    #[test]
    fn a_text_color_jumps_without_a_colors_transition() {
        let (red, blue) = (Color::rgba(255, 0, 0, 255), Color::rgba(0, 0, 255, 255));
        let colors = transitioning(TransitionProps::COLORS);
        let starts = |old: &[Color], new: &[Color], style: &ViewStyle, reduce: bool| {
            recolor(&text(old), &text(new), style, reduce).starts()
        };
        assert!(!starts(&[red], &[blue], &ViewStyle::default(), false));
        assert!(!starts(
            &[red],
            &[blue],
            &transitioning(TransitionProps::OPACITY),
            false
        ));
        assert!(starts(&[red], &[blue], &colors, true));
        assert!(!starts(&[red], &[red], &colors, false));
        // Several colors take their new ones at once.
        assert!(!starts(&[red, blue], &[blue], &colors, false));
        assert!(!starts(&[red], &[blue, red], &colors, false));
        assert!(!starts(&[], &[blue], &colors, false));
        // Decoration lines of another color are another color.
        let mut underlined = text(&[blue]);
        underlined.spans[0].style.decoration.underline = true;
        assert_eq!(underlined.uniform_color(), Some(blue));
        underlined.spans[0].style.decoration_color = Some(red);
        assert_eq!(underlined.uniform_color(), None);
        assert!(!recolor(&text(&[red]), &underlined, &colors, false).starts());
        // A stopped transition leaves no color behind.
        let mut live = Live::default();
        live.recolor(recolor(&text(&[red]), &text(&[blue]), &colors, false));
        live.recolor(recolor(&text(&[blue]), &text(&[red, blue]), &colors, false));
        assert!(live.idle() && live.text_color().is_none());
    }

    #[test]
    fn a_text_color_steps_without_a_live() {
        // iOS steps a `TextColor` on a display link of its own.
        let (red, blue) = (Color::rgba(255, 0, 0, 255), Color::rgba(0, 0, 255, 255));
        let mut style = transitioning(TransitionProps::COLORS);
        style.transition.as_mut().unwrap().delay = 50.0;
        let mut color = TextColor::default();
        assert!(!color.running() && !color.step(0.0));
        color.recolor(recolor(&text(&[red]), &text(&[blue]), &style, false));
        assert!(color.running());
        // Delayed: the old color shows, nothing to draw again.
        assert!(!color.step(1000.0) && !color.step(1040.0));
        assert_eq!(color.value(), Some(red));
        assert!(color.step(1110.0));
        assert_eq!(color.value(), Some(Color::rgba(153, 0, 102, 255)));
        // The end draws once more, in the runs' own color.
        assert!(color.step(1200.0));
        assert!(!color.running() && color.value().is_none());
        assert!(!color.step(1216.0));
    }

    #[test]
    fn pure_translation_accepts_only_pure_2d_translation_tracks() {
        let mut from_style = ViewStyle {
            background_color: Color::rgba(255, 255, 255, 255),
            transition: Some(Transition {
                properties: TransitionProps(TransitionProps::ALL),
                duration: 200.0,
                delay: 0.0,
                easing: [0.0, 0.0, 1.0, 1.0],
                spring: None,
            }),
            ..ViewStyle::default()
        };
        let _ = from_style.transform.push(TransformKind::TranslateX, 0.0);

        // Pure translateX transition reports remaining delta.
        let mut to_style = Box::new(from_style.clone());
        to_style.transform = Transform::IDENTITY;
        let _ = to_style.transform.push(TransformKind::TranslateX, 80.0);
        let mut live = Live::default();
        live.restyle(restyle(&from_style, &mut to_style, false).expect("transitions"));
        assert_eq!(
            live.pure_translation(&to_style),
            Some((Points(80.0), Points(0.0)))
        );
        let mut frame = Bounds::default();
        live.step(0.0, &mut frame, &mut to_style);
        live.step(100.0, &mut frame, &mut to_style);
        assert_eq!(
            live.pure_translation(&to_style),
            Some((Points(40.0), Points(0.0)))
        );
        live.step(200.0, &mut frame, &mut to_style);
        assert!(live.idle());
        assert_eq!(live.pure_translation(&to_style), None);

        // Concurrent color transition rejects pure translation.
        let mut colored = Box::new(from_style.clone());
        colored.transform = Transform::IDENTITY;
        let _ = colored.transform.push(TransformKind::TranslateX, 80.0);
        colored.background_color = Color::BLACK;
        let mut live = Live::default();
        live.restyle(restyle(&from_style, &mut colored, false).expect("transitions"));
        assert_eq!(live.pure_translation(&colored), None);

        // Concurrent rotation rejects pure translation.
        let mut rotated = Box::new(from_style.clone());
        let _ = rotated.transform.push(TransformKind::Rotate, 45.0);
        let mut live = Live::default();
        live.restyle(restyle(&from_style, &mut rotated, false).expect("transitions"));
        assert_eq!(live.pure_translation(&rotated), None);

        // Same-size frame move is pure translation; resize is not.
        let mut live = Live::default();
        let f0 = Bounds::new(
            point(Points(0.0), Points(0.0)),
            size(Points(100.0), Points(50.0)),
        );
        let f1 = Bounds::new(
            point(Points(40.0), Points(10.0)),
            size(Points(100.0), Points(50.0)),
        );
        let f2 = Bounds::new(
            point(Points(40.0), Points(10.0)),
            size(Points(120.0), Points(50.0)),
        );
        live.move_frame(f0, f1, LayoutTransition::new(LayoutCurve::Linear, 200.0));
        assert_eq!(
            live.pure_translation(&from_style),
            Some((Points(0.0), Points(0.0)))
        );
        live.move_frame(f0, f2, LayoutTransition::new(LayoutCurve::Linear, 200.0));
        assert_eq!(live.pure_translation(&from_style), None);
    }

    #[test]
    fn a_stalled_first_frame_moves_a_layout_animation_start_up() {
        let mut style = Box::default();
        let (mut live, mut frame) = glide(200.0);
        live.step_frame(0.0, &mut frame, &mut style);
        assert_eq!(frame.origin.x.0, 0.0);
        // The UI thread was held 100 ms: it counts from about this frame
        // (one 60 Hz frame along), not from the first step.
        live.step_frame(100.0, &mut frame, &mut style);
        let one = 1000.0 / 60.0;
        assert!(close(frame.origin.x.0, 100.0 * one / 200.0));
        // Only the first frame: the next goes by the clock.
        live.step_frame(150.0, &mut frame, &mut style);
        assert!(close(frame.origin.x.0, 100.0 * (50.0 + one) / 200.0));
        // Frames on time move nothing.
        let (mut live, mut frame) = glide(200.0);
        live.step_frame(0.0, &mut frame, &mut style);
        live.step_frame(16.0, &mut frame, &mut style);
        live.step_frame(100.0, &mut frame, &mut style);
        assert!(close(frame.origin.x.0, 50.0));
    }

    #[test]
    fn a_first_frame_stalled_past_the_duration_still_animates() {
        let one = 1000.0 / 60.0;
        for stall in [200.0, 500.0] {
            let mut style = Box::default();
            let (mut live, mut frame) = glide(200.0);
            live.step_frame(0.0, &mut frame, &mut style);
            let step = live.step_frame(stall, &mut frame, &mut style);
            assert!(!step.finished, "{stall}");
            assert!(close(frame.origin.x.0, 100.0 * one / 200.0), "{stall}");
        }
        // A text's color the same.
        let mut color = TextColor::default();
        let (red, blue) = (Color::rgba(255, 0, 0, 255), Color::rgba(0, 0, 255, 255));
        color.recolor(Recolor(Recoloring::Start {
            from: red,
            to: blue,
            timing: Timing::new(0.0, 100.0, Curve::Linear),
        }));
        color.step_frame(0.0);
        assert!(color.step_frame(300.0));
        assert!(color.running());
    }

    #[test]
    fn a_deadline_step_is_not_a_frame() {
        let mut style = Box::default();
        // A 300 ms glide beside a 100 ms fade-in: the view's deadline (and
        // so a hidden window's step) is the fade's end.
        let (mut live, mut frame) = glide(300.0);
        live.appear(LayoutTransition::new(LayoutCurve::Linear, 100.0));
        live.step_frame(0.0, &mut frame, &mut style);
        let at = live.deadline(0.0).unwrap();
        assert_eq!(at, 101.0);
        live.step(at, &mut frame, &mut style);
        assert_eq!(live.opacity(), 1.0);
        assert!(close(frame.origin.x.0, 100.0 * 101.0 / 300.0));
        // The window shows again: its frames go by the clock, and the
        // glide ends on time.
        live.step_frame(150.0, &mut frame, &mut style);
        assert!(close(frame.origin.x.0, 50.0));
        assert!(live.step(301.0, &mut frame, &mut style).finished);
        assert_eq!(frame.origin.x.0, 100.0);
        // A deadline at its own end ends it on time.
        let (mut live, mut frame) = glide(200.0);
        live.step_frame(0.0, &mut frame, &mut style);
        assert!(live.step(201.0, &mut frame, &mut style).finished);
        assert_eq!(frame.origin.x.0, 100.0);
    }

    fn style_with_transition(duration: f32, delay: f32, spring: Option<Spring>) -> ViewStyle {
        ViewStyle {
            transition: Some(Transition {
                properties: TransitionProps(TransitionProps::ALL),
                duration,
                delay,
                easing: Transition::EASE,
                spring,
            }),
            ..ViewStyle::default()
        }
    }

    fn style_with_animation(duration: f32, delay: f32, iterations: Option<u32>) -> ViewStyle {
        ViewStyle {
            animation: Some(KeyframeAnimation {
                keyframes: Keyframes::Spin,
                duration,
                delay,
                easing: Transition::EASE,
                iterations,
                frame_rate: None,
            }),
            ..ViewStyle::default()
        }
    }

    #[test]
    fn settle_time_saturates_oversized_finite_durations() {
        assert_eq!(
            settle_time(&style_with_transition(1e25, 0.0, None)),
            std::time::Duration::MAX
        );
        assert_eq!(
            settle_time(&style_with_transition(0.0, 1e25, None)),
            std::time::Duration::MAX
        );
        // Finite `f32` terms whose `f32` sum overflows still saturate rather
        // than collapsing to zero.
        assert_eq!(
            settle_time(&style_with_transition(3e38, 3e38, None)),
            std::time::Duration::MAX
        );
        assert_eq!(
            settle_time(&style_with_animation(1e25, 0.0, Some(1))),
            std::time::Duration::MAX
        );
        assert_eq!(
            settle_time(&style_with_animation(1e35, 0.0, Some(100_000))),
            std::time::Duration::MAX
        );

        let huge_spring = physics(1e-36, 1e-16, 1.0);
        assert!(huge_spring.settle_ms().is_finite() && huge_spring.settle_ms() > 1e22);
        assert_eq!(
            settle_time(&style_with_transition(0.0, 0.0, Some(huge_spring))),
            std::time::Duration::MAX
        );
    }

    #[test]
    fn settle_time_returns_zero_for_non_finite_zero_or_negative_durations() {
        for bad in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN, 0.0, -200.0] {
            assert_eq!(
                settle_time(&style_with_transition(bad, 0.0, None)),
                std::time::Duration::ZERO,
                "transition duration {bad}"
            );
            assert_eq!(
                settle_time(&style_with_animation(bad, 0.0, Some(1))),
                std::time::Duration::ZERO,
                "animation duration {bad}"
            );
        }

        assert_eq!(
            settle_time(&style_with_transition(0.0, -100.0, None)),
            std::time::Duration::ZERO
        );
        assert_eq!(
            settle_time(&style_with_transition(200.0, f32::INFINITY, None)),
            std::time::Duration::ZERO
        );
        assert_eq!(
            settle_time(&style_with_animation(f32::INFINITY, 0.0, Some(0))),
            std::time::Duration::ZERO
        );

        let nan_spring = physics(1e-20, 1e10, 1.0);
        assert!(nan_spring.settle_ms().is_nan());
        assert_eq!(
            settle_time(&style_with_transition(0.0, 0.0, Some(nan_spring))),
            std::time::Duration::ZERO
        );

        let inf_spring = physics(1e-35, 1e-35, 1.0);
        assert!(inf_spring.settle_ms().is_infinite());
        assert_eq!(
            settle_time(&style_with_transition(0.0, 0.0, Some(inf_spring))),
            std::time::Duration::ZERO
        );

        // A non-finite transition does not erase a finite keyframe animation.
        let mut mixed = style_with_transition(f32::INFINITY, 0.0, None);
        mixed.animation = style_with_animation(200.0, 0.0, Some(1)).animation;
        assert_eq!(settle_time(&mixed), std::time::Duration::from_millis(200));
    }

    #[test]
    fn settle_time_returns_normal_transition_and_animation_durations() {
        assert_eq!(
            settle_time(&ViewStyle::default()),
            std::time::Duration::ZERO
        );

        // A transition with no properties selected does not count.
        let mut no_props = style_with_transition(300.0, 50.0, None);
        no_props.transition.as_mut().unwrap().properties = TransitionProps(0);
        assert_eq!(settle_time(&no_props), std::time::Duration::ZERO);

        let transition_only = style_with_transition(250.0, 50.0, None);
        assert_eq!(
            settle_time(&transition_only),
            std::time::Duration::from_millis(300)
        );

        // Endless keyframes count none.
        assert_eq!(
            settle_time(&style_with_animation(1000.0, 100.0, None)),
            std::time::Duration::ZERO
        );

        let animation_only = style_with_animation(200.0, 50.0, Some(2));
        assert_eq!(
            settle_time(&animation_only),
            std::time::Duration::from_millis(450)
        );

        // When both are present, the longer one wins.
        let mut animation_longer = transition_only.clone();
        animation_longer.animation = animation_only.animation;
        assert_eq!(
            settle_time(&animation_longer),
            std::time::Duration::from_millis(450)
        );

        let mut transition_longer = style_with_transition(500.0, 100.0, None);
        transition_longer.animation = animation_only.animation;
        assert_eq!(
            settle_time(&transition_longer),
            std::time::Duration::from_millis(600)
        );
    }
}
