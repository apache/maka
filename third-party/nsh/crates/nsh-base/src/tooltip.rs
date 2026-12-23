//! `Tooltip`: the hint an element's `tooltip` shows, as GPUI's
//! `.tooltip(..)`: a hint overlay of the core (`nsh_core::element::Overlay::hint`)
//! with the app's look, placement, delay and events. Once the pointer
//! showed one, the next trigger it comes to within 300 ms shows its
//! tooltip at once (the core's grace period, `gpui-base`'s
//! `TooltipDefaults` grace period), so moving along a toolbar reads each
//! tool; one whose `delay` never ends still waits. Except on macOS and
//! iOS outside a terminal, whose tooltips follow only the pointer
//! (AppKit's `toolTip`), the
//! core shows it for the focus the keyboard moves to its trigger too (Tab,
//! an arrow, a shortcut, the app's `focus()` after a key) until the focus
//! leaves (WinUI's `ToolTipService`, WAI-ARIA's tooltip pattern); a focus
//! before any input (`autoFocus` at launch) shows none. A press, a tap or a click that
//! focuses the trigger leaves it to the pointer, as `focus-visible:` and
//! Radix's tooltips do, so it never stays up after the pointer left. In a
//! terminal it shows at once, in a framed box next to its trigger, while
//! the keyboard's focus or the pointer is on its trigger.

use std::time::Duration;

use nsh_core::{
    element::{Overlay, Style},
    prelude::*,
};

use crate::popup::{OpenChangeReason, OpenState, PopupPresence, StateLooks, lifecycle};

/// The props of [`Tooltip`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct TooltipProps {
    /// Shown (controlled): the app owns the value and changes it in
    /// `onOpenChange`. Without it the tooltip keeps its own state.
    pub open: Prop<Option<bool>>,
    /// Shown at first, while `open` is not set.
    #[prop(default)]
    pub default_open: Prop<bool>,
    /// The side of the trigger it goes on (default `"top"`); the other side
    /// when only that one has room.
    #[prop(default = Placement::Top)]
    pub placement: Prop<Placement>,
    /// How it lines up with the trigger along that side (default
    /// `"center"`).
    #[prop(default)]
    pub align: Prop<Align>,
    /// The gap between the trigger and the tooltip (default 4).
    #[prop(default = Points(4.0))]
    pub offset: Prop<Points>,
    /// The distance it keeps from the edges of the safe area (default 4).
    #[prop(default = Points(4.0))]
    pub margin: Prop<Points>,
    /// Milliseconds the pointer rests on the trigger before it shows
    /// (default 500); the focus the keyboard moves there shows it at once.
    /// `Infinity`: never by itself (neither the pointer nor the focus),
    /// only when the app opens it.
    #[prop(default = 500.0)]
    pub delay: Prop<f64>,
    /// No tooltip: it neither shows nor asks to.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// Classes it has in its first frame, which its `transition` classes
    /// animate from (Tailwind's `starting:`, CSS's `@starting-style`): its
    /// entrance. A state's classes apply over its `class` and `style`, as a
    /// state's styles do. Shown at once within the grace period of another
    /// tooltip, it skips them, as it skips its delay.
    pub starting_class: Prop<Option<SharedString>>,
    /// Its inline style in its first frame, over its classes (its `style`
    /// wins where both set a property).
    #[prop(default)]
    pub starting_style: Prop<Style>,
    /// Classes it has while it goes: it stays until the transitions it has
    /// then ran (`onClose` after), so they run its exit.
    pub ending_class: Prop<Option<SharedString>>,
    /// Its inline style while it goes, over its classes (its `style` wins
    /// where both set a property).
    #[prop(default)]
    pub ending_style: Prop<Style>,
    /// What it shows: the bubble is the tooltip itself, styled with its
    /// `class` / `style`.
    pub children: Prop<Children>,
}

/// The events of a [`Tooltip`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum TooltipEvent {
    /// The pointer rested on the trigger, or left or pressed it (`reason`
    /// `"hover"`), the keyboard moved the focus to it or the focus left it
    /// (`"focus"`):
    /// set `open` to follow it.
    #[args(open, reason)]
    OpenChange(bool, OpenChangeReason),
    /// It is shown.
    Open,
    /// It is gone (also when the app hid it), after its exit.
    Close,
}

/// The longest a timer waits: 2^31 - 1 milliseconds (about 24.8 days),
/// as the web's `setTimeout`.
const LONGEST: Duration = Duration::from_millis(i32::MAX as u64);

/// `ms` milliseconds as the pointer's delay: zero for a negative or NaN
/// one, none (it never ends) for `Infinity` or one longer than
/// [`LONGEST`].
fn delay(ms: f64) -> Option<Duration> {
    if ms.is_nan() || ms <= 0.0 {
        Some(Duration::ZERO)
    } else if ms > f64::from(i32::MAX) {
        None
    } else {
        Some(Duration::from_secs_f64(ms / 1000.0))
    }
}

/// A hint about an element, given as the element's `tooltip`
/// (`<View tooltip={<Tooltip>…</Tooltip>}>`, Rust
/// `.tooltip(tooltip().child(..))`), as GPUI's `.tooltip(..)`: shown on top
/// of everything next to the element on the desktops while the pointer
/// rests on it (after `delay`; at once within 300 ms after the pointer
/// left an element whose tooltip it showed, unless `delay` never ends), until the pointer
/// leaves or presses it, and, except on macOS and iOS outside a terminal
/// (whose tooltips follow only the pointer), at once when the keyboard moves the focus to
/// it (Tab, an arrow, a shortcut, the app's `focus()` after a key), until
/// the focus leaves. It takes no key: Escape does with it shown what it
/// does without it. A press that focuses the element (a click, a
/// tap) leaves it to the pointer. Touch screens show it otherwise only when
/// the app opens it (`open`). It never
/// takes the pointer or presses, so the element works as it does without
/// it. It looks like nothing: it is the bubble, styled with its `class` /
/// `style`, and its children are what it says; its entrance and exit are
/// the app's `transition` classes between its look and its starting and
/// ending looks (`startingClass`, `endingClass`); shown at once within the
/// grace period, it has no entrance. In a terminal it shows
/// at once (no delay but an endless one) and in one frame, framed next to
/// its trigger with the terminal's colors rather than its look: the
/// keyboard's focus and the pointer on the trigger show it alike.
#[component]
pub fn Tooltip(props: TooltipProps, cx: Scope<TooltipEvent>) -> impl IntoElement {
    let terminal = crate::terminal::is_terminal();
    let open = OpenState::new(props.open, props.default_open);
    // A delay that never ends: the pointer never asks.
    let endless = move || delay(props.delay.get_untracked()).is_none();
    // The pointer came to it within the grace period of another tooltip:
    // it shows in its look at once, without its entrance, as it skips its
    // delay (#4824).
    let at_once = stored(false);
    // Turning disabled closes an uncontrolled tooltip (so re-enabling later
    // does not reopen it) and clears any pending instant-entrance flag.
    effect(move || {
        if props.disabled.get() {
            untracked(|| {
                open.reset_own();
                at_once.replace(false);
            });
        }
    });
    let change = move |next: bool, why: HintReason| {
        let reason = match why {
            HintReason::Focus => OpenChangeReason::Focus,
            HintReason::Escape => OpenChangeReason::Cancel,
            _ => OpenChangeReason::Hover,
        };
        if props.disabled.get_untracked() || (next && endless()) {
            at_once.replace(false);
            return;
        }
        at_once.replace(next && why == HintReason::Instant);
        open.request(next, || {
            cx.emit(TooltipEvent::OpenChange(next, reason));
        });
    };
    let shown = move || open.get() && !props.disabled.get();
    if terminal {
        return terminal_tooltip(props, cx, change, shown);
    }
    // Its own `class` and `style` are the core's to give its root.
    let presence = PopupPresence::with_at_once(
        shown,
        StateLooks {
            class: None,
            style: None,
            starting_class: props.starting_class,
            starting_style: props.starting_style,
            ending_class: props.ending_class,
            ending_style: props.ending_style,
            platform: None,
        },
        at_once,
    );
    lifecycle(
        move || presence.mounted(),
        move || cx.emit(TooltipEvent::Open),
        move || cx.emit(TooltipEvent::Close),
    );
    // The core follows the pointer on the trigger and asks; the tooltip's
    // state decides. An endless delay waits the longest a timer can, and
    // its end asks nothing.
    presence
        .part(overlay())
        .hint(move || delay(props.delay.get()).unwrap_or(LONGEST))
        .hint_open(move || Some(presence.mounted()))
        .placement(props.placement)
        .align(props.align)
        .offset(props.offset)
        .margin(props.margin)
        .pointer_events(PointerEvents::None)
        .on_hint_show(move |reason: &HintReason| change(true, *reason))
        .on_hint_hide(move |reason: &HintReason| change(false, *reason))
        .child(props.children)
}

/// A terminal's tooltip: the core's hint follows the keyboard's focus and
/// the pointer on the trigger and asks, at once. It stands next to its
/// trigger in a framed box, as the desktops' bubble does, with the
/// terminal's colors rather than the app's look; the status line stays the
/// toasts' and the key hints', so a tooltip and a toast never take each
/// other's place.
fn terminal_tooltip(
    props: TooltipProps,
    cx: Scope<TooltipEvent>,
    change: impl Fn(bool, HintReason) + Copy + 'static,
    shown: impl Fn() -> bool + Copy + 'static,
) -> Overlay {
    lifecycle(
        shown,
        move || cx.emit(TooltipEvent::Open),
        move || cx.emit(TooltipEvent::Close),
    );
    overlay()
        .hint(move || match delay(props.delay.get()) {
            Some(_) => Duration::ZERO,
            None => LONGEST,
        })
        .hint_open(move || Some(shown()))
        .placement(props.placement)
        .align(props.align)
        .offset(props.offset)
        .margin(props.margin)
        .pointer_events(PointerEvents::None)
        .focusable(false)
        .on_hint_show(move |reason: &HintReason| change(true, *reason))
        .on_hint_hide(move |reason: &HintReason| change(false, *reason))
        .child(props.children)
}

/// As an element's `tooltip`, it is the hint overlay itself.
impl IntoTooltip for TooltipElement {
    fn apply_tooltip(self, node: &mut nsh_core::element::ElNode) {
        nsh_core::element::__hint_tooltip(node, self.into_element());
    }
}
