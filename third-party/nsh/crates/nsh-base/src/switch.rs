//! `Switch`: an on / off control with no look of its own.

use nsh_core::{AccessibilityState, Checked, element::Style, prelude::*};

use crate::terminal::{is_terminal, mark_view, switch_mark};

/// The group the parts take the switch's press from: a name of NSH's, so
/// the app's own `group` classes around or inside it stay the app's.
const PRESS_GROUP: &str = "nsh-switch";

/// The props of [`Switch`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct SwitchProps {
    /// On or off. The app owns the value: a press reports the next one
    /// with `onChange`, and the switch shows the value the app passes back.
    #[prop(default)]
    pub checked: Prop<bool>,
    /// No presses, no press feedback; `disabled:` styles apply to the
    /// switch and its parts, and screen readers say it is dimmed.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// The style while `checked` (and not disabled), as `checked:`
    /// classes.
    #[prop(default)]
    pub checked_style: Prop<Style>,
    /// What screen readers say: what the switch turns on, when its children
    /// have no text that says it.
    pub accessibility_label: Prop<Option<SharedString>>,
    /// What activating the switch does, for screen readers, as a view's
    /// `accessibilityHint`.
    pub accessibility_hint: Prop<Option<SharedString>>,
    /// The value does not pass the app's checks (a required setting left
    /// off): screen readers say it is invalid each time they reach it, as
    /// [`crate::Checkbox`]'s `invalid`. No look of its own; the app styles
    /// the error.
    #[prop(default)]
    pub invalid: Prop<bool>,
    /// The element whose text describes it for screen readers (its error
    /// or help line), read after its name each time it is focused, as a
    /// view's `accessibilityDescribedBy`.
    pub accessibility_described_by: Prop<Option<nsh_core::element::ElementTarget>>,
    /// How far outside its bounds presses still count, as a view's
    /// `hitSlop`: one number for every side, or the sides named (each left
    /// out 0). A small switch (a track with no label) takes presses a
    /// finger lands near it, with no change to its layout or look.
    #[prop(default)]
    pub hit_slop: Prop<EdgeInsets>,
    /// The Tailwind classes of the track, the part the thumb moves along;
    /// `checked:`, `disabled:`, `hover:` (the pointer anywhere on the
    /// switch) and `active:` (while the switch is held) follow the switch.
    pub track_class: Prop<Option<SharedString>>,
    /// The style of the track, over `trackClass`.
    #[prop(default)]
    pub track_style: Prop<Style>,
    /// The Tailwind classes of the thumb, inside the track (`checked:`
    /// moves it: `checked:translate-x-4`); `checked:`, `disabled:`,
    /// `hover:` and `active:` follow the switch, so a thumb can stretch while the
    /// switch is held (`origin-left active:scale-x-125
    /// checked:origin-right` with `transition-transform` to animate it).
    pub thumb_class: Prop<Option<SharedString>>,
    /// The style of the thumb, over `thumbClass`.
    #[prop(default)]
    pub thumb_style: Prop<Style>,
    /// The content of the thumb: a mark that travels with it (a check in
    /// Material 3's handle), which the app shows by the value it owns. It
    /// sits inside the thumb, so `group-checked:` and the other `group-*:`
    /// classes work in it with `group` on `thumbClass`.
    pub thumb: Prop<Option<Slot>>,
    /// The content after the track: a label, which screen readers say.
    pub children: Prop<Children>,
}

/// The events of a [`Switch`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum SwitchEvent {
    /// The switch was pressed (a tap, a click, Space or Return): the value
    /// it asks for, the opposite of `checked`.
    #[args(checked)]
    Change(bool),
}

/// A control that is on or off and takes effect at once (a setting). It
/// owns its behavior (presses, keyboard activation, the disabled state,
/// the switch role and its value for screen readers) and leaves its look
/// to the app: no colors, sizes, motion or label of its own. Its parts are
/// a track and a thumb inside it (with the app's mark inside it: `thumb`),
/// then its children; the app's `class` and
/// `style` style the switch, `trackClass` / `trackStyle` and `thumbClass` /
/// `thumbStyle` the parts, and `checked:`, `disabled:`, `hover:` and
/// `active:` classes on each follow the switch's state (or `checkedStyle` and
/// `disabledStyle` on the switch): `active:` while the switch is held,
/// wherever on it the press went down, until it is released or
/// cancelled. `hitSlop` widens where presses count past its bounds, as a
/// view's does.
///
/// In a terminal it shows the terminal's switch, `[on ]` or `[off]` and a
/// space, in place of the track and thumb, then its children, in a row
/// ([`crate::terminal`]).
#[component]
pub fn Switch(props: SwitchProps, cx: Scope<SwitchEvent>) -> impl IntoElement {
    let terminal = is_terminal();
    // The pointer over the switch, anywhere on it: the parts' `hover:`
    // follows the switch as their other states do (#5852).
    let hovered = signal(false);
    let part = move || {
        view()
            .project_hovered(hovered)
            .project_checked(props.checked)
            .project_disabled(props.disabled)
            .project_group_active(PRESS_GROUP)
    };
    view()
        .group_named(PRESS_GROUP)
        .disabled(props.disabled)
        .role(AccessibilityRole::Switch)
        .optional_label(props.accessibility_label)
        .optional_hint(props.accessibility_hint)
        .accessibility_described_by_target(props.accessibility_described_by)
        .accessibility_state(move || AccessibilityState {
            checked: Some(if props.checked.get() {
                Checked::True
            } else {
                Checked::False
            }),
            invalid: props.invalid.get(),
            ..AccessibilityState::default()
        })
        .checked_style(props.checked_style)
        .hit_slop(props.hit_slop)
        .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
        .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
        .on_press(move |_: &()| cx.emit(SwitchEvent::Change(!props.checked.get_untracked())))
        .when(terminal, |v| v.flex_row())
        .child(match terminal {
            // The terminal's own switch, in place of the track and thumb.
            true => mark_view(move || switch_mark(props.checked.get())).into_element(),
            false => part()
                .app_class(props.track_class)
                .inline_style(props.track_style)
                .child(
                    part()
                        .app_class(props.thumb_class)
                        .inline_style(props.thumb_style)
                        .child(props.thumb.place(|mark| mark)),
                )
                .into_element(),
        })
        .child(crate::terminal::beside_mark(terminal, props.children))
}
