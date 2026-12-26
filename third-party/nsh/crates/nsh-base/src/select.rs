//! `Select`: one value chosen from a list of items, with no look of its
//! own.
//!
//! The app's `trigger` opens the list (`listbox.rs`, which `Combobox`
//! shares): a popup anchored to the trigger on the desktops, a sheet at the
//! bottom on touch screens, or the one `presentation` picks on any device.
//! The select owns the behavior `gpui-base`'s
//! thin `Select` root leaves to `gpui-component`'s styled
//! `SearchableList` (`docs/dev/api-naming.md`): the value (controlled or
//! not), the open state (`Menu`'s: `OpenState`, `onOpenChange` with its
//! reason, `onOpen` / `onClose` / `onCancel`), the keyboard, typeahead,
//! search, sections and accessibility.
//!
//! - **The trigger** is the combobox for screen readers (expanded while
//!   open, its value the chosen item's title, `accessibilityLabel` its
//!   name) and a stop of the keyboard focus unless `disabled`. A press
//!   toggles the list; while it has the keyboard focus (the desktops),
//!   Down, Up, Return and Space open it, and letters and digits choose by
//!   typeahead without opening it, as a native select does.
//! - **The list** on the desktops opens with the chosen item over the
//!   trigger on macOS (the system's pop-up button) and below the trigger
//!   elsewhere (the drop-down lists of Windows and Linux).
//! - **Opening** highlights the chosen item; with none, Down (Return,
//!   Space) highlights the first enabled item, Up the last, and a press
//!   nothing until a key or the pointer moves it. The highlighted item is
//!   revealed.
//! - **The search** (`searchable`) is the field's own query, each opening
//!   starting from `defaultQuery` (else empty), or the app's when it sets
//!   `query`; `onQueryChange({ query })` reports what the user typed in
//!   the field, as `Combobox`'s does, so the app can mark the match in its
//!   rows or clear the query itself.
//! - **While open** the keys move the highlight (`Listbox::bind_keys`),
//!   Return chooses it, and Escape, the back button, a press outside or on
//!   the backdrop close it (`onCancel`, then `onOpenChange(false, …)`).
//!   Choosing closes it with `"select"` and reports `onChange` when the
//!   value changes (choosing the chosen item again only closes it: `onChange`
//!   observes changes, as `gpui-kit`'s guides say). Tab or Shift+Tab while
//!   it is open (on the trigger or in the search field) closes it with
//!   `"focus"` and the focus moves on as the key moves it (a binding that
//!   passes the key through, as ARIA's combobox does): a key, not the focus
//!   leaving, so a press on the list (a window of its own on macOS) never
//!   closes it before it chooses. Once closed (but by a press outside,
//!   which goes on to what is under the pointer, or by Tab), the keyboard
//!   focus returns to the trigger on the desktops.
//!
//! Typeahead binds one key per character, `a`–`z` (with Shift too) and
//! `0`–`9`: the letters and digits of a US layout, without input methods.
//! While a string is being typed, Space goes on it rather than opening or
//! choosing (`listbox::bind_typeahead`).

use std::rc::Rc;

use nsh_core::{
    element::{
        InputPartStyle, JsHost, JsIn, JsKind, JsOwned, PropError, Style, TextPartStyle, TsTypes,
    },
    keymap::When,
    prelude::*,
};

use crate::{
    MenuPresentation,
    listbox::{self, Hooks, Listbox, Move, Parts, Query, Shown},
    popup::{DropdownFrame, OpenChangeReason, OpenState, PopupPlatform},
    terminal::{
        CLEAR, Tone, cell_height, is_terminal, mark_slot, tone_color, trigger_marks,
        trigger_marks_width,
    },
};

/// An item of a [`Select`]'s or a `Combobox`'s list.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct SelectItem {
    /// What choosing it sets the value to (`value`, `onChange`): unique
    /// among the items.
    pub value: SharedString,
    /// Its title: what its row shows (unless `renderItem` draws it), what
    /// screen readers say, what search and typeahead match, and the
    /// trigger's value for screen readers while it is chosen.
    pub title: SharedString,
    /// More words search matches besides the title (`CommandItem::keywords`):
    /// synonyms, an English name for a translated title.
    #[prop(default)]
    pub keywords: Vec<SharedString>,
    /// It cannot be chosen: the keys pass over it, presses do nothing,
    /// `disabled:` styles apply and screen readers say it is dimmed.
    #[prop(default)]
    pub disabled: bool,
    /// Its section: adjacent items of one group show under a header with
    /// this title (`renderGroup` draws it otherwise).
    #[prop(skip_none)]
    pub group: Option<SharedString>,
}

impl SelectItem {
    /// An item of `value`, titled `title`.
    pub fn new(value: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            value: value.into(),
            title: title.into(),
            ..Self::default()
        }
    }

    /// More words search matches ([`SelectItem::keywords`]).
    pub fn keywords<I, S>(mut self, keywords: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<SharedString>,
    {
        self.keywords.extend(keywords.into_iter().map(Into::into));
        self
    }

    /// Whether it cannot be chosen ([`SelectItem::disabled`]).
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Its section ([`SelectItem::group`]).
    pub fn group(mut self, group: impl Into<SharedString>) -> Self {
        self.group = Some(group.into());
        self
    }
}

/// An item's row as `renderItem` draws it: what the item is, never its
/// state, so the drawing is made once per item and keeps its views while
/// the highlight moves and the value changes. The states are the row's
/// (`focus:` while highlighted, `selected:` while chosen, `disabled:`;
/// with `group` in `itemClass`, its content's `group-focus:`,
/// `group-selected:`, `group-disabled:`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct SelectEntry {
    /// The item's `value`.
    pub value: SharedString,
    /// The item's `title`.
    pub title: SharedString,
    /// The item's `disabled`.
    pub disabled: bool,
    /// Its index among the `items`.
    pub index: u32,
    /// The item's `group`.
    #[prop(skip_none)]
    pub group: Option<SharedString>,
}

impl SelectEntry {
    /// What `renderItem` gets of `item`, at `index` among the items.
    pub(crate) fn of(item: &SelectItem, index: usize) -> Self {
        Self {
            value: item.value.clone(),
            title: item.title.clone(),
            disabled: item.disabled,
            index: index as u32,
            group: item.group.clone(),
        }
    }
}

/// A section's header as `renderGroup` draws it.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct SelectGroup {
    /// The section's `group`.
    pub title: SharedString,
}

/// A select's `value` prop (TS: `string | null`): left out, the select
/// keeps its own value; `null`, nothing is chosen; a string, the item of
/// that value is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SelectValue {
    /// Not set: the select keeps its own value (from `defaultValue`).
    #[default]
    Uncontrolled,
    /// Set by the app: the value of the chosen item, `None` for nothing.
    Controlled(Option<SharedString>),
}

impl From<Option<SharedString>> for SelectValue {
    fn from(value: Option<SharedString>) -> Self {
        Self::Controlled(value)
    }
}

impl From<SharedString> for SelectValue {
    fn from(value: SharedString) -> Self {
        Self::Controlled(Some(value))
    }
}

impl From<&'static str> for SelectValue {
    fn from(value: &'static str) -> Self {
        Self::Controlled(Some(value.into()))
    }
}

impl From<String> for SelectValue {
    fn from(value: String) -> Self {
        Self::Controlled(Some(value.into()))
    }
}

impl JsValue for SelectValue {
    fn ts_type(_types: &mut TsTypes) -> String {
        "string | null".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        match value.kind() {
            JsKind::Undefined => Ok(Self::Uncontrolled),
            JsKind::Null => Ok(Self::Controlled(None)),
            _ => value
                .as_string()
                .map(|s| Self::Controlled(Some(s.into())))
                .ok_or_else(|| value.expected("a string or null")),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match self {
            Self::Uncontrolled => Ok(JsOwned::new(host, host.undefined())),
            Self::Controlled(value) => value.to_js(host),
        }
    }
}

/// The props of [`Select`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct SelectProps {
    /// The items, in order.
    #[prop(default)]
    pub items: Prop<Vec<SelectItem>>,
    /// The chosen item's `value` (controlled), `null` for none: the app
    /// owns it and sets it in `onChange`. Without it the select keeps its
    /// own value.
    #[prop(default)]
    pub value: Prop<SelectValue>,
    /// The value at first, while `value` is not set.
    pub default_value: Prop<Option<SharedString>>,
    /// Open (controlled): the app owns the value and changes it in
    /// `onOpenChange`. Without it the select keeps its own state.
    pub open: Prop<Option<bool>>,
    /// Open at first, while `open` is not set.
    #[prop(default)]
    pub default_open: Prop<bool>,
    /// What the trigger says while no item is chosen (`gpui-component`'s
    /// `placeholder`): the app's words ("Choose a country"). A terminal's
    /// trigger shows it, muted, where the app gives no `trigger`; screen
    /// readers hear it as the trigger's value then.
    pub placeholder: Prop<Option<SharedString>>,
    /// A search field above the items filters them by title and keywords
    /// (ignoring case); `empty` shows while none matches.
    #[prop(default)]
    pub searchable: Prop<bool>,
    /// The search field's placeholder.
    pub search_placeholder: Prop<Option<SharedString>>,
    /// What screen readers call the search field (the app's words: what
    /// it searches); a placeholder is a hint, not its name.
    pub search_accessibility_label: Prop<Option<SharedString>>,
    /// The id UI tests find the search field by (TS `searchTestID`, as
    /// `testID` names the select's own view).
    #[prop(rename = "searchTestID")]
    pub search_test_id: Prop<Option<SharedString>>,
    /// The query (controlled), with `searchable`: what the user typed in
    /// the search field, which filters the items. The app owns it and sets
    /// the one `onQueryChange` reports. Without it the field keeps its own.
    pub query: Prop<Option<SharedString>>,
    /// The query each opening starts with, while `query` is not set.
    pub default_query: Prop<Option<SharedString>>,
    /// A clear button while an item is chosen (`gpui-component`'s
    /// `cleanable`): a press clears the value, reported by
    /// `onChange(null)`, and leaves the list closed.
    #[prop(default)]
    pub cleanable: Prop<bool>,
    /// It does not open: no presses, no keyboard focus, `disabled:` styles
    /// apply to the select and its parts, and screen readers say it is dimmed.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// What screen readers call it: what the choice is about.
    pub accessibility_label: Prop<Option<SharedString>>,
    /// The element whose text describes it for screen readers (its error
    /// or help line), read on the trigger after its name each time it is
    /// focused, as a view's `accessibilityDescribedBy`.
    pub accessibility_described_by: Prop<Option<nsh_core::element::ElementTarget>>,
    /// How the list presents itself: `"auto"` (default, a popup at the
    /// trigger on the desktops, a sheet at the bottom on phones and
    /// tablets), `"popover"` (always a popup at the trigger) or `"sheet"`
    /// (always a sheet at the bottom over a backdrop), as `Menu`'s
    /// `presentation`. A change while it is open or on its way out applies
    /// at its next opening.
    #[prop(default)]
    pub presentation: Prop<MenuPresentation>,
    /// As a popup: the side of the trigger the list goes on (default
    /// `"bottom"`); the other side when only that one has room.
    #[prop(default)]
    pub placement: Prop<Placement>,
    /// As a popup: how it lines up with the trigger (default `"start"`).
    #[prop(default = Align::Start)]
    pub align: Prop<Align>,
    /// As a popup: the gap between the trigger and the list.
    #[prop(default)]
    pub offset: Prop<Points>,
    /// As a popup: the distance it keeps from the edges of the safe area.
    #[prop(default)]
    pub margin: Prop<Points>,
    /// Desktops, as a popup: the list opens with the chosen item's row
    /// over the trigger, the rows before it above (`true`), or on the
    /// `placement` side of the trigger (`false`). Left out, the platform's
    /// way: over the trigger on macOS, as its pop-up buttons open; on the
    /// side elsewhere, as Windows', Linux's and browsers' drop-down lists
    /// do. With nothing chosen it opens on the side; a terminal's list
    /// always does.
    pub cover: Prop<Option<bool>>,
    /// The classes of the popup (at least as wide as the trigger, never
    /// taller than the room beside it) or of the sheet the list is in.
    pub popup_class: Prop<Option<SharedString>>,
    /// The inline style of the popup or sheet, over its classes.
    #[prop(default)]
    pub popup_style: Prop<Style>,
    /// The popup's macOS-only view props, as a view's `macos={{…}}` (a
    /// sheet's panel's too):
    /// `backdrop` gives it a material, `{ material: "menu", blending:
    /// "behindWindow" }` the system's menu material. The popup is a window
    /// of its own, so `behindWindow` shows what is behind that window; give
    /// the popup a translucent background, or none, for it to show.
    #[prop(default)]
    pub popup_macos: Prop<MacOsViewProps>,
    /// The popup's Windows-only view props, as a view's `windows={{…}}` (a
    /// sheet's panel's too):
    /// `backdrop` gives it the system's blur of what is behind it on
    /// Windows 11 and later, as a flyout's Acrylic, under a translucent
    /// popup background.
    #[prop(default)]
    pub popup_windows: Prop<WindowsViewProps>,
    /// As a popup: classes the popup has in its first frame, which its
    /// `transition` classes animate from (Tailwind's `starting:`, CSS's
    /// `@starting-style`): its entrance. A state's classes apply over
    /// `popupClass` and `popupStyle`, as a state's styles do. A sheet
    /// comes in with its own motion.
    pub popup_starting_class: Prop<Option<SharedString>>,
    /// As a popup: the inline style of the popup in its first frame, over
    /// `popupStyle`.
    #[prop(default)]
    pub popup_starting_style: Prop<Style>,
    /// As a popup: classes the popup has while it goes: it stays, taking no
    /// presses, until the transitions it has then ran (`onClose` after),
    /// so they run its exit.
    pub popup_ending_class: Prop<Option<SharedString>>,
    /// As a popup: the inline style of the popup while it goes, over
    /// `popupStyle`.
    #[prop(default)]
    pub popup_ending_style: Prop<Style>,
    /// As a sheet: the classes of the backdrop behind the sheet
    /// (pressing it closes the list).
    pub backdrop_class: Prop<Option<SharedString>>,
    /// The inline style of the backdrop, over its classes.
    #[prop(default)]
    pub backdrop_style: Prop<Style>,
    /// The classes of the list, the scroll view of the rows.
    pub list_class: Prop<Option<SharedString>>,
    /// The inline style of the list, over its classes.
    #[prop(default)]
    pub list_style: Prop<Style>,
    /// The classes of each item's row: `focus:` while highlighted (the keys
    /// or the pointer are on it), `selected:` while chosen, `disabled:`
    /// while it cannot be; with `group`, its content follows them
    /// (`group-focus:`, `group-selected:`, `group-disabled:`).
    pub item_class: Prop<Option<SharedString>>,
    /// The inline style of each item's row, over its classes: its text
    /// styles too (`color`, `fontSize`), which its title inherits.
    #[prop(default)]
    pub item_style: Prop<TextPartStyle>,
    /// The classes of each section's header.
    pub group_class: Prop<Option<SharedString>>,
    /// The inline style of each section's header, over its classes.
    #[prop(default)]
    pub group_style: Prop<Style>,
    /// The classes of the search field.
    pub search_class: Prop<Option<SharedString>>,
    /// The inline style of the search field, over its classes: its text
    /// styles too (`color`, `fontSize`, `placeholderColor`).
    #[prop(default)]
    pub search_style: Prop<InputPartStyle>,
    /// The classes of the clear button (with `cleanable`, while an item is
    /// chosen); `disabled:` with the select. It comes after the trigger,
    /// which it is not part of: the app places it, over the trigger's end
    /// (`absolute`) or beside it.
    pub clear_button_class: Prop<Option<SharedString>>,
    /// The inline style of the clear button, over its classes.
    #[prop(default)]
    pub clear_button_style: Prop<Style>,
    /// The content of the clear button: a cross, an icon.
    pub clear_button: Prop<Option<Slot>>,
    /// What screen readers call the clear button (the app's words).
    pub clear_button_accessibility_label: Prop<Option<SharedString>>,
    /// What opens the list when pressed: the app's element, which the
    /// list is placed against. It is the combobox screen readers hear:
    /// the select sets its role, label, value, `expanded`, `hasPopup` and
    /// `disabled`, and the states the app gives the element itself stay
    /// (`invalid` for a select the app's checks reject, `busy`).
    pub trigger: Prop<Option<Slot>>,
    /// What the popup (the sheet on touch screens) shows above the search
    /// field and the rows: a title. It stays in place while the rows scroll,
    /// and its element is the app's, styled by its own classes. The keyboard
    /// stays with the list (Tab closes it), so it holds no controls.
    pub header: Prop<Option<Slot>>,
    /// What the list shows while no item does (a search that matches
    /// nothing, no items).
    pub empty: Prop<Option<Slot>>,
    /// An item's row drawn by the app from what the item is, never its
    /// state (the row's classes are), once per item in view; without it a
    /// row shows the item's title.
    pub render_item: Prop<Option<Renderer<SelectEntry>>>,
    /// A section's header drawn by the app; without it a header shows its
    /// title.
    pub render_group: Prop<Option<Renderer<SelectGroup>>>,
}

/// The events of a [`Select`].
#[derive(Debug, Clone, PartialEq, Event)]
#[non_exhaustive]
pub enum SelectEvent {
    /// The user chose another item (a press, Return or Space, typeahead on
    /// the trigger): its value; `null` when the clear button cleared it.
    /// Set `value` to follow it.
    #[args(value)]
    Change(Option<SharedString>),
    /// The user typed in the search field: the query. Set `query` to
    /// follow it.
    #[args(query)]
    QueryChange(SharedString),
    /// The list opened or closed (by the trigger or its keys, a choice, a
    /// press outside or on the backdrop, Escape or back), with why: set
    /// `open` to follow it.
    #[args(open, reason)]
    OpenChange(bool, OpenChangeReason),
    /// The list is shown (a sheet once it came in).
    Open,
    /// The list is gone (a sheet once it went; also when the app closed
    /// it).
    Close,
    /// The user tried to close the list without choosing (Escape or back,
    /// a press outside or on the backdrop).
    Cancel,
    /// As a popup: the popup was placed: the side it went on (the other
    /// side of `placement` when only that one had room), its frame in the
    /// root view and the room on that side.
    #[args(placement, bounds, available)]
    Position(Placement, Bounds<Points>, Size<Points>),
}

/// The value, the app's when it sets one, else the select's own.
#[derive(Clone, Copy)]
struct ValueState {
    controlled: Prop<SelectValue>,
    own: Signal<Option<SharedString>>,
}

impl ValueState {
    fn new(value: Prop<SelectValue>, default_value: Prop<Option<SharedString>>) -> Self {
        Self {
            controlled: value,
            own: signal(default_value.get_untracked()),
        }
    }

    /// The chosen value (tracked).
    fn get(self) -> Option<SharedString> {
        match self.controlled.get() {
            SelectValue::Uncontrolled => self.own.get(),
            SelectValue::Controlled(value) => value,
        }
    }

    fn get_untracked(self) -> Option<SharedString> {
        match self.controlled.get_untracked() {
            SelectValue::Uncontrolled => self.own.get_untracked(),
            SelectValue::Controlled(value) => value,
        }
    }

    /// The user chose `value` (`None`: cleared it): its own value follows
    /// when the app does not control it; whether it is a change to report.
    fn choose(self, value: Option<SharedString>) -> bool {
        if self.get_untracked() == value {
            return false;
        }
        if self.controlled.get_untracked() == SelectValue::Uncontrolled {
            self.own.set(value);
        }
        true
    }
}

/// What asked for the list to open, which says what it highlights when
/// no item is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opening {
    /// A press (or the app): nothing.
    Press,
    /// Down, Return or Space: the first enabled item.
    Down,
    /// Up: the last.
    Up,
}

/// One value chosen from a list of items (`items`: a value and a title
/// each, optionally disabled or in a section): the app's `trigger` opens
/// the list, as a popup at the trigger on the desktops (at least as wide,
/// never taller than the room beside it) and as a sheet at the bottom on
/// phones and tablets (`presentation` picks one on any device). The keys move the highlight (Up, Down, Home, End,
/// Page Up and Down; letters and digits by typeahead), Return, Space or a
/// press choose, Escape, back and a press outside close it; with
/// `searchable` a field above the items filters them, with `cleanable` a
/// button after the trigger clears the value; `header` shows above the
/// search field and the items. The value is `value` and
/// `onChange` (or the select's own, from `defaultValue`), the open state
/// `open` and `onOpenChange` (or its own), the search's query `query` and
/// `onQueryChange` (or the field's own, from `defaultQuery`). It looks like
/// nothing: the app styles the trigger, the popup (`popupClass`), the list
/// (`listClass`), the rows (`itemClass`, with `focus:` for the highlighted
/// row and `selected:` for the chosen one) and the headers (`groupClass`),
/// or draws them (`renderItem`, `renderGroup`).
///
/// In a terminal the trigger is one row: the app's `trigger` content, or
/// without one the chosen title (titles, comma separated) or, while nothing
/// is chosen, the app's `placeholder`, muted; `▾` on the Cell before the
/// last of its band (the last blank, as the first) and, with `cleanable`,
/// a `×` three Cells before it that clears the value, in place of
/// `clearButton`, each mark the middle of a slot three Cells wide that a
/// press anywhere on takes ([`crate::terminal`]'s `trigger_marks` and
/// `mark_slot`: muted, in the accent while focused, open or under the
/// pointer). The trigger is as wide as the select (the app's `trigger`
/// too: a width the app gives the select reaches its band), and the app's
/// `trigger` leaves those Cells free (three, six with the `×`). The list's
/// rows are the items' titles from the
/// row's start, with `✓` at the row's end while chosen, one full-width row
/// each, which the terminal marks
/// while highlighted (no `renderItem`, `renderGroup` or row classes there)
/// ([`crate::terminal`]).
#[component]
pub fn Select(props: SelectProps, cx: Scope<SelectEvent>) -> impl IntoElement {
    let open = OpenState::new(props.open, props.default_open);
    // A disabled select never shows its list, even with `defaultOpen` or a
    // controlled `open = true`.
    let shown = move || open.get() && !props.disabled.get();
    let shown_untracked = move || open.get_untracked() && !props.disabled.get_untracked();
    let value = ValueState::new(props.value, props.default_value);
    let current = computed(move || value.get());
    let lb = Listbox::new(
        props.items,
        props.searchable,
        Prop::new(true),
        Query {
            controlled: props.query,
            default: props.default_query,
        },
    );
    // The app's element in the slot (or the view around what a Rust parent
    // fills it with): the combobox, what takes the keyboard, and what the
    // list is placed against.
    let anchor = element_ref();
    // Opened by a pointer, the list gives the keyboard focus back where it
    // was as it closes, not to the trigger (`back`).
    crate::popup::note_focus_origin(shown, anchor);
    // Its width, once it is laid out.
    let width = signal(None::<Points>);
    let focused = signal(false);
    // Turning disabled closes an uncontrolled list (so re-enabling later
    // does not reopen it) and drops any keyboard focus on the trigger.
    effect(move || {
        if props.disabled.get() {
            untracked(|| {
                open.reset_own();
                if focused.get_untracked() {
                    focused.set(false);
                    anchor.blur();
                }
            });
        }
    });
    let opening = stored(Opening::Press);
    let change: Rc<dyn Fn(bool, OpenChangeReason)> = Rc::new(move |next, reason| {
        if props.disabled.get_untracked() {
            return;
        }
        if open.get_untracked() == next {
            return;
        }
        // Reported before the state follows: `onOpen` / `onClose` come
        // after it (as `Menu`'s order says: `onCancel`, `onOpenChange`,
        // then the lifecycle), in this same turn while the popup has no
        // looks for its states. The reason a close keeps says where the
        // keyboard goes (`back`).
        open.request_for(next, reason, || {
            cx.emit(SelectEvent::OpenChange(next, reason))
        });
    });
    // The value of item `item`, if it can be chosen.
    let choosable = move |item: usize| {
        props.items.with_untracked(|items| {
            items
                .get(item)
                .filter(|i| !i.disabled)
                .map(|i| i.value.clone())
        })
    };
    let choose: Rc<dyn Fn(usize)> = {
        let change = change.clone();
        Rc::new(move |item| {
            if props.disabled.get_untracked() {
                return;
            }
            let Some(next) = choosable(item) else {
                return;
            };
            if value.choose(Some(next.clone())) {
                cx.emit(SelectEvent::Change(Some(next)));
            }
            change(false, OpenChangeReason::Select);
        })
    };
    let dismiss: Rc<dyn Fn(OpenChangeReason)> = {
        let change = change.clone();
        Rc::new(move |reason| {
            cx.emit(SelectEvent::Cancel);
            change(false, reason);
        })
    };

    // Each opening starts on the chosen item, else as it was asked for.
    let was = stored(false);
    effect(move || {
        let now = shown();
        if was.replace(now) == now {
            return;
        }
        untracked(|| {
            if !now {
                lb.closed();
                return;
            }
            let how = opening.replace(Opening::Press);
            let chosen = value.get_untracked();
            lb.opened(|shown: &Shown, items: &[SelectItem]| {
                let chosen = chosen.and_then(|v| {
                    items
                        .iter()
                        .position(|i| i.value == v && !i.disabled)
                        .filter(|&i| shown.row_of(i).is_some())
                });
                chosen.or_else(|| match how {
                    Opening::Press => None,
                    Opening::Down => shown.step(None, Move::First),
                    Opening::Up => shown.step(None, Move::Last),
                })
            });
        });
    });
    lb.bind_keys(shown, choose.clone());

    // The trigger's keys while it has the keyboard focus and the list is
    // closed: open it.
    {
        let change = change.clone();
        effect(move || {
            if !focused.get() || shown() || props.disabled.get() {
                return;
            }
            let keys = [
                ("down", Opening::Down),
                ("up", Opening::Up),
                ("enter", Opening::Down),
                ("space", Opening::Down),
            ];
            for (key, how) in keys {
                let change = change.clone();
                on_key_with(
                    key,
                    KeyOptions {
                        when: When::NotEditing,
                        repeat: false,
                        for_focus: true,
                        ..Default::default()
                    },
                    move |_| {
                        opening.replace(how);
                        change(true, OpenChangeReason::TriggerPress);
                    },
                );
            }
        });
    }
    // Typeahead: on the focused trigger it chooses, in the open list
    // without a search field it highlights. One binding for both, so
    // opening and closing the list binds nothing again.
    listbox::bind_typeahead(
        move || {
            if shown() {
                !props.searchable.get()
            } else {
                focused.get() && !props.disabled.get()
            }
        },
        Rc::new(move |c| {
            if props.disabled.get_untracked() {
                return;
            }
            if shown_untracked() {
                lb.type_ahead(c);
                return;
            }
            let from = value.get_untracked().and_then(|v| {
                props
                    .items
                    .with_untracked(|items| items.iter().position(|i| i.value == v))
            });
            let Some(next) = lb.typed(c, from).and_then(choosable) else {
                return;
            };
            if value.choose(Some(next.clone())) {
                cx.emit(SelectEvent::Change(Some(next)));
            }
        }),
    );

    let hooks = Hooks {
        open: Rc::new(shown),
        selected: Rc::new(move |v| current.with(|c| c.as_ref() == Some(v))),
        choose,
        query_changed: Rc::new(move |query: &str| {
            cx.emit(SelectEvent::QueryChange(query.to_owned().into()));
        }),
        dismiss,
        shown: Rc::new(move |shown| {
            if shown {
                cx.emit(SelectEvent::Open);
                return;
            }
            cx.emit(SelectEvent::Close);
        }),
        // The keyboard goes back to the trigger, unless a press outside,
        // Tab, disabling the select or the app's `onChange` took it
        // somewhere else.
        back: Rc::new(move |popup| {
            let reason = open.take_closed_by();
            if !props.disabled.get_untracked()
                && !matches!(
                    reason,
                    Some(OpenChangeReason::PressOutside | OpenChangeReason::Focus)
                )
            {
                anchor.focus_back(popup);
            }
        }),
        position: Rc::new(move |p: &OverlayPosition| {
            cx.emit(SelectEvent::Position(p.placement, p.bounds, p.available));
        }),
    };
    let parts = Parts {
        frame: DropdownFrame {
            presentation: props.presentation,
            placement: props.placement,
            align: props.align,
            offset: props.offset,
            margin: props.margin,
            popup_class: props.popup_class,
            popup_style: props.popup_style,
            popup_starting_class: props.popup_starting_class,
            popup_starting_style: props.popup_starting_style,
            popup_ending_class: props.popup_ending_class,
            popup_ending_style: props.popup_ending_style,
            backdrop_class: props.backdrop_class,
            backdrop_style: props.backdrop_style,
            platform: PopupPlatform {
                macos: props.popup_macos,
                windows: props.popup_windows,
            },
        },
        list_class: props.list_class,
        list_style: props.list_style,
        item_class: props.item_class,
        item_style: props.item_style,
        group_class: props.group_class,
        group_style: props.group_style,
        header: props.header,
        search: Some(listbox::SearchField {
            class: props.search_class,
            style: props.search_style,
            placeholder: props.search_placeholder,
            accessibility_label: props.search_accessibility_label,
            test_id: props.search_test_id,
        }),
        render_item: props.render_item,
        render_group: props.render_group,
        empty: props.empty,
        loading: Prop::new(false),
        footer: None,
        // Unless the app says otherwise (`cover`), on macOS the list opens
        // with the chosen item over the trigger, as the system's pop-up
        // buttons do; elsewhere (Windows, Linux, browsers) it drops below
        // the trigger, as their own drop-down lists do. A terminal's list
        // always drops below; a touch screen's is a sheet.
        cover: (is_desktop() && !is_terminal()).then(|| {
            let cover = props.cover;
            crate::popup::Cover::new(move || {
                cover
                    .get()
                    .unwrap_or_else(|| os() == nsh_core::platform::Os::MacOs)
            })
        }),
    };
    // Tab past the trigger, or out of the list's search field, closes the
    // list and moves the focus on.
    {
        let change = change.clone();
        listbox::bind_tab_out(
            shown,
            Rc::new(move || change(false, OpenChangeReason::Focus)),
        );
    }
    let toggle = change;
    // What makes the trigger the select's: its role, states and value for
    // screen readers, the keyboard focus, its width for the list, and the
    // press that opens and closes the list. On the app's element in the
    // slot, or on the terminal's own trigger.
    macro_rules! bind_trigger {
        ($t:expr) => {{
            let toggle = toggle.clone();
            $t.element_ref(&anchor)
                .role(AccessibilityRole::Combobox)
                .optional_label(props.accessibility_label)
                .accessibility_described_by_target(props.accessibility_described_by)
                // While the list is open the trigger keeps the keyboard
                // focus: the highlighted row is its active descendant.
                .accessibility_active_descendant(
                    move || {
                        if shown() { lb.active_row() } else { None }
                    },
                )
                .accessibility_controls(move || shown().then_some(lb.listbox))
                .disabled(props.disabled)
                .focusable(move || !props.disabled.get())
                .accessibility_state(move || AccessibilityState {
                    expanded: Some(shown()),
                    has_popup: true,
                    disabled: props.disabled.get(),
                    ..AccessibilityState::default()
                })
                .accessibility_value(move || {
                    current
                        .with(|v| {
                            props
                                .items
                                .with(|items| listbox::selected_titles(items, v.as_slice()))
                        })
                        .or_else(|| {
                            props
                                .placeholder
                                .get()
                                .map(|text| nsh_core::AccessibilityValue {
                                    text: Some(std::sync::Arc::from(text.as_ref())),
                                    ..nsh_core::AccessibilityValue::default()
                                })
                        })
                })
                .on_layout(move |frame: &Bounds<Points>| width.set(Some(frame.size.width)))
                .on_focus(move || {
                    if props.disabled.get_untracked() {
                        anchor.blur();
                        return;
                    }
                    focused.set(true);
                })
                .on_blur(move || focused.set(false))
                .on_press(move || {
                    if props.disabled.get_untracked() {
                        return;
                    }
                    opening.replace(Opening::Press);
                    toggle(!shown_untracked(), OpenChangeReason::TriggerPress);
                })
        }};
    }
    let clear_press = move || {
        if props.disabled.get_untracked() {
            return;
        }
        if value.choose(None) {
            cx.emit(SelectEvent::Change(None));
        }
    };
    // The terminal's marks are lit while the trigger has the keys or its
    // list is open.
    let lit = move || !props.disabled.get() && (focused.get() || shown());
    let terminal = is_terminal();
    let trigger = match terminal {
        // The terminal's trigger, one row: the app's `trigger` (its
        // content: a status's dot, its words), else the chosen titles or
        // the placeholder (muted); then ` ▾`.
        true => {
            let titles = move || {
                current.with(|v| {
                    props.items.with(|items| {
                        listbox::selected_titles(items, v.as_slice()).and_then(|value| value.text)
                    })
                })
            };
            let chosen = computed(move || titles().is_some());
            // The content takes the select's width, so the marks are at
            // the end of a band as wide as the select, as on the desktops:
            // the app's band across it (its holder a box of its own, a
            // column the band stretches across), base's own text up to
            // the marks' box.
            let content = match untracked(|| props.trigger.with(Option::is_some)) {
                true => props.trigger.place(|t| t.flex_auto().min_w(px(0.0))),
                false => text(move || {
                    titles()
                        .or_else(|| {
                            props
                                .placeholder
                                .get()
                                .map(|p| std::sync::Arc::from(p.as_ref()))
                        })
                        .unwrap_or_default()
                })
                .style_when(
                    move || !chosen.get(),
                    |s| s.text_color(tone_color(Tone::Muted)),
                )
                .flex_auto()
                .min_w(px(0.0))
                .into_element(),
            };
            // The marks over the band's end (`trigger_marks`): the clear
            // `×` in it too, a press of its own that never opens the list.
            let clear = when(
                move || props.cleanable.get() && current.with(Option::is_some),
                move || {
                    mark_slot(
                        view()
                            .role(AccessibilityRole::Button)
                            .optional_label(props.clear_button_accessibility_label)
                            .disabled(props.disabled)
                            .on_press(clear_press),
                        CLEAR.trim_start(),
                        lit,
                    )
                },
            );
            let own = untracked(|| props.trigger.with(Option::is_none));
            bind_trigger!(view())
                .flex_row()
                .items_center()
                .child(content)
                // Base's own content leaves the marks their Cells, a box of
                // their width after it (a trigger with no fill takes no
                // padding in a terminal); the app's trigger leaves them in
                // its band.
                .when(own, |v| {
                    v.child(
                        view()
                            .w(trigger_marks_width(false))
                            .h(cell_height())
                            .flex_shrink_0()
                            .style_when(
                                move || props.cleanable.get() && current.with(Option::is_some),
                                |s| s.w(trigger_marks_width(true)),
                            ),
                    )
                })
                .child(trigger_marks(clear, lit, {
                    let toggle = toggle.clone();
                    move || {
                        if props.disabled.get_untracked() {
                            return;
                        }
                        opening.replace(Opening::Press);
                        toggle(!shown_untracked(), OpenChangeReason::TriggerPress);
                    }
                }))
                .into_element()
        }
        // Bound on the slot: in a TSX app they go to the app's element in
        // it (`docs/dev/components.md` "Named slots"), so its own
        // `active:`, `focus:` and `disabled:` classes follow the select.
        false => props.trigger.place(move |t| bind_trigger!(t)),
    };
    // A sibling of the trigger, so a press on it never opens the list; not
    // a stop of Tab (`gpui-component`'s `tab_stop(false)`). In a terminal
    // it is one of the trigger's marks, above.
    let clear = when(
        move || !terminal && props.cleanable.get() && current.with(Option::is_some),
        move || {
            view()
                .role(AccessibilityRole::Button)
                .optional_label(props.clear_button_accessibility_label)
                .focusable(false)
                .disabled(props.disabled)
                .on_press(clear_press)
                .app_class(props.clear_button_class)
                .inline_style(props.clear_button_style)
                .child(props.clear_button.place(|c| c))
        },
    );
    view()
        .disabled(props.disabled)
        .child(trigger)
        .child(clear)
        .child(listbox::present(lb, anchor, width, parts, hooks))
}
