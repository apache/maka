//! `Button`: a press target with no look of its own.

use nsh_core::{AccessibilityState, element::Style, prelude::*};

use crate::roving::bar_item;

/// The props of [`Button`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct ButtonProps {
    /// No presses, no press feedback; `disabled:` styles apply and screen
    /// readers say it is dimmed. A button in a disabled `Toolbar` is
    /// disabled too.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// Selected (a toggled trigger, the current tab): screen readers say so.
    /// The app owns the value and styles it.
    #[prop(default)]
    pub selected: Prop<bool>,
    /// The style while `selected` (and not disabled), as `selected:`
    /// classes.
    #[prop(default)]
    pub selected_style: Prop<Style>,
    /// Busy: its action is running (a "Saving…" button), and screen readers
    /// say so. Presses still count; the app sets `disabled` as well to
    /// refuse them.
    #[prop(default)]
    pub busy: Prop<bool>,
    /// Expanded or collapsed (ARIA's `aria-expanded`), for a button that
    /// opens something: `Some(true)` while what it opens is shown. `None`
    /// (the default): it opens nothing, and screen readers say neither.
    pub expanded: Prop<Option<bool>>,
    /// Opens a popup (ARIA's `aria-haspopup`): a menu or a popover the app
    /// shows itself, whose being open `expanded` says. Without it, an
    /// `expanded` button is a disclosure that shows its content in place.
    #[prop(default)]
    pub has_popup: Prop<bool>,
    /// What screen readers say, when its content is not enough (an icon).
    pub accessibility_label: Prop<Option<SharedString>>,
    /// What activating the button does, for screen readers, as a view's
    /// `accessibilityHint`.
    pub accessibility_hint: Prop<Option<SharedString>>,
    /// What it is for screen readers (default `"button"`: a link, a tab, a
    /// menu item, ...).
    pub role: Prop<Option<AccessibilityRole>>,
    /// The app's state for screen readers, as a view's
    /// `accessibilityState`: a toggle button's `pressed`, a radio's
    /// `checked`. `selected`, `busy` and `hasPopup` are on when either the
    /// prop or this says so; `expanded` given as a prop wins over this.
    #[prop(default)]
    pub accessibility_state: Prop<AccessibilityState>,
    /// How far outside its bounds presses still count, as a view's
    /// `hitSlop`: one number for every side, or the sides named (each left
    /// out 0). A small target (an icon) takes presses a finger lands near
    /// it, with no change to its layout or look.
    #[prop(default)]
    pub hit_slop: Prop<EdgeInsets>,
    /// The content.
    pub children: Prop<Children>,
}

/// The events of a [`Button`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum ButtonEvent {
    /// The button was pressed.
    Press,
    /// A press went down on it (for the app's own press feedback).
    PressDown,
    /// The press ended: released, moved away or cancelled.
    PressUp,
}

/// A press target that owns its behavior (presses, the disabled, selected,
/// busy and expanded states, its role for screen readers) and leaves its look to the
/// app: no colors, sizes or label of its own. The app's `class` and `style`
/// style it, its states with `active:`, `hover:`, `focus-visible:` (the
/// keyboard's ring), `selected:` and `disabled:` classes or `activeStyle`,
/// `hoverStyle`, `focusVisibleStyle`, `selectedStyle` and `disabledStyle`,
/// and its children are its content: a string among them
/// (`<Button>Save</Button>`) shows as a text, in the button's color.
/// `hitSlop` widens where presses count past its bounds, as a view's does.
/// In a `Toolbar` (or a `ToggleGroup`), it is one of the toolbar's items:
/// a stop of the keyboard focus only while it is the item Tab enters the
/// toolbar at, disabled with the toolbar too.
#[component]
pub fn Button(props: ButtonProps, cx: Scope<ButtonEvent>) -> impl IntoElement {
    let (view, disabled) = bar_item(view(), None, props.disabled);
    view.disabled(disabled)
        .role(move || props.role.get().unwrap_or(AccessibilityRole::Button))
        .optional_label(props.accessibility_label)
        .optional_hint(props.accessibility_hint)
        // The app's own state (a toggle button's `pressed`, a radio's
        // `checked`) is kept beside the props': binding the props' alone
        // dropped it whenever one of them changed.
        .accessibility_state(move || {
            let app = props.accessibility_state.get();
            AccessibilityState {
                selected: props.selected.get() || app.selected,
                busy: props.busy.get() || app.busy,
                expanded: props.expanded.get().or(app.expanded),
                has_popup: props.has_popup.get() || app.has_popup,
                ..app
            }
        })
        .selected_style(props.selected_style)
        .hit_slop(props.hit_slop)
        .on_press(move |_: &()| cx.emit(ButtonEvent::Press))
        .on_press_down(move |_: &()| cx.emit(ButtonEvent::PressDown))
        .on_press_up(move |_: &()| cx.emit(ButtonEvent::PressUp))
        // A string (`<Button>Apply</Button>`) goes in a text, where it
        // shows; anything else (a `Text`, an icon) as it is.
        .children_each(props.children, |child, _| {
            if child.__is_string() {
                text("").child(child).into_element()
            } else {
                child.into_element()
            }
        })
}
