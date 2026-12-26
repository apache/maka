//! The native animation graph on the main thread ([`Animator`]): the frame ticker
//! ticks it, drags and scroll offsets update it, and bound properties are
//! written into the views' [`crate::view::ViewState::anim`].

use std::ops::{Deref, DerefMut};

use nsh_core::{Points, animation::Animator, geometry::Point};

use crate::mount::Mounter;

/// The surface's [`Animator`], writing into this backend's views.
#[derive(Default)]
pub(crate) struct UiAnimation {
    inner: Animator,
    /// Views whose `anim_translating` countdown is active (> 0) and must
    /// decrement on subsequent frames even when their bindings are idle.
    translating: Vec<u32>,
    /// Views that received `PureTranslation` during the current `write`.
    just_translated: Vec<u32>,
    /// True after a running driver changed any view's transform, so
    /// `Surface::write_animations` schedules one coalesced hover/cursor repick
    /// once a driver finishes.
    moved: bool,
    /// True after a non-driver write changed any view's transform (e.g. an
    /// immediate `AnimatedValue::set`), so `Surface::write_animations`
    /// schedules one coalesced hover/cursor repick.
    instant_moved: bool,
}

impl Deref for UiAnimation {
    type Target = Animator;

    fn deref(&self) -> &Animator {
        &self.inner
    }
}

impl DerefMut for UiAnimation {
    fn deref_mut(&mut self) -> &mut Animator {
        &mut self.inner
    }
}

impl UiAnimation {
    /// A scroll view moved: feeds its scroll value.
    pub(crate) fn scrolled(&mut self, id: u32, x: f32, y: f32) -> bool {
        self.inner.scrolled(id, Point::new(Points(x), Points(y)))
    }

    /// Scroll view `id` came to rest: true if a snapping value settles.
    pub(crate) fn scroll_ended(&mut self, id: u32) -> bool {
        self.inner.scroll_ended(id)
    }

    /// The drag moved by `(tx, ty)` points since it began.
    pub(crate) fn pan_moved(&mut self, id: u32, tx: f32, ty: f32) {
        self.inner.pan_moved(id, Point::new(Points(tx), Points(ty)));
    }

    /// Hands `set` the bound native component props that moved, for the
    /// views `has` says hold a made component (the others get theirs once
    /// they do).
    pub(crate) fn write_components(
        &mut self,
        has: impl Fn(u32) -> bool,
        mut set: impl FnMut(u32, &str, nsh_core::animation::AnimatedPropValue),
    ) {
        self.inner.write_components(
            |id| has(id).then_some(id),
            |id, name, value| set(id, name, value),
        );
    }

    /// Consumes whether any running driver moved a view's transform since the
    /// last settled repick.
    pub(crate) fn take_moved(&mut self) -> bool {
        std::mem::replace(&mut self.moved, false)
    }

    /// Consumes whether an instantaneous (non-driver) write moved a view's
    /// transform.
    pub(crate) fn take_instant_moved(&mut self) -> bool {
        std::mem::replace(&mut self.instant_moved, false)
    }

    /// Writes every dirty bound property's current value into its view;
    /// returns true when any view's transform changed.
    pub(crate) fn write(&mut self, mounter: &Mounter) -> bool {
        enum AnimChange {
            None,
            PureTranslation,
            Moved,
            Changed,
        }

        self.just_translated.clear();
        let just_translated = &mut self.just_translated;
        let mut geom_changed = false;
        self.inner.write_dirty(
            |id| mounter.views.get(id),
            |view, values, canvas| {
                let view = &view;
                let (change, transform_changed) = {
                    let mut s = view.state_mut();
                    let transform_changed = s.anim.transform != values.transform;
                    let other_changed = s.anim.opacity != values.opacity
                        || s.anim.background != values.background
                        || s.anim.border_color != values.border_color
                        || s.anim.color != values.color;
                    let old_pure = !other_changed
                        && transform_changed
                        && s.transform().is_none_or(|m| m.is_pure_translation());
                    s.anim = values;
                    let change = if !transform_changed && !other_changed {
                        AnimChange::None
                    } else if other_changed {
                        AnimChange::Changed
                    } else if old_pure && s.transform().is_none_or(|m| m.is_pure_translation()) {
                        AnimChange::PureTranslation
                    } else {
                        AnimChange::Moved
                    };
                    (change, transform_changed)
                };
                if transform_changed {
                    geom_changed = true;
                }
                let any_changed = match change {
                    AnimChange::PureTranslation => {
                        view.set_anim_translating(2);
                        just_translated.push(view.id());
                        view.moved_translation_only();
                        true
                    }
                    AnimChange::Moved => {
                        view.set_anim_translating(0);
                        if view.has_motion_cache() {
                            crate::render::drop_view_motion_cache(view);
                        }
                        view.moved();
                        true
                    }
                    AnimChange::Changed => {
                        view.set_anim_translating(0);
                        if view.has_motion_cache() {
                            crate::render::drop_view_motion_cache(view);
                        }
                        view.changed();
                        true
                    }
                    AnimChange::None => false,
                };
                if any_changed {
                    crate::text_input::animated(view);
                }
                // Only the area the changed slots paint is drawn again.
                match crate::canvas::set_args(view, canvas) {
                    nsh_core::canvas::Damage::Rect(rect) => view.changed_rect(rect),
                    nsh_core::canvas::Damage::All => view.changed(),
                    nsh_core::canvas::Damage::None => {}
                }
                if !canvas.is_empty() {
                    crate::shader::set_args(view, canvas);
                }
            },
        );
        // Decrement countdown for any previously translating view that did not
        // translate this frame, dropping its motion cache once it rests.
        self.translating.retain(|&id| {
            if self.just_translated.contains(&id) {
                return true;
            }
            let Some(view) = mounter.views.get(id) else {
                return false;
            };
            let rem = view.anim_translating();
            if rem == 0 {
                return false;
            }
            let next = rem - 1;
            view.set_anim_translating(next);
            if next == 0 {
                if view.has_motion_cache() {
                    crate::render::drop_view_motion_cache(&view);
                }
                return false;
            }
            true
        });
        for &id in &self.just_translated {
            if !self.translating.contains(&id) {
                self.translating.push(id);
            }
        }
        if geom_changed {
            if self.inner.animating() || !self.inner.finished.is_empty() {
                self.moved = true;
            } else {
                self.instant_moved = true;
            }
        }
        geom_changed
    }
}
