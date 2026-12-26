//! The app's icon in the menu bar (`DesktopCommand::SetTray`, `nsh/desktop`'s
//! `Tray`): an `NSStatusItem`.
//!
//! - The icon loads through the image pipeline, like a menu item's: an SVG is
//!   a template, drawn in the menu bar's text color. The old one stays until
//!   a new one has loaded, and the item keeps its place when the app changes
//!   it.
//! - Without an `onClick` or `onMenuOpen`, the item owns its menu and AppKit opens it at any
//!   click. With one, a primary click is reported with the item's frame on
//!   the screen (its button's window), and a secondary click (or Control and
//!   a primary one, as everywhere on macOS) opens the menu.
//! - A title (`Tray::title`) shows right of the icon (left with
//!   `TrayTitlePlacement::Left`), its runs each in its color, in the menu
//!   bar's font; the item grows to fit it.
//! - The menu's items are reported as the application menu's are
//!   ([`crate::chrome::menu`]). There is one item per process: an app that
//!   sets a tray takes the item from the app that had it, and the item goes
//!   with the app that set it last, whether that app removes its tray or
//!   stops. The app that lost the item cannot remove the new one's.

use std::{cell::RefCell, sync::Arc};

use nsh_core::{
    EventKind, EventPayload, ImageSource, PayloadValue, ROOT_ID, ResizeMode,
    color::Rgba,
    desktop::{MenuItem, Tray, TrayTitlePlacement, TrayTitleRun},
    geometry::{Bounds, Points, size},
    image::Want,
};
use objc2::{
    MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, ProtocolObject},
    sel,
};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSCellImagePosition, NSColor, NSEventMask,
    NSEventModifierFlags, NSEventType, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSImage, NSMenu, NSMenuDelegate, NSStatusBar, NSStatusBarButton, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{
    NSCopying, NSMutableAttributedString, NSObjectProtocol, NSRange, NSSize, NSString,
};

use crate::{chrome, image::Load, surface::Surface, window_state};

/// The side of the square the icon is fitted in, in points: the menu bar's
/// icon size (`NSStatusBar`'s thickness leaves 3 points around it).
const SIDE: Points = Points(18.0);

/// The app's item.
struct Item {
    /// The surface whose app set it, which its reports go to.
    owner: u64,
    /// The menu items, retained to relabel when the language changes.
    menu_items: Arc<[MenuItem]>,
    status: Retained<NSStatusItem>,
    /// The button's target (it does not retain it).
    target: Retained<TrayTarget>,
    menu: Option<Retained<NSMenu>>,
    /// The loads of the menu's icons, given up with it.
    menu_icons: Vec<Load>,
    /// The icon shown, or loading.
    icon: Option<Option<ImageSource>>,
    icon_load: Option<Load>,
    click: u32,
    menu_open: u32,
    /// Survives updates from this app, but not removal or a change of owner.
    opening: Option<Arc<()>>,
    context: Option<Retained<NSMenu>>,
}

impl Drop for Item {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status);
    }
}

thread_local! {
    static ITEM: RefCell<Option<Item>> = const { RefCell::new(None) };
}

define_class!(
    /// Handles button clicks and requests for its context menu.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    #[name = "NshTrayTarget"]
    struct TrayTarget;

    unsafe impl NSObjectProtocol for TrayTarget {}

    // AppKit asks for the button's context menu directly on a Control-click
    // or AXShowMenu. Leave that menu empty and open the real one once the
    // app has updated it, just as for a secondary click.
    unsafe impl NSMenuDelegate for TrayTarget {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            // A context menu from a replaced tray can outlive its button.
            let current = ITEM.with_borrow(|item| {
                item.as_ref().and_then(|i| i.context.as_deref()).is_some_and(|m| std::ptr::eq(m, menu))
            });
            if current {
                request_menu(self.mtm());
            }
        }
    }

    impl TrayTarget {
        #[unsafe(method(trayClicked:))]
        fn clicked(&self, _sender: Option<&NSObject>) {
            let mtm = self.mtm();
            let event = NSApplication::sharedApplication(mtm).currentEvent();
            let secondary = event.is_some_and(|e| {
                matches!(e.r#type(), NSEventType::RightMouseUp | NSEventType::RightMouseDown)
                    || e.modifierFlags().contains(NSEventModifierFlags::Control)
            });
            if secondary || ITEM.with_borrow(|i| i.as_ref().is_some_and(|i| i.click == 0)) {
                request_menu(mtm);
            } else {
                report_click(mtm);
            }
        }
    }
);

/// `DesktopCommand::SetTray`.
pub(crate) fn set(surface: &Surface, tray: Option<&Tray>) {
    let Some(tray) = tray else {
        // Only the app that has the item removes it: another app may have
        // taken it over since this one set it.
        release(surface.key());
        return;
    };
    let mtm = surface.mtm;
    let mut loads = Vec::new();
    let menu = (!tray.menu.is_empty()).then(|| chrome::menu(surface, "", &tray.menu, &mut loads));
    let mut item = ITEM.with(|i| i.borrow_mut().take()).unwrap_or_else(|| {
        let status =
            NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if nsh_platform_apple::headless::is_enabled() {
            // Named first: AppKit keeps whether an item shows in the app's
            // defaults, by its name, for its next runs.
            status.setAutosaveName(Some(&NSString::from_str("nsh-headless")));
            status.setVisible(false);
        }
        Item {
            owner: surface.key(),
            menu_items: tray.menu.clone(),
            status,
            // SAFETY: NSObject's initializer.
            target: unsafe { msg_send![super(TrayTarget::alloc(mtm).set_ivars(())), init] },
            menu: None,
            menu_icons: Vec::new(),
            icon: None,
            icon_load: None,
            click: 0,
            menu_open: 0,
            opening: None,
            context: None,
        }
    });
    if item.owner != surface.key() || tray.menu.is_empty() {
        item.opening = None;
    }
    item.owner = surface.key();
    item.menu_items = tray.menu.clone();
    replace_menu(&mut item, menu);
    item.menu_icons = loads;
    item.click = tray.click;
    item.menu_open = tray.menu_open;
    item.context = (tray.menu_open != 0 && item.menu.is_some()).then(|| {
        let menu = NSMenu::new(mtm);
        menu.setDelegate(Some(ProtocolObject::from_ref(&*item.target)));
        menu
    });
    let tooltip = if tray.tooltip.is_empty() {
        chrome::app_name()
    } else {
        tray.tooltip.clone()
    };
    if let Some(button) = item.status.button(mtm) {
        let tooltip = NSString::from_str(&tooltip);
        button.setToolTip(Some(&tooltip));
        // An icon alone says nothing to VoiceOver.
        button.setAccessibilityLabel(Some(&tooltip));
        let clicks = tray.click != 0 || tray.menu_open != 0;
        // SAFETY: the target answers the action and lives as long as the
        // button, in the item.
        unsafe {
            button.setTarget(clicks.then_some(&*item.target as _));
            button.setAction(clicks.then_some(sel!(trayClicked:)));
        }
        button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
        set_title(&button, &tray.title, tray.title_placement);
    }
    attach_menu(&item, mtm);
    if item.icon.as_ref() != Some(&tray.icon) {
        item.icon = Some(tray.icon.clone());
        item.icon_load = set_icon(surface, &item.status, tray.icon.as_ref());
    }
    ITEM.with(|i| *i.borrow_mut() = Some(item));
}

/// `surface`'s labels changed: the menu of its tray, if it set the tray,
/// is made again with them.
pub(crate) fn relabel(surface: &Surface) {
    let Some(mut item) = ITEM.take() else { return };
    if item.owner == surface.key() {
        let mut loads = Vec::new();
        let menu = (!item.menu_items.is_empty())
            .then(|| chrome::menu(surface, "", &item.menu_items, &mut loads));
        replace_menu(&mut item, menu);
        item.menu_icons = loads;
        attach_menu(&item, surface.mtm);
    }
    ITEM.set(Some(item));
}

/// Gives the item `menu`. A menu the item has takes the new one's items in
/// place of its own: AppKit goes on tracking a menu that is open when the
/// item gets another, so a new menu would leave the open one with the old
/// items, whose ids the app has let go, and the clicks on them would be
/// lost (#4667). The open menu shows the new items instead, at once.
fn replace_menu(item: &mut Item, menu: Option<Retained<NSMenu>>) {
    match (&item.menu, menu) {
        (Some(shown), Some(menu)) => {
            // An item belongs to one menu: out of the new one first.
            let items = menu.itemArray().to_vec();
            menu.removeAllItems();
            shown.removeAllItems();
            for ns in &items {
                shown.addItem(ns);
            }
        }
        (_, menu) => item.menu = menu,
    }
}

/// Without a click or menu handler the item opens its menu on any
/// click. With one, a click reports to the app, and the menu is the
/// button's context menu instead: AppKit then offers `AXShowMenu`
/// (VoiceOver's VO-Shift-M) on the button and opens the menu on a
/// Control-click, while a secondary click still opens it below the item
/// ([`open_menu`]).
fn attach_menu(item: &Item, mtm: MainThreadMarker) {
    let clicks = item.click != 0 || item.menu_open != 0;
    item.status
        .setMenu(item.menu.as_deref().filter(|_| !clicks));
    if let Some(button) = item.status.button(mtm) {
        // SAFETY: the menu lives in the item, as long as the button.
        unsafe {
            button.setMenu(
                item.context
                    .as_deref()
                    .or(item.menu.as_deref())
                    .filter(|_| clicks),
            )
        };
    }
}

/// Shows `title` on the `position` side of the icon, in the menu bar's font, each run in its
/// color (the menu bar's text color without one); an empty title leaves the
/// icon alone.
fn set_title(button: &NSStatusBarButton, title: &[TrayTitleRun], position: TrayTitlePlacement) {
    if title.is_empty() {
        button.setTitle(&NSString::new());
        button.setImagePosition(NSCellImagePosition::ImageOnly);
        return;
    }
    // The image's side is the other one: `ImageRight` puts the title left.
    let image_position = match position {
        TrayTitlePlacement::Right => NSCellImagePosition::ImageLeft,
        TrayTitlePlacement::Left => NSCellImagePosition::ImageRight,
    };
    // Without a color of its own the title is a plain one: AppKit draws it
    // as other status items' titles, dimmed with them when the menu bar is
    // inactive, which a title with an explicit foreground color is not
    // (#3803).
    if let Some(plain) = plain_title(title) {
        button.setTitle(&NSString::from_str(&plain));
        button.setImagePosition(image_position);
        return;
    }
    let whole: String = title.iter().map(|run| run.text.as_str()).collect();
    let text = NSMutableAttributedString::from_nsstring(&NSString::from_str(&whole));
    let units = |s: &str| s.encode_utf16().count();
    // SAFETY: the font is the menu bar's own; the attribute's value is an
    // `NSFont`, the ranges are within the string.
    unsafe {
        text.addAttribute_value_range(
            NSFontAttributeName,
            &NSFont::menuBarFontOfSize(0.0),
            NSRange::new(0, units(&whole)),
        );
    }
    let mut at = 0;
    for run in title {
        let len = units(&run.text);
        // An attributed title draws in black where it names no color, not
        // in the menu bar's text color: `labelColor` is that color, resolved
        // for the bar's light or dark appearance as it draws.
        let color = run.color.map_or_else(NSColor::labelColor, |color| {
            let Rgba { r, g, b, a } = Rgba::from(color);
            NSColor::colorWithSRGBRed_green_blue_alpha(
                f64::from(r),
                f64::from(g),
                f64::from(b),
                f64::from(a),
            )
        });
        // SAFETY: the attribute's value is an `NSColor`, the range within the
        // string.
        unsafe {
            text.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &color,
                NSRange::new(at, len),
            );
        }
        at += len;
    }
    button.setAttributedTitle(&text);
    button.setImagePosition(image_position);
}

/// The title's text when no run has a color, to be set as a plain title.
fn plain_title(title: &[TrayTitleRun]) -> Option<String> {
    title
        .iter()
        .all(|run| run.color.is_none())
        .then(|| title.iter().map(|run| run.text.as_str()).collect())
}

/// Gives the item `icon` once it has loaded (now when it is in memory), or
/// the app's icon: a failed load leaves the old icon, or that one when there
/// is none, since an item with no image cannot be seen or clicked.
fn set_icon(surface: &Surface, status: &NSStatusItem, icon: Option<&ImageSource>) -> Option<Load> {
    let mtm = surface.mtm;
    let button = status.button(mtm)?;
    let Some(icon) = icon else {
        button.setImage(app_icon(mtm).as_deref());
        return None;
    };
    let want = Want {
        size: size(SIDE, SIDE),
        scale: chrome::menu_icon_scale(mtm),
        mode: ResizeMode::Contain,
    };
    let uri = icon.uri.clone();
    crate::image::load_icon(surface, icon, want, move |loaded| match loaded {
        Ok(loaded) => button.setImage(Some(&chrome::icon_image(&loaded, SIDE))),
        Err(e) => {
            log::warn!("tray icon {uri}: {e}");
            if button.image().is_none() {
                button.setImage(app_icon(mtm).as_deref());
            }
        }
    })
}

/// The app's icon, of the size the item shows it at.
fn app_icon(mtm: MainThreadMarker) -> Option<Retained<NSImage>> {
    let icon = NSApplication::sharedApplication(mtm).applicationIconImage()?;
    // A copy: the application's image is shared, and its size is the image's.
    let icon = icon.copy();
    icon.setSize(NSSize::new(f64::from(SIDE.0), f64::from(SIDE.0)));
    Some(icon)
}

/// A primary click, with an `onClick`: reported with the item's frame.
fn report_click(mtm: MainThreadMarker) {
    let Some((owner, click, status)) = ITEM.with(|i| {
        i.borrow()
            .as_ref()
            .map(|i| (i.owner, i.click, i.status.clone()))
    }) else {
        return;
    };
    if click != 0
        && let Some(surface) = Surface::with_key(owner)
    {
        let mut payload = vec![("id", PayloadValue::Number(f64::from(click)))];
        if let Some(bounds) = bounds(&status, mtm) {
            payload.push(("bounds", PayloadValue::Bounds(bounds)));
        }
        surface.event(ROOT_ID, EventKind::Menu, EventPayload::Map(payload));
    }
}

/// The item's frame in screen points: its button's window, which the menu
/// bar sizes to the item.
fn bounds(status: &NSStatusItem, mtm: MainThreadMarker) -> Option<Bounds<Points>> {
    let window = status.button(mtm)?.window()?;
    Some(window_state::to_bounds(
        window.frame(),
        window_state::primary_height(mtm),
    ))
}

/// Let the engine handle the event and mount any replacement before
/// entering AppKit's tracking loop. Never wait for the engine on the UI thread.
fn request_menu(mtm: MainThreadMarker) {
    let Some((owner, id)) = ITEM.with_borrow(|item| {
        let item = item.as_ref()?;
        item.menu.as_ref()?;
        item.opening
            .is_none()
            .then_some((item.owner, item.menu_open))
    }) else {
        return;
    };
    if id == 0 {
        open_menu(mtm);
        return;
    }
    let Some(control) = Surface::with_key(owner).and_then(|s| s.event_control()) else {
        return;
    };
    let opening = Arc::new(());
    let token = opening.clone();
    if control.prepare_tray_menu(id, move || {
        // Leave the surface's mount drain before starting a modal loop.
        dispatch2::DispatchQueue::main().exec_async(move || {
            let current = ITEM.with_borrow_mut(|item| {
                let item = item.as_mut()?;
                item.opening.take_if(|pending| Arc::ptr_eq(pending, &token))
            });
            if current.is_some() {
                open_menu(MainThreadMarker::new().unwrap());
            }
        });
    }) {
        ITEM.with_borrow_mut(|item| {
            if let Some(item) = item {
                item.opening = Some(opening);
            }
        });
    }
}

/// The item shows its menu for as long
/// as the click's tracking lasts, as AppKit highlights the item and places
/// the menu only for a menu of its own.
fn open_menu(mtm: MainThreadMarker) {
    // Not kept borrowed: the app can set the tray while the menu tracks.
    let Some((status, menu)) = ITEM.with(|i| {
        let item = i.borrow();
        let item = item.as_ref()?;
        Some((item.status.clone(), item.menu.clone()?))
    }) else {
        return;
    };
    status.setMenu(Some(&menu));
    if let Some(button) = status.button(mtm) {
        // SAFETY: a click without a sender. Returns once the menu closed.
        unsafe { button.performClick(None) };
    }
    // The item as the app has it now.
    ITEM.with(|i| {
        let item = i.borrow();
        status.setMenu(
            item.as_ref()
                .filter(|item| item.click == 0 && item.menu_open == 0)
                .and_then(|item| item.menu.as_deref()),
        );
    });
}

/// The app of the surface with `key` stopped or removed its tray: its item
/// goes with it, unless another app has the item now.
pub(crate) fn release(key: u64) {
    let item = ITEM.try_with(|i| {
        let mut item = i.borrow_mut();
        item.as_ref()
            .is_some_and(|item| item.owner == key)
            .then(|| item.take())
            .flatten()
    });
    drop(item);
}

#[cfg(test)]
mod tests {
    use nsh_core::color::rgb;

    use super::*;

    /// A title without colors is set as a plain title, which AppKit dims
    /// with the menu bar; one colored run keeps the attributed title
    /// (#3803).
    #[test]
    fn a_title_without_colors_is_plain() {
        let plain = [TrayTitleRun::new("3"), TrayTitleRun::new(" new")];
        assert_eq!(plain_title(&plain).as_deref(), Some("3 new"));
        let colored = [
            TrayTitleRun::new("3").color(rgb(0xff3b30)),
            TrayTitleRun::new(" new"),
        ];
        assert_eq!(plain_title(&colored), None);
    }
}
