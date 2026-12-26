//! `MenuButton`: content that opens the system's own menu when pressed.
//!
//! On iOS the content is covered by a native component
//! ([`MENU_BUTTON_COMPONENT`]): a transparent `UIButton` whose `UIMenu`
//! is its primary action, so a tap opens the menu natively, without
//! waiting for JS, and the system draws, places and animates it (Liquid
//! Glass on iOS 26). The menu is made from the mounted `items`, and a
//! chosen item comes back as the component's `select` event with the
//! app's id. On a desktop OS the content is a button whose press shows the
//! same items as the platform's context menu ([`popup_menu`]). On Android
//! the same native component is a system popup window anchored to the
//! content, laid out as Material 3's menus on every vendor's theme. On the
//! web it is that button with nothing to show: the app uses `Menu` there.

use nsh_core::{
    JsonValue,
    element::{
        NativeEvent,
        desktop::{MenuItem as DesktopMenuItem, popup_menu},
        native,
    },
    platform::{MENU_BUTTON_COMPONENT, Os},
    prelude::*,
};

use crate::roving::bar_item;

/// One item of a [`MenuButton`]'s menu: an action, a submenu (with
/// `items`), or a section shown in place (`items` with `inline`).
#[derive(Debug, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct MenuButtonItem {
    /// What identifies it in `onSelect`: the app's, unique in the menu,
    /// never its label. A submenu's or a section's is never reported.
    pub id: SharedString,
    /// What it shows and what VoiceOver says; a section's is its title
    /// (none when empty).
    pub label: SharedString,
    /// A second line under an action's label, in the system's secondary
    /// text (a setting's current value, what a command acts on): on iOS
    /// `UIMenuElement.subtitle`, on macOS 14.4 and later
    /// `NSMenuItem.subtitle`. Android, Windows, Linux, the web and earlier
    /// macOS show the label alone, as do a submenu's and a section's
    /// titles.
    #[prop(skip_none)]
    pub subtitle: Option<SharedString>,
    /// Its icon, an SF Symbol's name (`"gearshape"`), on iOS; the desktops
    /// show none.
    #[prop(skip_none)]
    pub icon: Option<SharedString>,
    /// Its icon as an SVG document, on Android, which has no symbol set of
    /// its own: drawn as a template (only its alpha counts) in the item's
    /// text color, before the label. iOS draws `icon` and ignores it; the
    /// desktops show neither.
    #[prop(skip_none)]
    pub svg: Option<SharedString>,
    /// A check mark: `Some` makes it a checkable item, checked or not; the
    /// app owns the value and changes it from `onSelect`.
    #[prop(skip_none)]
    pub checked: Option<bool>,
    /// It cannot be chosen (or opened): the system dims it.
    #[prop(default)]
    pub disabled: bool,
    /// It destroys or removes something: iOS draws it in red, Android in
    /// the theme's error color; the desktops show it as any item.
    #[prop(default)]
    pub destructive: bool,
    /// Choosing it closes the menu. With `false` the menu stays open on iOS
    /// 16 and later and on Android, and shows the `items` the choice gives
    /// it at once (checks turned on in a row); iOS 15, Mac Catalyst and the
    /// desktops close their menus on every choice.
    #[prop(default = true)]
    pub close_on_select: bool,
    /// The items under it, in order: with any, it is a submenu (or a
    /// section, with `inline`).
    #[prop(default)]
    pub items: Vec<MenuButtonItem>,
    /// With `items`, a section shown in place of a submenu: on iOS
    /// `UIMenuOptions.displayInline`, titled by its `label`; on the
    /// desktops its items between separators.
    #[prop(default)]
    pub inline: bool,
    /// With `items`, its own actions are one choice (a sort order, a
    /// repeat interval): the app checks one at a time with `checked`. On
    /// iOS `UIMenuOptions.singleSelection`, a check mark on the chosen one;
    /// on Android an exclusive checkable group, radio buttons; on the
    /// desktops check marks. Without it, `checked` items are independent
    /// checks. Its sections' and submenus' actions are not part of the
    /// choice: they set their own. A whole menu of one choice is an
    /// untitled section with it.
    #[prop(default)]
    pub single_selection: bool,
}

impl Default for MenuButtonItem {
    fn default() -> Self {
        Self {
            id: SharedString::default(),
            label: SharedString::default(),
            subtitle: None,
            icon: None,
            svg: None,
            checked: None,
            disabled: false,
            destructive: false,
            close_on_select: true,
            items: Vec::new(),
            inline: false,
            single_selection: false,
        }
    }
}

impl MenuButtonItem {
    /// An action of `id`, labelled `label`.
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            ..Self::default()
        }
    }

    /// A submenu labelled `label` holding `items`.
    pub fn submenu(
        label: impl Into<SharedString>,
        items: impl IntoIterator<Item = MenuButtonItem>,
    ) -> Self {
        Self {
            label: label.into(),
            items: items.into_iter().collect(),
            ..Self::default()
        }
    }

    /// A section of `items` shown in place, titled `label` (none when
    /// empty).
    pub fn section(
        label: impl Into<SharedString>,
        items: impl IntoIterator<Item = MenuButtonItem>,
    ) -> Self {
        Self {
            inline: true,
            ..Self::submenu(label, items)
        }
    }

    /// Whether its actions are one choice
    /// ([`MenuButtonItem::single_selection`]): for a submenu or a section.
    pub fn single_selection(mut self, single_selection: bool) -> Self {
        self.single_selection = single_selection;
        self
    }

    /// A second line under its label, on Apple platforms
    /// ([`MenuButtonItem::subtitle`]).
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// Its icon, an SF Symbol's name ([`MenuButtonItem::icon`]).
    pub fn icon(mut self, name: impl Into<SharedString>) -> Self {
        self.icon = Some(name.into());
        self
    }

    /// Its icon as an SVG document, for Android ([`MenuButtonItem::svg`]).
    pub fn svg(mut self, svg: impl Into<SharedString>) -> Self {
        self.svg = Some(svg.into());
        self
    }

    /// A check mark, checked or not ([`MenuButtonItem::checked`]).
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }

    /// Whether it cannot be chosen ([`MenuButtonItem::disabled`]).
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Whether it destroys or removes something
    /// ([`MenuButtonItem::destructive`]).
    pub fn destructive(mut self, destructive: bool) -> Self {
        self.destructive = destructive;
        self
    }

    /// Whether choosing it closes the menu
    /// ([`MenuButtonItem::close_on_select`]).
    pub fn close_on_select(mut self, close_on_select: bool) -> Self {
        self.close_on_select = close_on_select;
        self
    }
}

/// The props of [`MenuButton`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct MenuButtonProps {
    /// The menu's items, in order, top to bottom wherever the menu opens
    /// (on iOS 15, a menu opening upward lists them from the bottom). On iOS
    /// and Android new items change an open menu at once; on the desktops
    /// they are the next opening's.
    #[prop(default)]
    pub items: Prop<Vec<MenuButtonItem>>,
    /// The menu's title, above its items on iOS and Android (an account's
    /// address, a file's name); the desktops show none.
    pub title: Prop<Option<SharedString>>,
    /// It cannot be pressed and opens nothing; `disabled:` styles apply and
    /// screen readers say it is dimmed.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// What screen readers say for the button: on iOS the content is
    /// covered by the system's button, which only this names.
    pub accessibility_label: Prop<Option<SharedString>>,
    /// What activating the button does, for screen readers, as a view's
    /// `accessibilityHint`.
    pub accessibility_hint: Prop<Option<SharedString>>,
    /// The content: what the button shows, laid out by its `class` and
    /// `style` as a view's children.
    pub children: Prop<Children>,
}

/// The events of a [`MenuButton`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum MenuButtonEvent {
    /// The user chose an item: its `id`. The menu has closed, unless the
    /// item keeps it open ([`MenuButtonItem::close_on_select`]).
    #[args(id)]
    Select(SharedString),
}

/// Content that opens the system's own menu: on iOS a `UIMenu` (the
/// system's pull-down menu, Liquid Glass on iOS 26 and later), shown by a
/// tap, VoiceOver's activation or the keyboard's, with the system's
/// placement, motion, checks, single choices, submenus, sections and
/// destructive items; on Android the system's popup menu, anchored below
/// the content (at its end in the window's end half), shown by a tap or
/// TalkBack's activation; on a desktop OS the platform's context menu
/// (`Menu.popup`'s) at the pointer. The app gives the items as data
/// (`items`, each with an `id` of its own), hears the choice
/// (`onSelect({ id })`) and draws the content with its children, `class`
/// and `style`, which stay the app's on every platform. The system's menus show no app content: rows of the app's own
/// look are `Menu`'s. The web has no system menu for a view: there the
/// content shows and opens nothing, and the app uses `Menu`.
#[component]
pub fn MenuButton(props: MenuButtonProps, cx: Scope<MenuButtonEvent>) -> impl IntoElement {
    let (view, disabled) = bar_item(view(), None, props.disabled);
    let items = props.items;
    if matches!(os(), Os::Ios | Os::Android) {
        // The content is the app's; the system's button covers it and is
        // what touches, screen readers and the keyboard reach.
        return view
            .disabled(disabled)
            .child(props.children)
            .child(
                native(MENU_BUTTON_COMPONENT)
                    .absolute()
                    .inset_0()
                    .prop("items", move || items.with(|items| menu_json(items)))
                    .prop("title", move || {
                        props
                            .title
                            .get()
                            .map_or(JsonValue::Null, |t| JsonValue::from(t.as_ref()))
                    })
                    .prop("disabled", move || JsonValue::Bool(disabled.get()))
                    .prop("accessibilityLabel", move || {
                        props
                            .accessibility_label
                            .get()
                            .map_or(JsonValue::Null, |t| JsonValue::from(t.as_ref()))
                    })
                    .prop("accessibilityHint", move || {
                        props
                            .accessibility_hint
                            .get()
                            .map_or(JsonValue::Null, |t| JsonValue::from(t.as_ref()))
                    })
                    .on_native_event(move |event: &NativeEvent| {
                        if matches!(&*event.name, "select" | "selectOpen")
                            && let Some(id) = event.data.as_str()
                        {
                            cx.emit(MenuButtonEvent::Select(SharedString::from(id.to_owned())));
                        }
                    }),
            )
            .into_element();
    }
    view.disabled(disabled)
        .role(AccessibilityRole::Button)
        .optional_label(props.accessibility_label)
        .optional_hint(props.accessibility_hint)
        .on_press(move |_: &()| {
            if os().is_desktop() {
                let select = move |id: SharedString| cx.emit(MenuButtonEvent::Select(id));
                let menu = items.with_untracked(|items| desktop_items(items, select));
                // The answer only says it closed: the choice is the item's.
                drop(popup_menu(menu));
            }
        })
        .child(props.children)
        .into_element()
}

/// The items as the iOS and Android components read them (`MenuButton`'s,
/// and `ContextMenu`'s with `items`): `[{ id, label, subtitle?, icon?,
/// svg?, checked?, disabled?, destructive?, closeOnSelect?, items?,
/// inline?, singleSelection? }]`, `closeOnSelect` only when it is false.
/// They report a choice as `select`, or as `selectOpen` when the menu stays
/// open after it.
pub(crate) fn menu_json(items: &[MenuButtonItem]) -> JsonValue {
    items
        .iter()
        .map(|item| {
            let mut entry = serde_json::Map::new();
            entry.insert("id".into(), item.id.as_ref().into());
            entry.insert("label".into(), item.label.as_ref().into());
            if let Some(subtitle) = &item.subtitle {
                entry.insert("subtitle".into(), subtitle.as_ref().into());
            }
            if let Some(icon) = &item.icon {
                entry.insert("icon".into(), icon.as_ref().into());
            }
            if let Some(svg) = &item.svg {
                entry.insert("svg".into(), svg.as_ref().into());
            }
            if let Some(checked) = item.checked {
                entry.insert("checked".into(), checked.into());
            }
            if item.disabled {
                entry.insert("disabled".into(), true.into());
            }
            if item.destructive {
                entry.insert("destructive".into(), true.into());
            }
            if !item.close_on_select && item.items.is_empty() {
                entry.insert("closeOnSelect".into(), false.into());
            }
            if !item.items.is_empty() {
                entry.insert("items".into(), menu_json(&item.items));
                if item.inline {
                    entry.insert("inline".into(), true.into());
                }
                if item.single_selection {
                    entry.insert("singleSelection".into(), true.into());
                }
            }
            JsonValue::Object(entry)
        })
        .collect()
}

/// The items as the desktops' context menu: a section's items between
/// separators (never two in a row, none at either end), each action
/// reporting its id.
fn desktop_items(
    items: &[MenuButtonItem],
    select: impl Fn(SharedString) + Clone + 'static,
) -> Vec<DesktopMenuItem> {
    desktop_entries(items, select)
        .into_iter()
        .map(|entry| match entry {
            Entry::Item(item) => item,
            Entry::Separator => DesktopMenuItem::separator(),
        })
        .collect()
}

/// A desktop menu's item, or the line between two sections.
enum Entry {
    Item(DesktopMenuItem),
    Separator,
}

/// One level's entries, sections flattened between separators and the
/// separators trimmed.
fn desktop_entries(
    items: &[MenuButtonItem],
    select: impl Fn(SharedString) + Clone + 'static,
) -> Vec<Entry> {
    let mut entries = Vec::new();
    for item in items {
        if item.items.is_empty() {
            let id = item.id.clone();
            let select = select.clone();
            let mut action = DesktopMenuItem::new(item.label.to_string())
                .disabled(item.disabled)
                .on_select(move || select(id.clone()));
            if let Some(checked) = item.checked {
                action = action.checked(checked);
            }
            if let Some(subtitle) = &item.subtitle {
                action = action.subtitle(subtitle.to_string());
            }
            entries.push(Entry::Item(action));
        } else if item.inline {
            entries.push(Entry::Separator);
            entries.extend(desktop_entries(&item.items, select.clone()));
            entries.push(Entry::Separator);
        } else {
            let submenu = desktop_items(&item.items, select.clone());
            entries.push(Entry::Item(
                DesktopMenuItem::submenu(item.label.to_string(), submenu).disabled(item.disabled),
            ));
        }
    }
    let mut trimmed: Vec<Entry> = Vec::with_capacity(entries.len());
    for entry in entries {
        let separator = matches!(entry, Entry::Separator);
        if separator && !matches!(trimmed.last(), Some(Entry::Item(_))) {
            continue;
        }
        trimmed.push(entry);
    }
    if matches!(trimmed.last(), Some(Entry::Separator)) {
        trimmed.pop();
    }
    trimmed
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Entry, MenuButtonItem, desktop_entries, menu_json};

    #[test]
    fn items_reach_ios_with_sections_submenus_and_states() {
        let items = [
            MenuButtonItem::new("settings", "Settings").icon("gearshape"),
            MenuButtonItem::new("read", "Mark all as read").disabled(true),
            MenuButtonItem::submenu(
                "Language",
                [
                    MenuButtonItem::new("en", "English").checked(true),
                    MenuButtonItem::new("zh", "中文").checked(false),
                ],
            ),
            MenuButtonItem::section(
                "",
                [MenuButtonItem::new("delete", "Delete").destructive(true)],
            ),
        ];
        assert_eq!(
            menu_json(&items),
            json!([
                { "id": "settings", "label": "Settings", "icon": "gearshape" },
                { "id": "read", "label": "Mark all as read", "disabled": true },
                { "id": "", "label": "Language", "items": [
                    { "id": "en", "label": "English", "checked": true },
                    { "id": "zh", "label": "中文", "checked": false },
                ] },
                { "id": "", "label": "", "inline": true, "items": [
                    { "id": "delete", "label": "Delete", "destructive": true },
                ] },
            ])
        );
    }

    /// An item's SVG icon reaches the platforms beside its SF Symbol.
    #[test]
    fn an_svg_icon_reaches_the_platforms() {
        let svg = "<svg viewBox='0 0 24 24'><path d='M4 12h16'/></svg>";
        let items = [MenuButtonItem::new("copy", "Copy")
            .icon("doc.on.doc")
            .svg(svg)];
        assert_eq!(
            menu_json(&items),
            json!([{ "id": "copy", "label": "Copy", "icon": "doc.on.doc", "svg": svg }])
        );
    }

    /// An action's subtitle reaches the platforms, and an item without one
    /// says nothing of it.
    #[test]
    fn a_subtitle_reaches_the_platforms() {
        let items = [
            MenuButtonItem::new("model", "Model").subtitle("Fast"),
            MenuButtonItem::new("new", "New chat"),
        ];
        assert_eq!(
            menu_json(&items),
            json!([
                { "id": "model", "label": "Model", "subtitle": "Fast" },
                { "id": "new", "label": "New chat" },
            ])
        );
    }

    /// An action that keeps the menu open says so; one that closes it, and a
    /// submenu, which is never chosen, say nothing of it.
    #[test]
    fn an_action_that_keeps_the_menu_open_reaches_the_platforms() {
        let items = [
            MenuButtonItem::new("unread", "Unread")
                .checked(true)
                .close_on_select(false),
            MenuButtonItem::new("clear", "Clear"),
            MenuButtonItem::submenu("More", [MenuButtonItem::new("a", "A")]).close_on_select(false),
        ];
        assert_eq!(
            menu_json(&items),
            json!([
                { "id": "unread", "label": "Unread", "checked": true, "closeOnSelect": false },
                { "id": "clear", "label": "Clear" },
                { "id": "", "label": "More", "items": [{ "id": "a", "label": "A" }] },
            ])
        );
    }

    /// A submenu or a section whose actions are one choice says so; an
    /// action never does, and other menus stay checks.
    #[test]
    fn single_selection_reaches_the_platforms() {
        let items = [
            MenuButtonItem::section(
                "Sort by",
                [
                    MenuButtonItem::new("name", "Name").checked(true),
                    MenuButtonItem::new("date", "Date").checked(false),
                ],
            )
            .single_selection(true),
            MenuButtonItem::submenu(
                "Repeat",
                [
                    MenuButtonItem::new("daily", "Daily").checked(false),
                    MenuButtonItem::new("weekly", "Weekly").checked(true),
                ],
            )
            .single_selection(true),
            MenuButtonItem::new("alone", "Alone").single_selection(true),
        ];
        assert_eq!(
            menu_json(&items),
            json!([
                { "id": "", "label": "Sort by", "inline": true, "singleSelection": true, "items": [
                    { "id": "name", "label": "Name", "checked": true },
                    { "id": "date", "label": "Date", "checked": false },
                ] },
                { "id": "", "label": "Repeat", "singleSelection": true, "items": [
                    { "id": "daily", "label": "Daily", "checked": false },
                    { "id": "weekly", "label": "Weekly", "checked": true },
                ] },
                { "id": "alone", "label": "Alone" },
            ])
        );
    }

    /// Sections become items between separators on the desktops, with no
    /// separator at either end or two in a row.
    #[test]
    fn sections_are_separated_on_the_desktops() {
        let items = [
            MenuButtonItem::section("", [MenuButtonItem::new("a", "A")]),
            MenuButtonItem::section("", [MenuButtonItem::new("b", "B")]),
            MenuButtonItem::new("c", "C"),
            MenuButtonItem::section("Last", [MenuButtonItem::new("d", "D")]),
        ];
        let kinds: Vec<_> = desktop_entries(&items, |_| {})
            .iter()
            .map(|e| matches!(e, Entry::Separator))
            .collect();
        assert_eq!(kinds, [false, true, false, true, false, true, false]);
    }
}
