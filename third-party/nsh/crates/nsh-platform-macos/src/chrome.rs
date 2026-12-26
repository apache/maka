//! The window's chrome (`nsh/desktop`): its title, the hidden title bar,
//! drag regions, the application menu and context menus.
//!
//! - **Hidden title bar** ([`TitleBarStyle::Hidden`]): the window gets a
//!   full-size content view under a transparent, untitled title bar, so the
//!   app draws up to the window's top edge while the traffic lights stay.
//!   The environment's `title_bar` reports the bar's height (the window's
//!   frame above its content layout rectangle) and the traffic lights'
//!   width. With the app's own bar height ([`TrafficLights`]) NSH centers
//!   the traffic lights in it itself and reports that height.
//! - **Full screen**: AppKit shows the title bar only while the pointer is
//!   at the top of the screen, sliding it into a window of its own. Where
//!   the menu bar stays above the window, NSH keeps the traffic lights in
//!   the app's bar instead: they fade in and out where they are, following
//!   AppKit's reveal, and the bar's area reports their width only while
//!   they show, so the app's bar makes room for them and gives it back
//!   (`nsh/base`'s `TitleBar` animates that). Where the menu bar slides
//!   down over the window too, the area is zero and AppKit's bar shows as
//!   it does. It attaches no toolbar for it:
//!   from macOS 26 a window with a toolbar gets larger corners than one
//!   with only a title bar.
//! - **Drag regions**: a left press on a view marked `windowDrag`, or on
//!   the strip of a hidden title bar that no view claims
//!   ([`crate::input::window_drag`]), moves the window: once the pointer
//!   leaves the press's slop, the window follows it (AppKit's
//!   `performWindowDragWithEvent:` no longer moves it with a press whose
//!   drags were already taken off the queue), and a double click does what the user chose in
//!   System Settings (`AppleActionOnDoubleClick`: zoom, minimize or
//!   nothing). A single click without dragging reaches the app on release,
//!   so overlays can close. This works with the system's title bar too.
//!   The window server ignores that drag for a non-activating panel, so
//!   such a panel follows the pointer itself, its top kept below the menu
//!   bar as the window server keeps a window's.
//! - **Menus** are `NSMenu`s: the application menu is the app's main menu
//!   (its first submenu is the app menu, which AppKit titles with the app's
//!   name), context menus pop up in the root view. Items with a role use
//!   AppKit's standard actions with no target, so the responder chain
//!   carries them out (the focused field's `copy:`, the application's
//!   `terminate:`); an item with a role is never reported to the app.
//!   Other items target an [`MenuTarget`] of the surface, which reports
//!   their id as [`EventKind::Menu`]. Popup and context menus instead bind
//!   items to a per-menu [`PopupMenuTarget`] and dispatch the chosen id
//!   once AppKit's modal menu tracking loop exits. AppKit enables the items as it
//!   validates the menu, as it does its own: a role is enabled when the
//!   responder chain can carry it out (`Undo` with something to undo,
//!   `Paste` in a field), and gets AppKit's title for the state (`Exit
//!   Full Screen`). A disabled item's action is one nothing answers. The
//!   main menu the app replaced is kept and comes back with
//!   `setApplicationMenu(null)`, when the app stops (another app loads in
//!   its view) or when its view goes, if the app's bar is the one shown:
//!   with several views, the original comes back as the last bar shown
//!   comes down.
//! - Context menus track the mouse in a loop of their own, so they are
//!   shown from the main queue once the batch is applied, never while it
//!   is.

use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
    rc::Rc,
    sync::Arc,
};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use nsh_core::{
    EventKind, EventPayload, ImageSource, NodeId, PayloadValue, ROOT_ID,
    desktop::{
        DesktopCommand, Key, MenuAction, MenuItem, MenuLabels, MenuRole, Shortcut,
        TitleBarControls, TitleBarOptions, TitleBarStyle, WindowEvent, WindowFrame, menu_icon,
    },
    geometry::{DevicePixels, Edges, Points, size},
};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class,
    msg_send,
    rc::{Retained, Weak},
    runtime::{AnyObject, ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSButton, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSImage,
    NSMenu, NSMenuItem, NSRunningApplication, NSScreen, NSView, NSViewFrameDidChangeNotification,
    NSWindow, NSWindowButton, NSWindowDidMoveNotification, NSWindowDidResizeNotification,
    NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_graphics::CGImage;
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
    NSString, NSUserDefaults, ns_string,
};

use crate::surface::Surface;

/// The main menu and the Windows menu that were installed before an app
/// replaced them.
type OriginalMenu = (Option<Retained<NSMenu>>, Option<Retained<NSMenu>>);

/// The title bar's height when AppKit cannot tell (macOS 11 and later).
const TITLE_BAR_HEIGHT: f32 = 28.0;
/// The traffic lights' width when AppKit cannot tell.
const TRAFFIC_LIGHTS_WIDTH: f32 = 78.0;

thread_local! {
    /// The app's name for the app menu's roles ("Quit Gallery"), set by
    /// [`crate::run_app`].
    static APP_NAME: RefCell<Option<String>> = const { RefCell::new(None) };
    /// The main menu before an app set its own: `setApplicationMenu(null)`
    /// brings it back.
    static ORIGINAL_MENU: RefCell<Option<OriginalMenu>> = const { RefCell::new(None) };
    /// The Services menu before an app set its own menu bar, brought back
    /// with [`ORIGINAL_MENU`].
    static ORIGINAL_SERVICES: RefCell<Option<Retained<NSMenu>>> = const { RefCell::new(None) };
}

/// Names the app for the app menu's roles.
pub(crate) fn set_app_name(name: &str) {
    APP_NAME.with(|n| *n.borrow_mut() = Some(name.to_owned()));
}

pub(crate) fn app_name() -> String {
    APP_NAME
        .with(|n| n.borrow().clone())
        .or_else(|| {
            NSRunningApplication::currentApplication()
                .localizedName()
                .map(|s| s.to_string())
        })
        .unwrap_or_default()
}

fn dispatch_menu_id(surface: &Surface, id: isize) {
    if id > 0 {
        surface.event(
            ROOT_ID,
            EventKind::Menu,
            EventPayload::Map(vec![("id", PayloadValue::Number(id as f64))]),
        );
    }
}

define_class!(
    /// The target of a surface's menu items: reports the chosen item's tag
    /// (its id) to the surface with its key.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = u64]
    #[name = "NshMenuTarget"]
    pub(crate) struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    impl MenuTarget {
        #[unsafe(method(menuItemChosen:))]
        fn chosen(&self, item: &NSMenuItem) {
            let Some(surface) = Surface::with_key(*self.ivars()) else {
                return;
            };
            dispatch_menu_id(&surface, item.tag());
        }
    }
);

define_class!(
    /// The target of a popup or context menu's items: records the chosen
    /// item's tag so the caller can dispatch it after AppKit's modal menu
    /// tracking loop exits.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<isize>]
    #[name = "NshPopupMenuTarget"]
    pub(crate) struct PopupMenuTarget;

    unsafe impl NSObjectProtocol for PopupMenuTarget {}

    impl PopupMenuTarget {
        #[unsafe(method(popupMenuItemChosen:))]
        fn chosen(&self, item: &NSMenuItem) {
            self.ivars().set(item.tag());
        }
    }
);

/// A surface's chrome.
#[derive(Default)]
pub(crate) struct Chrome {
    /// The standard menu this standalone surface owns; absent in embedded views.
    standard_menu: RefCell<Option<Retained<NSMenu>>>,
    /// The target of its menu items (made with the first menu).
    target: RefCell<Option<Retained<MenuTarget>>>,
    /// The main menu it set (`setApplicationMenu`).
    menu: RefCell<Option<Retained<NSMenu>>>,
    /// That menu's items, made again with new labels ([`relabel`]).
    menu_items: RefCell<Option<Arc<[MenuItem]>>>,
    /// The labels the core translates for this surface's language.
    pub(crate) labels: RefCell<MenuLabels>,
    /// The loads of the icons of that menu, given up with it.
    menu_icons: RefCell<Vec<crate::image::Load>>,
    /// The app listens to quit requests
    /// (`DesktopCommand::SetQuitOnRequest(false)`): the Quit item and
    /// Command-Q ask it ([`ask_quit`]).
    pub(crate) asks_quit: Cell<bool>,
    /// The context menus the core asked for ([`DesktopCommand::PopupMenu`]),
    /// counted: each shows from the run loop later, unless a
    /// [`DesktopCommand::ClosePopupMenu`] came first.
    popups_asked: Cell<u64>,
    /// How many of those a [`DesktopCommand::ClosePopupMenu`] closed: one
    /// counted up to here does not show.
    popups_closed: Cell<u64>,
    /// The context menu tracking now, for [`DesktopCommand::ClosePopupMenu`].
    open_popup: RefCell<Option<Retained<NSMenu>>>,
    /// The core closed that menu: its answer is settled, so its close is
    /// not reported (it would settle a menu shown after it).
    popup_closed_by_core: Cell<bool>,
}

/// A window's title bar as the app set it (`titleBar`).
#[derive(Default)]
pub(crate) struct TitleBar {
    pub(crate) style: Cell<TitleBarStyle>,
    /// The app's title bar's height.
    height: Cell<Option<f32>>,
    /// Where the app put the window's buttons: the close button's left edge
    /// from the window's, and optionally its top edge (else centered in the bar).
    controls_offset: Cell<Option<(f32, Option<f32>)>>,
    /// Who draws the window's buttons in a hidden title bar: `App` hides
    /// the traffic lights.
    controls_by: Cell<TitleBarControls>,
    /// NSH hid the traffic lights ([`show_traffic_lights`]): only those it
    /// hid are shown again, not ones a host hid.
    lights_hidden: Cell<bool>,
    /// The traffic lights placed in the app's bar; dropping it gives them
    /// back to AppKit.
    traffic_lights: RefCell<Option<TrafficLights>>,
    /// Set while [`place_controls`] runs: the frames it sets post the
    /// notifications that call it.
    placing: Cell<bool>,
    /// Coalesces notification-driven placement until AppKit finishes moving
    /// all buttons (and exits `_NSThemeWidget`'s re-entrancy guard).
    placement_pending: Cell<bool>,
    /// Set while a measure of the area from `contentLayoutRect` waits for
    /// AppKit's layout ([`update_area`]).
    remeasure: Cell<bool>,
    /// In full screen, the traffic lights show (or are coming in) in the
    /// app's bar ([`TrafficLights::follow_full_screen`]).
    full_screen_shown: Cell<bool>,
}

impl Chrome {
    /// Takes down the application menu the surface's app set
    /// (`setApplicationMenu`): its items and their icons' loads go, so an
    /// app loaded next starts with none, and the main menu it replaced
    /// comes back if the bar is still the one installed (another view's
    /// may have replaced it since). Its items' ids are its engine's, which
    /// would be another app's actions. Calling it again does nothing.
    pub(crate) fn remove_menu(&self, mtm: MainThreadMarker) {
        self.menu_items.take();
        self.menu_icons.take();
        let Some(bar) = self.menu.take() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        if app.mainMenu().is_some_and(|m| m == bar) {
            restore_menu(&app);
        }
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        // An app view that goes (an embedding app closed it) takes its
        // menu with it, and the one it replaced comes back.
        if let Some(mtm) = MainThreadMarker::new() {
            self.remove_menu(mtm);
        }
    }
}

fn window(surface: &Surface) -> Option<Retained<NSWindow>> {
    surface.root.ns().window()
}

pub(crate) fn full_screen(window: &NSWindow) -> bool {
    window.styleMask().contains(NSWindowStyleMask::FullScreen)
}

/// Tells the app the main window's hidden title bar's area (after a style
/// change, a resize, full screen).
pub(crate) fn update_area(surface: &Surface) {
    let bar = &surface.main_window.title_bar;
    let window = window(surface);
    let area = match &window {
        Some(window) => {
            // The buttons are placed first: whether NSH holds them decides
            // the height.
            place_controls(surface, ROOT_ID, bar, window);
            title_bar_area(bar, window)
        }
        None => Edges::default(),
    };
    let mut env = surface.environment.get();
    if env.title_bar != area {
        env.title_bar = area;
        surface.set_environment(env);
    }
    // Read from `contentLayoutRect`, the area may be the old frame's: that
    // rectangle is laid out for a new frame only after the resize, and the
    // root view's size, which the next measure waits for, may stay the
    // same. Measured again once AppKit has laid the window out.
    if let Some(window) = window
        && bar.style.get() == TitleBarStyle::Hidden
        && !full_screen(&window)
        && reads_layout_rect(&window)
        && !bar.remeasure.replace(true)
    {
        let key = surface.key();
        DispatchQueue::main().exec_async(move || {
            if let Some(surface) = Surface::with_key(key) {
                update_area(&surface);
                surface.main_window.title_bar.remeasure.set(false);
            }
        });
    }
}

impl TitleBar {
    /// The app draws the window's buttons in its hidden title bar
    /// (`controls: "app"`): the traffic lights are hidden.
    fn app_controls(&self) -> bool {
        self.style.get() == TitleBarStyle::Hidden && self.controls_by.get() == TitleBarControls::App
    }
}

/// Hides `window`'s traffic lights while the app draws its own buttons,
/// or shows them again. AppKit may make them anew when the style changes,
/// so this runs with every placement ([`place_controls`]).
fn show_traffic_lights(bar: &TitleBar, window: &NSWindow) {
    let hide = bar.app_controls();
    if !hide && !bar.lights_hidden.get() {
        return;
    }
    bar.lights_hidden.set(hide);
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(button) = window.standardWindowButton(kind)
            && button.isHidden() != hide
        {
            button.setHidden(hide);
        }
    }
}

/// Whether [`title_bar_area`] reads `window`'s toolbar height from
/// `contentLayoutRect`: a toolbar without the title bar view around the
/// window's buttons (a window without them).
fn reads_layout_rect(window: &NSWindow) -> bool {
    measured_from_layout(window.toolbar().is_some(), title_bar_view_height(window))
}

/// Whether a title bar's area is read from `contentLayoutRect`, given
/// whether the window has a toolbar and its title bar view's height.
fn measured_from_layout(toolbar: bool, title_bar_view: Option<f32>) -> bool {
    toolbar && title_bar_view.is_none()
}

/// The area of `window`'s hidden title bar `bar` over its content: its
/// height and the window's buttons' width; nothing for the system's title
/// bar. In full screen, the app's bar's height, and the buttons' width
/// while they show in it ([`keeps_controls_in_full_screen`]); nothing
/// where AppKit's bar slides down over the app with the menu bar.
pub(crate) fn title_bar_area(bar: &TitleBar, window: &NSWindow) -> Edges<Points> {
    if bar.style.get() != TitleBarStyle::Hidden {
        return Edges::default();
    }
    if full_screen(window) {
        if !keeps_controls_in_full_screen(window) {
            return Edges::default();
        }
        let left = if bar.full_screen_shown.get() && !bar.app_controls() {
            full_screen_controls_width(window, bar.controls_offset.get())
        } else {
            0.0
        };
        return Edges {
            top: Points(bar.height.get().unwrap_or(TITLE_BAR_HEIGHT)),
            left: Points(left),
            right: Points(0.0),
            bottom: Points(0.0),
        };
    }
    let frame = window.frame();
    let mask = window.styleMask() & !NSWindowStyleMask::FullSizeContentView;
    let content =
        NSWindow::contentRectForFrameRect_styleMask(frame, mask, MainThreadMarker::from(window));
    let natural = (frame.size.height - content.size.height) as f32;
    // A host's toolbar has the height AppKit gives it, and the app
    // reserves that obscured area. The title bar view that holds the
    // window's buttons and the toolbar has that height whatever the
    // window's: the content layout rectangle is only laid out for the
    // new frame later, so read during a resize it gives the old one's.
    let height = if window.toolbar().is_some() {
        title_bar_view_height(window).unwrap_or_else(|| {
            toolbar_height(frame.size.height, window.contentLayoutRect(), natural)
        })
    } else if bar.traffic_lights.borrow().is_some() || bar.app_controls() {
        // The app's bar, the traffic lights centered in it (or none).
        bar.height.get().unwrap_or(natural)
    } else {
        natural
    };
    if bar.app_controls() {
        return Edges {
            top: Points(if height > 0.0 {
                height
            } else {
                TITLE_BAR_HEIGHT
            }),
            ..Edges::default()
        };
    }
    let left = controls_width(window);
    let mut top = if height > 0.0 {
        height
    } else {
        TITLE_BAR_HEIGHT
    };
    // Buttons the app moved down take as much room under them as above.
    if let Some((_, Some(y))) = bar.controls_offset.get()
        && let Some(close) = window.standardWindowButton(NSWindowButton::CloseButton)
    {
        top = top.max(2.0 * y + close.frame().size.height as f32);
    }
    Edges {
        top: Points(top),
        left: Points(left),
        right: Points(0.0),
        bottom: Points(0.0),
    }
}

/// The width the window's buttons take at its left: the zoom button's
/// right edge and a gap.
fn controls_width(window: &NSWindow) -> f32 {
    window
        .standardWindowButton(NSWindowButton::ZoomButton)
        .map(|zoom| {
            let f = zoom.frame();
            (f.origin.x + f.size.width) as f32 + 8.0
        })
        .filter(|w| *w > 8.0)
        .unwrap_or(TRAFFIC_LIGHTS_WIDTH)
}

// In full screen we move the whole bar. The zoom button's frame is still
// relative to that bar, so include the shift when reserving space for it.
fn full_screen_controls_width(window: &NSWindow, offset: Option<(f32, Option<f32>)>) -> f32 {
    let width = controls_width(window);
    if let Some((x, _)) = offset
        && let Some(close) = window.standardWindowButton(NSWindowButton::CloseButton)
    {
        return width + x - close.frame().origin.x as f32;
    }
    width
}

/// Whether full screen `window` keeps its traffic lights in the app's bar:
/// the menu bar stays above it (the window's top is below the screen's),
/// so the lights can show at the top of the window. Where the menu bar
/// slides down over the window with AppKit's title bar, that bar shows as
/// AppKit has it.
fn keeps_controls_in_full_screen(window: &NSWindow) -> bool {
    window.screen().is_some_and(|screen| {
        let top = |r: NSRect| r.origin.y + r.size.height;
        top(screen.frame()) - top(window.frame()) >= 1.0
    })
}

/// The height of the title bar view around the window's buttons (with a
/// toolbar, the toolbar's row too), when the window has one.
fn title_bar_view_height(window: &NSWindow) -> Option<f32> {
    let button = window.standardWindowButton(NSWindowButton::CloseButton)?;
    let height = crate::view::superview(&button)?.frame().size.height;
    (height.is_finite() && height > 0.0).then_some(height as f32)
}

/// The unobscured rectangle is in window coordinates, including its origin.
fn toolbar_height(frame_height: f64, layout: NSRect, natural: f32) -> f32 {
    let height = frame_height - (layout.origin.y + layout.size.height);
    if height.is_finite() && height > 0.0 {
        height as f32
    } else {
        natural
    }
}

/// The traffic lights centered in the app's bar (`titleBar`'s `height`):
/// the title bar's container (`NSTitlebarContainerView`, the close
/// button's superview's superview) as tall as the bar, and the three
/// buttons moved down to its middle, their `x` kept. AppKit lays them out
/// again when the window resizes (every frame of a live resize), changes
/// its title or style, changes screen or leaves full screen.
///
/// Inside `NSViewFrameDidChangeNotification`, `_NSThemeWidget` is inside
/// `setFrameOrigin:ignoreRentry:`, which silently ignores re-entrant
/// `setFrameOrigin:` writes on the notifying button, and AppKit can be
/// between moving two buttons. Frame-change notifications on the
/// container, title bar view and buttons therefore always coalesce onto
/// the main queue so placement runs once AppKit's layout pass finishes.
/// `NSWindowDidResizeNotification` fires after `_updateButtonPositions`
/// has returned and before AppKit displays the resized frame, so it places
/// synchronously to keep every live-resize frame aligned without flicker.
/// Explicit offsets use the saved AppKit spacing through the same path.
/// Each placement that moves a button, and giving them back, has the
/// title bar view compute where the pointer shows their marks again
/// ([`track_hover`]).
/// A host toolbar owns its container height. Dropping this gives the
/// container and the buttons back their frames, the container its height
/// only while no toolbar has been attached since.
///
/// In full screen AppKit moves the bar into a window of its own above the
/// app's and reveals it, while the pointer is at the top of the screen, by
/// moving the container from below that window's bottom up into it (and
/// that window a few points up and back). There one is made for the
/// buttons as they are in it ([`Self::follow_full_screen`]): at each of
/// those moves they go back to the middle of the app's bar, on the screen,
/// and fade with the reveal, so they come in and go out where they are.
/// What AppKit draws behind them there (the container's other views: an
/// opaque background, a separator) is hidden while it is, so the app's
/// bar shows through. AppKit's window also moves a few points up and back
/// during the reveal, and its edge cuts through buttons held in place: so
/// while it moves, stand-ins show instead ([`StandIns`]), standard buttons
/// in the app's window at the same place, and AppKit's buttons, which have
/// the pointer's hover marks, show over them once it is back where it
/// rests.
/// Those notifications place them at once, not on the next turn, which
/// would be a frame late.
struct TrafficLights {
    window: Weak<NSWindow>,
    /// Made for the window in full screen (the bar in AppKit's window of
    /// its own): the buttons' frames are AppKit's to lay out again when it
    /// leaves.
    full_screen: bool,
    /// The container's last `y`, which tells a reveal from a hide.
    last_y: Cell<f64>,
    /// In full screen, the buttons' bar view's origin before it followed
    /// the reveal, and whether the container clipped, given back on drop.
    bar_origin: Option<NSPoint>,
    clipped: bool,
    /// In full screen, the buttons shown while AppKit's window moves.
    stand_ins: RefCell<Option<StandIns>>,
    /// The container's views behind the buttons' bar view that this hid in
    /// full screen, shown again on drop.
    hidden: RefCell<Vec<Retained<NSView>>>,
    container: Retained<NSView>,
    /// The container's height before (the system title bar's).
    container_height: f64,
    /// The buttons and their original AppKit origins, before any placement.
    buttons: Vec<(Retained<NSButton>, NSPoint)>,
    /// Frame-change and window-resize observers (tokens of the default center).
    observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    /// In full screen, the local event monitor handing the app's window
    /// the presses AppKit's bar window takes away from its bar
    /// ([`pass_through`]).
    pass_through: Option<Retained<AnyObject>>,
}

impl TrafficLights {
    /// Places the buttons of window `id` of `surface`.
    fn new(surface: &Surface, id: NodeId, window: &NSWindow) -> Option<Self> {
        let close = window.standardWindowButton(NSWindowButton::CloseButton)?;
        let bar = crate::view::superview(&close)?;
        let container = crate::view::superview(&bar)?;
        let buttons: Vec<_> = [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ]
        .into_iter()
        .filter_map(|kind| window.standardWindowButton(kind))
        .map(|button| {
            let origin = button.frame().origin;
            (button, origin)
        })
        .collect();
        let key = surface.key();
        // Frame-change notifications arrive inside `_NSThemeWidget`'s
        // `setFrameOrigin:ignoreRentry:` (where writes to the notifying
        // button are ignored) and mid-way between moving buttons. Coalesce
        // onto the main queue so placement runs once AppKit finishes.
        let in_full_screen = full_screen(window);
        let frame_block = RcBlock::new(move |_: NonNull<NSNotification>| {
            if let Some(surface) = Surface::with_key(key) {
                crate::window::with_title_bar(&surface, id, |bar| {
                    if in_full_screen
                        && !bar.placing.get()
                        && let Some(window) = crate::window::window_of(&surface, id)
                    {
                        place_controls(&surface, id, bar, &window);
                    }
                    if bar.placing.get() || bar.placement_pending.replace(true) {
                        return;
                    }
                    DispatchQueue::main().exec_async(move || {
                        if let Some(surface) = Surface::with_key(key) {
                            crate::window::with_title_bar(&surface, id, |bar| {
                                bar.placement_pending.set(false);
                                if let Some(window) = crate::window::window_of(&surface, id) {
                                    place_controls(&surface, id, bar, &window);
                                }
                            });
                        }
                    });
                });
            }
        });
        // `NSWindowDidResizeNotification` runs after `_updateButtonPositions`
        // returns and before AppKit displays the resized frame, keeping every
        // live-resize frame aligned without waiting for the next run-loop turn.
        let resize_block = RcBlock::new(move |_: NonNull<NSNotification>| {
            if let Some(surface) = Surface::with_key(key)
                && let Some(window) = crate::window::window_of(&surface, id)
            {
                crate::window::with_title_bar(&surface, id, |bar| {
                    if !bar.placing.get() {
                        place_controls(&surface, id, bar, &window);
                    }
                });
            }
        });
        let center = NSNotificationCenter::defaultCenter();
        let views = [container.as_ref(), bar.as_ref()]
            .into_iter()
            .chain(buttons.iter().map(|(button, _)| -> &NSView { button }));
        let mut observers: Vec<_> = views
            .map(|view| {
                view.setPostsFrameChangedNotifications(true);
                // SAFETY: AppKit posts it on the main thread, where the
                // block runs; the observer is removed on drop.
                unsafe {
                    center.addObserverForName_object_queue_usingBlock(
                        Some(NSViewFrameDidChangeNotification),
                        Some(view),
                        None,
                        &frame_block,
                    )
                }
            })
            .collect();
        // SAFETY: `NSWindowDidResizeNotification` is an immutable AppKit
        // constant posted on the main thread; the observer is removed on drop.
        observers.push(unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidResizeNotification),
                Some(window),
                None,
                &resize_block,
            )
        });
        // AppKit's window of the bar moves while it reveals it.
        // Until AppKit has moved the buttons into it, they may still be in
        // the app's window, which is not one to hand presses back from.
        let bar_window = in_full_screen
            .then(|| close.window())
            .flatten()
            .filter(|bar_window| !std::ptr::eq(&**bar_window, window));
        if let Some(bar_window) = &bar_window {
            // SAFETY: as above; the observer is removed on drop.
            observers.push(unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSWindowDidMoveNotification),
                    Some(bar_window),
                    None,
                    &frame_block,
                )
            });
        }
        let pass_through = bar_window
            .as_ref()
            .and_then(|bar_window| pass_through(window, bar_window, &buttons));
        Some(Self {
            window: Weak::from(window),
            full_screen: in_full_screen,
            last_y: Cell::new(container.frame().origin.y),
            bar_origin: in_full_screen.then(|| bar.frame().origin),
            clipped: container.clipsToBounds(),
            stand_ins: RefCell::new(None),
            hidden: RefCell::new(Vec::new()),
            container_height: container.frame().size.height,
            container,
            buttons,
            observers,
            pass_through,
        })
    }

    fn is_for(&self, window: &NSWindow) -> bool {
        self.window
            .load()
            .is_some_and(|w| std::ptr::eq(&*w, window))
    }

    /// Makes the container `height` tall (at least the system's bar) at
    /// the window's top and, with `center`, centers the buttons in the
    /// bar's `height`.
    fn place(&self, window: &NSWindow, height: f64, center: bool) {
        let tall = height.max(self.container_height);
        set_top(&self.container, window, tall);
        if !center {
            return;
        }
        let mut moved = None;
        for (button, _) in &self.buttons {
            let Some(bar) = crate::view::superview(button) else {
                continue;
            };
            let own = button.frame().size.height;
            // The bar's `height` is the top of the container.
            let from_top = ((height - own) / 2.0).round();
            let y = if bar.isFlipped() {
                from_top
            } else {
                bar.frame().size.height - from_top - own
            };
            let mut origin = button.frame().origin;
            if origin.y != y {
                origin.y = y;
                button.setFrameOrigin(origin);
                moved = Some(bar);
            }
        }
        if let Some(bar) = moved {
            track_hover(&bar);
        }
    }

    /// In full screen: keeps the buttons in the middle of the app's bar
    /// `height` at the top of `window` on the screen, wherever AppKit's
    /// reveal has moved their container and its window, at the reveal's
    /// opacity. Whether they are coming in (or in) after this move, when a
    /// move says.
    fn follow_full_screen(
        &self,
        window: &NSWindow,
        height: f64,
        offset: Option<(f32, Option<f32>)>,
    ) -> Option<bool> {
        let frame = self.container.frame();
        let tall = frame.size.height;
        if tall <= 0.0 {
            return None;
        }
        // AppKit's bar is hidden one container's height away from its
        // place, and in when it is at it.
        let away = frame.origin.y.abs();
        let reveal = (1.0 - away / tall).clamp(0.0, 1.0);
        let last = self.last_y.replace(frame.origin.y).abs();
        let shown = if reveal >= 1.0 {
            Some(true)
        } else if reveal <= 0.0 {
            Some(false)
        } else if away < last {
            Some(true)
        } else if away > last {
            Some(false)
        } else {
            None
        };
        self.hide_backdrop();
        // At the reveal's start the container is still mostly out of its
        // window, the buttons held in place over its edge.
        self.container.setClipsToBounds(false);
        // The buttons' bar view moves, not each button: AppKit lays the
        // buttons out again during the reveal, ignoring a move of the one
        // whose notification is running (`pitfalls.md`), so a button moved
        // alone would lag a frame.
        let (Some((close, _)), Some(bar)) = (self.buttons.first(), self.bar()) else {
            return shown;
        };
        let Some(bar_window) = close.window() else {
            return shown;
        };
        let frame = window.frame();
        let top = frame.origin.y + frame.size.height;
        let own = close.frame().size.height;
        let now = bar_window
            .convertRectToScreen(close.convertRect_toView(close.bounds(), None))
            .origin;
        let (dx, from_top) = full_screen_position(offset, frame.origin.x, now.x, height, own);
        let delta = top - from_top - own - now.y;
        if dx.abs() > 0.01 || delta.abs() > 0.01 {
            let mut origin = bar.frame().origin;
            origin.x += dx;
            origin.y += if self.container.isFlipped() {
                -delta
            } else {
                delta
            };
            bar.setFrameOrigin(origin);
        }
        // AppKit's buttons once nothing cuts them: the reveal done, its
        // window back where it rests; the stand-ins until then.
        let at = bar_window.convertRectToScreen(close.convertRect_toView(close.bounds(), None));
        let edges = bar_window.frame();
        let whole = at.origin.y >= edges.origin.y - 0.5
            && at.origin.y + at.size.height <= edges.origin.y + edges.size.height + 0.5;
        let real = reveal >= 1.0 && whole;
        bar.setAlphaValue(if real { 1.0 } else { 0.0 });
        let mut stand_ins = self.stand_ins.borrow_mut();
        if stand_ins.is_none() {
            *stand_ins = StandIns::new(window, &self.buttons);
        }
        if let Some(stand_ins) = stand_ins.as_ref() {
            // Under AppKit's, the same at the same place, they stay: one
            // gone a frame before AppKit's window shows those would blink.
            stand_ins.place(window, &self.buttons, height, reveal, offset);
        }
        shown
    }

    /// The view the buttons are in (the title bar view, in the container).
    fn bar(&self) -> Option<Retained<NSView>> {
        self.buttons
            .first()
            .and_then(|(button, _)| crate::view::superview(button))
    }

    /// Hides the container's views other than the buttons' bar view (what
    /// AppKit draws behind the buttons in full screen).
    fn hide_backdrop(&self) {
        let Some(bar) = self.bar() else {
            return;
        };
        let mut hidden = self.hidden.borrow_mut();
        for view in self.container.subviews() {
            if view == bar || view.isHidden() {
                continue;
            }
            view.setHidden(true);
            hidden.push(view);
        }
    }
}

/// In full screen AppKit's bar window (`NSToolbarFullScreenWindow`) lies
/// across the whole top of the screen, over the app's bar, once AppKit
/// reveals it; with its backdrop hidden ([`TrafficLights::hide_backdrop`])
/// nothing of it shows but the traffic lights, yet it takes every press
/// there (#6359). A local monitor hands `window` the presses landing in
/// `bar_window` anywhere but on its `buttons` while they show (the
/// stand-ins in `window` take those while it moves), with their drags and
/// release, at the same point of the screen. Moves and wheels stay
/// AppKit's: they keep its reveal going while the pointer is over the bar.
/// So do other buttons' presses (back, forward): a made event has no
/// button number to say which.
fn pass_through(
    window: &NSWindow,
    bar_window: &NSWindow,
    buttons: &[(Retained<NSButton>, NSPoint)],
) -> Option<Retained<AnyObject>> {
    let window = Weak::from(window);
    let bar_window = Weak::from(bar_window);
    let buttons: Vec<Weak<NSButton>> = buttons.iter().map(|(b, _)| Weak::from(&**b)).collect();
    // Whether the press under way is the app's, for its drags and release.
    let passing = Cell::new(false);
    let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit's event, alive while the handler runs.
        let e = unsafe { event.as_ref() };
        let (Some(window), Some(bar_window)) = (window.load(), bar_window.load()) else {
            return event.as_ptr();
        };
        if e.windowNumber() != bar_window.windowNumber() {
            return event.as_ptr();
        }
        let kind = e.r#type();
        let at = e.locationInWindow();
        let pass = match press_part(kind) {
            Some(PressPart::Down) => {
                let lights: Vec<_> = buttons.iter().filter_map(|b| b.load()).collect();
                let pass = !on_shown_buttons(&lights, at);
                passing.set(pass);
                pass
            }
            Some(PressPart::Rest) => passing.get(),
            Some(PressPart::Up) => passing.replace(false),
            None => false,
        };
        if !pass {
            return event.as_ptr();
        }
        let at = window.convertPointFromScreen(bar_window.convertPointToScreen(at));
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            at,
            e.modifierFlags(),
            e.timestamp(),
            window.windowNumber(),
            None,
            e.eventNumber(),
            e.clickCount(),
            e.pressure(),
        )
        .map_or(event.as_ptr(), Retained::autorelease_ptr)
    });
    let mask = NSEventMask::LeftMouseDown
        | NSEventMask::LeftMouseDragged
        | NSEventMask::LeftMouseUp
        | NSEventMask::RightMouseDown
        | NSEventMask::RightMouseDragged
        | NSEventMask::RightMouseUp;
    // SAFETY: the block returns the event it got or one made from it; the
    // monitor is removed on drop.
    unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) }
}

/// The part of a left or right press an event of `kind` is: its start,
/// a drag, or its release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PressPart {
    Down,
    Rest,
    Up,
}

fn press_part(kind: NSEventType) -> Option<PressPart> {
    use NSEventType as T;
    match kind {
        T::LeftMouseDown | T::RightMouseDown => Some(PressPart::Down),
        T::LeftMouseDragged | T::RightMouseDragged => Some(PressPart::Rest),
        T::LeftMouseUp | T::RightMouseUp => Some(PressPart::Up),
        _ => None,
    }
}

/// Whether `at` (a point of the buttons' window) is on one of `buttons`
/// while they show: their bar view is drawn ([`TrafficLights::follow_full_screen`]
/// makes it transparent while AppKit's window moves).
fn on_shown_buttons(buttons: &[Retained<NSButton>], at: NSPoint) -> bool {
    let shown = buttons
        .first()
        .and_then(|b| crate::view::superview(b))
        .is_some_and(|bar| !bar.isHidden() && bar.alphaValue() >= 1.0);
    shown
        && buttons
            .iter()
            .any(|b| !b.isHidden() && contains(b.convertRect_toView(b.bounds(), None), at))
}

/// Standard window buttons in a full screen window's own frame view, in
/// place of AppKit's while the window AppKit shows those in moves
/// ([`TrafficLights`]): made from the window's style, they look the same
/// and act on the window they are in, and show no hover marks, which
/// those few frames do not need.
struct StandIns {
    holder: Retained<NSView>,
    buttons: Vec<Retained<NSButton>>,
}

impl StandIns {
    fn new(window: &NSWindow, real: &[(Retained<NSButton>, NSPoint)]) -> Option<Self> {
        let content = window.contentView()?;
        let frame_view = crate::view::superview(&content)?;
        let mtm = MainThreadMarker::from(window);
        let holder = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        holder.setHidden(true);
        let buttons = [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ]
        .into_iter()
        .take(real.len())
        .filter_map(|kind| {
            NSWindow::standardWindowButton_forStyleMask(kind, window.styleMask(), mtm)
        })
        .collect::<Vec<_>>();
        for button in &buttons {
            holder.addSubview(button);
        }
        frame_view.addSubview(&holder);
        Some(Self { holder, buttons })
    }

    /// Puts the stand-ins where AppKit's buttons `real` go across, in the
    /// middle of the app's bar `height` at the window's top, at `alpha`
    /// (hidden at none, so they take no clicks).
    fn place(
        &self,
        window: &NSWindow,
        real: &[(Retained<NSButton>, NSPoint)],
        height: f64,
        alpha: f64,
        offset: Option<(f32, Option<f32>)>,
    ) {
        self.holder.setHidden(alpha <= 0.0);
        if alpha <= 0.0 {
            return;
        }
        let Some(frame_view) = crate::view::superview(&self.holder) else {
            return;
        };
        let top = frame_view.frame().size.height;
        let width = window.frame().size.width;
        let frame = NSRect::new(
            NSPoint::new(
                0.0,
                if frame_view.isFlipped() {
                    0.0
                } else {
                    top - height
                },
            ),
            NSSize::new(
                width.min(f64::from(full_screen_controls_width(window, offset)) + 8.0),
                height,
            ),
        );
        if self.holder.frame() != frame {
            self.holder.setFrame(frame);
        }
        let close_x = real[0].0.frame().origin.x;
        for (button, (original, _)) in self.buttons.iter().zip(real) {
            let own = button.frame().size.height;
            let (dx, from_top) = full_screen_position(offset, 0.0, close_x, height, own);
            let y = if self.holder.isFlipped() {
                from_top
            } else {
                height - from_top - own
            };
            let origin = NSPoint::new(original.frame().origin.x + dx, y);
            if button.frame().origin != origin {
                button.setFrameOrigin(origin);
            }
            // Full screen disables minimizing: they look as AppKit's do.
            button.setEnabled(original.isEnabled());
        }
        self.holder.setAlphaValue(alpha);
    }
}

/// Has `bar`, the title bar view the window's buttons are in, compute the
/// area where it tracks the pointer over them again, after this moved
/// them. It shows their × – + marks while the pointer is in that area,
/// which AppKit computes from the buttons' frames only when the view's own
/// geometry changes (a resize, a new container height): buttons moved
/// alone show no marks where they are until the window resizes. The theme
/// frame's own group area stays at AppKit's place, where the pointer still
/// shows them: only a private method moves it (`pitfalls.md`).
fn track_hover(bar: &NSView) {
    bar.updateTrackingAreas();
}

/// Moves `view` to the top of its superview (the window's theme frame)
/// with `height`, if it is not there.
fn set_top(view: &NSView, window: &NSWindow, height: f64) {
    let mut frame = view.frame();
    let top =
        crate::view::superview(view).map_or(window.frame().size.height, |s| s.frame().size.height);
    let y = if crate::view::superview(view).is_some_and(|s| s.isFlipped()) {
        0.0
    } else {
        top - height
    };
    if frame.size.height != height || frame.origin.y != y {
        frame.size.height = height;
        frame.origin.y = y;
        view.setFrame(frame);
    }
}

impl Drop for TrafficLights {
    fn drop(&mut self) {
        let center = NSNotificationCenter::defaultCenter();
        for observer in self.observers.drain(..) {
            // SAFETY: an observer token of the default center.
            unsafe { center.removeObserver(observer.as_ref()) };
        }
        if let Some(monitor) = self.pass_through.take() {
            // SAFETY: a monitor `addLocalMonitorForEventsMatchingMask`
            // returned.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        if let Some(bar) = self.bar() {
            bar.setAlphaValue(1.0);
            if let Some(origin) = self.bar_origin {
                bar.setFrameOrigin(origin);
            }
        }
        if self.full_screen {
            self.container.setClipsToBounds(self.clipped);
        }
        if let Some(stand_ins) = self.stand_ins.take() {
            stand_ins.holder.removeFromSuperview();
        }
        for view in self.hidden.take() {
            view.setHidden(false);
        }
        // In full screen the bar is in AppKit's window of its own, which
        // lays it out again when the window leaves full screen.
        let Some(window) = self.window.load() else {
            return;
        };
        if self.full_screen || full_screen(&window) {
            return;
        }
        // A toolbar attached since owns the container's height: the
        // system's bar height from before it would cut the container off
        // under the toolbar's items, which still draw there but take no
        // clicks (the container does not clip, `hitTest:` stops at it).
        if window.toolbar().is_none() {
            set_top(&self.container, &window, self.container_height);
        }
        for (button, origin) in &self.buttons {
            button.setFrameOrigin(*origin);
        }
        if let Some(bar) = self.bar() {
            track_hover(&bar);
        }
        self.container.setNeedsLayout(true);
    }
}

/// Centers the traffic lights of window `id` in its app's bar, or gives
/// them back to AppKit when there is none ([`TrafficLights`]). An explicit
/// offset also keeps the original button spacing, even without a height.
fn place_traffic_lights(surface: &Surface, id: NodeId, bar: &TitleBar, window: &NSWindow) {
    if bar.app_controls() {
        // Hidden: AppKit keeps them where it lays them out.
        let placed = bar.traffic_lights.borrow_mut().take();
        drop(placed);
        bar.full_screen_shown.set(false);
        return;
    }
    if full_screen(window) {
        follow_full_screen(surface, id, bar, window);
        return;
    }
    bar.full_screen_shown.set(false);
    let height = bar
        .height
        .get()
        .filter(|_| bar.style.get() == TitleBarStyle::Hidden)
        .filter(|_| !full_screen(window) && window.toolbar().is_none());
    let mut placed = bar.traffic_lights.borrow_mut();
    if height.is_none() && bar.controls_offset.get().is_none() {
        *placed = None;
        return;
    }
    if placed
        .as_ref()
        .is_some_and(|p| !p.is_for(window) || p.full_screen)
    {
        // Also gives the old window its buttons back when the surface
        // moves to another.
        *placed = None;
    }
    if placed.is_none() {
        *placed = TrafficLights::new(surface, id, window);
    }
    if let Some(placed) = placed.as_ref() {
        let center = bar.controls_offset.get().is_none_or(|(_, y)| y.is_none());
        if let Some(height) = height {
            placed.place(window, f64::from(height), center);
        } else if window.toolbar().is_none() {
            set_top(&placed.container, window, placed.container_height);
            if center {
                for (button, original) in &placed.buttons {
                    let mut origin = button.frame().origin;
                    if origin.y != original.y {
                        origin.y = original.y;
                        button.setFrameOrigin(origin);
                    }
                }
            }
        }
    }
}

/// Full screen `window`'s traffic lights in its app's bar, where it keeps
/// them there ([`keeps_controls_in_full_screen`]), following AppKit's
/// reveal; a change of whether they show changes the bar's area, which
/// the app hears on the next turn. Elsewhere AppKit has them.
fn follow_full_screen(surface: &Surface, id: NodeId, bar: &TitleBar, window: &NSWindow) {
    let mut placed = bar.traffic_lights.borrow_mut();
    if bar.style.get() != TitleBarStyle::Hidden || !keeps_controls_in_full_screen(window) {
        *placed = None;
        bar.full_screen_shown.set(false);
        return;
    }
    if placed
        .as_ref()
        .is_some_and(|p| !p.is_for(window) || !p.full_screen)
    {
        *placed = None;
    }
    if placed.is_none() {
        *placed = TrafficLights::new(surface, id, window);
    }
    let Some(placed) = placed.as_ref() else {
        return;
    };
    let height = bar.height.get().unwrap_or(TITLE_BAR_HEIGHT);
    let Some(shown) =
        placed.follow_full_screen(window, f64::from(height), bar.controls_offset.get())
    else {
        return;
    };
    if bar.full_screen_shown.replace(shown) != shown {
        let key = surface.key();
        DispatchQueue::main().exec_async(move || {
            if let Some(surface) = Surface::with_key(key) {
                title_bar_changed(&surface, id);
            }
        });
    }
}

// --- Commands ---------------------------------------------------------------------------

/// A desktop command on the root: the app's menus, tray and shortcuts, and
/// the main window's attributes and requests.
pub(crate) fn command(surface: &Rc<Surface>, command: &DesktopCommand) {
    match command {
        // The main window's: its attributes and requests.
        DesktopCommand::OpenWindow(_)
        | DesktopCommand::SetAttributes(_)
        | DesktopCommand::Request(_) => crate::window::command(surface, ROOT_ID, None, command),
        // As the Quit item: the standalone runner stops and returns, also
        // with its window kept hidden; an embedding app keeps its own
        // lifecycle.
        DesktopCommand::Quit => crate::app::quit_app(),
        // Answered by the core (the engine sets the policy before the app
        // runs); no platform applies it directly.
        DesktopCommand::SetQuitMode(_) => {}
        DesktopCommand::SetQuitOnRequest(quit) => {
            surface.chrome.asks_quit.set(!quit);
            if *quit {
                // A listener can remove itself and approve in one batch.
                // Let that batch's queued Quit take the system request
                // before cancelling an unanswered one.
                let key = surface.key();
                if let Some(request) = crate::app::pending_quit_request(key) {
                    dispatch2::DispatchQueue::main().exec_async(move || {
                        dispatch2::DispatchQueue::main().exec_async(move || {
                            // A replacement listener may already have a
                            // different confirmation on the same surface.
                            if crate::app::pending_quit_request(key) == Some(request) {
                                crate::app::cancel_quit_request(key);
                            }
                        });
                    });
                }
            }
        }
        DesktopCommand::SetQuitRequestOptions(options) => {
            crate::app::set_quit_request_options(surface.key(), *options);
        }
        DesktopCommand::CancelQuitRequest => crate::app::cancel_quit_request(surface.key()),
        // Quits as above, then the runner starts the app again.
        DesktopCommand::Restart => crate::app::restart_app(),
        DesktopCommand::SetMenu(items) => set_menu(surface, items.clone()),
        DesktopCommand::SetMenuLabels(labels) => relabel(surface, labels),
        DesktopCommand::PerformMenuRole(role) => perform(*role),
        // The menu bar is the system's.
        DesktopCommand::SetMenuBar(_) => {}
        DesktopCommand::PopupMenu { items, at } => {
            // The menu tracks the mouse in a loop of its own: not while the
            // batch is applied. From the run loop, not the main queue: a
            // main-queue block would hold the queue while the menu tracks,
            // and the app's batches (which come through it) would wait.
            let key = surface.key();
            let items = items.clone();
            let at = at.map(|p| (p.x.0, p.y.0));
            let chrome = &surface.chrome;
            let asked = chrome.popups_asked.get() + 1;
            chrome.popups_asked.set(asked);
            let block = block2::RcBlock::new(move || {
                if let Some(surface) = Surface::with_key(key)
                    && surface.chrome.popups_closed.get() < asked
                {
                    popup(&surface, &items, at);
                }
            });
            // SAFETY: the common modes' name is a constant of Foundation's.
            let modes = objc2_foundation::NSArray::from_slice(&[unsafe {
                objc2_foundation::NSRunLoopCommonModes
            }]);
            // SAFETY: the block runs on the main thread, where it was made.
            unsafe {
                objc2_foundation::NSRunLoop::mainRunLoop().performInModes_block(&modes, &block)
            };
        }
        // The owner that showed it went: the menu closes, or does not show
        // if it has not yet (#4484).
        DesktopCommand::ClosePopupMenu => {
            let chrome = &surface.chrome;
            chrome.popups_closed.set(chrome.popups_asked.get());
            let open = chrome.open_popup.borrow().clone();
            if let Some(menu) = open {
                chrome.popup_closed_by_core.set(true);
                menu.cancelTrackingWithoutAnimation();
            }
        }
        DesktopCommand::SetTray(tray) => crate::tray::set(surface, tray.as_ref()),
        DesktopCommand::SetDockMenu(items) => crate::dock::set(surface, items.as_ref()),
        DesktopCommand::RegisterGlobalShortcut { id, shortcut } => {
            crate::global_shortcut::register(surface, *id, shortcut)
        }
        DesktopCommand::UnregisterGlobalShortcut(id) => {
            crate::global_shortcut::unregister(surface, *id)
        }
    }
}

/// The user asked to quit (the Quit item, Command-Q, the Dock): while the
/// app listens to quit requests, it hears this one
/// ([`WindowEvent::QuitRequest`]) and decides, and this is true; false when
/// quitting goes on.
pub(crate) fn ask_quit(surface: &Surface) -> bool {
    if !surface.chrome.asks_quit.get() {
        return false;
    }
    surface.event(
        ROOT_ID,
        EventKind::Window,
        EventPayload::Window(Box::new(WindowEvent::QuitRequest)),
    );
    true
}

/// Moves and sizes the window: a field left out keeps its value.
pub(crate) fn set_frame(window: &NSWindow, frame: &WindowFrame) {
    let primary_height = NSScreen::screens(MainThreadMarker::from(window))
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height);
    window.setFrame_display_animate(
        appkit_frame(window.frame(), frame, primary_height),
        true,
        frame.animated.unwrap_or(false),
    );
}

/// The AppKit frame of `frame`'s fields merged with the window's `current`
/// one. NSH's origin is the top left corner, measured down from the primary
/// screen's top; Cocoa's screen coordinates go up from the primary
/// screen's bottom (`NSScreen.screens[0]`, `primary_height` tall, on every
/// display arrangement), its origin the bottom left corner. A height
/// changed without a `y` keeps the top edge where it is.
fn appkit_frame(current: NSRect, frame: &WindowFrame, primary_height: f64) -> NSRect {
    let points = |v: Points| f64::from(v.0);
    let size = NSSize::new(
        frame.width.map_or(current.size.width, points),
        frame.height.map_or(current.size.height, points),
    );
    let top = frame.y.map_or(current.origin.y + current.size.height, |y| {
        flip_y(points(y), primary_height)
    });
    let x = frame.x.map_or(current.origin.x, points);
    NSRect::new(NSPoint::new(x, top - size.height), size)
}

/// A screen `y` between NSH's coordinates (down from the primary screen's
/// top) and Cocoa's (up from its bottom); the same in both directions.
fn flip_y(y: f64, primary_height: f64) -> f64 {
    primary_height - y
}

/// The app set window `id`'s title bar (`titleBar`).
pub(crate) fn set_title_bar(
    surface: &Surface,
    id: NodeId,
    bar: &TitleBar,
    window: &NSWindow,
    options: &TitleBarOptions,
) {
    bar.style.set(options.style);
    bar.height.set(options.height.map(|h| h.0));
    bar.controls_offset
        .set(options.controls_offset.map(|o| (o.x.0, o.y.map(|y| y.0))));
    bar.controls_by.set(options.controls);
    apply_title_bar(surface, id, bar, window);
}

/// Window `id`'s style for its title bar `bar`'s.
fn apply_title_bar(surface: &Surface, id: NodeId, bar: &TitleBar, window: &NSWindow) {
    let hidden = bar.style.get() == TitleBarStyle::Hidden;
    let mut mask = window.styleMask();
    if hidden {
        mask |= NSWindowStyleMask::FullSizeContentView;
    } else {
        mask &= !NSWindowStyleMask::FullSizeContentView;
    }
    window.setStyleMask(mask);
    window.setTitlebarAppearsTransparent(hidden);
    window.setTitleVisibility(if hidden {
        NSWindowTitleVisibility::Hidden
    } else {
        NSWindowTitleVisibility::Visible
    });
    place_controls(surface, id, bar, window);
    title_bar_changed(surface, id);
    // AppKit can restore the old content size after setStyleMask returns.
    // Reconcile it after that pass, using the current window and style so
    // another title bar change in the same batch takes precedence.
    let key = surface.key();
    DispatchQueue::main().exec_async(move || {
        if let Some(surface) = Surface::with_key(key)
            && let Some(window) = crate::window::window_of(&surface, id)
            && let Some(content) = window.contentView()
        {
            let size = window.contentRectForFrameRect(window.frame()).size;
            if content.frame().size != size {
                content.setFrameSize(size);
            }
            // The title bar's layout can settle after setStyleMask returns,
            // even when the full-size content frame stays the same.
            crate::window::with_title_bar(&surface, id, |bar| {
                place_controls(&surface, id, bar, &window)
            });
            title_bar_changed(&surface, id);
        }
    });
}

/// Window `id`'s title bar area may have changed.
fn title_bar_changed(surface: &Surface, id: NodeId) {
    if id == ROOT_ID {
        update_area(surface);
    } else {
        crate::window::state_changed(surface, id);
    }
}

/// Puts window `id`'s buttons in its app's bar: centered in its height
/// ([`place_traffic_lights`]), or where the app put them
/// (`titleBar.controlsOffset`). AppKit lays them out again on resizes and
/// on leaving full screen, so this runs after those too.
pub(crate) fn place_controls(surface: &Surface, id: NodeId, bar: &TitleBar, window: &NSWindow) {
    if bar.placing.replace(true) {
        return;
    }
    show_traffic_lights(bar, window);
    place_traffic_lights(surface, id, bar, window);
    place_at_offset(bar, window);
    bar.placing.set(false);
}

/// Puts the window's buttons where the app put them, if it did.
fn place_at_offset(bar: &TitleBar, window: &NSWindow) {
    let Some((x, y)) = bar.controls_offset.get() else {
        return;
    };
    if full_screen(window) {
        return;
    }
    let placed = bar.traffic_lights.borrow();
    let Some(placed) = placed.as_ref() else {
        return;
    };
    let Some((close, original_close)) = placed.buttons.first() else {
        return;
    };
    let Some(holder) = crate::view::superview(close) else {
        return;
    };
    let height = holder.frame().size.height;
    let mut moved = false;
    for (button, original) in &placed.buttons {
        let f = button.frame();
        let origin = controls_origin(
            (x, y),
            original.x - original_close.x,
            f.origin.y,
            f.size.height,
            height,
            holder.isFlipped(),
        );
        if f.origin != origin {
            button.setFrameOrigin(origin);
            moved = true;
        }
    }
    if moved {
        track_hover(&holder);
    }
}

/// Horizontal correction and top inset in the same coordinate space.
/// AppKit's bar is in screen coordinates; stand-ins are window-local.
fn full_screen_position(
    offset: Option<(f32, Option<f32>)>,
    left: f64,
    close_x: f64,
    height: f64,
    own: f64,
) -> (f64, f64) {
    let centered = ((height - own) / 2.0).round();
    match offset {
        Some((x, Some(y))) => (left + f64::from(x) - close_x, f64::from(y)),
        Some((x, None)) => (left + f64::from(x) - close_x, centered),
        None => (0.0, centered),
    }
}

/// Where a window button `dx` right of the close button goes, at `offset`
/// from the window's top left (keeping `current_y` when `offset.1` is `None`),
/// in its holder `height` tall (flipped or not).
fn controls_origin(
    offset: (f32, Option<f32>),
    dx: f64,
    current_y: f64,
    button: f64,
    height: f64,
    flipped: bool,
) -> NSPoint {
    let x = f64::from(offset.0) + dx;
    let y = match offset.1 {
        Some(top) => {
            let top = f64::from(top);
            if flipped { top } else { height - top - button }
        }
        None => current_y,
    };
    NSPoint::new(x, y)
}

// --- Drag regions -----------------------------------------------------------------------

/// A left press at `(x, y)` (root coordinates): on a view marked
/// `windowDrag`, it moves (or, double-clicked, zooms) the window; true
/// when it did, and the press is not the app's.
pub(crate) fn mouse_down(surface: &Surface, event: &NSEvent, x: f32, y: f32) -> bool {
    if !crate::input::window_drag(surface, x, y) {
        return false;
    }
    // The window the press is in: the main one or one of the app's own.
    let Some(window) = crate::input::event_root(surface).ns().window() else {
        return false;
    };
    crate::input::dismiss_overlays_at(surface, x, y);
    if event.clickCount() == 2 {
        let action = NSUserDefaults::standardUserDefaults()
            .stringForKey(ns_string!("AppleActionOnDoubleClick"))
            .map(|s| s.to_string());
        match action.as_deref() {
            Some("Minimize") => window.miniaturize(None),
            Some("None") => {}
            _ => window.zoom(None),
        }
    } else {
        drag_window(surface, &window, event);
    }
    true
}

/// Moves `window` with the pointer from `event`, a press on a drag region or its
/// first drag past the slop.
///
/// AppKit's `performWindowDragWithEvent:` moves the window as its title bar
/// does (snapping, Spaces, kept below the menu bar), except for a
/// non-activating panel: the window server ignores drags started from a
/// `LeftMouseDragged` event on a `NonactivatingPanel` whether the app is
/// active or not, and the panel would not move at all (#4476). Movable
/// non-activating panels therefore follow the pointer themselves
/// ([`PanelDrag`]) from the drags AppKit keeps delivering to the pressed
/// window, with no tracking loop of its own, so timers, redraws and the
/// release still reach the app.
pub(crate) fn drag_window(surface: &Surface, window: &NSWindow, event: &NSEvent) {
    if !follows_pointer_itself(window.styleMask()) {
        crate::input::window_drag_started(surface, window);
        window.performWindowDragWithEvent(event);
        return;
    }
    if !window.isMovable() {
        return;
    }
    let drag = PanelDrag {
        window: window.retain(),
        origin: window.frame().origin,
        mouse: NSEvent::mouseLocation(),
    };
    *surface.input.panel_drag.borrow_mut() = Some(drag);
}

/// Whether a window with `style` is moved by [`PanelDrag`] rather than by the
/// window server.
fn follows_pointer_itself(style: NSWindowStyleMask) -> bool {
    style.contains(NSWindowStyleMask::NonactivatingPanel)
}

/// A non-activating panel being dragged ([`drag_window`]).
pub(crate) struct PanelDrag {
    window: Retained<NSWindow>,
    /// The window's origin and the pointer (screen coordinates) when it
    /// started.
    origin: NSPoint,
    mouse: NSPoint,
}

impl PanelDrag {
    /// The pointer moved: the window follows it, its top kept below the menu
    /// bar of the screen the pointer is on (the window server keeps a
    /// dragged window there too). The pointer stays on a screen, so the part
    /// of the window it holds does as well. False when the button is no
    /// longer down and the drag is over.
    pub(crate) fn moved(&self, mtm: MainThreadMarker) -> bool {
        if NSEvent::pressedMouseButtons() & 1 == 0 {
            return false;
        }
        let mouse = NSEvent::mouseLocation();
        let frame = self.window.frame();
        let target = NSPoint::new(
            self.origin.x + (mouse.x - self.mouse.x),
            self.origin.y + (mouse.y - self.mouse.y),
        );
        let area = NSScreen::screens(mtm)
            .iter()
            .find(|screen| contains(screen.frame(), mouse))
            .or_else(|| self.window.screen())
            .map(|screen| screen.visibleFrame());
        let target = area.map_or(target, |area| below_menu_bar(target, frame.size, area));
        if target.x != frame.origin.x || target.y != frame.origin.y {
            self.window.setFrameOrigin(target);
        }
        true
    }
}

/// Whether `rect` holds `point`, its edges included: the pointer's location
/// reaches a screen's top edge.
fn contains(rect: NSRect, point: NSPoint) -> bool {
    point.x >= rect.origin.x
        && point.x <= rect.origin.x + rect.size.width
        && point.y >= rect.origin.y
        && point.y <= rect.origin.y + rect.size.height
}

/// `origin`, lowered so a window of `size` there has its top inside `area`,
/// a screen's visible frame (below its menu bar).
fn below_menu_bar(origin: NSPoint, size: NSSize, area: NSRect) -> NSPoint {
    let top = area.origin.y + area.size.height - size.height;
    NSPoint::new(origin.x, origin.y.min(top))
}

// --- Menus ------------------------------------------------------------------------------

/// The target of `surface`'s menu items.
fn target(surface: &Surface) -> Retained<MenuTarget> {
    let mut target = surface.chrome.target.borrow_mut();
    target
        .get_or_insert_with(|| {
            let t = MenuTarget::alloc(surface.mtm).set_ivars(surface.key());
            // SAFETY: NSObject's initializer.
            unsafe { msg_send![super(t), init] }
        })
        .clone()
}

/// The action of disabled items: nothing answers it, so AppKit disables
/// them as it validates the menu.
pub(crate) fn disabled() -> Sel {
    sel!(nshMenuItemDisabled:)
}

/// Sends `role`'s action down the responder chain, as its menu item does.
fn perform(role: MenuRole) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: a standard action with no target goes to the first responder
    // that takes it, as the menu item's does.
    unsafe {
        app.sendAction_to_from(role_action(role), None, None);
    }
}

/// The standard action of a role (sent down the responder chain).
fn role_action(role: MenuRole) -> Sel {
    match role {
        MenuRole::About => sel!(orderFrontStandardAboutPanel:),
        MenuRole::Hide => sel!(hide:),
        MenuRole::HideOthers => sel!(hideOtherApplications:),
        MenuRole::ShowAll => sel!(unhideAllApplications:),
        MenuRole::Quit => sel!(terminate:),
        MenuRole::Undo => sel!(undo:),
        MenuRole::Redo => sel!(redo:),
        MenuRole::Cut => sel!(cut:),
        MenuRole::Copy => sel!(copy:),
        MenuRole::Paste => sel!(paste:),
        MenuRole::SelectAll => sel!(selectAll:),
        MenuRole::Minimize => sel!(performMiniaturize:),
        MenuRole::Zoom => sel!(performZoom:),
        MenuRole::ToggleFullScreen => sel!(toggleFullScreen:),
        MenuRole::Close => sel!(performClose:),
    }
}

/// An item's title: its label, else its role's ([`role_title`]).
fn title(action: &MenuAction, labels: &MenuLabels) -> String {
    if !action.label.is_empty() {
        return action.label.clone();
    }
    action
        .role
        .map(|role| role_title(role, labels))
        .unwrap_or_default()
}

/// The title of a role-only item: NSH's
/// translation in `labels`, else the English one, with the app's name
/// where macOS writes it.
fn role_title(role: MenuRole, labels: &MenuLabels) -> String {
    if let Some(label) = labels.role(role) {
        return label.replace("%{app}", &app_name());
    }
    match role {
        MenuRole::About | MenuRole::Hide | MenuRole::Quit => {
            format!("{} {}", role.label(), app_name())
        }
        MenuRole::ToggleFullScreen => "Enter Full Screen".to_owned(),
        role => role.label().to_owned(),
    }
}

/// An item that is `role` alone: its title ([`role_title`]), its
/// shortcut on a Mac and its standard action, as the standard menu bar's
/// items are.
pub(crate) fn role_item(
    mtm: MainThreadMarker,
    role: MenuRole,
    labels: &MenuLabels,
) -> Retained<NSMenuItem> {
    let (key, modifiers) = role.shortcut(true).map_or_else(
        || (String::new(), NSEventModifierFlags::empty()),
        |shortcut| key_equivalent(&shortcut),
    );
    // SAFETY: the action is AppKit's standard one, sent down the responder
    // chain.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(&role_title(role, labels)),
            Some(role_action(role)),
            &NSString::from_str(&key),
        )
    };
    item.setKeyEquivalentModifierMask(modifiers);
    item
}

/// The standard menu bar: the app menu (About, Services, Hide, Quit), Edit (the
/// text commands fields answer: undo, cut, copy, paste, select all) and
/// Window (minimize, zoom, full screen, close), items of their roles
/// ([`role_item`]) labelled in the app's selected language.
fn standard_menu(mtm: MainThreadMarker, labels: &MenuLabels) -> Retained<NSMenu> {
    let title = app_name();
    let (edit, window) = (&labels.edit_menu, &labels.window_menu);
    let bar = NSMenu::new(mtm);
    let submenu = |name: &str| {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(name));
        // SAFETY: an item without an action, holding the submenu.
        let holder = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(name),
                None,
                &NSString::new(),
            )
        };
        holder.setSubmenu(Some(&menu));
        bar.addItem(&holder);
        menu
    };
    let fill = |menu: &NSMenu, roles: &[Option<MenuRole>]| {
        for role in roles {
            match role {
                Some(role) => menu.addItem(&role_item(mtm, *role, labels)),
                None => menu.addItem(&NSMenuItem::separatorItem(mtm)),
            }
        }
    };
    fill(
        &submenu(&title),
        &[
            Some(MenuRole::About),
            None,
            Some(MenuRole::Hide),
            Some(MenuRole::HideOthers),
            Some(MenuRole::ShowAll),
            None,
            Some(MenuRole::Quit),
        ],
    );
    fill(
        &submenu(edit.as_deref().unwrap_or("Edit")),
        &[
            Some(MenuRole::Undo),
            Some(MenuRole::Redo),
            None,
            Some(MenuRole::Cut),
            Some(MenuRole::Copy),
            Some(MenuRole::Paste),
            Some(MenuRole::SelectAll),
        ],
    );
    fill(
        &submenu(window.as_deref().unwrap_or("Window")),
        &[
            Some(MenuRole::Minimize),
            Some(MenuRole::Zoom),
            Some(MenuRole::ToggleFullScreen),
            None,
            Some(MenuRole::Close),
        ],
    );
    add_services(mtm, &bar);
    bar
}

/// The tag of the item holding the Services menu NSH puts in an app menu.
const SERVICES_TAG: isize = 0x4E53_4853;

/// Puts the Services menu in the app menu of `bar` (its first menu), above
/// Hide, as every AppKit app has it: AppKit fills it with the services of
/// the selection ([`NSApplication::setServicesMenu`], [`services_menu`])
/// and adds them to context menus too. Without Hide it goes above Quit,
/// else last; an app menu that already has one keeps its own.
fn add_services(mtm: MainThreadMarker, bar: &NSMenu) {
    let Some(app_menu) = bar
        .itemArray()
        .firstObject()
        .and_then(|item| item.submenu())
    else {
        return;
    };
    let items = app_menu.itemArray();
    if items.iter().any(|item| is_services(&item)) {
        return;
    }
    // Above Hide, else above Quit, else last.
    let at_action = |role: MenuRole| {
        items
            .iter()
            .position(|item| item.action() == Some(role_action(role)))
    };
    let hide = at_action(MenuRole::Hide)
        .or_else(|| at_action(MenuRole::Quit))
        .unwrap_or(items.count());
    let title = services_title();
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(&title));
    // SAFETY: an item without an action, holding the submenu.
    let holder = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(&title),
            None,
            ns_string!(""),
        )
    };
    holder.setTag(SERVICES_TAG);
    holder.setSubmenu(Some(&menu));
    let at = hide as isize;
    if hide < items.count() {
        app_menu.insertItem_atIndex(&NSMenuItem::separatorItem(mtm), at);
    }
    app_menu.insertItem_atIndex(&holder, at);
    let after_separator = hide == 0 || items.objectAtIndex(hide - 1).isSeparatorItem();
    if !after_separator {
        app_menu.insertItem_atIndex(&NSMenuItem::separatorItem(mtm), at);
    }
}

/// Whether `item` holds a Services menu: the one [`add_services`] adds, or
/// one the app built itself, titled as AppKit titles it.
fn is_services(item: &NSMenuItem) -> bool {
    item.tag() == SERVICES_TAG
        || (item.submenu().is_some() && item.title().to_string() == services_title())
}

/// The Services menu of `bar`'s app menu ([`add_services`]).
fn services_menu(bar: &NSMenu) -> Option<Retained<NSMenu>> {
    let app_menu = bar.itemArray().firstObject()?.submenu()?;
    app_menu
        .itemArray()
        .iter()
        .find(|item| is_services(item))
        .and_then(|item| item.submenu())
}

/// Makes the Services menu of `bar` AppKit's, which fills it; a bar without
/// one leaves AppKit's as it is.
fn set_services_menu(app: &NSApplication, bar: &NSMenu) {
    if let Some(services) = services_menu(bar) {
        app.setServicesMenu(Some(&services));
    }
}

/// The Services menu's title in AppKit's words (`服务`), else English.
fn services_title() -> String {
    use objc2_foundation::NSBundle;
    let english = NSString::from_str("Services");
    NSBundle::bundleWithIdentifier(&NSString::from_str("com.apple.AppKit"))
        .map(|appkit| {
            appkit
                .localizedStringForKey_value_table(
                    &english,
                    Some(&english),
                    Some(&NSString::from_str("Services")),
                )
                .to_string()
        })
        .unwrap_or_else(|| english.to_string())
}

/// The Window menu of the standard menu bar ([`standard_menu`]): its last.
fn standard_windows_menu(bar: &NSMenu) -> Option<Retained<NSMenu>> {
    bar.itemArray().lastObject().and_then(|item| item.submenu())
}

/// Shows the standard menu bar ([`standard_menu`]) as the app's main menu:
/// the standalone runner's, which [`relabel`] makes again.
/// Until the core's labels arrive, the bundle's language labels it, so the
/// first bar does not show in English before them (#3770).
pub(crate) fn show_standard_menu(surface: &Surface) {
    if *surface.chrome.labels.borrow() == MenuLabels::default() {
        let localizations = objc2_foundation::NSBundle::mainBundle().preferredLocalizations();
        let first = localizations.firstObject().map(|l| l.to_string());
        if let Some(labels) = first.as_deref().and_then(first_labels) {
            surface.chrome.labels.replace(labels);
        }
    }
    let menu = standard_menu(surface.mtm, &surface.chrome.labels.borrow());
    let app = NSApplication::sharedApplication(surface.mtm);
    app.setMainMenu(Some(&menu));
    app.setWindowsMenu(standard_windows_menu(&menu).as_deref());
    set_services_menu(&app, &menu);
    surface.chrome.standard_menu.replace(Some(menu));
}

/// The labels of the bundle's preferred localization (`zh-Hans`), shown
/// before the core's; `None` for English, whose labels are the defaults.
fn first_labels(localization: &str) -> Option<MenuLabels> {
    let english = localization == "en"
        || localization.starts_with("en-")
        || localization.starts_with("en_")
        || localization == "Base";
    if english {
        return None;
    }
    MenuLabels::__for_language(localization, true)
}

/// The core translated new labels ([`DesktopCommand::SetMenuLabels`]): this
/// surface's menus take them. The standard menu bar, which only
/// [`crate::run_app`] shows (its app is the only one), is made again with
/// them, shown or kept to come back (`setApplicationMenu(null)`); so are
/// the app's own menu, shown again only if it still shows (another view's
/// may have replaced it), and its tray's.
fn relabel(surface: &Surface, labels: &MenuLabels) {
    surface.chrome.labels.replace(labels.clone());
    let mtm = surface.mtm;
    let app = NSApplication::sharedApplication(mtm);
    if let Some(old) = surface.chrome.standard_menu.take() {
        let menu = standard_menu(mtm, labels);
        if app.mainMenu().is_some_and(|m| m == old) {
            app.setMainMenu(Some(&menu));
            app.setWindowsMenu(standard_windows_menu(&menu).as_deref());
            set_services_menu(&app, &menu);
        }
        ORIGINAL_MENU.with_borrow_mut(|o| {
            if let Some((main, windows)) = o
                && main.as_ref().is_some_and(|m| *m == old)
            {
                *windows = standard_windows_menu(&menu);
                *main = Some(menu.clone());
            }
        });
        surface.chrome.standard_menu.replace(Some(menu));
    }
    let items = surface.chrome.menu_items.borrow().clone();
    if let Some(items) = items {
        let shown = {
            let own = surface.chrome.menu.borrow();
            app.mainMenu()
                .is_some_and(|m| own.as_ref().is_some_and(|own| *own == m))
        };
        let (bar, windows, loads) = menu_bar(surface, &items);
        if shown {
            app.setMainMenu(Some(&bar));
            app.setWindowsMenu(windows.as_deref());
            set_services_menu(&app, &bar);
        }
        *surface.chrome.menu.borrow_mut() = Some(bar);
        *surface.chrome.menu_icons.borrow_mut() = loads;
    }
    crate::tray::relabel(surface);
    crate::dock::relabel(surface);
}

/// A shortcut as a key equivalent and its modifiers.
fn key_equivalent(shortcut: &Shortcut) -> (String, NSEventModifierFlags) {
    let function = |code: u32| char::from_u32(code).map(String::from).unwrap_or_default();
    let key = match shortcut.key {
        Key::Char(c) => c.to_string(),
        Key::Enter => "\r".to_owned(),
        Key::Escape => "\u{1b}".to_owned(),
        Key::Tab => "\t".to_owned(),
        // AppKit's Backspace key sends NSDeleteCharacter (0x7F), not ASCII BS.
        Key::Backspace => "\u{7f}".to_owned(),
        Key::Space => " ".to_owned(),
        // AppKit's function key characters (NSUpArrowFunctionKey, ...).
        Key::Up => function(0xF700),
        Key::Down => function(0xF701),
        Key::Left => function(0xF702),
        Key::Right => function(0xF703),
        Key::F(n) => function(0xF704 + u32::from(n) - 1),
        Key::Insert => function(0xF727),
        Key::Delete => function(0xF728),
        Key::Home => function(0xF729),
        Key::End => function(0xF72B),
        Key::PageUp => function(0xF72C),
        Key::PageDown => function(0xF72D),
        // NSPrintScreenFunctionKey.
        Key::PrintScreen => function(0xF72E),
    };
    let mut mask = NSEventModifierFlags::empty();
    for (on, flag) in [
        (shortcut.meta, NSEventModifierFlags::Command),
        (shortcut.ctrl, NSEventModifierFlags::Control),
        (shortcut.alt, NSEventModifierFlags::Option),
        (shortcut.shift, NSEventModifierFlags::Shift),
    ] {
        if on {
            mask |= flag;
        }
    }
    (key, mask)
}

/// The pixels per point menu icons draw at: the largest of the screens',
/// since a menu opens on whichever screen it is asked to, not only the
/// window's (the menu bar is on each of them).
pub(crate) fn menu_icon_scale(mtm: MainThreadMarker) -> f32 {
    NSScreen::screens(mtm)
        .iter()
        .map(|screen| screen.backingScaleFactor() as f32)
        .fold(1.0, f32::max)
}

/// Gives `item` its image: the SF Symbol `symbol` names, which takes the
/// place of `icon` (an unknown name falls back to it), or `icon` once it has
/// loaded (now when it is in memory); one that fails leaves the item as it
/// is. The load goes in `loads`, whose owner gives it up with the menu.
fn set_icon(
    surface: &Surface,
    item: &NSMenuItem,
    icon: Option<&ImageSource>,
    symbol: Option<&str>,
    loads: &mut Vec<crate::image::Load>,
) {
    let symbol = symbol.and_then(|name| {
        NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)
    });
    if symbol.is_none() && icon.is_none() {
        return;
    }
    // From macOS 27 AppKit hides menu items' images unless they ask to be
    // shown (`NSMenuItemImageVisibilityVisible`, a system symbol's too; not
    // in objc2-app-kit yet).
    if item.respondsToSelector(sel!(setPreferredImageVisibility:)) {
        // SAFETY: the property, an `NSInteger`, exists: just checked.
        let () = unsafe { msg_send![item, setPreferredImageVisibility: 1_isize] };
    }
    if let Some(symbol) = symbol {
        item.setImage(Some(&symbol));
        return;
    }
    let Some(icon) = icon else { return };
    let item = item.retain();
    let uri = icon.uri.clone();
    let scale = menu_icon_scale(surface.mtm);
    let load = crate::image::load_menu_icon(surface, icon, scale, move |loaded| match loaded {
        Ok(loaded) => item.setImage(Some(&icon_image(&loaded, menu_icon::SIDE))),
        Err(e) => log::warn!("menu icon {uri}: {e}"),
    });
    loads.extend(load);
}

/// `icon` as an image for a menu item or the tray, fitted in a square of
/// `side` whatever the size it was decoded at: AppKit draws the image at its
/// size, so its pixels at the screen's scale are what make it sharp.
pub(crate) fn icon_image(icon: &crate::image::MenuIcon, side: Points) -> Retained<NSImage> {
    let pixels = size(
        DevicePixels(CGImage::width(Some(&icon.image)) as i32),
        DevicePixels(CGImage::height(Some(&icon.image)) as i32),
    );
    let shown = menu_icon::fitted(pixels, side);
    let image = NSImage::initWithCGImage_size(
        NSImage::alloc(),
        &icon.image,
        NSSize::new(shown.width.0 as f64, shown.height.0 as f64),
    );
    image.setTemplate(icon.template);
    image
}

#[derive(Clone, Copy)]
enum MenuDispatch<'a> {
    Surface,
    Popup(&'a PopupMenuTarget),
}

/// A menu of `items`, titled `title`; the loads of their icons go in
/// `loads`.
pub(crate) fn menu(
    surface: &Surface,
    title: &str,
    items: &[MenuItem],
    loads: &mut Vec<crate::image::Load>,
) -> Retained<NSMenu> {
    build_menu(surface, title, items, loads, MenuDispatch::Surface)
}

/// A popup or context menu of `items`, titled `title`, whose chosen item
/// tag is recorded in the returned [`PopupMenuTarget`] until tracking exits.
pub(crate) fn popup_menu(
    surface: &Surface,
    title: &str,
    items: &[MenuItem],
    loads: &mut Vec<crate::image::Load>,
) -> (Retained<NSMenu>, Retained<PopupMenuTarget>) {
    let target = PopupMenuTarget::alloc(surface.mtm).set_ivars(Cell::new(0));
    // SAFETY: NSObject's initializer.
    let target: Retained<PopupMenuTarget> = unsafe { msg_send![super(target), init] };
    let menu = build_menu(surface, title, items, loads, MenuDispatch::Popup(&target));
    (menu, target)
}

/// Dispatches the item tag recorded by `target` after menu tracking exits.
pub(crate) fn dispatch_popup_choice(surface: &Surface, target: &PopupMenuTarget) {
    dispatch_menu_id(surface, target.ivars().replace(0));
}

fn build_menu(
    surface: &Surface,
    title: &str,
    items: &[MenuItem],
    loads: &mut Vec<crate::image::Load>,
    dispatch: MenuDispatch<'_>,
) -> Retained<NSMenu> {
    let mtm = surface.mtm;
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
    let chosen_sel = match dispatch {
        MenuDispatch::Surface => sel!(menuItemChosen:),
        MenuDispatch::Popup(_) => sel!(popupMenuItemChosen:),
    };
    let mut last_separator = true;
    for item in items {
        match item {
            MenuItem::Separator => {
                if !last_separator {
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    last_separator = true;
                }
            }
            MenuItem::Action(action) => {
                let (key, mask) = action
                    .shortcut
                    .as_ref()
                    .map(key_equivalent)
                    .unwrap_or_else(|| (String::new(), NSEventModifierFlags::empty()));
                let selector = match action.role {
                    _ if !action.enabled => Some(disabled()),
                    Some(role) => Some(role_action(role)),
                    None if action.id != 0 => Some(chosen_sel),
                    None => None,
                };
                // SAFETY: the actions are AppKit's standard ones (sent down
                // the responder chain) or the target's own.
                let ns = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(&self::title(action, &surface.chrome.labels.borrow())),
                        selector,
                        &NSString::from_str(&key),
                    )
                };
                if action.shortcut.is_some() {
                    ns.setKeyEquivalentModifierMask(mask);
                }
                if selector == Some(chosen_sel) {
                    match dispatch {
                        MenuDispatch::Surface => {
                            let target = target(surface);
                            // SAFETY: the target answers `menuItemChosen:`; the
                            // surface keeps it while its menus exist (menu items do
                            // not retain their targets).
                            unsafe { ns.setTarget(Some(&target)) };
                        }
                        MenuDispatch::Popup(target) => {
                            // SAFETY: the target answers `popupMenuItemChosen:`;
                            // the caller keeps it alive across menu tracking (menu
                            // items do not retain their targets).
                            unsafe { ns.setTarget(Some(target)) };
                        }
                    }
                    ns.setTag(action.id as isize);
                }
                if let Some(checked) = action.checked {
                    ns.setState(if checked { 1 } else { 0 });
                }
                // `NSMenuItem.subtitle` is macOS 14.4's; earlier systems
                // show the label alone.
                if let Some(subtitle) = &action.subtitle
                    && ns.respondsToSelector(sel!(setSubtitle:))
                {
                    ns.setSubtitle(Some(&NSString::from_str(subtitle)));
                }
                set_icon(
                    surface,
                    &ns,
                    action.icon.as_ref(),
                    action.symbol.as_deref(),
                    loads,
                );
                menu.addItem(&ns);
                last_separator = false;
            }
            MenuItem::Submenu {
                label,
                enabled,
                items,
                icon,
                symbol,
                ..
            } => {
                // Inline sections are expanded in the core / nsh-js before
                // any menu reaches the desktops.
                let ns = holder(surface, label, *enabled, items, loads, dispatch);
                set_icon(surface, &ns, icon.as_ref(), symbol.as_deref(), loads);
                menu.addItem(&ns);
                last_separator = false;
            }
        }
    }
    menu
}

/// An item holding a submenu of `items`.
fn holder(
    surface: &Surface,
    label: &str,
    enabled: bool,
    items: &[MenuItem],
    loads: &mut Vec<crate::image::Load>,
    dispatch: MenuDispatch<'_>,
) -> Retained<NSMenuItem> {
    let sub = build_menu(surface, label, items, loads, dispatch);
    // SAFETY: an item with no action (or one nothing answers, which
    // disables it), holding the submenu.
    let ns = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(surface.mtm),
            &NSString::from_str(label),
            (!enabled).then(disabled),
            ns_string!(""),
        )
    };
    ns.setSubmenu(Some(&sub));
    ns
}

/// The application menu: the main menu, with a menu of the bar per
/// top-level submenu (its top-level actions go to the first one). The bar's
/// titles are text: an icon is for the items of a menu.
fn set_menu(surface: &Surface, items: Option<Arc<[MenuItem]>>) {
    let mtm = surface.mtm;
    let Some(items) = items else {
        // Only this surface's own bar is taken down: another view's that
        // shows stays, and the original is kept for it.
        surface.chrome.remove_menu(mtm);
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    // Kept from the first bar until an NSH bar that shows comes down: a bar
    // replacing another view's must not take that one for the original. A
    // main menu the embedding app set in between is not seen: the original
    // kept is still the one from before the first bar.
    ORIGINAL_MENU.with(|o| {
        let mut o = o.borrow_mut();
        if o.is_none() {
            *o = Some((app.mainMenu(), app.windowsMenu()));
            ORIGINAL_SERVICES.with_borrow_mut(|s| *s = app.servicesMenu());
        }
    });
    *surface.chrome.menu_items.borrow_mut() = Some(items.clone());
    let (bar, windows, loads) = menu_bar(surface, &items);
    app.setMainMenu(Some(&bar));
    // AppKit lists the open windows at the end of the Window menu.
    app.setWindowsMenu(windows.as_deref());
    set_services_menu(&app, &bar);
    *surface.chrome.menu.borrow_mut() = Some(bar);
    *surface.chrome.menu_icons.borrow_mut() = loads;
}

/// The app's menu bar of `items`, its Window menu, and the loads of their
/// icons.
fn menu_bar(
    surface: &Surface,
    items: &[MenuItem],
) -> (
    Retained<NSMenu>,
    Option<Retained<NSMenu>>,
    Vec<crate::image::Load>,
) {
    // The app's menu, completed with the standard app, Edit and Window
    // menus the app left out.
    let mut menus = nsh_core::desktop::menu_bar(items, true);
    surface.chrome.labels.borrow().title_menus(&mut menus);
    with_role_shortcuts(&mut menus);
    let items = &menus;
    let bar = NSMenu::new(surface.mtm);
    let mut loads = Vec::new();
    let window_menu = MenuItem::window_menu(items);
    let mut windows_menu = None;
    for (index, item) in items.iter().enumerate() {
        // A top-level item that is not a submenu gets one of its own.
        let (label, enabled, sub_items) = match item {
            MenuItem::Submenu {
                label,
                enabled,
                items,
                ..
            } => (label.clone(), *enabled, items.clone()),
            MenuItem::Action(action) => (
                title(action, &surface.chrome.labels.borrow()),
                true,
                vec![item.clone()],
            ),
            MenuItem::Separator => continue,
        };
        let ns = holder(
            surface,
            &label,
            enabled,
            &sub_items,
            &mut loads,
            MenuDispatch::Surface,
        );
        if window_menu == Some(index) {
            windows_menu = ns.submenu();
        }
        bar.addItem(&ns);
    }
    add_services(surface.mtm, &bar);
    (bar, windows_menu, loads)
}

/// Gives each role item of `items` that has no shortcut its standard one
/// on a Mac ([`MenuRole::shortcut`]), as [`role_item`] gives the standard
/// menu bar's. The items `nsh_core::desktop::menu_bar` adds (the Edit and
/// Window menus, the app menu's) come without one, and AppKit takes an
/// item's key equivalent only from its shortcut: without this, Cmd+C,
/// Cmd+W and the rest did nothing (#6446).
fn with_role_shortcuts(items: &mut [MenuItem]) {
    for item in items {
        match item {
            MenuItem::Action(action) if action.shortcut.is_none() => {
                action.shortcut = action.role.and_then(|role| role.shortcut(true));
            }
            MenuItem::Submenu { items, .. } => with_role_shortcuts(items),
            MenuItem::Action(_) | MenuItem::Separator => {}
        }
    }
}

/// Brings back the main menu the app replaced. Called only with a
/// surface's own bar installed ([`Chrome::remove_menu`]): the original is
/// consumed only when it is put back.
fn restore_menu(app: &NSApplication) {
    let original = ORIGINAL_MENU
        .try_with(|o| o.borrow_mut().take())
        .ok()
        .flatten();
    if let Some((main, windows)) = original {
        let kept = ORIGINAL_SERVICES.with_borrow_mut(Option::take);
        let services = main.as_deref().and_then(services_menu).or(kept);
        app.setServicesMenu(services.as_deref());
        app.setMainMenu(main.as_deref());
        app.setWindowsMenu(windows.as_deref());
    }
}

#[cfg(feature = "dev")]
thread_local! {
    /// The context menu tracking now, for the test agent to choose from
    /// ([`choose_open_menu`]).
    static OPEN_MENU: std::cell::RefCell<Option<Retained<NSMenu>>> =
        const { std::cell::RefCell::new(None) };
}

/// Records `menu` as the context menu tracking now (`None` once it
/// closed), for the test agent ([`choose_open_menu`]).
#[cfg(feature = "dev")]
pub(crate) fn set_open_menu(menu: Option<Retained<NSMenu>>) {
    OPEN_MENU.with(|open| *open.borrow_mut() = menu);
}

/// Chooses the item of the open context menu at the end of `path` (the
/// labels of the submenus on the way, then its own), as a click on it
/// does, and closes the menu (`nsh test --target macos`).
#[cfg(feature = "dev")]
pub(crate) fn choose_open_menu(path: &[String]) -> Result<(), String> {
    let root = OPEN_MENU
        .with(|open| open.borrow().clone())
        .ok_or("no context menu is open")?;
    let mut menu = root.clone();
    for (n, label) in path.iter().enumerate() {
        let index = menu.indexOfItemWithTitle(&NSString::from_str(label));
        if index < 0 {
            return Err(format!("the menu has no item {label:?}"));
        }
        if n + 1 == path.len() {
            menu.performActionForItemAtIndex(index);
        } else {
            menu = menu
                .itemAtIndex(index)
                .and_then(|item| item.submenu())
                .ok_or_else(|| format!("{label:?} opens no submenu"))?;
        }
    }
    root.cancelTracking();
    Ok(())
}

/// Closes the open context menu with nothing chosen.
#[cfg(feature = "dev")]
pub(crate) fn close_open_menu() -> Result<(), String> {
    let root = OPEN_MENU
        .with(|open| open.borrow().clone())
        .ok_or("no context menu is open")?;
    root.cancelTracking();
    Ok(())
}

/// Shows a context menu at `at` (root coordinates) or at the mouse, in
/// the window the last pointer event was in (the main one, or a window of
/// the app's own, whose content `at` is in then).
fn popup(surface: &Rc<Surface>, items: &Arc<[MenuItem]>, at: Option<(f32, f32)>) {
    let root = crate::input::event_root(surface);
    let root = root.ns();
    // Kept while the menu is open: an icon that arrives then shows at once.
    let mut loads = Vec::new();
    let (menu, popup_target) = popup_menu(surface, "", items, &mut loads);
    // The root view is flipped: y goes down, as the app's. Without a
    // place, where the root's pointer events put the mouse: the hardware
    // cursor's place only when they put it nowhere, as synthesized input
    // (the test agent's) leaves the cursor where it is, on another display
    // when the window is on a secondary one.
    let location = match at.or_else(|| crate::input::pointer_location(surface)) {
        Some((x, y)) => NSPoint::new(x as f64, y as f64),
        None => {
            let Some(window) = root.window() else { return };
            let in_window = window.convertPointFromScreen(NSEvent::mouseLocation());
            root.convertPoint_fromView(in_window, None)
        }
    };
    #[cfg(feature = "dev")]
    OPEN_MENU.with(|open| *open.borrow_mut() = Some(menu.clone()));
    let before = surface.chrome.open_popup.replace(Some(menu.clone()));
    // Returns once the menu closed (the chosen item's tag kept in `popup_target`).
    menu.popUpMenuPositioningItem_atLocation_inView(None, location, Some(root));
    surface.chrome.open_popup.replace(before);
    drop(loads);
    #[cfg(feature = "dev")]
    OPEN_MENU.with(|open| open.borrow_mut().take());
    // A menu opened during a press (`onPressDown`, a long press) took its
    // release: the press ends here, or the view would stay pressed.
    crate::input::cancel_pointer(surface);
    if surface.chrome.popup_closed_by_core.replace(false) {
        return;
    }
    dispatch_popup_choice(surface, &popup_target);
    // The app's `Menu.popup` promise settles.
    surface.event(
        ROOT_ID,
        EventKind::Menu,
        EventPayload::Map(vec![
            ("id", PayloadValue::Number(0.0)),
            ("closed", PayloadValue::Bool(true)),
        ]),
    );
}

/// The root view moved to a window, or the window changed: a hidden title
/// bar applies to it (a window keeps its own style otherwise).
pub(crate) fn window_changed(surface: &Surface) {
    let bar = &surface.main_window.title_bar;
    let Some(window) = window(surface) else {
        let placed = bar.traffic_lights.borrow_mut().take();
        drop(placed);
        update_area(surface);
        return;
    };
    if bar.style.get() == TitleBarStyle::Hidden {
        apply_title_bar(surface, ROOT_ID, bar, &window);
    } else {
        update_area(surface);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first bar takes the bundle's language, and English bundles keep
    /// the default labels (#3770).
    #[test]
    fn the_first_bar_reads_the_bundle_language() {
        let chinese = first_labels("zh-Hans").expect("Chinese labels");
        assert_eq!(chinese.window_menu.as_deref(), Some("窗口"));
        assert!(chinese.role(MenuRole::Copy).is_some());
        assert_eq!(first_labels("en"), None);
        assert_eq!(first_labels("en-GB"), None);
        assert_eq!(first_labels("Base"), None);
        assert_eq!(first_labels(""), None);
    }

    /// Items with a role and no label of their own read the translated labels,
    /// as they are, and English for the roles it does not label, the app
    /// menu's with the app's name.
    #[test]
    fn roles_read_the_translated_labels() {
        set_app_name("Notes");
        let english = MenuLabels::default();
        assert_eq!(role_title(MenuRole::Quit, &english), "Quit Notes");
        assert_eq!(
            role_title(MenuRole::ToggleFullScreen, &english),
            "Enter Full Screen"
        );
        let mut labels = MenuLabels::default();
        labels.roles.insert(MenuRole::Quit, "Notes を終了".into());
        labels.roles.insert(MenuRole::Copy, "コピー".into());
        assert_eq!(role_title(MenuRole::Quit, &labels), "Notes を終了");
        assert_eq!(role_title(MenuRole::Copy, &labels), "コピー");
        assert_eq!(role_title(MenuRole::Paste, &labels), "Paste");
        let action = MenuAction {
            id: 0,
            label: String::new(),
            shortcut: None,
            enabled: true,
            checked: None,
            role: Some(MenuRole::Copy),
            when: nsh_core::keymap::When::Always,
            icon: None,
            symbol: None,
            destructive: false,
            subtitle: None,
        };
        assert_eq!(title(&action, &labels), "コピー");
        assert_eq!(title(&action, &english), "Copy");
    }

    #[test]
    fn full_screen_reveal_keeps_the_app_offset_on_a_second_display() {
        let offset = Some((16.0, Some(15.0)));
        let position = |left, close| full_screen_position(offset, left, close, 48.0, 14.0);
        let left = -1470.0;
        let (shift, top) = position(left, left + 9.0);
        assert_eq!((shift, top), (7.0, 15.0));
        assert_eq!(position(0.0, 9.0), (shift, top));
        assert_eq!(position(left, left + 9.0 + shift), (0.0, top));
        assert_eq!(
            full_screen_position(None, left, left + 9.0, 48.0, 14.0),
            (0.0, 17.0)
        );
    }

    #[test]
    fn window_buttons_go_where_the_app_put_them() {
        // The close button's top left 12 points in, 16 down, in a 52 tall
        // title bar view whose `y` goes up.
        assert_eq!(
            controls_origin((12.0, Some(16.0)), 0.0, 17.0, 14.0, 52.0, false),
            NSPoint::new(12.0, 22.0)
        );
        // The zoom button keeps its distance from the close button.
        assert_eq!(
            controls_origin((12.0, Some(16.0)), 40.0, 17.0, 14.0, 52.0, true),
            NSPoint::new(52.0, 16.0)
        );
        // Omitting y keeps the button's existing vertical placement.
        assert_eq!(
            controls_origin((20.0, None), 40.0, 17.0, 14.0, 48.0, false),
            NSPoint::new(60.0, 17.0)
        );
    }

    #[test]
    fn toolbar_area_uses_native_geometry_including_its_origin() {
        let rect = |y, height| NSRect::new(NSPoint::new(0.0, y), NSSize::new(1200.0, height));
        assert_eq!(toolbar_height(800.0, rect(0.0, 762.0), 22.0), 38.0);
        assert_eq!(toolbar_height(800.0, rect(12.0, 750.0), 22.0), 38.0);
        // An embedding host's expanded toolbar occupies its full native area.
        assert_eq!(toolbar_height(800.0, rect(0.0, 730.0), 22.0), 70.0);
    }

    #[test]
    fn only_a_toolbar_without_a_title_bar_view_waits_for_the_layout() {
        // With a title bar view (the window's buttons), its height is read,
        // which is right during a resize; without a toolbar the area is the
        // natural or the app's height.
        assert!(!measured_from_layout(true, Some(40.0)));
        assert!(!measured_from_layout(false, None));
        assert!(!measured_from_layout(false, Some(32.0)));
        // A host's toolbar on a window without buttons: `contentLayoutRect`.
        assert!(measured_from_layout(true, None));
    }

    #[test]
    fn incomplete_toolbar_geometry_falls_back_to_the_native_title_bar() {
        for height in [800.0, 820.0, f64::NAN] {
            let layout = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1200.0, height));
            assert_eq!(toolbar_height(800.0, layout, 22.0), 22.0);
        }
    }

    #[test]
    fn screen_ys_flip_at_the_primary_screens_height() {
        assert_eq!(flip_y(0.0, 1080.0), 1080.0);
        assert_eq!(flip_y(1080.0, 1080.0), 0.0);
        assert_eq!(flip_y(flip_y(250.0, 1080.0), 1080.0), 250.0);
        // A display above the primary one: NSH's y is negative there.
        assert_eq!(flip_y(-400.0, 1080.0), 1480.0);
    }

    #[test]
    fn frames_are_placed_by_their_top_left_corner() {
        let rect = |x, y, w, h| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        // AppKit's frame: bottom left at (100, 380), 800×600, so its top
        // edge is 980 up, 100 down from the top of a 1080-point screen.
        let current = rect(100.0, 380.0, 800.0, 600.0);
        let frame = |x: Option<f32>, y: Option<f32>, w: Option<f32>, h: Option<f32>| WindowFrame {
            x: x.map(Points),
            y: y.map(Points),
            width: w.map(Points),
            height: h.map(Points),
            ..WindowFrame::default()
        };
        // Nothing given: the frame stays.
        assert_eq!(
            appkit_frame(current, &frame(None, None, None, None), 1080.0),
            current
        );
        // The top left corner at (20, 40): the top edge 1040 up.
        assert_eq!(
            appkit_frame(current, &frame(Some(20.0), Some(40.0), None, None), 1080.0),
            rect(20.0, 440.0, 800.0, 600.0)
        );
        // A height without a y keeps the top edge where it is.
        assert_eq!(
            appkit_frame(current, &frame(None, None, None, Some(400.0)), 1080.0),
            rect(100.0, 580.0, 800.0, 400.0)
        );
        // An origin and a size together.
        assert_eq!(
            appkit_frame(
                current,
                &frame(Some(0.0), Some(0.0), Some(640.0), Some(480.0)),
                1080.0
            ),
            rect(0.0, 600.0, 640.0, 480.0)
        );
        // On a display below the primary one, y goes past its height.
        assert_eq!(
            appkit_frame(current, &frame(None, Some(1200.0), None, None), 1080.0),
            rect(100.0, -720.0, 800.0, 600.0)
        );
    }

    /// The menu bar of an app that sets only its app menu lists the
    /// standard keys of the Edit and Window menus it gets; a shortcut the
    /// app gave stays (#6446).
    #[test]
    fn menu_bar_roles_get_their_mac_shortcuts() {
        let role = |role| {
            MenuItem::Action(MenuAction {
                id: 0,
                label: String::new(),
                shortcut: None,
                enabled: true,
                checked: None,
                role: Some(role),
                when: nsh_core::keymap::When::Always,
                icon: None,
                symbol: None,
                destructive: false,
                subtitle: None,
            })
        };
        let own = Shortcut::parse("mod+shift+h", true).unwrap();
        let mut hide = role(MenuRole::Hide);
        if let MenuItem::Action(action) = &mut hide {
            action.shortcut = Some(own);
        }
        let app = MenuItem::Submenu {
            label: "app".into(),
            enabled: true,
            items: vec![role(MenuRole::About), hide, role(MenuRole::Quit)],
            icon: None,
            symbol: None,
            inline: false,
        };
        let mut bar = nsh_core::desktop::menu_bar(&[app], true);
        with_role_shortcuts(&mut bar);
        fn keys(items: &[MenuItem], out: &mut Vec<(MenuRole, Option<String>)>) {
            for item in items {
                match item {
                    MenuItem::Action(a) => out.push((
                        a.role.unwrap(),
                        a.shortcut
                            .as_ref()
                            .map(|s| s.label_for(nsh_core::platform::Os::MacOs)),
                    )),
                    MenuItem::Submenu { items, .. } => keys(items, out),
                    MenuItem::Separator => {}
                }
            }
        }
        let mut found = Vec::new();
        keys(&bar, &mut found);
        let key = |role| {
            found
                .iter()
                .find(|(r, _)| *r == role)
                .unwrap_or_else(|| panic!("{role:?} missing"))
                .1
                .clone()
        };
        for role in [
            MenuRole::Undo,
            MenuRole::Redo,
            MenuRole::Cut,
            MenuRole::Copy,
            MenuRole::Paste,
            MenuRole::SelectAll,
            MenuRole::Minimize,
            MenuRole::Close,
            MenuRole::Quit,
        ] {
            assert_eq!(
                key(role),
                role.shortcut(true)
                    .map(|s| s.label_for(nsh_core::platform::Os::MacOs)),
                "{role:?}"
            );
            assert!(key(role).is_some(), "{role:?}");
        }
        assert_eq!(key(MenuRole::Close).as_deref(), Some("⌘W"));
        assert_eq!(key(MenuRole::SelectAll).as_deref(), Some("⌘A"));
        assert_eq!(
            key(MenuRole::Hide),
            Some(own.label_for(nsh_core::platform::Os::MacOs))
        );
        assert_eq!(key(MenuRole::About), None);
    }

    #[test]
    fn shortcuts_are_key_equivalents() {
        let equivalent = |text: &str| key_equivalent(&Shortcut::parse(text, true).unwrap());
        // Lowercase: an uppercase key equivalent would add Shift.
        assert_eq!(
            equivalent("mod+shift+n"),
            (
                "n".to_owned(),
                NSEventModifierFlags::Command | NSEventModifierFlags::Shift
            )
        );
        assert_eq!(
            equivalent("ctrl+alt+left"),
            (
                "\u{f702}".to_owned(),
                NSEventModifierFlags::Control | NSEventModifierFlags::Option
            )
        );
        assert_eq!(
            equivalent("f5"),
            ("\u{f708}".to_owned(), NSEventModifierFlags::empty())
        );
        assert_eq!(equivalent("mod+plus").0, "=");
        assert_eq!(equivalent("cmd+pagedown").0, "\u{f72d}");
    }

    #[test]
    fn backspace_shortcut_uses_ns_delete_character() {
        let equivalent = |text: &str| key_equivalent(&Shortcut::parse(text, true).unwrap());
        // AppKit's physical Backspace/Delete key sends NSDeleteCharacter (0x7F).
        assert_eq!(
            equivalent("mod+backspace"),
            ("\u{7f}".to_owned(), NSEventModifierFlags::Command)
        );
        assert_eq!(
            equivalent("backspace"),
            ("\u{7f}".to_owned(), NSEventModifierFlags::empty())
        );
        // Forward Delete remains NSDeleteFunctionKey (0xF728), distinct from Backspace.
        assert_eq!(
            equivalent("cmd+delete"),
            ("\u{f728}".to_owned(), NSEventModifierFlags::Command)
        );
    }

    #[test]
    fn left_and_right_presses_are_passed_on_whole() {
        use NSEventType as T;
        for down in [T::LeftMouseDown, T::RightMouseDown] {
            assert_eq!(press_part(down), Some(PressPart::Down));
        }
        for drag in [T::LeftMouseDragged, T::RightMouseDragged] {
            assert_eq!(press_part(drag), Some(PressPart::Rest));
        }
        for up in [T::LeftMouseUp, T::RightMouseUp] {
            assert_eq!(press_part(up), Some(PressPart::Up));
        }
        // Moves keep AppKit's reveal; other buttons' presses keep their number.
        for other in [
            T::MouseMoved,
            T::ScrollWheel,
            T::OtherMouseDown,
            T::OtherMouseUp,
            T::KeyDown,
        ] {
            assert_eq!(press_part(other), None);
        }
    }

    #[test]
    fn only_nonactivating_panels_follow_the_pointer_itself() {
        let panel = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        assert!(follows_pointer_itself(panel));
        let utility_panel =
            NSWindowStyleMask::UtilityWindow | NSWindowStyleMask::NonactivatingPanel;
        assert!(follows_pointer_itself(utility_panel));
        assert!(follows_pointer_itself(
            NSWindowStyleMask::NonactivatingPanel
        ));
        let titled = NSWindowStyleMask::Titled | NSWindowStyleMask::Resizable;
        assert!(!follows_pointer_itself(titled));
        assert!(!follows_pointer_itself(NSWindowStyleMask::Borderless));
        assert!(!follows_pointer_itself(NSWindowStyleMask::UtilityWindow));
    }

    #[test]
    fn a_dragged_panel_stays_below_the_menu_bar() {
        // A 1440x900 screen with a 24pt menu bar and the Dock at the bottom.
        let area = NSRect::new(NSPoint::new(0.0, 70.0), NSSize::new(1440.0, 806.0));
        let size = NSSize::new(300.0, 200.0);
        let at = |x, y| below_menu_bar(NSPoint::new(x, y), size, area);
        assert_eq!(at(100.0, 100.0), NSPoint::new(100.0, 100.0));
        // Up into the menu bar: its top stops below it.
        assert_eq!(at(100.0, 800.0), NSPoint::new(100.0, 676.0));
        // Sideways and down it follows the pointer, which stays on a screen
        // (another may be there).
        assert_eq!(at(-150.0, 10.0), NSPoint::new(-150.0, 10.0));
        assert_eq!(at(1300.0, 676.0), NSPoint::new(1300.0, 676.0));
        // A second screen above the first.
        let above = NSRect::new(NSPoint::new(0.0, 900.0), NSSize::new(1920.0, 1056.0));
        assert_eq!(
            below_menu_bar(NSPoint::new(0.0, 1900.0), size, above),
            NSPoint::new(0.0, 1756.0)
        );
        // Taller than the area: its top still stays in.
        let tall = NSSize::new(300.0, 1000.0);
        assert_eq!(
            below_menu_bar(NSPoint::new(0.0, 0.0), tall, area),
            NSPoint::new(0.0, -124.0)
        );
    }

    #[test]
    fn a_screen_holds_points_on_its_edges() {
        let rect = NSRect::new(NSPoint::new(-100.0, 0.0), NSSize::new(100.0, 50.0));
        assert!(contains(rect, NSPoint::new(-100.0, 0.0)));
        assert!(contains(rect, NSPoint::new(-0.5, 49.5)));
        assert!(contains(rect, NSPoint::new(0.0, 50.0)));
        assert!(!contains(rect, NSPoint::new(0.5, 10.0)));
        assert!(!contains(rect, NSPoint::new(-50.0, 50.5)));
    }
}
