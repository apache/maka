//! The main window's chrome (`nsh/desktop`): the hidden title bar, drag
//! regions (in every window of the app), full screen, the menu bar and
//! context menus; its other attributes and requests are
//! [`crate::window`]'s.
//!
//! - **Hidden title bar** ([`TitleBarStyle::Hidden`]): the window's header
//!   is hidden, which keeps GTK's client-side decorations (shadows, resize
//!   edges) without it: the title bar its owner set or the one GTK made
//!   (`default-decoration`). A window the window manager decorates (X11, a
//!   Wayland compositor that prefers server-side decorations) gets an
//!   empty, hidden title bar instead, which switches it to client-side
//!   decorations; showing the title bar again removes it. The buttons are
//!   `gtk::WindowControls` over the app (in the `AppView`'s overlay), one
//!   per end, which follow the desktop's decoration layout
//!   (`gtk-decoration-layout`), keeping only window action buttons
//!   (`minimize`, `maximize`, `close`). Their measured widths and the header's
//!   height are the environment's `title_bar`. GTK unrealizes and maps the
//!   window again when it gains or loses a title bar of its own: everything
//!   here is idempotent and applied again when the root is realized.
//! - **Drag regions**: a primary press on a view marked `windowDrag`
//!   ([`crate::input::window_drag`]) moves the window it is in (not one
//!   whose `movable` is false)
//!   (`gdk::Toplevel::begin_move`); a double press does what
//!   `gtk-titlebar-double-click` says (maximize by default); a secondary
//!   press opens the window menu. A single click without dragging reaches
//!   the app on release, so overlays can close.
//! - **Menus** are `gio::Menu` models: separators split sections, each
//!   item is an action of a group inserted on the window (`nsh.item-N`;
//!   checkable items are stateful boolean actions, so the menu shows the
//!   check), disabled items disabled actions. Windows show no
//!   menu bar: the app opens its menus where it wants (a menu button in
//!   its title bar), while the application menu's shortcuts are dispatched by the window's
//!   key decision ([`crate::key_focus::press`]) after the app's own
//!   bindings (`keymap::claims`) and the focused view's raw keys and
//!   capture, and before its defaults, so a capture takes a menu key. The
//!   editing roles' keys stay the text field's. Context menus are
//!   `gtk::PopoverMenu`s with a group of their own (`nshpopup`); their
//!   grabs keep the window's key controller from seeing releases, so the
//!   popovers watch their own ([`crate::key_focus::observe_popovers`]).

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::Arc,
};

use gtk4::{self as gtk, gdk, gio, glib, prelude::*};
use nsh_core::{
    EventKind, EventPayload, ImageSource, PayloadValue, ROOT_ID,
    desktop::{
        CloseReason, DesktopCommand, Key, MenuItem, MenuRole, Shortcut, TitleBarControls,
        TitleBarOptions, TitleBarStyle,
    },
    geometry::{Edges, Points},
};

use crate::surface::Surface;

type MenuShortcuts = Rc<[(gtk::ShortcutTrigger, gio::SimpleAction)]>;

/// The hidden title bar's height at least, in points (Adwaita's header
/// bar).
const HEADER_HEIGHT: f32 = 46.0;
/// Space around the window buttons, in points.
const MARGIN: i32 = 6;

/// A surface's chrome.
#[derive(Default)]
pub(crate) struct Chrome {
    style: Cell<TitleBarStyle>,
    /// Who draws the window buttons over a hidden title bar (`App`: none
    /// are added).
    controls_by: Cell<TitleBarControls>,
    /// The app's title bar's height (its `titleBar` attribute's).
    height: Cell<Option<f32>>,
    /// The `AppView`'s overlay (the window buttons go in it) and the box
    /// above it that holds the menu bar.
    overlay: RefCell<Option<glib::WeakRef<gtk::Overlay>>>,
    slot: RefCell<Option<glib::WeakRef<gtk::Box>>>,
    /// The header hidden (the window's title bar).
    header: RefCell<Option<glib::WeakRef<gtk::Widget>>>,
    /// The empty title bar given to a window the window manager decorated.
    empty: RefCell<Option<gtk::Widget>>,
    /// The window buttons at the start and the end, while hidden.
    controls: RefCell<Option<(gtk::WindowControls, gtk::WindowControls)>>,
    /// Follows `gtk-decoration-layout` while the title bar is hidden.
    decoration_watch: RefCell<Option<crate::window::DecorationLayoutWatch>>,
    /// The application menu.
    menu: RefCell<Option<Arc<[MenuItem]>>>,
    /// The app's context menu shown, and its items (`nsh test --target
    /// linux` chooses from it).
    #[cfg(feature = "dev")]
    open_popup: RefCell<Option<(Arc<[MenuItem]>, gtk::PopoverMenu)>>,
    /// The app's context menu shown, for `DesktopCommand::ClosePopupMenu`.
    shown_popup: RefCell<Option<gtk::PopoverMenu>>,
    /// The menu the core closed: its answer is settled, so its close is
    /// not reported (it would settle a menu shown after it).
    closed_by_core: RefCell<Option<gtk::PopoverMenu>>,
    /// The menu bar shown.
    bar: RefCell<Option<gtk::PopoverMenuBar>>,
    /// The native popovers whose releases are watched
    /// ([`crate::key_focus::observe_popovers`]): one watcher each, also
    /// when a subtree is walked again.
    pub(crate) popovers: RefCell<Vec<glib::WeakRef<gtk::Popover>>>,
    /// The application menu's shortcuts, in menu order: (trigger, action).
    /// [`menu_shortcut`] runs them in [`crate::key_focus::press`]'s order.
    menu_shortcuts: RefCell<Option<MenuShortcuts>>,
    /// The window watched for full screen.
    watched: RefCell<glib::WeakRef<gtk::Window>>,
    /// The last primary press (ms, surface coordinates), for double
    /// presses.
    last_press: Cell<Option<(u32, f64, f64)>>,
    /// The quit request the app has not answered yet, and its options
    /// ([`crate::quit_request`]).
    pub(crate) quit_requests: crate::quit_request::QuitRequests,
}

/// Ties the chrome to the `AppView`'s widgets (`AppView::new`).
pub(crate) fn attach(surface: &Rc<Surface>, overlay: &gtk::Overlay, slot: &gtk::Box) {
    let c = &surface.chrome;
    *c.overlay.borrow_mut() = Some(overlay.downgrade());
    *c.slot.borrow_mut() = Some(slot.downgrade());
    let weak = Rc::downgrade(surface);
    surface.root.connect_realize(move |_| {
        if let Some(surface) = weak.upgrade() {
            apply(&surface);
        }
    });
}

/// The box above the app holding the menu bar (the menus it opens are
/// inside it), once the `AppView` is made.
/// The main window's buttons over a hidden title bar, if any.
pub(crate) fn window_controls(
    surface: &Surface,
) -> Option<(gtk::WindowControls, gtk::WindowControls)> {
    surface.chrome.controls.borrow().clone()
}

pub(crate) fn menu_bar_slot(surface: &Surface) -> Option<gtk::Box> {
    surface.chrome.slot.borrow().as_ref()?.upgrade()
}

/// The window the surface is in.
pub(crate) fn window(surface: &Surface) -> Option<gtk::Window> {
    surface.root.root().and_downcast::<gtk::Window>()
}

fn hidden(surface: &Surface) -> bool {
    surface.chrome.style.get() == TitleBarStyle::Hidden
}

/// GTK's window buttons go over the hidden title bar: not when the app
/// draws its own (`controls: "app"`).
fn system_controls(surface: &Surface) -> bool {
    hidden(surface) && surface.chrome.controls_by.get() == TitleBarControls::System
}

/// Applies the title bar and the menu to the window (again: the window
/// may be new, or realized again).
fn apply(surface: &Rc<Surface>) {
    let Some(window) = window(surface) else {
        return;
    };
    watch(surface, &window);
    apply_title_bar(surface, &window);
    install_menu(surface, &window);
}

/// Follows the window's full screen state, and its state for the app
/// ([`crate::window::watch_main`]).
fn watch(surface: &Rc<Surface>, window: &gtk::Window) {
    let c = &surface.chrome;
    if c.watched.borrow().upgrade().as_ref() == Some(window) {
        return;
    }
    c.watched.borrow().set(Some(window));
    let weak = Rc::downgrade(surface);
    window.connect_fullscreened_notify(move |_| {
        if let Some(surface) = weak.upgrade() {
            update_area(&surface);
            show_menu_bar(&surface);
            crate::window::main_state_changed(&surface);
        }
    });
    crate::window::watch_main(surface, window);
}

// --- Commands ---------------------------------------------------------------------------

/// A desktop command (on the root).
pub(crate) fn command(surface: &Rc<Surface>, command: &DesktopCommand) {
    let c = &surface.chrome;
    match command {
        DesktopCommand::SetAttributes(attributes) => {
            crate::window::main_attributes(surface, attributes)
        }
        DesktopCommand::Request(request) => crate::window::main_request(surface, request),
        DesktopCommand::SetMenu(menu) => {
            // Completed with the standard Edit menu and Quit item.
            *c.menu.borrow_mut() = menu.as_ref().map(|items| {
                let mut bar = nsh_core::desktop::menu_bar(items, false);
                nsh_core::desktop::MenuLabels::default().title_menus(&mut bar);
                bar.into()
            });
            if let Some(window) = window(surface) {
                install_menu(surface, &window);
            }
        }
        DesktopCommand::PopupMenu { items, at } => {
            popup(surface, items, at.map(|p| (p.x.0, p.y.0)))
        }
        // The owner that showed it went (#4484): it closes, nothing chosen.
        DesktopCommand::ClosePopupMenu => {
            let shown = c.shown_popup.borrow().clone();
            if let Some(menu) = shown {
                *c.closed_by_core.borrow_mut() = Some(menu.clone());
                crate::popup::close_menu(surface, menu.upcast_ref());
            }
        }
        DesktopCommand::SetQuitMode(_) => {}
        DesktopCommand::Quit => {
            crate::quit_request::approve(surface);
            crate::app::quit();
        }
        DesktopCommand::SetQuitOnRequest(quit) => {
            crate::quit_request::set_listening(surface, !quit)
        }
        DesktopCommand::SetQuitRequestOptions(options) => {
            crate::quit_request::set_options(surface, *options)
        }
        DesktopCommand::CancelQuitRequest => {
            crate::quit_request::answer(surface);
        }
        DesktopCommand::PerformMenuRole(role) => choose(surface, 0, Some(*role)),
        // Quits as above, then the runner starts the app again.
        DesktopCommand::Restart => crate::app::restart(),
        // Addressed to a dialog root ([`crate::window`]).
        DesktopCommand::OpenWindow(_) => {}
        // GTK's menu bar always shows.
        DesktopCommand::SetMenuBar(_) => {}
        // The Dock menu is macOS's.
        DesktopCommand::SetDockMenu(_) => {}
        // This backend retains its existing GTK and role-label behavior.
        DesktopCommand::SetMenuLabels(_) => {}
        DesktopCommand::SetTray(tray) => crate::tray::set(surface, tray.as_ref()),
        DesktopCommand::RegisterGlobalShortcut { id, shortcut } => {
            crate::global_shortcut::register(surface, *id, *shortcut)
        }
        DesktopCommand::UnregisterGlobalShortcut(id) => {
            crate::global_shortcut::unregister(surface, *id)
        }
    }
}

/// The user asked to quit (Ctrl+Q, the Quit item): while the app listens
/// to quit requests, it hears this one ([`WindowEvent::QuitRequest`]) and
/// decides, and this is true; false when quitting goes on.
pub(crate) fn ask_quit(surface: &Surface) -> bool {
    crate::quit_request::ask(surface, false)
}

/// The main window's title bar (its `titleBar` attribute).
pub(crate) fn set_title_bar(surface: &Rc<Surface>, options: &TitleBarOptions) {
    let c = &surface.chrome;
    let style = options.style;
    let height = options.height.map(|h| h.0);
    let resized = c.height.replace(height) != height;
    let restyled = c.style.replace(style) != style;
    let controls_changed = c.controls_by.replace(options.controls) != options.controls;
    if resized && !restyled && !controls_changed {
        update_area(surface);
    }
    if (restyled || controls_changed)
        && let Some(window) = window(surface)
    {
        apply_title_bar(surface, &window);
        show_menu_bar(surface);
    }
}

/// Maximizes `window`, or restores it when it is maximized.
fn toggle_maximize(window: &gtk::Window) {
    if window.is_maximized() {
        window.unmaximize();
    } else {
        window.maximize();
    }
}

/// Closes the window: not while the surface applies a batch (closing
/// destroys the window, whose handler stops the surface).
pub(crate) fn close(surface: &Surface) {
    if let Some(window) = window(surface) {
        glib::idle_add_local_once(move || window.close());
    }
}

// --- The hidden title bar ---------------------------------------------------------------

fn hidden_layout(window: &gtk::Window) -> String {
    let settings = gtk::Settings::for_display(&WidgetExt::display(window));
    let system = crate::window::system_layout_from(&settings);
    crate::window::hidden_decoration_layout(&system, true, true, true)
}

/// Re-applies the filtered `gtk-decoration-layout` to the hidden title bar's
/// window controls and refreshes the reported area.
fn sync_decoration_layout(surface: &Rc<Surface>) {
    let Some(window) = window(surface) else {
        return;
    };
    let controls = surface.chrome.controls.borrow().clone();
    let Some((start, end)) = controls else {
        return;
    };
    let layout = hidden_layout(&window);
    start.set_decoration_layout(Some(&layout));
    end.set_decoration_layout(Some(&layout));
    update_area(surface);
    // Measured once styled: the buttons' sizes come from the theme.
    let weak: Weak<Surface> = Rc::downgrade(surface);
    glib::idle_add_local_once(move || {
        if let Some(surface) = weak.upgrade() {
            update_area(&surface);
        }
    });
}

fn apply_title_bar(surface: &Rc<Surface>, window: &gtk::Window) {
    let c = &surface.chrome;
    let overlay = c.overlay.borrow().as_ref().and_then(|w| w.upgrade());
    if hidden(surface) {
        hide_header(surface, window);
    } else {
        show_header(surface, window);
    }
    if system_controls(surface) {
        let layout = hidden_layout(window);
        let existing = c.controls.borrow().clone();
        if let Some((start, end)) = existing {
            start.set_decoration_layout(Some(&layout));
            end.set_decoration_layout(Some(&layout));
        } else if let Some(overlay) = &overlay {
            let make = |pack: gtk::PackType, align: gtk::Align| {
                let controls = gtk::WindowControls::new(pack);
                controls.set_halign(align);
                controls.set_valign(gtk::Align::Start);
                controls.set_margin_start(MARGIN);
                controls.set_margin_end(MARGIN);
                controls.set_decoration_layout(Some(&layout));
                crate::window::controls_scheme(&controls, crate::window::main_dark(surface));
                overlay.add_overlay(&controls);
                // The decoration layout changed (or first known).
                let weak = Rc::downgrade(surface);
                controls.connect_empty_notify(move |_| {
                    if let Some(surface) = weak.upgrade() {
                        update_area(&surface);
                    }
                });
                controls
            };
            let start = make(gtk::PackType::Start, gtk::Align::Start);
            let end = make(gtk::PackType::End, gtk::Align::End);
            *c.controls.borrow_mut() = Some((start, end));
        }
        let settings = gtk::Settings::for_display(&WidgetExt::display(window));
        let keep = c
            .decoration_watch
            .borrow()
            .as_ref()
            .is_some_and(|w| w.is_for(&settings));
        if !keep {
            let weak = Rc::downgrade(surface);
            let watch = crate::window::DecorationLayoutWatch::connect(&settings, move |_| {
                if let Some(surface) = weak.upgrade() {
                    sync_decoration_layout(&surface);
                }
            });
            let old = c.decoration_watch.borrow_mut().replace(watch);
            drop(old);
        }
    } else {
        let old = c.decoration_watch.borrow_mut().take();
        drop(old);
        let taken = c.controls.borrow_mut().take();
        if let Some((start, end)) = taken
            && let Some(overlay) = &overlay
        {
            overlay.remove_overlay(&start);
            overlay.remove_overlay(&end);
        }
    }
    update_area(surface);
    // Measured once styled: the buttons' sizes come from the theme.
    let weak: Weak<Surface> = Rc::downgrade(surface);
    glib::idle_add_local_once(move || {
        if let Some(surface) = weak.upgrade() {
            update_area(&surface);
        }
    });
}

/// The header the window shows: the title bar its owner set, or the one
/// GTK makes for client-side decorations (a `default-decoration` child).
fn header(window: &gtk::Window) -> Option<gtk::Widget> {
    window.titlebar().or_else(|| {
        let mut child = window.first_child();
        while let Some(widget) = child {
            if widget.has_css_class("default-decoration") {
                return Some(widget);
            }
            child = widget.next_sibling();
        }
        None
    })
}

/// Hides the window's header. A shown header is only hidden: giving the
/// window a title bar of its own once realized makes GTK unrealize and map
/// it again (`set_titlebar`). A window without one is decorated by the
/// window manager: then an empty, hidden title bar switches it to
/// client-side decorations without a header, which does map it again.
fn hide_header(surface: &Surface, window: &gtk::Window) {
    let c = &surface.chrome;
    match header(window) {
        Some(header) if c.empty.borrow().as_ref() != Some(&header) => {
            header.set_visible(false);
            *c.header.borrow_mut() = Some(header.downgrade());
        }
        Some(_) => {}
        None => {
            let empty: gtk::Widget = gtk::Box::new(gtk::Orientation::Horizontal, 0).upcast();
            empty.set_visible(false);
            // Realizes the window again, which applies the chrome again.
            *c.empty.borrow_mut() = Some(empty.clone());
            set_titlebar(window, Some(&empty));
        }
    }
}

/// Gives `window` a title bar of its own (or takes it away) once realized:
/// what `gtk_window_set_titlebar` does then (unrealize, set, map again if
/// it was mapped), without the warning it prints on every launch and
/// toggle.
///
/// A tiled window keeps its size (also once it floats again): GTK maps it
/// again at its default size, which does not follow the size a compositor
/// tiles it at. An app that sets its window's buttons by the window's size
/// would else see the default size after each change, change them back, and
/// never settle under a compositor that sizes a window only once it is
/// mapped (sway).
pub(crate) fn set_titlebar(window: &gtk::Window, titlebar: Option<&gtk::Widget>) {
    let widget = window.upcast_ref::<gtk::Widget>();
    let mapped = widget.is_mapped();
    let tiled = window
        .surface()
        .and_downcast::<gdk::Toplevel>()
        .is_some_and(|toplevel| sized_by_tiling(toplevel.state()));
    if mapped && tiled && window.width() > 0 && window.height() > 0 {
        window.set_default_size(window.width(), window.height());
    }
    if widget.is_realized() {
        widget.unrealize();
    }
    window.set_titlebar(titlebar);
    if mapped {
        widget.map();
    }
}

/// Whether a window in `state` has the size its tile has. Maximized or in
/// full screen it maps again in that mode, and its default size is the one
/// it returns to. Hyprland calls every window maximized: there this is
/// false, and need not be true, as it sizes a window before it is mapped.
fn sized_by_tiling(state: gdk::ToplevelState) -> bool {
    use gdk::ToplevelState as S;
    state.intersects(S::TILED | S::TOP_TILED | S::RIGHT_TILED | S::BOTTOM_TILED | S::LEFT_TILED)
        && !state.intersects(S::MAXIMIZED | S::FULLSCREEN)
}

/// Shows the header `hide_header` hid.
fn show_header(surface: &Surface, window: &gtk::Window) {
    let c = &surface.chrome;
    let header = c.header.borrow_mut().take().and_then(|w| w.upgrade());
    if let Some(header) = header {
        header.set_visible(true);
    }
    let empty = c.empty.borrow_mut().take();
    if let Some(empty) = empty
        && window.titlebar().as_ref() == Some(&empty)
    {
        set_titlebar(window, None);
    }
}

/// Tells the app the hidden title bar's area, and places the buttons in
/// it (none in full screen).
fn update_area(surface: &Surface) {
    let fullscreen = window(surface).is_some_and(|w| w.is_fullscreen());
    let area = match &*surface.chrome.controls.borrow() {
        Some((start, end)) => {
            for controls in [start, end] {
                controls.set_visible(!fullscreen && !controls.is_empty());
            }
            if fullscreen {
                Edges::default()
            } else {
                // GTK includes placement margins in measure(); exclude them
                // so centering does not depend on the previous top margin.
                let height = |w: &gtk::WindowControls| {
                    let measured = w.measure(gtk::Orientation::Vertical, -1).1;
                    (measured - w.margin_top() - w.margin_bottom()).max(0)
                };
                let width = |w: &gtk::WindowControls| {
                    if w.is_empty() {
                        0.0
                    } else {
                        (w.measure(gtk::Orientation::Horizontal, -1).1 + 2 * MARGIN) as f32
                    }
                };
                let top = surface.chrome.height.get().unwrap_or_else(|| {
                    HEADER_HEIGHT.max((height(start).max(height(end)) + 2 * MARGIN) as f32)
                });
                for controls in [start, end] {
                    let h = height(controls) as f32;
                    controls.set_margin_top(((top - h) / 2.0).round() as i32);
                }
                let (mut left, mut right) = (width(start), width(end));
                // The start is on the right in right-to-left layouts.
                if start.direction() == gtk::TextDirection::Rtl {
                    std::mem::swap(&mut left, &mut right);
                }
                Edges {
                    top: Points(top),
                    right: Points(right),
                    bottom: Points(0.0),
                    left: Points(left),
                }
            }
        }
        // The app draws its own buttons: the bar keeps its height, no
        // buttons take its ends.
        None if hidden(surface) && !fullscreen => Edges {
            top: Points(surface.chrome.height.get().unwrap_or(HEADER_HEIGHT)),
            ..Edges::default()
        },
        None => Edges::default(),
    };
    let mut env = surface.environment.get();
    if env.title_bar != area {
        env.title_bar = area;
        surface.set_environment(env);
    }
}

/// Handles a drag region's window menu or double click. A single primary
/// press waits in input routing until it becomes a click or native drag.
pub(crate) fn press(surface: &Surface, event: &gdk::Event, x: f32, y: f32) -> bool {
    let Some(button_event) = event.downcast_ref::<gdk::ButtonEvent>() else {
        return false;
    };
    let button = button_event.button();
    if !matches!(button, gdk::BUTTON_PRIMARY | gdk::BUTTON_SECONDARY)
        || !crate::input::window_drag(surface, x, y)
    {
        return false;
    }
    // The window the press is in: the main one or one of the app's own.
    let Some(window) = crate::input::event_window(surface) else {
        return false;
    };
    let Some(toplevel) = window.surface().and_downcast::<gdk::Toplevel>() else {
        return false;
    };
    if button == gdk::BUTTON_SECONDARY {
        let _ = toplevel.show_window_menu(event);
        return true;
    }
    let Some((sx, sy)) = event.position() else {
        return false;
    };
    let time = event.time();
    let c = &surface.chrome;
    let settings = gtk::Settings::default();
    let (interval, distance) = settings.as_ref().map_or((400, 5), |s| {
        (s.gtk_double_click_time(), s.gtk_double_click_distance())
    });
    let double = c.last_press.get().is_some_and(|(t, px, py)| {
        time.wrapping_sub(t) <= interval as u32
            && (sx - px).abs() <= distance as f64
            && (sy - py).abs() <= distance as f64
    });
    if double {
        c.last_press.set(None);
        let action = settings
            .and_then(|s| s.gtk_titlebar_double_click())
            .map(|a| a.to_string());
        let allowed = crate::window::allowed(surface, &window);
        match action.as_deref().unwrap_or("toggle-maximize") {
            "minimize" if allowed.minimizable => window.minimize(),
            "none" | "lower" | "minimize" => {}
            "menu" => {
                let _ = toplevel.show_window_menu(event);
            }
            _ if allowed.maximizable => toggle_maximize(&window),
            _ => {}
        }
        return true;
    }
    c.last_press.set(Some((time, sx, sy)));
    false
}

/// Starts native movement once a draggable background press crosses GTK's threshold.
pub(crate) fn begin_move(surface: &Surface, event: &gdk::Event) {
    let Some(window) = crate::input::event_window(surface) else {
        return;
    };
    surface.chrome.last_press.set(None);
    if !crate::window::allowed(surface, &window).movable {
        return;
    }
    let Some(toplevel) = window.surface().and_downcast::<gdk::Toplevel>() else {
        return;
    };
    let Some((sx, sy)) = event.position() else {
        return;
    };
    surface.chrome.last_press.set(None);
    if let Some(device) = event.device() {
        toplevel.begin_move(&device, gdk::BUTTON_PRIMARY as i32, sx, sy, event.time());
    }
}

// --- Menus ------------------------------------------------------------------------------

/// The roles Linux has no counterpart for: hiding the other apps and
/// showing them again are macOS's. Their items are left out, with a warning
/// so the app knows why. `About` stays (the app hears it, and shows its own
/// panel) and `Hide` minimizes the window.
fn unsupported(role: Option<MenuRole>) -> bool {
    let skip = matches!(role, Some(MenuRole::HideOthers | MenuRole::ShowAll));
    // Once per role: menus are rebuilt and searched for shortcuts often.
    static WARNED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let bit = if role == Some(MenuRole::ShowAll) {
        2
    } else {
        1
    };
    if skip && WARNED.fetch_or(bit, std::sync::atomic::Ordering::Relaxed) & bit == 0 {
        log::warn!("nsh: menu role {role:?} has no Linux equivalent; the item is left out");
    }
    skip
}

/// The shortcut as a GTK accelerator (`<Control><Shift>n`).
pub(crate) fn accelerator(shortcut: &Shortcut) -> Option<String> {
    let mut out = String::new();
    for (on, name) in [
        (shortcut.ctrl, "<Control>"),
        (shortcut.alt, "<Alt>"),
        (shortcut.shift, "<Shift>"),
        (shortcut.meta, "<Super>"),
    ] {
        if on {
            out.push_str(name);
        }
    }
    let key = match shortcut.key {
        Key::Char(c) => keysym_name(c)?,
        Key::Enter => "Return".into(),
        Key::Escape => "Escape".into(),
        Key::Tab => "Tab".into(),
        Key::Backspace => "BackSpace".into(),
        Key::Delete => "Delete".into(),
        Key::Insert => "Insert".into(),
        Key::Space => "space".into(),
        Key::Up => "Up".into(),
        Key::Down => "Down".into(),
        Key::Left => "Left".into(),
        Key::Right => "Right".into(),
        Key::Home => "Home".into(),
        Key::End => "End".into(),
        Key::PageUp => "Page_Up".into(),
        Key::PageDown => "Page_Down".into(),
        Key::F(n) => format!("F{n}"),
        Key::PrintScreen => "Print".into(),
    };
    out.push_str(&key);
    Some(out)
}

/// A menu item's shortcut as NSH writes it on Linux: `Ctrl+Alt+Shift+Super+K`,
/// [`Shortcut::label`]'s order and names with the Super key's Linux name
/// (as `nsh/keymap`'s `label` writes it here).
fn shortcut_label(shortcut: &Shortcut) -> String {
    let mut text = Shortcut {
        meta: false,
        ..*shortcut
    }
    .label();
    if shortcut.meta {
        let at = text.len() - shortcut.key.label().len();
        text.insert_str(at, "Super+");
    }
    text
}

/// Writes the shortcuts of `menu`'s items (and of its submenus) as NSH
/// does: GTK labels an item's `accel` with `gtk_accelerator_get_label`,
/// which puts Shift first (`Shift+Ctrl+D`). `labels` maps each accelerator
/// to its label ([`shortcut_label`]). A model button labels its accelerator
/// as it is given one and as it is rooted, so this runs once the menu is in
/// its window.
fn relabel_shortcuts(menu: &gtk::Widget, labels: &[(String, String)]) {
    if labels.is_empty() {
        return;
    }
    let mut next = Some(menu.clone());
    let mut stack = Vec::new();
    while let Some(widget) = next {
        if widget.find_property("accel").is_some()
            && let Some(accel) = widget.property::<Option<String>>("accel")
            && let Some((_, label)) = labels.iter().find(|(a, _)| *a == accel)
            && let Some(text) = accelerator_label(&widget)
        {
            text.set_label(label);
        }
        if let Some(sibling) = widget.next_sibling().filter(|_| widget != *menu) {
            stack.push(sibling);
        }
        next = widget.first_child().or_else(|| stack.pop());
    }
}

/// The label a model button shows its accelerator in (in a box of its
/// own).
fn accelerator_label(button: &gtk::Widget) -> Option<gtk::Label> {
    let mut child = button.first_child();
    while let Some(c) = child {
        if c.css_name() == "accelerator" {
            return c.downcast().ok();
        }
        if let Some(label) = accelerator_label(&c) {
            return Some(label);
        }
        child = c.next_sibling();
    }
    None
}

/// The X keysym name of a character key (`n`, `1`, `comma`), as GTK
/// accelerators write it.
fn keysym_name(c: char) -> Option<String> {
    if c.is_ascii_alphanumeric() {
        return Some(c.to_string());
    }
    Some(
        match c {
            '+' => "plus",
            '-' => "minus",
            '=' => "equal",
            ',' => "comma",
            '.' => "period",
            '/' => "slash",
            '\\' => "backslash",
            ';' => "semicolon",
            '\'' => "apostrophe",
            '`' => "grave",
            '[' => "bracketleft",
            ']' => "bracketright",
            _ => return None,
        }
        .to_owned(),
    )
}

/// A menu model of `items`, their actions added to `group` (named in
/// `prefix`).
struct Builder<'a> {
    surface: Weak<Surface>,
    group: &'a gio::SimpleActionGroup,
    prefix: &'a str,
    next: u32,
    /// The items' shortcuts: (accelerator, action).
    shortcuts: Vec<(String, gio::SimpleAction)>,
    /// The items' shortcut labels: (accelerator, NSH's label of it).
    labels: Vec<(String, String)>,
}

impl Builder<'_> {
    /// Sets `item`'s `icon` attribute. GTK shows none today: `GtkModelButton`
    /// shows its image only without text or in an iconic section
    /// (`update_visibility`: `has_icon && (iconic || !has_text)`). The
    /// attribute keeps the model complete for a change there, or for the
    /// custom rows that would show it.
    fn set_icon(&self, item: &gio::MenuItem, icon: Option<&ImageSource>) {
        let surface = self.surface.upgrade();
        if let (Some(surface), Some(icon)) = (surface, icon)
            && let Some(icon) = crate::image::menu_icon(&surface, icon)
        {
            item.set_icon(&icon);
        }
    }

    fn menu(&mut self, items: &[MenuItem]) -> gio::Menu {
        let menu = gio::Menu::new();
        let mut section = gio::Menu::new();
        for item in items {
            match item {
                MenuItem::Separator => {
                    if section.n_items() > 0 {
                        menu.append_section(None, &section);
                        section = gio::Menu::new();
                    }
                }
                MenuItem::Submenu {
                    label,
                    enabled,
                    items,
                    icon,
                    ..
                } => {
                    let sub = self.menu(items);
                    let item = gio::MenuItem::new_submenu(Some(&label.replace('_', "__")), &sub);
                    self.set_icon(&item, icon.as_ref());
                    if !enabled {
                        // A submenu opens while its `submenu-action` is
                        // enabled.
                        let name = self.name("submenu");
                        let action = gio::SimpleAction::new(&name, None);
                        action.set_enabled(false);
                        self.group.add_action(&action);
                        let detailed = format!("{}.{name}", self.prefix);
                        item.set_attribute_value("submenu-action", Some(&detailed.to_variant()));
                    }
                    section.append_item(&item);
                }
                MenuItem::Action(a) => {
                    if unsupported(a.role) {
                        continue;
                    }
                    let name = self.name("item");
                    let action = match a.checked {
                        Some(checked) => {
                            gio::SimpleAction::new_stateful(&name, None, &checked.to_variant())
                        }
                        None => gio::SimpleAction::new(&name, None),
                    };
                    action.set_enabled(a.enabled);
                    let (weak, id, role) = (self.surface.clone(), a.id, a.role);
                    action.connect_activate(move |_, _| {
                        if let Some(surface) = weak.upgrade() {
                            choose(&surface, id, role);
                        }
                    });
                    self.group.add_action(&action);
                    let label = if a.label.is_empty() {
                        a.role.map_or("", MenuRole::label)
                    } else {
                        &a.label
                    };
                    let detailed = format!("{}.{name}", self.prefix);
                    let item = gio::MenuItem::new(Some(&label.replace('_', "__")), Some(&detailed));
                    self.set_icon(&item, a.icon.as_ref());
                    if let Some(accel) = a.shortcut.as_ref().and_then(accelerator) {
                        item.set_attribute_value("accel", Some(&accel.to_variant()));
                        if let Some(shortcut) = &a.shortcut {
                            self.labels.push((accel.clone(), shortcut_label(shortcut)));
                        }
                        // The editing roles' keys stay the text field's.
                        if !a.role.is_some_and(MenuRole::edits_text) {
                            self.shortcuts.push((accel, action.clone()));
                        }
                    }
                    section.append_item(&item);
                }
            }
        }
        if section.n_items() > 0 {
            menu.append_section(None, &section);
        }
        menu
    }

    fn name(&mut self, kind: &str) -> String {
        self.next += 1;
        format!("{kind}-{}", self.next)
    }
}

/// Installs the application menu on `window`: its actions, shortcuts and
/// the menu bar (or removes them).
fn install_menu(surface: &Rc<Surface>, window: &gtk::Window) {
    let c = &surface.chrome;
    *c.menu_shortcuts.borrow_mut() = None;
    let menu = c.menu.borrow().clone();
    let Some(items) = menu else {
        window.insert_action_group("nsh", None::<&gio::ActionGroup>);
        set_menu_bar(surface, None);
        return;
    };
    let group = gio::SimpleActionGroup::new();
    let mut builder = Builder {
        surface: Rc::downgrade(surface),
        group: &group,
        prefix: "nsh",
        next: 0,
        shortcuts: Vec::new(),
        labels: Vec::new(),
    };
    let model = builder.menu(&items);
    window.insert_action_group("nsh", Some(&group));
    let shortcuts: Vec<_> = builder
        .shortcuts
        .into_iter()
        .filter_map(|(accel, action)| {
            let trigger = gtk::ShortcutTrigger::parse_string(&accel)?;
            Some((trigger, action))
        })
        .collect();
    *c.menu_shortcuts.borrow_mut() = if shortcuts.is_empty() {
        None
    } else {
        Some(shortcuts.into())
    };
    // Linux windows show no menu bar of their own: the app decides where
    // its menus open (a menu button in its title bar). The menu's
    // shortcuts and actions stay.
    let _ = model;
    set_menu_bar(surface, None);
}

/// The application menu's shortcut for `event`, as GTK's
/// `ShortcutController` runs it: exact triggers before partial ones
/// (layout fallbacks), in menu order, stopping at the action that takes
/// the key. True when one did.
///
/// [`crate::key_focus::press`] runs this after the app's bindings
/// (`keymap::claims`) and the focused view's raw keys and capture, and
/// before the defaults: a capture takes a menu key, and the menu still
/// works where no view hears raw keys (a native field, no focus).
///
/// The actions run from the menu's own group, not by name from the key's
/// widget: the group is on the surface's window (a standalone app's host
/// window, which never shows), while the keys come from the window they
/// go to, one of the app's own ([`crate::window`]), where `nsh.item-N`
/// names nothing.
pub(crate) fn menu_shortcut(surface: &Surface, event: &gdk::Event) -> bool {
    let shortcuts = surface.chrome.menu_shortcuts.borrow().clone();
    let Some(shortcuts) = shortcuts else {
        return false;
    };
    // GTK discards partial candidates as soon as an exact one exists.
    let mut exact = false;
    for (trigger, action) in shortcuts.iter() {
        if trigger.trigger(event, false) == gdk::KeyMatch::Exact {
            exact = true;
            if activate(action) {
                return true;
            }
        }
    }
    if exact {
        return false;
    }
    shortcuts.iter().any(|(trigger, action)| {
        trigger.trigger(event, false) == gdk::KeyMatch::Partial && activate(action)
    })
}

/// Runs `action` as GTK's `NamedAction` does: only while it is enabled.
fn activate(action: &gio::SimpleAction) -> bool {
    if !action.is_enabled() {
        return false;
    }
    action.activate(None);
    true
}

/// Shows `model` as the menu bar above the app (none: removes it).
fn set_menu_bar(surface: &Rc<Surface>, model: Option<&gio::Menu>) {
    let c = &surface.chrome;
    let Some(slot) = c.slot.borrow().as_ref().and_then(|w| w.upgrade()) else {
        return;
    };
    if let Some(old) = c.bar.borrow_mut().take() {
        slot.remove(&old);
    }
    if let Some(model) = model {
        let bar = gtk::PopoverMenuBar::from_model(Some(model));
        crate::key_focus::observe_popovers(surface, bar.upcast_ref());
        slot.append(&bar);
        *c.bar.borrow_mut() = Some(bar);
    }
    show_menu_bar(surface);
}

/// Closes the menu bar's open menu, as the app is hidden
/// ([`crate::popup::close_menus`]).
pub(crate) fn close_bar_menus(surface: &Surface) {
    let bar = surface.chrome.bar.borrow().clone();
    if let Some(bar) = bar {
        crate::popup::close_menus(bar.upcast_ref());
    }
}

/// The menu bar shows unless the title bar is hidden or the window is in
/// full screen.
fn show_menu_bar(surface: &Surface) {
    let fullscreen = window(surface).is_some_and(|w| w.is_fullscreen());
    if let Some(bar) = &*surface.chrome.bar.borrow() {
        bar.set_visible(!hidden(surface) && !fullscreen);
    }
}

/// Shows a context menu at `at` (root coordinates) or at the pointer.
/// Chooses the item of the app's open context menu at the end of `path`
/// (the labels of the submenus on the way, then its own), as a click on it
/// does: the item is carried out and the menu closes (`nsh test --target
/// linux`).
#[cfg(feature = "dev")]
pub(crate) fn choose_open_menu(surface: &Rc<Surface>, path: &[String]) -> Result<(), String> {
    let (items, menu) = surface
        .chrome
        .open_popup
        .borrow()
        .clone()
        .ok_or("no context menu is open")?;
    let mut level: &[MenuItem] = &items;
    let mut chosen = None;
    for (n, label) in path.iter().enumerate() {
        let last = n + 1 == path.len();
        let item = level
            .iter()
            .find(|item| match item {
                MenuItem::Action(action) => last && action.label == *label,
                MenuItem::Submenu { label: l, .. } => !last && l == label,
                MenuItem::Separator => false,
            })
            .ok_or_else(|| format!("the menu has no item {label:?}"))?;
        match item {
            MenuItem::Action(action) => chosen = Some((action.id, action.role)),
            MenuItem::Submenu { items, .. } => level = items,
            MenuItem::Separator => {}
        }
    }
    let (id, role) = chosen.ok_or("no item chosen")?;
    // What the item's action does.
    choose(surface, id, role);
    crate::popup::close_menu(surface, menu.upcast_ref());
    Ok(())
}

/// Closes the app's open context menu with nothing chosen.
#[cfg(feature = "dev")]
pub(crate) fn close_open_menu(surface: &Surface) -> Result<(), String> {
    let (_, menu) = surface
        .chrome
        .open_popup
        .borrow()
        .clone()
        .ok_or("no context menu is open")?;
    crate::popup::close_menu(surface, menu.upcast_ref());
    Ok(())
}

fn popup(surface: &Rc<Surface>, items: &[MenuItem], at: Option<(f32, f32)>) {
    // In the window the user acted in last (one of the app's own or the
    // main one), at a point of its content.
    let root = crate::input::event_root(surface);
    let Some(window) = root.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let group = gio::SimpleActionGroup::new();
    let mut builder = Builder {
        surface: Rc::downgrade(surface),
        group: &group,
        prefix: "nshpopup",
        next: 0,
        shortcuts: Vec::new(),
        labels: Vec::new(),
    };
    let model = builder.menu(items);
    window.insert_action_group("nshpopup", Some(&group));
    let (x, y) = at
        .or_else(|| crate::input::last_pointer(surface))
        .unwrap_or_default();
    let menu = gtk::PopoverMenu::from_model_full(&model, gtk::PopoverMenuFlags::NESTED);
    crate::key_focus::observe_popovers(surface, menu.upcast_ref());
    #[cfg(feature = "dev")]
    {
        *surface.chrome.open_popup.borrow_mut() = Some((items.into(), menu.clone()));
    }
    menu.set_parent(&root);
    // Once in the window: a model button labels its accelerator as it is
    // rooted.
    relabel_shortcuts(menu.upcast_ref(), &builder.labels);
    menu.set_has_arrow(false);
    menu.set_halign(gtk::Align::Start);
    menu.set_position(gtk::PositionType::Bottom);
    menu.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    *surface.chrome.shown_popup.borrow_mut() = Some(menu.clone());
    // Unparented once closed, after the chosen item's action ran; then the
    // app's `Menu.popup` promise settles.
    let weak = Rc::downgrade(surface);
    menu.connect_closed(move |menu| {
        if let Some(surface) = weak.upgrade() {
            let mut shown = surface.chrome.shown_popup.borrow_mut();
            if shown.as_ref() == Some(menu) {
                *shown = None;
            }
        }
        let menu = menu.clone();
        let weak = weak.clone();
        glib::idle_add_local_once(move || {
            menu.unparent();
            if let Some(surface) = weak.upgrade() {
                #[cfg(feature = "dev")]
                surface.chrome.open_popup.borrow_mut().take();
                let by_core = {
                    let mut closed = surface.chrome.closed_by_core.borrow_mut();
                    let by_core = closed.as_ref() == Some(&menu);
                    if by_core {
                        *closed = None;
                    }
                    by_core
                };
                if by_core {
                    return;
                }
                surface.event(
                    ROOT_ID,
                    EventKind::Menu,
                    EventPayload::Map(vec![
                        ("id", PayloadValue::Number(0.0)),
                        ("closed", PayloadValue::Bool(true)),
                    ]),
                );
            }
        });
    });
    crate::key_focus::popup_menu(surface, &menu);
}

/// An item was chosen: the platform carries out its role, the app hears
/// about the rest.
pub(crate) fn choose(surface: &Rc<Surface>, id: u32, role: Option<MenuRole>) {
    match role {
        Some(MenuRole::Quit) if crate::app::request_quit(surface) => {}
        // A view embedded in another app closes its window, as before.
        Some(MenuRole::Quit) => close(surface),
        // As the user closing it from a menu (`closeOnPress` applies).
        Some(MenuRole::Close) => {
            if let Some(window) = window(surface) {
                glib::idle_add_local_once(move || {
                    crate::window::press_close(&window, CloseReason::Menu)
                });
            }
        }
        Some(MenuRole::Minimize | MenuRole::Hide) => {
            if let Some(window) = window(surface) {
                window.minimize();
            }
        }
        Some(MenuRole::Zoom) => {
            if let Some(window) = window(surface) {
                toggle_maximize(&window);
            }
        }
        Some(MenuRole::ToggleFullScreen) => {
            if let Some(window) = window(surface) {
                window.set_fullscreened(!window.is_fullscreen());
            }
        }
        Some(role) if role.edits_text() => {
            let name = match role {
                MenuRole::Undo => "text.undo",
                MenuRole::Redo => "text.redo",
                MenuRole::Cut => "clipboard.cut",
                MenuRole::Copy => "clipboard.copy",
                MenuRole::Paste => "clipboard.paste",
                _ => "selection.select-all",
            };
            // Once the menu closed and gave the focus back to the field.
            // The bindings of the role's key where the focus is come first,
            // as when the key is pressed (a focused table copies its
            // cells); else the focused widget's own action.
            let weak = Rc::downgrade(surface);
            glib::idle_add_local_once(move || {
                let Some(surface) = weak.upgrade() else {
                    return;
                };
                if crate::keymap::menu_command(&surface, role) {
                    return;
                }
                if let Some(focus) = window(&surface).and_then(|w| GtkWindowExt::focus(&w)) {
                    let _ = focus.activate_action(name, None);
                }
            });
        }
        _ => {}
    }
    if id != 0 {
        crate::text_input::flush_in(crate::window::key_root(surface).upcast_ref());
        surface.event(
            ROOT_ID,
            EventKind::Menu,
            EventPayload::Map(vec![("id", PayloadValue::Number(id as f64))]),
        );
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        desktop::{MenuAction, Shortcut},
        keymap::When,
    };

    use super::*;
    use crate::gtk_test::{self, show, wait_until};

    fn item(id: u32, shortcut: &str) -> MenuItem {
        MenuItem::Action(MenuAction {
            id,
            label: format!("Item {id}"),
            shortcut: Some(Shortcut::parse(shortcut, false).expect("a shortcut")),
            enabled: true,
            checked: None,
            role: None,
            when: When::Auto,
            icon: None,
            symbol: None,
            destructive: false,
            subtitle: None,
        })
    }

    /// The text of every accelerator label under `widget`.
    fn accelerators(widget: &gtk::Widget, out: &mut Vec<String>) {
        if widget.css_name() == "accelerator"
            && let Some(label) = widget.downcast_ref::<gtk::Label>()
        {
            out.push(label.label().into());
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            accelerators(&c, out);
            child = c.next_sibling();
        }
    }

    #[test]
    fn a_context_menu_writes_shortcuts_as_nsh_does() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let window = show(&surface);
            assert!(wait_until(|| surface.root.is_mapped()));
            let items: Arc<[MenuItem]> = vec![
                item(1, "mod+shift+d"),
                item(2, "mod+alt+shift+k"),
                item(3, "mod+meta+f"),
                MenuItem::Submenu {
                    label: "More".into(),
                    enabled: true,
                    items: vec![item(4, "shift+f5")],
                    icon: None,
                    symbol: None,
                    inline: false,
                },
            ]
            .into();
            command(&surface, &DesktopCommand::PopupMenu { items, at: None });
            let menu = surface
                .chrome
                .shown_popup
                .borrow()
                .clone()
                .expect("the menu");
            let mut labels = Vec::new();
            accelerators(menu.upcast_ref(), &mut labels);
            menu.popdown();
            window.destroy();
            assert_eq!(
                labels,
                [
                    "Ctrl+Shift+D",
                    "Ctrl+Alt+Shift+K",
                    "Ctrl+Super+F",
                    "Shift+F5"
                ]
            );
        });
    }

    struct RestoreDecorationLayout {
        settings: gtk::Settings,
        previous: Option<glib::GString>,
    }

    impl RestoreDecorationLayout {
        fn set(layout: &str) -> Self {
            let settings = gtk::Settings::default().expect("GTK settings");
            let previous = settings.gtk_decoration_layout();
            settings.set_gtk_decoration_layout(Some(layout));
            Self { settings, previous }
        }
    }

    impl Drop for RestoreDecorationLayout {
        fn drop(&mut self) {
            self.settings
                .set_gtk_decoration_layout(self.previous.as_deref());
        }
    }

    #[test]
    fn hidden_title_bar_controls_omit_icon_and_follow_layout_changes() {
        gtk_test::run(|| {
            let restore = RestoreDecorationLayout::set("icon:minimize,maximize,close");
            let surface = gtk_test::surface();
            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(&surface.root));
            let slot = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
            outer.append(&slot);
            outer.append(&overlay);
            attach(&surface, &overlay, &slot);

            let window = gtk::Window::new();
            window.set_default_size(320, 200);
            window.set_icon_name(Some("application-x-executable"));
            window.set_child(Some(&outer));
            window.present();
            assert!(wait_until(|| surface.root.is_mapped()));

            let mut hidden = TitleBarOptions::default();
            hidden.style = TitleBarStyle::Hidden;
            hidden.height = Some(Points(51.0));
            set_title_bar(&surface, &hidden);
            assert!(wait_until(|| {
                surface.environment.get().title_bar.right > Points(0.0)
            }));

            let (start, end) = window_controls(&surface).expect("hidden title bar controls");
            assert_eq!(
                start.decoration_layout().as_deref(),
                Some(":minimize,maximize,close")
            );
            assert!(start.is_empty(), "start controls must omit the app icon");
            assert!(!end.is_empty());
            let initial = surface.environment.get().title_bar;
            assert_eq!(initial.left, Points(0.0));
            assert!(initial.right > Points(0.0));

            restore
                .settings
                .set_gtk_decoration_layout(Some("close,minimize,maximize:menu"));
            assert!(wait_until(|| {
                let area = surface.environment.get().title_bar;
                area.left > Points(0.0) && area.right == Points(0.0)
            }));
            assert_eq!(
                start.decoration_layout().as_deref(),
                Some("close,minimize,maximize:")
            );
            assert!(!start.is_empty());
            assert!(end.is_empty());

            set_title_bar(&surface, &TitleBarOptions::default());
            assert!(window_controls(&surface).is_none());
            assert!(surface.chrome.decoration_watch.borrow().is_none());
            assert_eq!(surface.environment.get().title_bar, Edges::default());

            window.destroy();
            drop(restore);
        });
    }

    #[test]
    fn only_a_tiled_window_keeps_its_size_with_a_new_title_bar() {
        use gdk::ToplevelState as S;
        // What sway gives a tiled window.
        let edges = S::TOP_TILED | S::RIGHT_TILED | S::BOTTOM_TILED | S::LEFT_TILED;
        assert!(sized_by_tiling(S::FOCUSED | edges));
        assert!(sized_by_tiling(S::LEFT_TILED));
        // GTK's default size follows a floating window's, or is one the
        // app just asked for.
        assert!(!sized_by_tiling(S::FOCUSED));
        // Also what Hyprland gives every window.
        assert!(!sized_by_tiling(S::MAXIMIZED | edges));
        assert!(!sized_by_tiling(S::FULLSCREEN | edges));
    }

    #[test]
    fn app_drawn_controls_add_no_gtk_buttons_and_keep_the_bar_height() {
        gtk_test::run(|| {
            let restore = RestoreDecorationLayout::set(":minimize,maximize,close");
            let surface = gtk_test::surface();
            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(&surface.root));
            let slot = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
            outer.append(&slot);
            outer.append(&overlay);
            attach(&surface, &overlay, &slot);

            let window = gtk::Window::new();
            window.set_default_size(320, 200);
            window.set_child(Some(&outer));
            window.present();
            assert!(wait_until(|| surface.root.is_mapped()));

            let mut app = TitleBarOptions::default();
            app.style = TitleBarStyle::Hidden;
            app.height = Some(Points(51.0));
            app.controls = TitleBarControls::App;
            set_title_bar(&surface, &app);
            let bar = Edges {
                top: Points(51.0),
                ..Edges::default()
            };
            assert!(wait_until(|| surface.environment.get().title_bar == bar));
            assert!(window_controls(&surface).is_none());
            assert!(surface.chrome.decoration_watch.borrow().is_none());
            // The header is hidden, not removed: GTK keeps drawing the
            // client-side frame (shadow, rounded corners, resize edges).
            let header = header(&window).expect("a header kept for client-side decorations");
            assert!(!header.is_visible());
            assert!(window.is_decorated());

            // Back to the system's buttons, then to the app's again.
            let mut system = app;
            system.controls = TitleBarControls::System;
            set_title_bar(&surface, &system);
            assert!(wait_until(|| {
                surface.environment.get().title_bar.right > Points(0.0)
            }));
            assert!(window_controls(&surface).is_some());
            set_title_bar(&surface, &app);
            assert!(wait_until(|| surface.environment.get().title_bar == bar));
            assert!(window_controls(&surface).is_none());

            window.destroy();
            drop(restore);
        });
    }
}
