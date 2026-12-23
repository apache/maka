//! `HoverCard`: a preview of what its trigger points at (a profile, a link,
//! a quote), shown in an overlay while the pointer rests on the trigger, as
//! `gpui-base`'s `HoverCard`. The pointer and the delays are followed
//! natively: the trigger's and the card's `onMouseEnter` / `onMouseLeave`
//! are Rust listeners and the delays one timer of the components' executor,
//! so nothing runs in JS and nothing is sent to the platform until the card
//! opens or closes. Like `gpui-base`'s and Radix's hover card, it follows
//! the pointer only: the keyboard focus opens and holds nothing (a click
//! that focuses the trigger would otherwise keep the card open after the
//! pointer left). Put what a keyboard user needs where the focus can reach
//! it, not only in the card. A terminal, driven from the keyboard, is the
//! exception: there the focus on the trigger shows the card at once and
//! moving the focus away hides it.

use std::time::Duration;

use nsh_core::{element::Style, prelude::*};

use crate::{
    popup::{OpenChangeReason, OpenState, PopupPlatform, PopupPresence, StateLooks, lifecycle},
    roving::leave_bar,
};

/// The props of [`HoverCard`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct HoverCardProps {
    /// Open (controlled): the app owns the value and changes it in
    /// `onOpenChange`. Without it the card keeps its own state.
    pub open: Prop<Option<bool>>,
    /// Open at first, while `open` is not set.
    #[prop(default)]
    pub default_open: Prop<bool>,
    /// Milliseconds the pointer rests on the trigger before the card opens (default 600). `Infinity`:
    /// never by itself, only when the app opens it (or, on touch screens,
    /// a press on the trigger).
    #[prop(default = 600.0)]
    pub open_delay: Prop<f64>,
    /// Milliseconds the pointer is away from both the trigger and the card
    /// before the card closes (default 300): time to move from one to the
    /// other. `Infinity`: only Escape, a press outside or the app close it.
    #[prop(default = 300.0)]
    pub close_delay: Prop<f64>,
    /// The side of the trigger it goes on (default `"bottom"`); the other
    /// side when only that one has room.
    #[prop(default)]
    pub placement: Prop<Placement>,
    /// How it lines up with the trigger along that side (default
    /// `"center"`).
    #[prop(default)]
    pub align: Prop<Align>,
    /// The gap between the trigger and the card.
    #[prop(default)]
    pub offset: Prop<Points>,
    /// The distance it keeps from the edges of the safe area.
    #[prop(default)]
    pub margin: Prop<Points>,
    /// The classes of the popup: the card its content is in, placed by the
    /// core.
    pub popup_class: Prop<Option<SharedString>>,
    /// The inline style of the popup, over its classes.
    #[prop(default)]
    pub popup_style: Prop<Style>,
    /// The popup's macOS-only view props, as a view's `macos={{…}}`:
    /// `backdrop` gives it a material, `{ material: "menu", blending:
    /// "behindWindow" }` the system's menu material. The popup is a window
    /// of its own, so `behindWindow` shows what is behind that window; give
    /// the popup a translucent background, or none, for it to show.
    #[prop(default)]
    pub popup_macos: Prop<MacOsViewProps>,
    /// The popup's Windows-only view props, as a view's `windows={{…}}`:
    /// `backdrop` gives it the system's blur of what is behind it on
    /// Windows 11 and later, as a flyout's Acrylic, under a translucent
    /// popup background.
    #[prop(default)]
    pub popup_windows: Prop<WindowsViewProps>,
    /// Classes the popup has in its first frame, which its `transition`
    /// classes animate from (Tailwind's `starting:`, CSS's
    /// `@starting-style`): its entrance. A state's classes apply over
    /// `popupClass` and `popupStyle`, as a state's styles do.
    pub popup_starting_class: Prop<Option<SharedString>>,
    /// The inline style of the popup in its first frame, over
    /// `popupStyle`.
    #[prop(default)]
    pub popup_starting_style: Prop<Style>,
    /// Classes the popup has while it goes: it stays, taking no pointer,
    /// until the transitions it has then ran (`onClose` after), so they
    /// run its exit.
    pub popup_ending_class: Prop<Option<SharedString>>,
    /// The inline style of the popup while it goes, over `popupStyle`.
    #[prop(default)]
    pub popup_ending_style: Prop<Style>,
    /// What it previews: resting the pointer on it opens the card (on
    /// touch screens, pressing it), and the card is placed against it. It
    /// keeps its own role, presses and look.
    pub trigger: Prop<Option<Slot>>,
    /// The content, made on each opening.
    #[prop(lazy)]
    pub children: Prop<Children>,
}

/// The events of a [`HoverCard`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum HoverCardEvent {
    /// It asks to open or close, with why (`"hover"`,
    /// `"triggerPress"`, `"pressOutside"`, `"cancel"`): set `open` to
    /// follow it.
    #[args(open, reason)]
    OpenChange(bool, OpenChangeReason),
    /// It is shown.
    Open,
    /// It is gone (also when the app closed it), after its exit.
    Close,
    /// The popup was placed: the side of the trigger it went on (the other
    /// side of `placement` when only that one had room), its frame in the
    /// root view and the room on that side.
    #[args(placement, bounds, available)]
    Position(Placement, Bounds<Points>, Size<Points>),
}

/// `ms` milliseconds as a delay: zero for a negative or NaN one, none (it
/// never ends) for `Infinity` or one longer than a timer waits (2^31 - 1
/// ms, about 24.8 days, as the web's `setTimeout`).
fn delay(ms: f64) -> Option<Duration> {
    if ms.is_nan() || ms <= 0.0 {
        Some(Duration::ZERO)
    } else if ms > f64::from(i32::MAX) {
        None
    } else {
        Some(Duration::from_secs_f64(ms / 1000.0))
    }
}

/// Where the pointer is, for the close delay: the pointer away from both
/// parts, the card closes.
#[derive(Debug, Clone, Copy, Default)]
struct Over {
    trigger: bool,
    card: bool,
}

impl Over {
    /// Something keeps the card open.
    fn holds(self) -> bool {
        self.trigger || self.card
    }
}

/// A card that previews what its trigger points at, shown on top of
/// everything next to the trigger, as `gpui-base`'s `HoverCard`. On the
/// desktops it opens once the pointer rested on the trigger for
/// `openDelay`, stays open while the pointer is on the trigger or the
/// card, and closes `closeDelay` after the pointer left both (the
/// keyboard focus opens and holds nothing); Escape and a
/// press outside close it at once. On phones and tablets, which have no
/// pointer to rest, pressing the trigger opens and closes it and a press
/// outside closes it. The card takes the pointer and presses (links and
/// buttons in it work) and keeps no focus of its own. It looks like
/// nothing: style the popup with `popupClass` / `popupStyle` and the
/// content as you like; its entrance and exit are the app's `transition`
/// classes between the popup's look and its starting and ending looks
/// (`popupStartingClass`, `popupEndingClass`).
#[component]
pub fn HoverCard(props: HoverCardProps, cx: Scope<HoverCardEvent>) -> impl IntoElement {
    let open = OpenState::new(props.open, props.default_open);
    let change = move |next: bool, reason: OpenChangeReason| {
        open.request(next, || cx.emit(HoverCardEvent::OpenChange(next, reason)));
    };
    let over = stored(Over::default());
    // The one pending open or close: a new one replaces it.
    let pending = stored(None::<Spawned<()>>);
    let stop = move || {
        if let Some(task) = pending.replace(None) {
            task.cancel();
        }
    };
    // Opens (or closes) after its delay, unless something else happens
    // first; closing waits for the pointer to be away from both parts.
    let after_delay = move |next: bool, reason: OpenChangeReason| {
        stop();
        if open.get_untracked() == next {
            return;
        }
        let ms = if next {
            props.open_delay.get_untracked()
        } else {
            props.close_delay.get_untracked()
        };
        // A delay that never ends: nothing to wait for.
        let Some(delay) = delay(ms) else {
            return;
        };
        let fire = move || {
            pending.replace(None);
            if !next && over.with(|o| o.holds()) {
                return;
            }
            change(next, reason);
        };
        if delay.is_zero() {
            fire();
            return;
        }
        let task = set_timeout(delay, fire);
        pending.replace(Some(task));
    };
    // At once: Escape, a press outside, a press on a touch screen.
    let at_once = move |next: bool, reason: OpenChangeReason| {
        stop();
        change(next, reason);
    };
    let presence = PopupPresence::new(
        move || open.get(),
        StateLooks {
            class: Some(props.popup_class),
            style: Some(props.popup_style),
            starting_class: props.popup_starting_class,
            starting_style: props.popup_starting_style,
            ending_class: props.popup_ending_class,
            ending_style: props.popup_ending_style,
            platform: Some(PopupPlatform {
                macos: props.popup_macos,
                windows: props.popup_windows,
            }),
        },
    );
    lifecycle(
        move || presence.mounted(),
        move || cx.emit(HoverCardEvent::Open),
        move || cx.emit(HoverCardEvent::Close),
    );
    let anchor = element_ref();
    let desktop = is_desktop();
    let terminal = crate::terminal::is_terminal();
    view()
        .child(props.trigger.place(move |trigger| {
            let trigger = trigger.element_ref(&anchor);
            if !desktop {
                // No pointer to rest: a press opens and closes it, and the
                // trigger's own press runs as well. A disclosure there, it
                // says whether its card is open.
                return trigger
                    .accessibility_state(move || AccessibilityState {
                        expanded: Some(open.get()),
                        has_popup: true,
                        ..AccessibilityState::default()
                    })
                    .on_press(move || {
                        at_once(!open.get_untracked(), OpenChangeReason::TriggerPress)
                    });
            }
            // A terminal is driven from the keyboard: the focus on the
            // trigger shows the card at once and moving it away hides it,
            // or what the card says would be out of reach.
            let trigger = if terminal {
                trigger
                    .on_focus(move || at_once(true, OpenChangeReason::Focus))
                    .on_blur(move || {
                        if !over.with(|o| o.holds()) {
                            at_once(false, OpenChangeReason::Focus);
                        }
                    })
            } else {
                trigger
            };
            trigger
                .on_mouse_enter(move |_: &MouseEvent| {
                    over.with(|o| o.trigger = true);
                    after_delay(true, OpenChangeReason::Hover);
                })
                .on_mouse_leave(move |_: &MouseEvent| {
                    over.with(|o| o.trigger = false);
                    if !over.with(|o| o.holds()) {
                        after_delay(false, OpenChangeReason::Hover);
                    }
                })
        }))
        .child(when(
            move || presence.mounted(),
            move || {
                // The trigger may be a toolbar's item; the card's buttons
                // and links are not.
                leave_bar();
                // The card leaves with the pointer on it: it hears no
                // leave.
                cleanup(move || over.with(|o| o.card = false));
                presence
                    .part(overlay())
                    .anchor_content(&anchor)
                    .placement(props.placement)
                    .align(props.align)
                    .offset(props.offset)
                    .margin(props.margin)
                    .when(desktop, |card| {
                        card.on_mouse_enter(move |_: &MouseEvent| {
                            over.with(|o| o.card = true);
                            // Reached in time: it stays open.
                            if open.get_untracked() {
                                stop();
                            }
                        })
                        .on_mouse_leave(move |_: &MouseEvent| {
                            over.with(|o| o.card = false);
                            if !over.with(|o| o.holds()) {
                                after_delay(false, OpenChangeReason::Hover);
                            }
                        })
                    })
                    .on_position(move |p: &OverlayPosition| {
                        cx.emit(HoverCardEvent::Position(p.placement, p.bounds, p.available))
                    })
                    .on_press_outside(move |_: &Point<Points>| {
                        if open.get_untracked() {
                            at_once(false, OpenChangeReason::PressOutside);
                        }
                    })
                    .on_cancel(move || {
                        if open.get_untracked() {
                            at_once(false, OpenChangeReason::Cancel);
                        }
                    })
                    .child(props.children)
            },
        ))
}
