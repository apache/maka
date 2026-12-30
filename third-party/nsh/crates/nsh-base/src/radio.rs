//! `Radio` and `RadioGroup`: a set of options the user picks one of, with
//! no look of their own. The group is one stop of the keyboard focus whose
//! arrow keys move between its radios and check them (`roving.rs`).

use nsh_core::{AccessibilityState, Checked, element::Style, geometry::Axis, prelude::*};

use crate::{
    roving::{Pattern, Roving, member},
    terminal::{is_terminal, mark_view, radio_mark},
};

/// What a [`Radio`] finds of its [`RadioGroup`] through context: the set
/// it moves in, the element that describes the set, and whether the set
/// is invalid.
#[derive(Clone)]
struct RadioGroupContext(
    Roving,
    Prop<Option<nsh_core::element::ElementTarget>>,
    Prop<bool>,
);

/// The props of [`Radio`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct RadioProps {
    /// Checked or not. The app owns the value: a press on an unchecked
    /// radio reports `true` with `onChange`, and the app checks it (and
    /// unchecks the others of its set).
    #[prop(default)]
    pub checked: Prop<bool>,
    /// No presses, no press feedback; `disabled:` styles apply, and screen
    /// readers say it is dimmed.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// The style while checked (and not disabled), as `checked:` classes.
    #[prop(default)]
    pub checked_style: Prop<Style>,
    /// What screen readers say: the option, when its children have no text
    /// that says it.
    pub accessibility_label: Prop<Option<SharedString>>,
    /// The value does not pass the app's checks: screen readers say it is
    /// invalid each time they reach it, as [`crate::Checkbox`]'s
    /// `invalid`. In a [`RadioGroup`], the group's `invalid` marks every
    /// radio of the set. No look of its own; the app styles the error.
    #[prop(default)]
    pub invalid: Prop<bool>,
    /// How far outside its bounds presses still count, as a view's
    /// `hitSlop`: one number for every side, or the sides named (each left
    /// out 0). A small radio (a dot with no label) takes presses a finger
    /// lands near it, with no change to its layout or look.
    #[prop(default)]
    pub hit_slop: Prop<EdgeInsets>,
    /// The content: the app's indicator (a dot, styled with
    /// `group-checked:` classes under `group` on the radio) and its label,
    /// which screen readers say.
    pub children: Prop<Children>,
}

/// The events of a [`Radio`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum RadioEvent {
    /// An unchecked radio was pressed (a tap, a click, Space or Return), or
    /// an arrow key of its [`RadioGroup`] moved the keyboard focus to it:
    /// it asks to be checked, so the value is `true`. It runs before
    /// anything changes: the radio shows the `checked` the app passes back.
    /// A checked radio stays checked and reports nothing, as a radio cannot
    /// uncheck itself.
    #[args(checked)]
    Change(bool),
}

/// One option of a set the user picks exactly one of (a plan, a sort
/// order), in a [`RadioGroup`] with the others. It owns
/// its behavior (presses, keyboard activation, the disabled state, the
/// radio role and its checked state for screen readers) and leaves its
/// look to the app: no circle, dot, colors, sizes or label of its own. The
/// app's `class` and `style` style it, `checked:` and `disabled:` classes
/// (or `checkedStyle` and `disabledStyle`) its states, and its children are
/// the app's indicator and label, whose `group-checked:` classes follow the
/// radio under `group` in its `class`. `hitSlop` widens where presses count
/// past its bounds, as a view's does. In a [`RadioGroup`], it is a stop of
/// the keyboard focus only while it is the radio Tab enters the group at
/// (see [`RadioGroup`]).
///
/// In a terminal it shows the terminal's radio, `[●]` or `[ ]` and a
/// space, before its children, in a row ([`crate::terminal`]); an app that
/// draws a dot of its own among its children leaves it out there
/// (`platform.idiom === "terminal"`).
#[component]
pub fn Radio(props: RadioProps, cx: Scope<RadioEvent>) -> impl IntoElement {
    let checked = props.checked;
    let terminal = is_terminal();
    let node = element_ref();
    let group = use_context::<RadioGroupContext>();
    let described_by = group.as_ref().map(|RadioGroupContext(_, d, _)| *d);
    let group_invalid = group.as_ref().map(|RadioGroupContext(_, _, i)| *i);
    let invalid = props.invalid;
    let set = group.map(|RadioGroupContext(set, _, _)| {
        set.register(node, checked, props.disabled, move || {
            if !checked.get_untracked() {
                cx.emit(RadioEvent::Change(true));
            }
        })
    });
    member(view(), &node, set)
        .disabled(props.disabled)
        .role(AccessibilityRole::Radio)
        .optional_label(props.accessibility_label)
        .when_some(described_by, |v, d| v.accessibility_described_by_target(d))
        .accessibility_state(move || {
            let on = checked.get();
            // Checked and selected both: some screen readers read one,
            // some the other (UI Automation's radios are selection items),
            // as `gpui-base`'s `Radio` states `toggled` and `selected`.
            AccessibilityState {
                checked: Some(if on { Checked::True } else { Checked::False }),
                selected: on,
                invalid: invalid.get() || group_invalid.is_some_and(|i| i.get()),
                ..AccessibilityState::default()
            }
        })
        .checked_style(props.checked_style)
        .hit_slop(props.hit_slop)
        .on_press(move |_: &()| {
            if !checked.get_untracked() {
                cx.emit(RadioEvent::Change(true));
            }
        })
        // The terminal's own radio, before the app's content, in a row.
        .when(terminal, |v| {
            v.flex_row()
                .child(mark_view(move || radio_mark(checked.get())))
        })
        .child(crate::terminal::beside_mark(terminal, props.children))
}

/// The props of [`RadioGroup`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct RadioGroupProps {
    /// The direction its radios run, which picks the arrow keys that move
    /// between them: `"horizontal"` Left and Right, `"vertical"` Up and
    /// Down; the other pair is left to the page. Without one both pairs
    /// move, as a group laid out either way, and screen readers hear no
    /// orientation. It does not lay the group out: the app's `class` does
    /// (`flex-row` for a row). Read when the group is made.
    pub axis: Prop<Option<Axis>>,
    /// What screen readers call the set ("Plan", "Sort by"), said as they
    /// enter it; its radios stay elements of their own.
    pub accessibility_label: Prop<Option<SharedString>>,
    /// The element whose text describes the set for screen readers (its
    /// error or help line), read after each radio's name as it is focused
    /// (the radios take the focus, not the set), as a view's
    /// `accessibilityDescribedBy`.
    pub accessibility_described_by: Prop<Option<nsh_core::element::ElementTarget>>,
    /// The choice does not pass the app's checks (a required set left
    /// unpicked): screen readers say each radio is invalid as it is
    /// focused (the radios take the focus, not the set). No look of its
    /// own; the app styles the error.
    #[prop(default)]
    pub invalid: Prop<bool>,
    /// The radios of the set, and whatever the app lays out between them.
    pub children: Prop<Children>,
}

/// The container of a set of [`Radio`]s: screen readers hear the radios
/// inside it as one set, named by its `accessibilityLabel`, each still an
/// element of its own. It holds no value: each radio is told whether it is
/// checked and reports a press with `onChange`, and the app keeps which one
/// is. Its layout and look are the app's `class` and `style` (`flex-row`
/// for a row).
///
/// The keyboard, as WAI-ARIA's radio group pattern has it, where views
/// that take presses are stops of the keyboard focus (macOS, the web): the
/// group is one stop of Tab, at the checked radio (else the first that is
/// not disabled); with an `axis`, its arrows (Left and Right in a row, Up
/// and Down in a column) move the focus to the previous and next radio, the
/// other pair left to the page; without one both pairs move, as a group
/// laid out either way; they move around the ends and past disabled radios,
/// and the radio the focus moves to asks to be checked (`onChange`); Space
/// checks the focused radio. Screen readers hear the orientation of an
/// `axis`.
#[component]
pub fn RadioGroup(props: RadioGroupProps, _cx: Scope<NoEvent>) -> impl IntoElement {
    let axis = props.axis.get_untracked();
    let root = (axis != Some(Axis::Vertical)).then(element_ref);
    provide_context(RadioGroupContext(
        Roving::new(Pattern::Radios(axis), root),
        props.accessibility_described_by,
        props.invalid,
    ));
    view()
        .when_some(root, |v, r| v.element_ref(&r))
        .role(AccessibilityRole::Radiogroup)
        .optional_label(props.accessibility_label)
        .accessibility_orientation(axis)
        .child(props.children)
}
