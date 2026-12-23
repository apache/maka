//! The menu of the app's Dock icon (`DesktopCommand::SetDockMenu`,
//! `nsh/desktop`'s `Menu.setDockMenu`).
//!
//! AppKit asks the application delegate for it (`applicationDockMenu:`,
//! [`crate::app`]) each time the user opens the Dock icon's menu, and shows
//! its items above the ones the system adds (Options, Show All Windows,
//! Hide, Quit). The items are made and reported as the application menu's
//! are ([`crate::chrome::menu`]). There is one Dock menu per process: the
//! app that set it last owns it, and it goes when that app removes it or
//! stops.

use std::{cell::RefCell, sync::Arc};

use nsh_core::desktop::MenuItem;
use objc2::rc::Retained;
use objc2_app_kit::NSMenu;

use crate::{chrome, image::Load, surface::Surface};

/// The app's Dock menu.
struct Dock {
    /// The surface whose app set it, which its choices go to.
    owner: u64,
    /// Its items, kept to relabel when the language changes.
    items: Arc<[MenuItem]>,
    menu: Retained<NSMenu>,
    /// The loads of its items' icons, held only to be given up with it.
    _icons: Vec<Load>,
}

thread_local! {
    static DOCK: RefCell<Option<Dock>> = const { RefCell::new(None) };
}

/// `DesktopCommand::SetDockMenu`.
pub(crate) fn set(surface: &Surface, items: Option<&Arc<[MenuItem]>>) {
    let Some(items) = items else {
        // Only the app that set it removes it: another app may have set
        // its own since.
        release(surface.key());
        return;
    };
    build(surface, items.clone());
}

/// Makes the menu of `items` for `surface`'s app.
fn build(surface: &Surface, items: Arc<[MenuItem]>) {
    let mut icons = Vec::new();
    let menu = chrome::menu(surface, "", &items, &mut icons);
    let dock = Dock {
        owner: surface.key(),
        items,
        menu,
        _icons: icons,
    };
    let old = DOCK.with(|d| d.borrow_mut().replace(dock));
    drop(old);
}

/// `surface`'s labels changed: its Dock menu, if it set it, is made again
/// with them (a role's title is the platform's).
pub(crate) fn relabel(surface: &Surface) {
    let items = DOCK.with(|d| {
        d.borrow()
            .as_ref()
            .filter(|d| d.owner == surface.key())
            .map(|d| d.items.clone())
    });
    if let Some(items) = items {
        build(surface, items);
    }
}

/// The menu AppKit shows for the Dock icon, if an app set one.
pub(crate) fn menu() -> Option<Retained<NSMenu>> {
    DOCK.try_with(|d| d.borrow().as_ref().map(|d| d.menu.clone()))
        .ok()
        .flatten()
}

/// The app of the surface with `key` stopped or removed its Dock menu: the
/// menu goes with it, unless another app has set one since.
pub(crate) fn release(key: u64) {
    let dock = DOCK.try_with(|d| {
        let mut dock = d.borrow_mut();
        dock.as_ref()
            .is_some_and(|d| d.owner == key)
            .then(|| dock.take())
            .flatten()
    });
    drop(dock);
}
