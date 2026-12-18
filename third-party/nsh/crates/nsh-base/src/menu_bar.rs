//! `MenuBar`: the application menu (`Menu.setApplicationMenu`) drawn as a
//! bar of menus, for a title bar of the app's own on Windows and Linux.
//!
//! It reads the menu the app set, completed with the standard menus as the
//! platform's own bar is (an Edit menu, Quit:
//! [`nsh_core::element::desktop::application_menu`]), so the app keeps one
//! menu for every desktop. A chosen item runs as the platform's menu runs
//! it: its role ([`nsh_core::element::desktop::perform_menu_role`]) or the
//! app's handler. On macOS, whose menu bar is the system's, and off the
//! desktops it draws nothing. Its parts are base `Menu`s, `MenuItem`s,
//! `Submenu`s and `MenuSeparator`s with no look of their own: the app
//! styles each part through its `…Class` props.

use nsh_core::{
    desktop::{MenuAction, MenuItem as DesktopMenuItem},
    element::{
        AnyElement,
        desktop::{application_menu, choose_application_menu_item},
        each,
    },
    platform::Os,
    prelude::*,
};

use crate::{
    menu::{menu, menu_item, menu_separator, submenu},
    toolbar::toolbar,
};

/// The props of [`MenuBar`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct MenuBarProps {
    /// The classes of each menu's title, the trigger in the bar; while
    /// its menu is open the title is expanded (`aria-expanded:` classes).
    pub title_class: Prop<Option<SharedString>>,
    /// The classes of the menus' popups (their submenus' too).
    pub popup_class: Prop<Option<SharedString>>,
    /// The classes of each row: an item (with its `hover:` and `focus:`
    /// classes under the pointer and the keyboard, `checked:` while
    /// checked, `disabled:` when it cannot be chosen), or a submenu's
    /// trigger.
    pub item_class: Prop<Option<SharedString>>,
    /// The classes of a row's trailing text: its shortcut (`Ctrl+C`), or a
    /// submenu's `›`.
    pub shortcut_class: Prop<Option<SharedString>>,
    /// The classes of the check mark (`✓`) before a checked item's label;
    /// it takes room on every checkable item, shown while checked.
    pub check_class: Prop<Option<SharedString>>,
    /// The classes of the lines between groups of items.
    pub separator_class: Prop<Option<SharedString>>,
}

/// The application menu as a bar of menus, for a title bar the app draws
/// itself on Windows and Linux: the same items `Menu.setApplicationMenu`
/// sets, with the standard menus the platform's bar adds (an Edit menu
/// with Undo, Cut, Copy, Paste and Select All; Exit or Quit), titled in
/// the app's language. It follows the menu as the app sets it again. A
/// chosen item runs as in the platform's bar: the app's `onSelect`, or its
/// role (`Menu.perform`: Copy copies from the focused field). It is a
/// `Toolbar` of `Menu`s: one stop of the keyboard focus, Left and Right
/// move between the titles, and each menu has `Menu`'s keyboard. On macOS,
/// whose menu bar is the system's, and off the desktops it draws nothing,
/// so one app shows its menus where each platform has them. It has no look
/// of its own: style its parts with the `…Class` props.
#[component]
pub fn MenuBar(props: MenuBarProps, _cx: Scope<NoEvent>) -> impl IntoElement {
    let looks = Looks {
        title: props.title_class,
        popup: props.popup_class,
        item: props.item_class,
        shortcut: props.shortcut_class,
        check: props.check_class,
        separator: props.separator_class,
    };
    let bar = computed(|| {
        if nsh_core::element::os() == Os::MacOs {
            Vec::new()
        } else {
            application_menu()
        }
    });
    let titles = move || {
        bar.with(|bar| {
            bar.iter()
                .filter_map(|item| match item {
                    DesktopMenuItem::Submenu { label, .. } => Some(label.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    // Keyed by title: an item's change (a check) makes the bar's items
    // again, and the open menu stays the same `Menu`, open.
    toolbar()
        .accessibility_label("Menu bar")
        .child(each(titles, String::clone, move |title, _| {
            let label = title.get_untracked();
            let items = move || {
                let label = title.get();
                bar.with(|bar| {
                    bar.iter()
                        .find_map(|item| match item {
                            DesktopMenuItem::Submenu {
                                label: l, items, ..
                            } if *l == label => Some(items.clone()),
                            _ => None,
                        })
                        .unwrap_or_default()
                })
            };
            menu()
                .popup_class(looks.popup)
                .trigger(view().app_class(looks.title).child(text(label)))
                .child(dynamic(move || rows(&items(), looks)))
        }))
}

type Look = Prop<Option<SharedString>>;

/// The app's looks of the bar's parts.
#[derive(Clone, Copy)]
struct Looks {
    title: Look,
    popup: Look,
    item: Look,
    shortcut: Look,
    check: Look,
    separator: Look,
}

/// A menu's rows.
fn rows(items: &[DesktopMenuItem], looks: Looks) -> Vec<AnyElement> {
    let checkable = items
        .iter()
        .any(|item| matches!(item, DesktopMenuItem::Action(a) if a.checked.is_some()));
    items
        .iter()
        .map(|item| match item {
            DesktopMenuItem::Separator => {
                menu_separator().app_class(looks.separator).into_element()
            }
            DesktopMenuItem::Submenu {
                label,
                items,
                enabled,
                ..
            } => {
                let disabled = !*enabled;
                submenu()
                    .disabled(disabled)
                    // Its row in a view of the item's look, as an item's is in
                    // the item: both rows line up. `Submenu` leaves its trigger
                    // view's own `disabled` state to the caller, so mark the
                    // trigger disabled too for `disabled:` styles and a11y.
                    .trigger(view().disabled(disabled).app_class(looks.item).child(row(
                        looks,
                        checkable,
                        None,
                        label.clone().into(),
                        Some("›".into()),
                    )))
                    .child(rows(items, looks))
                    .into_element()
            }
            DesktopMenuItem::Action(action) => item_row(action.clone(), looks, checkable),
        })
        .collect()
}

/// An item of the menu: chosen as the platform's bar chooses it.
fn item_row(action: MenuAction, looks: Looks, checkable: bool) -> AnyElement {
    let shortcut = action
        .shortcut
        .as_ref()
        .map(|s| SharedString::from(s.label_for(nsh_core::element::os())));
    let label = SharedString::from(action.label.clone());
    let checked = action.checked;
    menu_item()
        .disabled(!action.enabled)
        .destructive(action.destructive)
        .checked(checked)
        .app_class(looks.item)
        .on_select(move || choose_application_menu_item(&action))
        .child(row(looks, checkable, checked, label, shortcut))
        .into_element()
}

/// A row's content: the check mark's room, the label, the trailing text.
fn row(
    looks: Looks,
    checkable: bool,
    checked: Option<bool>,
    label: SharedString,
    trailing: Option<SharedString>,
) -> nsh_core::element::View {
    view()
        .flex_row()
        .items_center()
        .flex_1()
        .when(checkable, |v| {
            v.child(text(if checked == Some(true) { "✓" } else { "" }).app_class(looks.check))
        })
        .child(text(label).flex_1())
        .when_some(trailing, |v, trailing| {
            v.child(text(trailing).app_class(looks.shortcut))
        })
}
