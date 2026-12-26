//! `Toggle` and `ToggleGroup`: a button that is on or off (bold in a text
//! toolbar, a favorite star) and a toolbar of them, with no look of their
//! own. The group is one stop of the keyboard focus whose arrow keys move
//! between its toggles without pressing them (`roving.rs`); inside a
//! `Toolbar` it is a group of the toolbar's, whose stop it shares.

use nsh_core::{AccessibilityState, Checked, element::Style, geometry::Axis, prelude::*};

use crate::roving::{Bar, Pattern, Roving, bar, bar_item, nested_bar, provide_bar};

/// The props of [`Toggle`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct ToggleProps {
    /// On or off. The app owns the value: a press reports the next one
    /// with `onChange`, and the toggle shows the value the app passes back.
    #[prop(default)]
    pub pressed: Prop<bool>,
    /// No presses, no press feedback; `disabled:` styles apply, and screen
    /// readers say it is dimmed. A toggle in a disabled [`ToggleGroup`] or
    /// `Toolbar` is disabled too.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// The style while `pressed` (and not disabled), as `aria-pressed:`
    /// classes.
    #[prop(default)]
    pub pressed_style: Prop<Style>,
    /// What screen readers say: what the toggle turns on, when its children
    /// have no text that says it (an icon).
    pub accessibility_label: Prop<Option<SharedString>>,
    /// How far outside its bounds presses still count, as a view's
    /// `hitSlop`: one number for every side, or the sides named (each left
    /// out 0). A small toggle (an icon) takes presses a finger lands near
    /// it, with no change to its layout or look.
    #[prop(default)]
    pub hit_slop: Prop<EdgeInsets>,
    /// The content: the app's icon or label, whose `group-aria-pressed:`
    /// classes follow the toggle under `group` in its `class`, and which
    /// screen readers say.
    pub children: Prop<Children>,
}

/// The events of a [`Toggle`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum ToggleEvent {
    /// The toggle was pressed (a tap, a click, Space or Return, a screen
    /// reader's activation): the value it asks for, the opposite of
    /// `pressed`. It runs before anything changes: the toggle shows the
    /// `pressed` the app passes back.
    #[args(pressed)]
    Change(bool),
    /// A press went down on it (for the app's own press feedback, such as
    /// a shape that follows the finger).
    PressDown,
    /// The press ended: released, moved away or cancelled.
    PressUp,
}

/// A button that is on or off (bold, a favorite, a view option), alone or
/// in a [`ToggleGroup`]. It owns its behavior (presses, keyboard
/// activation, the disabled state, the button role and its pressed state
/// for screen readers: a toggle button) and leaves its look to the app: no
/// colors, sizes, icon or label of its own. The app's `class` and `style`
/// style it, `aria-pressed:` and `disabled:` classes (or `pressedStyle`
/// and `disabledStyle`) its states, `active:` the press in progress
/// (`onPressDown` and `onPressUp` for feedback the state styles do not
/// express), and its children are its content, whose
/// `group-aria-pressed:` classes follow the toggle under `group` in its
/// `class`. `hitSlop` widens where presses count past its bounds, as a
/// view's does. In a [`ToggleGroup`] or a `Toolbar`, it is a stop of the
/// keyboard focus only while it is the item Tab enters the group at (see
/// [`ToggleGroup`]).
#[component]
pub fn Toggle(props: ToggleProps, cx: Scope<ToggleEvent>) -> impl IntoElement {
    let pressed = props.pressed;
    // The toolbar pattern: an arrow key only moves the focus, so moving to
    // a toggle presses nothing.
    let (view, disabled) = bar_item(view(), Some(pressed), props.disabled);
    view.disabled(disabled)
        .role(AccessibilityRole::Button)
        .optional_label(props.accessibility_label)
        .accessibility_state(move || AccessibilityState {
            pressed: Some(if pressed.get() {
                Checked::True
            } else {
                Checked::False
            }),
            ..AccessibilityState::default()
        })
        .pressed_style(props.pressed_style)
        .hit_slop(props.hit_slop)
        .on_press(move |_: &()| cx.emit(ToggleEvent::Change(!pressed.get_untracked())))
        .on_press_down(move |_: &()| cx.emit(ToggleEvent::PressDown))
        .on_press_up(move |_: &()| cx.emit(ToggleEvent::PressUp))
        .child(props.children)
}

/// The props of [`ToggleGroup`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct ToggleGroupProps {
    /// The direction its toggles run, which picks the arrow keys that move
    /// between them: `"horizontal"` Left and Right, `"vertical"` Up and
    /// Down; the other pair is left to the page. Without one both pairs
    /// move, as a group laid out either way, and screen readers hear no
    /// orientation. It does not lay the group out: the app's `class` does
    /// (`flex-row` for a row). Inside a `Toolbar` the toolbar's axis wins
    /// and this is ignored. Read when the group is made.
    pub axis: Prop<Option<Axis>>,
    /// Every toggle of the group is disabled, whatever its own `disabled`;
    /// the arrow keys have nothing to move to.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// The toggles of the group, and whatever the app lays out between
    /// them (a separator).
    pub children: Prop<Children>,
}

/// The toolbar around a set of [`Toggle`]s (bold, italic and underline;
/// left, center and right): screen readers hear the toggles inside it as
/// one toolbar, each still an element of its own. It holds no value: each
/// toggle is told whether it is pressed and reports a press with
/// `onChange`, and the app keeps which ones are, any number of them or
/// exactly one (an alignment, a view switcher: the app presses the one
/// asked for and lets go of the others). Its layout and look are the app's
/// `class` and `style` (`flex-row` for a row, a joined segmented outline).
///
/// The keyboard, as WAI-ARIA's toolbar pattern has it, where views that
/// take presses are stops of the keyboard focus (macOS, the web): the
/// group is one stop of Tab, at the first pressed toggle (else the first
/// that is not disabled); with an `axis`, its arrows (Left and Right in a
/// row, Up and Down in a column) move the focus to the previous and next
/// toggle, the other pair left to the page; without one both pairs move,
/// as a group laid out either way; Home and End go to the first and last,
/// past disabled toggles, without pressing them; Space and Return press
/// the focused toggle. Screen readers hear the orientation of an `axis`.
///
/// Inside a `Toolbar` the toolbar is the stop and the group one of its
/// parts: its toggles join the toolbar's items, its arrows and its entry,
/// and screen readers hear the group's role (one toolbar, not one inside
/// another). Its `axis` is ignored there: the toolbar's wins. Its
/// `disabled` still disables its own toggles.
#[component]
pub fn ToggleGroup(props: ToggleGroupProps, _cx: Scope<NoEvent>) -> impl IntoElement {
    let axis = props.axis.get_untracked();
    let (root, bar, role, orientation) = match bar() {
        Some(outer) => (
            None,
            nested_bar(outer, props.disabled),
            AccessibilityRole::Group,
            None,
        ),
        None => {
            let root = (axis != Some(Axis::Vertical)).then(element_ref);
            (
                root,
                Bar::new(
                    Roving::new(Pattern::Toggles(axis), root),
                    props.disabled,
                    None,
                ),
                AccessibilityRole::Toolbar,
                axis,
            )
        }
    };
    provide_bar(bar);
    view()
        .when_some(root, |v, r| v.element_ref(&r))
        .role(role)
        .when_some(orientation, |v, axis| {
            v.accessibility_orientation(Some(axis))
        })
        .child(props.children)
}
