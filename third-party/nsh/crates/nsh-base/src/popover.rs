//! `Popover`: content anchored to a trigger, in an overlay.

use nsh_core::{
    element::{ElementTarget, Style},
    prelude::*,
};

use crate::{
    popup::{OpenChangeReason, OpenState, PopupPlatform, PopupPresence, StateLooks, lifecycle},
    roving::{bar_trigger, leave_bar, popup_bar},
};

/// The props of [`Popover`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct PopoverProps {
    /// Open (controlled): the app owns the value and changes it in
    /// `onOpenChange`. Without it the popover keeps its own state.
    pub open: Prop<Option<bool>>,
    /// Open at first, while `open` is not set.
    #[prop(default)]
    pub default_open: Prop<bool>,
    /// The side of the trigger it goes on (default `"bottom"`); the other
    /// side when only that one has room.
    #[prop(default)]
    pub placement: Prop<Placement>,
    /// How it lines up with the trigger along that side (default
    /// `"center"`).
    #[prop(default)]
    pub align: Prop<Align>,
    /// The gap between the trigger and the popup.
    #[prop(default)]
    pub offset: Prop<Points>,
    /// The distance it keeps from the edges of the safe area.
    #[prop(default)]
    pub margin: Prop<Points>,
    /// Escape and the Android back button close it (default true); either
    /// way `onCancel` hears them.
    #[prop(default = true)]
    pub close_on_escape: Prop<bool>,
    /// A press outside it closes it (default true). On phones and tablets
    /// the press only closes it (a transparent backdrop takes it); on the
    /// desktops it goes on to what is under the pointer, but for a
    /// secondary click, which only closes it. Set false, a press outside
    /// leaves it open (`onCancel` hears it) and a secondary click there
    /// opens the menu it asks for as well.
    #[prop(default = true)]
    pub close_on_press_outside: Prop<bool>,
    /// The classes of the popup: the box its content is in, placed by the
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
    /// An element rendered elsewhere to place the popup against (TS: a
    /// `ViewRef`; Rust: an [`ElementRef`]). When set, it takes precedence over
    /// the trigger's bounds; it belongs to the same root view and stays
    /// mounted while the popup is open (in Rust with `default_open(true)`,
    /// render the target before the popover). Placement only: existing focus
    /// restoration and outside-press handling for the trigger still apply.
    #[prop(default)]
    pub anchor: Prop<Option<ElementTarget>>,
    /// Classes the popup has in its first frame, which its `transition`
    /// classes animate from (Tailwind's `starting:`, CSS's
    /// `@starting-style`): its entrance. A state's classes apply over
    /// `popupClass` and `popupStyle`, as a state's styles do.
    pub popup_starting_class: Prop<Option<SharedString>>,
    /// The inline style of the popup in its first frame, over
    /// `popupStyle`.
    #[prop(default)]
    pub popup_starting_style: Prop<Style>,
    /// Classes the popup has while it goes: it stays, taking no presses,
    /// until the transitions it has then ran (`onClose` after), so they
    /// run its exit.
    pub popup_ending_class: Prop<Option<SharedString>>,
    /// The inline style of the popup while it goes, over `popupStyle`.
    #[prop(default)]
    pub popup_ending_style: Prop<Style>,
    /// What opens it: pressing it toggles the popover, and the popover is
    /// placed against it.
    pub trigger: Prop<Option<Slot>>,
    /// The content, made on each opening.
    #[prop(lazy)]
    pub children: Prop<Children>,
}

/// The events of a [`Popover`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum PopoverEvent {
    /// It opened or closed (by the trigger, a press outside, Escape or
    /// back), with why: set `open` to follow it.
    #[args(open, reason)]
    OpenChange(bool, OpenChangeReason),
    /// It is shown, its content rendered: refs inside it name their views,
    /// so focusing one here moves the keyboard focus into the popover.
    Open,
    /// It is gone (also when the app closed it), after its exit.
    Close,
    /// The user tried to close it (Escape or back, a press outside),
    /// whether or not `closeOnEscape` / `closeOnPressOutside` let it close.
    Cancel,
    /// The popup was placed: the side of the trigger it went on (the other
    /// side of `placement` when only that one had room), its frame in the
    /// root view and the room on that side.
    #[args(placement, bounds, available)]
    Position(Placement, Bounds<Points>, Size<Points>),
}

/// Content anchored to a trigger, shown on top of everything in its root
/// view (the surface, or the dialog it is in) whatever clips the trigger:
/// pressing the trigger toggles it, a press outside, Escape and the Android
/// back button close it. It goes on the `placement` side of the trigger, on
/// the other side when only that one has room, kept inside the safe area,
/// and follows the trigger as it scrolls. It looks like nothing: style the
/// popup with `popupClass` / `popupStyle` and the content as you like; its
/// entrance and exit are the app's `transition` classes between the
/// popup's look and its starting and ending looks (`popupStartingClass`,
/// `popupEndingClass`).
#[component]
pub fn Popover(props: PopoverProps, cx: Scope<PopoverEvent>) -> impl IntoElement {
    let open = OpenState::new(props.open, props.default_open);
    // The reason a close keeps says where the keyboard goes: a press
    // outside put the focus where it pressed.
    let change = move |next: bool, reason: OpenChangeReason| {
        open.request_for(next, reason, || {
            cx.emit(PopoverEvent::OpenChange(next, reason))
        });
    };
    // A press outside or Escape: an attempt, which closes it when allowed
    // (none while it goes).
    let cancel = move |reason: OpenChangeReason, allowed: bool| {
        if !open.get_untracked() {
            return;
        }
        cx.emit(PopoverEvent::Cancel);
        if allowed {
            change(false, reason);
        }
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
    let anchor = element_ref();
    let desktop = is_desktop();
    // The keyboard focus in the popup as it closes (Escape, a choice in
    // it, the app closing it) goes back to the trigger as it starts to go,
    // as a select's and a date picker's do; not after a press outside,
    // which put the focus where it pressed, nor on a touch screen after a
    // finger's press (`gives_focus_back`). Opened by a pointer, it goes
    // back where it was instead (`note_focus_origin`).
    crate::popup::note_focus_origin(move || open.get(), anchor);
    presence.focus_back_on_close(
        move || open.get(),
        move |inside| {
            if inside
                && crate::popup::gives_focus_back()
                && open.take_closed_by() != Some(OpenChangeReason::PressOutside)
            {
                anchor.focus_back(presence.popup());
            }
        },
    );
    lifecycle(
        move || presence.mounted(),
        // A reason the focus's return did not read (the focus was not in
        // the popup as it closed) goes as it opens or is gone.
        move || {
            open.take_closed_by();
            cx.emit(PopoverEvent::Open);
        },
        move || {
            cx.emit(PopoverEvent::Close);
            open.take_closed_by();
        },
    );
    // In a toolbar, the trigger is one of its items.
    let around = popup_bar();
    view()
        .child(props.trigger.place(move |trigger| {
            let trigger = trigger
                .element_ref(&anchor)
                .accessibility_state(move || AccessibilityState {
                    expanded: Some(open.get()),
                    has_popup: true,
                    ..AccessibilityState::default()
                })
                .on_press(move || {
                    change(!open.get_untracked(), OpenChangeReason::TriggerPress);
                });
            bar_trigger(around.clone(), trigger, anchor)
        }))
        .child(when(
            move || presence.mounted(),
            move || {
                // The trigger may be a toolbar's item; the content is not.
                leave_bar();
                // Touch screens: the press outside is the popover's (not
                // while it goes). Made with the popup and before it, as
                // overlays shown together stack in the order they were made:
                // one made later, in a region of its own, would cover the
                // popup and take the presses on it.
                let backdrop = (!desktop).then(|| {
                    overlay()
                        .inset_0()
                        // The pointer's alone: no stop of Tab, and nothing for
                        // assistive technologies (an unnamed button), which close
                        // the popover with Escape, back or its own controls.
                        .focusable(false)
                        .accessibility_elements_hidden(true)
                        .pointer_events(move || {
                            if open.get() && props.close_on_press_outside.get() {
                                PointerEvents::Auto
                            } else {
                                PointerEvents::None
                            }
                        })
                        .on_press(move || cancel(OpenChangeReason::PressOutside, true))
                        .into_element()
                });
                let popup = presence
                    .part(overlay())
                    .anchor_or_trigger(props.anchor, &anchor)
                    .placement(props.placement)
                    .align(props.align)
                    .offset(props.offset)
                    .margin(props.margin)
                    .on_position(move |p: &OverlayPosition| {
                        cx.emit(PopoverEvent::Position(p.placement, p.bounds, p.available))
                    })
                    .pass_secondary_press(move || !props.close_on_press_outside.get())
                    .on_press_outside(move |_: &Point<Points>| {
                        // Touch screens: the backdrop took it.
                        if desktop {
                            let allowed = props.close_on_press_outside.get_untracked();
                            cancel(OpenChangeReason::PressOutside, allowed);
                        }
                    })
                    .on_cancel(move || {
                        cancel(
                            OpenChangeReason::Cancel,
                            props.close_on_escape.get_untracked(),
                        )
                    })
                    .child(props.children);
                backdrop
                    .into_iter()
                    .chain([popup.into_element()])
                    .collect::<Vec<_>>()
            },
        ))
}
