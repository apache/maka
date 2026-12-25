//! Windows (`nsh/desktop`'s `Window`, `WindowRef`): the main window (the
//! one the surface's root is in) and the app's windows of its own, each a
//! dialog root (a `modal` node) of the same engine shown in a window of its
//! own instead of over the main one. The engine, the JS runtime and the
//! core stay one, so the windows share the app's state; this module hosts
//! the roots, applies the attributes and requests addressed to a window's
//! root, holds its policies and reports its state and events.
//!
//! - **Kinds** pick the native class: `normal` and `dialog` are
//!   [`NshWindow`]s, `panel`, `popup` and `overlay` are [`NshPanel`]s
//!   (utility, non-activating, borderless). The core sends every attribute
//!   resolved, so the kinds' defaults live there.
//! - **Opening**: the root leaves the main window's modals
//!   ([`crate::navigation::release`]) and becomes the content of the new
//!   window, its size the root's (`set_root_size`). The window shows once a
//!   batch laid out at that size is in ([`batch_applied`], [`laid_out`]), or after
//!   [`FIRST_FRAME_MS`] if the engine is late, so it never flashes empty.
//! - **Input** reaches the surface with the window's root as the root
//!   events are picked in ([`crate::input::enter`]). A window under a
//!   modal dialog of the app's takes none ([`blocked`]).
//! - **Policies** are attributes held here and answered on the main
//!   thread: a close press closes at once with `closeOnPress` (else it is
//!   only reported), Escape and losing the focus hide the window with
//!   `closeOnEscape` / `closeOnBlur`; the app is told afterwards
//!   (`EventKind::Window`). The main window's close press waits for the
//!   engine's turn at most [`CLOSE_GRACE_MS`], so the app's handler sees
//!   the window before it goes.
//! - **Requests** apply in the batch that asks for them, with the content
//!   it changes, except those whose AppKit call resizes the window within
//!   it (a mode, a placement, an animated `setBounds`): they wait for the
//!   main queue's next turn, where each step of the resize can wait for
//!   the layout at its size, and the requests asked for after them wait
//!   behind them ([`request`]).
//! - **State** is reported per window when it changes
//!   ([`crate::window_state`]); the main window's goes into the
//!   environment.
//! - **Progress** is the Dock tile's ([`dock`]): one per app, the last
//!   window that set one.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use dispatch2::DispatchQueue;
use nsh_core::{
    Bounds, EdgeInsets, EventKind, EventPayload, NodeId, Points, ROOT_ID, Size,
    desktop::{
        Backdrop, CloseReason, DesktopCommand, MainWindowOptions, OpenWindow, ProgressState,
        TitleBarStyle, WindowAttributes, WindowCloseCause, WindowControl, WindowEvent,
        WindowFrameStyle, WindowKind, WindowLevel, WindowMode, WindowPlacement,
        WindowPointerEvents, WindowPosition, WindowProgress, WindowRequest, WindowState,
        Workspaces,
    },
    geometry::{Edges, point},
};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{Bool, ProtocolObject},
};
use objc2_app_kit::{
    NSAppearanceCustomization, NSApplication, NSAutoresizingMaskOptions, NSBackingStoreType,
    NSColor, NSEvent, NSEventType, NSFloatingWindowLevel, NSNormalWindowLevel, NSPanel,
    NSProgressIndicator, NSProgressIndicatorStyle, NSRequestUserAttentionType, NSResponder,
    NSRunningApplication, NSScreen, NSScreenSaverWindowLevel, NSStatusWindowLevel, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowButton, NSWindowCollectionBehavior, NSWindowDelegate, NSWindowOcclusionState,
    NSWindowOrderingMode, NSWindowSharingType, NSWindowStyleMask,
};
use objc2_core_graphics::kCGDesktopIconWindowLevel;
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

use crate::{
    chrome::TitleBar,
    surface::Surface,
    view::NshView,
    window_state::{Target, Watch},
};

/// How long a new window waits for its first frame before it shows
/// anyway.
const FIRST_FRAME_MS: u64 = 250;
/// How long the main window's close press waits for the app's turn when
/// it closes the window.
const CLOSE_GRACE_MS: u64 = 250;
/// A window's content size when the app gives none.
const DEFAULT_SIZE: NSSize = NSSize::new(480.0, 360.0);
/// How far each window opened without a position is cascaded from its
/// parent's top left corner.
const CASCADE: f64 = 24.0;

// --- Native classes -----------------------------------------------------------------------

/// What NSH's window classes keep beside AppKit's state.
#[derive(Debug)]
pub(crate) struct WindowIvars {
    /// It may become the key window (`focusable`; borderless windows
    /// cannot by default).
    focusable: Cell<bool>,
    /// It may become the main window (normal windows and dialogs).
    main: Cell<bool>,
    /// AppKit leaves its frame as asked, also taller than its screen
    /// ([`crate::AppOptions::keep_size`]).
    keep_size: Cell<bool>,
    /// Its app runs in the background ([`crate::AppOptions::background`]):
    /// presses the title bar would only take to make the window key go to
    /// the content ([`NshWindow`]).
    background: Cell<bool>,
    /// The view a left press of the title bar went to in place of the
    /// title bar's own: its drags and its release follow it there.
    passed: RefCell<Option<Retained<NSView>>>,
}

impl WindowIvars {
    fn new(focusable: bool, main: bool, keep_size: bool, background: bool) -> WindowIvars {
        WindowIvars {
            focusable: Cell::new(focusable),
            main: Cell::new(main),
            keep_size: Cell::new(keep_size),
            background: Cell::new(background),
            passed: RefCell::new(None),
        }
    }
}

define_class!(
    /// A normal window or a dialog of NSH's (the standalone app's main
    /// window too): AppKit's, with its key status set by `focusable`.
    ///
    /// In the background (`nsh test --target macos`) the window is never
    /// key (its app is never active), and AppKit gives a left press in a
    /// window that is not key only to a view that accepts the first mouse;
    /// another one only makes the window key. NSH's views all accept it,
    /// but a hidden title bar's toolbar lies over the content's top
    /// (`currentWindow().set({ titleBar: { style: "hidden", height } })`:
    /// full-size content under an empty `NSToolbar`), and where its view is
    /// what AppKit hits (macOS 15: the title bar's whole width) it does not:
    /// there a press on the app's own views was lost. The key window hands such a press on to
    /// the content under it, so this window does too: what the title bar
    /// would only take to make the window key goes to the content's view at
    /// that point, as do its drags and release. Hits inside the content (in a
    /// hidden title bar's strip on macOS 27+) need no special hand-on here
    /// because every window root accepts first responder (`NshView::acceptsFirstResponder`)
    /// and answers `false` to `mouseDownCanMoveWindow`.
    #[unsafe(super(NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = WindowIvars]
    #[name = "NshWindow"]
    pub(crate) struct NshWindow;

    unsafe impl NSObjectProtocol for NshWindow {}

    impl NshWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            self.ivars().focusable.get()
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            self.ivars().focusable.get() && self.ivars().main.get()
        }

        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain_frame_rect(&self, rect: NSRect, screen: Option<&NSScreen>) -> NSRect {
            if self.ivars().keep_size.get() {
                return rect;
            }
            // SAFETY: NSWindow's own constraint.
            unsafe { msg_send![super(self), constrainFrameRect: rect, toScreen: screen] }
        }

        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            #[cfg(feature = "dev")]
            if let Some(placed) = crate::synth::placed(event) {
                return self.sendEvent(&placed);
            }
            if !self.ivars().background.get() || !self.pass_title_bar_press(event) {
                crate::navigation::with_key_event(event, || {
                    // SAFETY: NSWindow's own dispatch of the event.
                    let _: () = unsafe { msg_send![super(self), sendEvent: event] };
                });
            }
        }
    }
);

impl NshWindow {
    /// Hands `event` to the content when it is a left press AppKit would
    /// only make the window key with (or the drag or release of one handed
    /// on before): true when it did.
    fn pass_title_bar_press(&self, event: &NSEvent) -> bool {
        let passed = &self.ivars().passed;
        match event.r#type() {
            NSEventType::LeftMouseDown => {
                let Some(view) = self.title_bar_press_target(event) else {
                    passed.replace(None);
                    return false;
                };
                view.mouseDown(event);
                passed.replace(Some(view));
                true
            }
            NSEventType::LeftMouseDragged => {
                let Some(view) = passed.borrow().clone() else {
                    return false;
                };
                view.mouseDragged(event);
                true
            }
            NSEventType::LeftMouseUp => {
                let Some(view) = passed.take() else {
                    return false;
                };
                view.mouseUp(event);
                true
            }
            _ => false,
        }
    }

    /// The content's view under left press `event` when, in this window
    /// that is not key, AppKit would give it to a view outside the content
    /// that does not accept the first mouse (a toolbar the title bar has).
    fn title_bar_press_target(&self, event: &NSEvent) -> Option<Retained<NSView>> {
        if self.isKeyWindow() {
            return None;
        }
        let content = self.contentView()?;
        // SAFETY: a view's superview, read on the main thread.
        let frame = unsafe { content.superview() }?;
        let at = event.locationInWindow();
        // The frame view's superview is none: it takes window points.
        let hit = frame.hitTest(at)?;
        if hit.isDescendantOf(&content) || hit.acceptsFirstMouse(Some(event)) {
            return None;
        }
        content.hitTest(frame.convertPoint_fromView(at, None))
    }
}

define_class!(
    /// A panel, popup or overlay of NSH's: an `NSPanel`, with its key status
    /// set by `focusable` (a borderless panel cannot be key by default).
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = WindowIvars]
    #[name = "NshPanel"]
    pub(crate) struct NshPanel;

    unsafe impl NSObjectProtocol for NshPanel {}

    impl NshPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            self.ivars().focusable.get()
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            false
        }

        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            // The test agent's events where it made them, as in NshWindow.
            #[cfg(feature = "dev")]
            if let Some(placed) = crate::synth::placed(event) {
                return self.sendEvent(&placed);
            }
            crate::navigation::with_key_event(event, || {
                // SAFETY: NSWindow's own dispatch of the event.
                let _: () = unsafe { msg_send![super(self), sendEvent: event] };
            });
        }
    }
);

/// A new window of NSH's class for `kind`, of content size `size`.
fn make_window(
    mtm: MainThreadMarker,
    kind: WindowKind,
    style: NSWindowStyleMask,
    size: NSSize,
    focusable: bool,
) -> Retained<NSWindow> {
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), size);
    let window: Retained<NSWindow> = if is_panel(kind) {
        let this = NshPanel::alloc(mtm).set_ivars(WindowIvars::new(focusable, false, false, false));
        // SAFETY: NSWindow's designated initializer.
        let panel: Retained<NshPanel> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: rect,
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        Retained::into_super(Retained::into_super(panel))
    } else {
        new_window(
            mtm,
            rect,
            style,
            focusable,
            false,
            in_background(mtm),
            false,
        )
    };
    // SAFETY: the window is kept in `Surface::windows` until it goes.
    unsafe { window.setReleasedWhenClosed(false) };
    window
}

/// A new [`NshWindow`] (the standalone app's main window, a normal window
/// or a dialog of the app's own). `background`: its app runs in the
/// background ([`crate::AppOptions::background`]).
pub(crate) fn new_window(
    mtm: MainThreadMarker,
    rect: NSRect,
    style: NSWindowStyleMask,
    focusable: bool,
    keep_size: bool,
    background: bool,
    defer: bool,
) -> Retained<NSWindow> {
    let this =
        NshWindow::alloc(mtm).set_ivars(WindowIvars::new(focusable, true, keep_size, background));
    // SAFETY: NSWindow's designated initializer.
    let window: Retained<NshWindow> = unsafe {
        msg_send![
            super(this),
            initWithContentRect: rect,
            styleMask: style,
            backing: NSBackingStoreType::Buffered,
            defer: defer
        ]
    };
    Retained::into_super(window)
}

/// Sets whether `window` may become key, when it is one of NSH's.
fn set_focusable(window: &NSWindow, focusable: bool) {
    if let Some(w) = window.downcast_ref::<NshWindow>() {
        w.ivars().focusable.set(focusable);
    } else if let Some(w) = window.downcast_ref::<NshPanel>() {
        w.ivars().focusable.set(focusable);
    }
}

fn is_panel(kind: WindowKind) -> bool {
    matches!(
        kind,
        WindowKind::Panel | WindowKind::Popup | WindowKind::Overlay
    )
}

// --- What a window holds ------------------------------------------------------------------

/// What NSH keeps of a window beside AppKit: the attributes AppKit has no
/// place for (the policies, ...) and the views it added.
pub(crate) struct Held {
    /// A close press closes the window at once.
    close_on_press: Cell<bool>,
    /// Escape closes (hides) it.
    close_on_escape: Cell<bool>,
    /// Losing the focus closes (hides) it.
    close_on_blur: Cell<bool>,
    /// Showing and focusing it activates the app.
    activate: Cell<bool>,
    /// What decides its collection behavior.
    level: Cell<WindowLevel>,
    workspaces: Cell<Workspaces>,
    taskbar: Cell<bool>,
    maximizable: Cell<bool>,
    /// Style mask inputs.
    frame: Cell<WindowFrameStyle>,
    resizable: Cell<bool>,
    minimizable: Cell<bool>,
    closable: Cell<bool>,
    /// Whether the app asked for a transparent window (`transparent`).
    transparent: Cell<bool>,
    /// Whether it shows in screen captures, once the app has set it
    /// (`capture`).
    capture: Cell<Option<bool>>,
    /// Its backdrop under the root.
    backdrop: RefCell<Option<Retained<NSVisualEffectView>>>,
    /// Its title bar.
    pub(crate) title_bar: TitleBar,
    /// The main window's close press waiting for the app's turn: its
    /// serial and whether it closes the window.
    pending_close: Cell<Option<(u64, bool)>>,
    serial: Cell<u64>,
    /// Whether it was focused when last seen (the main window's blur).
    focused: Cell<bool>,
    /// The standalone app's unshown host window was created borderless and
    /// deferred to avoid allocating `NSThemeFrame` / titlebar chrome for apps
    /// that only open their own `<Window>` roots; upgraded before showing.
    pub(crate) deferred_chrome: Cell<bool>,
    /// Whether the standalone app's host window has shown. Its chrome alone
    /// does not say so: the app may configure the chrome of an unshown host.
    pub(crate) shown: Cell<bool>,
}

impl Default for Held {
    fn default() -> Self {
        Held {
            close_on_press: Cell::new(true),
            close_on_escape: Cell::new(false),
            close_on_blur: Cell::new(false),
            activate: Cell::new(true),
            level: Cell::new(WindowLevel::Normal),
            workspaces: Cell::new(Workspaces::Current),
            taskbar: Cell::new(true),
            maximizable: Cell::new(true),
            frame: Cell::new(WindowFrameStyle::Default),
            resizable: Cell::new(true),
            minimizable: Cell::new(true),
            closable: Cell::new(true),
            transparent: Cell::new(false),
            capture: Cell::new(None),
            backdrop: RefCell::new(None),
            title_bar: TitleBar::default(),
            pending_close: Cell::new(None),
            serial: Cell::new(0),
            focused: Cell::new(false),
            deferred_chrome: Cell::new(false),
            shown: Cell::new(false),
        }
    }
}

impl Held {
    /// The main window's held values go back to their defaults (a new app
    /// in the surface).
    pub(crate) fn reset(&self) {
        self.close_on_press.set(true);
        self.close_on_escape.set(false);
        self.close_on_blur.set(false);
        self.activate.set(true);
        self.pending_close.set(None);
        // `serial` stays: a queued reply may belong to the old app.
    }

    /// Whether a backdrop view sits under the root.
    pub(crate) fn has_backdrop(&self) -> bool {
        self.backdrop.borrow().is_some()
    }

    /// Whether nothing is painted behind the root on its container layer
    /// (`transparent`, or a `backdrop` view sits there instead).
    pub(crate) fn shows_through(&self) -> bool {
        self.transparent.get() || self.has_backdrop()
    }
}

/// A resignation awaiting AppKit's choice of the next key window.
struct PendingBlur(NodeId);

impl PendingBlur {
    fn capture(id: NodeId, held: &Held) -> Option<Self> {
        held.close_on_blur.get().then_some(Self(id))
    }

    fn closes(&self, held: &Held, key: Option<NodeId>, parent: Option<NodeId>) -> bool {
        held.close_on_blur.get() && key != Some(self.0) && parent != Some(self.0)
    }
}

/// Where a new window first shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Showing {
    /// Shown, or hidden by the app.
    Done,
    /// Waiting for its first frame; the batches applied since it opened.
    Waiting(u8),
}

/// A window of the app's own.
pub(crate) struct AppWindow {
    window: Retained<NSWindow>,
    /// The window's delegate (AppKit holds it weakly).
    _delegate: Retained<WindowDelegate>,
    /// The dialog root it shows.
    view: NshView,
    /// The view holding the root (and the backdrop under it).
    container: Retained<NSView>,
    kind: WindowKind,
    /// The window it belongs to (its root node).
    parent: Option<NodeId>,
    /// It takes its parent's input while it shows.
    modal: bool,
    held: Held,
    /// Shared, so a mode or a placement applies outside the borrow of the
    /// surface's windows ([`with_watch`]).
    watch: Rc<Watch>,
    /// The size last reported to the core.
    reported: Cell<Option<Size<Points>>>,
    /// The state last reported to the app.
    state: Cell<Option<WindowState>>,
    /// The title bar area last reported to the app.
    title_bar_area: Cell<Option<Edges<Points>>>,
    showing: Cell<Showing>,
    /// The app called `focus()` while it waited for its first frame
    /// (`Window.open(..).focus()`): it shows focused.
    focus_requested: Cell<bool>,
    /// When it opened (a count): the oldest normal window still open is
    /// the app's primary one ([`primary`]).
    opened: u64,
}

thread_local! {
    /// How many of the app's own windows opened so far.
    static OPENED: Cell<u64> = const { Cell::new(0) };
}

/// The size and scale of the app's primary window: the oldest of its own
/// normal windows still open that was given a size. What the app sees as
/// `windowSize()` and `pixelRatio()`; `None` while it shows none.
pub(crate) fn primary(surface: &Surface) -> Option<(Size<Points>, f32)> {
    let windows = surface.windows.try_borrow().ok()?;
    windows
        .values()
        .filter(|w| w.kind == WindowKind::Normal)
        .filter_map(|w| w.reported.get().map(|size| (w, size)))
        .min_by_key(|(w, _)| w.opened)
        .map(|(w, size)| (size, w.window.backingScaleFactor() as f32))
}

/// The container for surface-wide UI. Among visible windows, prefer the
/// key normal window, then the main normal window, then another normal
/// window. An embedded surface may have no app window of its own.
pub(crate) fn visible_container(surface: &Surface) -> Option<Retained<NSView>> {
    let windows = surface.windows.borrow();
    let normal = || {
        windows
            .values()
            .filter(|w| w.kind == WindowKind::Normal && w.window.isVisible())
    };
    normal()
        .find(|w| is_key(&w.window))
        .or_else(|| normal().find(|w| w.window.isMainWindow()))
        .or_else(|| normal().next())
        .or_else(|| windows.values().find(|w| w.window.isVisible()))
        .map(|w| w.container.clone())
}

/// How far a hidden title bar reaches down window `id`'s root (`ROOT_ID`
/// for the main window), in points: the strip where an unclaimed press
/// drags the window (`input::window_drag`). Zero under the system's title
/// bar.
pub(crate) fn hidden_title_bar_top(surface: &Surface, id: NodeId) -> f32 {
    if id == ROOT_ID {
        return surface.environment.get().title_bar.top.0;
    }
    surface
        .windows
        .try_borrow()
        .ok()
        .and_then(|windows| {
            let w = windows.get(&id)?;
            Some(
                crate::chrome::title_bar_area(&w.held.title_bar, &w.window)
                    .top
                    .0,
            )
        })
        .unwrap_or(0.0)
}

/// How far a hidden title bar reaches down `container` (a container of
/// [`visible_container`] or the main window's), in points: the strip where
/// a press drags the window (`input::window_drag`). Zero under the
/// system's title bar.
#[cfg(feature = "dev")]
pub(crate) fn title_bar_top(surface: &Surface, container: &NSView) -> f64 {
    if let Ok(windows) = surface.windows.try_borrow()
        && let Some(w) = windows
            .values()
            .find(|w| std::ptr::eq(&*w.container, container))
    {
        return f64::from(
            crate::chrome::title_bar_area(&w.held.title_bar, &w.window)
                .top
                .0,
        );
    }
    f64::from(surface.environment.get().title_bar.top.0)
}

/// The state of window `id` (the main window's for the root) as it is now;
/// `None` when no such window is open.
#[cfg(feature = "dev")]
pub(crate) fn state(surface: &Surface, id: NodeId) -> Option<WindowState> {
    if id == ROOT_ID {
        return crate::window_state::read(surface);
    }
    let windows = surface.windows.try_borrow().ok()?;
    let w = windows.get(&id)?;
    Some(crate::window_state::read_window(&w.watch, &w.window))
}

/// The root of the surface's window that has the keyboard (the main
/// window's when none of the app's own has it): where an announcement
/// goes, so VoiceOver reads it in the window the user is in.
pub(crate) fn key_root(surface: &Surface) -> NshView {
    surface
        .windows
        .try_borrow()
        .ok()
        .and_then(|windows| {
            windows
                .values()
                .find(|w| is_key(&w.window))
                .map(|w| w.view.clone())
        })
        .unwrap_or_else(|| surface.root.clone())
}

/// The window a sheet the user asked for (an alert, an open or save panel:
/// [`panel_window`]) slides down from: the app's own window that has the
/// keyboard when it has a title bar to hang it from, else the main window.
pub(crate) fn sheet_window(surface: &Surface) -> Option<Retained<NSWindow>> {
    let own = surface.windows.try_borrow().ok().and_then(|windows| {
        windows
            .values()
            .find(|w| is_key(&w.window) && w.window.styleMask().contains(NSWindowStyleMask::Titled))
            .map(|w| w.window.clone())
    });
    own.or_else(|| surface.root.ns().window())
}

/// The window an open or save panel, or an alert ([`crate::system`]),
/// slides down from: the [`sheet_window`] while the user sees it
/// ([`panel_placement`]). A sheet of a window out of sight (a tray app's
/// hidden main window, a minimized one, one kept off every screen) stays
/// out of sight with it, so the panel shows in a window of its own instead
/// (`None`), the app activated first as `focus()` activates it: a panel of
/// an inactive app opens behind the front app's windows.
pub(crate) fn panel_window(surface: &Surface) -> Option<Retained<NSWindow>> {
    let app = NSApplication::sharedApplication(surface.mtm);
    if keyboard_in_inactive_panel(&app) && !in_background(surface.mtm) {
        // Asked from a popup over another app: the sheet's window may be
        // behind that app or on another space, so the app comes front
        // first.
        Activation::Take.apply(&app);
    }
    let window = sheet_window(surface);
    let sight = window.as_deref().map(|w| Sight::of(w, &app));
    match panel_placement(sight, app.isActive(), in_background(surface.mtm)) {
        PanelPlacement::Sheet => window,
        PanelPlacement::Alone(activation) => {
            activation.apply(&app);
            None
        }
    }
}

/// What the user sees of a window.
#[derive(Debug, Clone, Copy)]
struct Sight {
    /// It is ordered in (`isVisible`) and its app is not hidden.
    shown: bool,
    /// It is in the Dock (`isMiniaturized`).
    minimized: bool,
    /// Some of it is on a screen: `screen` is nil for a window wholly off
    /// every screen.
    on_screen: bool,
    /// None of it shows (`occlusionState` without `Visible`): it is out of
    /// sight as above, wholly covered by other windows, or the screen is
    /// locked. The window server tells a moment after the window is
    /// ordered in or out, so the fields above say it first.
    occluded: bool,
}

impl Sight {
    /// What the user sees of `window` now.
    fn of(window: &NSWindow, app: &NSApplication) -> Sight {
        Sight {
            shown: window.isVisible() && !app.isHidden(),
            minimized: window.isMiniaturized(),
            on_screen: window.screen().is_some(),
            occluded: !window
                .occlusionState()
                .contains(NSWindowOcclusionState::Visible),
        }
    }

    /// Whether some of the window shows on a screen now: AppKit fires its
    /// views' display links only then ([`link_window`]).
    fn seen(self) -> bool {
        self.placed() && !self.occluded
    }

    /// Whether the window is ordered in on a screen and not minimized: it
    /// shows unless covered. Its occlusion may be reported late or not at
    /// all (#3505), so its link may fire although the window server says
    /// it is covered; a hidden window's never does.
    fn placed(self) -> bool {
        self.shown && !self.minimized && self.on_screen
    }
}

/// The root view the surface's display link is made from
/// ([`Surface::ensure_ticking`]): that of the window it follows
/// ([`link_window`]), the main window's being the surface's root;
/// `current` is the one it is made from now.
pub(crate) fn link_root(surface: &Surface, current: Option<&NshView>) -> NshView {
    let app = NSApplication::sharedApplication(surface.mtm);
    let main = surface.root.ns().window().map(|w| Sight::of(&w, &app));
    // Only while a window opens or closes is the list held: the link
    // stays where it is until the next look.
    let Ok(windows) = surface.windows.try_borrow() else {
        return current.unwrap_or(&surface.root).clone();
    };
    // Read lazily: while the main window shows, the others are not looked
    // at (the common case, on every resume of the link).
    let own = windows.values().map(|w| {
        let candidate = LinkCandidate {
            sight: Sight::of(&w.window, &app),
            key: is_key(&w.window),
            current: current == Some(&w.view),
        };
        (&w.view, candidate)
    });
    link_window(main, own).unwrap_or(&surface.root).clone()
}

/// A window of the app's own the surface's display link may follow
/// ([`link_window`]).
#[derive(Debug, Clone, Copy)]
struct LinkCandidate {
    /// What the user sees of it.
    sight: Sight,
    /// It has the keyboard ([`is_key`]).
    key: bool,
    /// The link is made from its root now.
    current: bool,
}

/// The window the surface's display link follows, given what the user sees
/// of the main window (`None`: the surface's root is in no window) and the
/// app's own windows: `None` for the main window, else the `T` of one of
/// the app's own.
///
/// One link drives every window of the surface, and AppKit fires a view's
/// link only while some of its window shows on a screen ([`Sight::seen`]),
/// so it follows a window that shows: the main window while it does, as
/// always; else one of the app's own (the main window hidden, as a tray
/// app's, minimized or covered), the key one first, then the one it
/// follows now, so a new link is made only when needed, then any. While
/// none shows, no link fires wherever it is made: it stays on the window
/// it follows (the main window when that one closed), and moves when one
/// shows again. Only, while the main window is not even placed (the
/// hidden host of window model v2), one of the app's own that is placed
/// but said to be covered goes before it: its occlusion may never be
/// reported as visible although it shows (#3505), and a link of the
/// hidden main window never fires.
fn link_window<T>(
    main: Option<Sight>,
    own: impl IntoIterator<Item = (T, LinkCandidate)>,
) -> Option<T> {
    if main.is_some_and(Sight::seen) {
        return None;
    }
    let main_placed = main.is_some_and(Sight::placed);
    // The best so far, by rank: 0 key and seen (taken at once), 1 followed
    // now and seen, 2 seen, 3 followed now and out of sight, 4 placed but
    // said to be covered while the main window is not placed.
    let mut best: Option<(u8, T)> = None;
    for (window, c) in own {
        let rank = match (c.sight.seen(), c.key, c.current) {
            (true, true, _) => return Some(window),
            (true, false, true) => 1,
            (true, false, false) => 2,
            (false, _, true) => 3,
            (false, _, false) if !main_placed && c.sight.placed() => 4,
            (false, _, false) => continue,
        };
        if best.as_ref().is_none_or(|(r, _)| rank < *r) {
            best = Some((rank, window));
        }
    }
    best.map(|(_, window)| window)
}

/// How [`panel_window`] shows a panel.
#[derive(Debug, PartialEq, Eq)]
enum PanelPlacement {
    /// As a sheet of the window.
    Sheet,
    /// In a window of its own, the app activated first as it says.
    Alone(Activation),
}

/// How a panel shows, given what the user sees of the window it would
/// slide down from (`None`: the surface is in no window) and whether the
/// app is active and runs in the background: alone, it takes the keyboard
/// as `focus()` does, since the user asked for it.
fn panel_placement(sight: Option<Sight>, active: bool, background: bool) -> PanelPlacement {
    match sight {
        Some(s) if s.shown && !s.minimized && s.on_screen => PanelPlacement::Sheet,
        _ => PanelPlacement::Alone(activation(active, background, true, true)),
    }
}

/// The root view window `id` shows (the surface's root for the main
/// window).
pub(crate) fn root_view(surface: &Surface, id: NodeId) -> Option<NshView> {
    if id == ROOT_ID {
        return Some(surface.root.clone());
    }
    let windows = surface.windows.try_borrow().ok()?;
    windows.get(&id).map(|w| w.view.clone())
}

/// The surface's window that has the keyboard: its key window, else (an
/// app in the background has none) the frontmost of its windows on the
/// screen, else the main window.
#[cfg(feature = "dev")]
pub(crate) fn key_window(surface: &Surface) -> Option<Retained<NSWindow>> {
    let main = surface.root.ns().window();
    let own: Vec<Retained<NSWindow>> = surface
        .windows
        .try_borrow()
        .map(|windows| windows.values().map(|w| w.window.clone()).collect())
        .unwrap_or_default();
    let ours = || main.iter().chain(own.iter());
    if let Some(key) = ours().find(|w| is_key(w)) {
        return Some(key.clone());
    }
    let app = NSApplication::sharedApplication(surface.mtm);
    // SAFETY: `orderedWindows` returns the app's windows, front to back.
    let ordered: Retained<objc2_foundation::NSArray<NSWindow>> =
        unsafe { msg_send![&*app, orderedWindows] };
    let front = ordered
        .iter()
        .find(|w| w.isVisible() && ours().any(|o| **o == **w));
    front.or(main)
}

/// The test agent's press on window `id`'s close button (`nsh test`): the
/// button's own click, so it goes where a user's press goes (the window's
/// close policy, the reason `closeButton`).
#[cfg(feature = "dev")]
pub(crate) fn press_close_button(surface: &Surface, id: NodeId) -> Result<(), String> {
    let window = window_of(surface, id).ok_or("no such window is open")?;
    let button = window
        .standardWindowButton(NSWindowButton::CloseButton)
        .filter(|b| !b.isHiddenOrHasHiddenAncestor())
        .ok_or("the window has no close button")?;
    if !button.isEnabled() {
        return Err("the window's close button is disabled".into());
    }
    CLOSE_BUTTON_PRESS.set(true);
    // SAFETY: a click of a button of the window, on the main thread.
    unsafe { button.performClick(None) };
    CLOSE_BUTTON_PRESS.set(false);
    Ok(())
}

/// Whether dialog root `id` is shown in a window of its own.
pub(crate) fn is_window(surface: &Surface, id: NodeId) -> bool {
    surface
        .windows
        .try_borrow()
        .is_ok_and(|windows| windows.contains_key(&id))
}

/// The window showing root `id` (the main window's for the root).
pub(crate) fn window_of(surface: &Surface, id: NodeId) -> Option<Retained<NSWindow>> {
    if id == ROOT_ID {
        return surface.root.ns().window();
    }
    surface
        .windows
        .try_borrow()
        .ok()?
        .get(&id)
        .map(|w| w.window.clone())
}

/// `f` with the watch of window `id`, outside the borrow of the surface's
/// windows: a zoom or a full screen transition `f` starts resizes the
/// window within the call, and that resize waits for the layout at the new
/// size only while the windows are not borrowed ([`Surface::await_layout`]).
pub(crate) fn with_watch<R>(
    surface: &Surface,
    id: NodeId,
    f: impl FnOnce(&Watch) -> R,
) -> Option<R> {
    let watch = surface.windows.try_borrow().ok()?.get(&id)?.watch.clone();
    Some(f(&watch))
}

/// `f` with the title bar of window `id` (the main window's for the root).
pub(crate) fn with_title_bar<R>(
    surface: &Surface,
    id: NodeId,
    f: impl FnOnce(&TitleBar) -> R,
) -> Option<R> {
    with_held(surface, id, |held| f(&held.title_bar))
}

/// `f` with what is held of window `id` (the main window's for the root).
fn with_held<R>(surface: &Surface, id: NodeId, f: impl FnOnce(&Held) -> R) -> Option<R> {
    if id == ROOT_ID {
        return Some(f(&surface.main_window));
    }
    let windows = surface.windows.try_borrow().ok()?;
    windows.get(&id).map(|w| f(&w.held))
}

/// The root node of the window `window` is, if it is the surface's.
fn id_of(surface: &Surface, window: &NSWindow) -> Option<NodeId> {
    let window = &*crate::popup::key_window(objc2::Message::retain(window));
    if surface.root.ns().window().as_deref() == Some(window) {
        return Some(ROOT_ID);
    }
    let windows = surface.windows.try_borrow().ok()?;
    windows
        .iter()
        .find(|(_, w)| &*w.window == window)
        .map(|(id, _)| *id)
}

pub(crate) fn awaiting_first_frame(surface: &Surface, window: &NSWindow) -> bool {
    surface
        .windows
        .borrow()
        .values()
        .any(|w| &*w.window == window && matches!(w.showing.get(), Showing::Waiting(_)))
}

/// The window of root view `root` as a root node id.
fn window_id(surface: &Surface, root: &NshView) -> NodeId {
    if root.ns() == surface.root.ns() {
        ROOT_ID
    } else {
        root.id()
    }
}

/// The window an event of root `root` (`None`: the surface's) happened in,
/// as a root node id.
fn event_window(surface: &Surface) -> NodeId {
    window_id(surface, &crate::input::event_root(surface))
}

// --- Commands -----------------------------------------------------------------------------

/// A window command addressed to root node `id` (the main window's is the
/// root): opening a window, its attributes or a request.
pub(crate) fn command(
    surface: &Rc<Surface>,
    id: NodeId,
    view: Option<&NshView>,
    command: &DesktopCommand,
) {
    match command {
        DesktopCommand::OpenWindow(open) if id != ROOT_ID => {
            let Some(view) = view else {
                return log::warn!("window: no view {id}");
            };
            open_window(surface, view, open);
        }
        DesktopCommand::OpenWindow(_) => log::warn!("window: the main window is open already"),
        DesktopCommand::SetAttributes(attributes) => set_attributes(surface, id, attributes),
        DesktopCommand::Request(request) => self::request(surface, id, request),
        _ => {}
    }
}

/// Applies the attributes that are set in `a` to window `id`.
fn set_attributes(surface: &Rc<Surface>, id: NodeId, a: &WindowAttributes) {
    let Some(window) = window_of(surface, id) else {
        return log::debug!("window: no window for {id}");
    };
    let kind = if id == ROOT_ID {
        WindowKind::Normal
    } else {
        surface
            .windows
            .borrow()
            .get(&id)
            .map_or(WindowKind::Normal, |w| w.kind)
    };
    with_held(surface, id, |held| {
        apply(surface, id, &window, kind, held, a)
    });
    report(surface, id);
}

/// Applies `a` (its fields that are set) to `window`, of `kind`, holding
/// what AppKit has no place for in `held`.
fn apply(
    surface: &Surface,
    id: NodeId,
    window: &NSWindow,
    kind: WindowKind,
    held: &Held,
    a: &WindowAttributes,
) {
    if let Some(title) = &a.title {
        window.setTitle(&NSString::from_str(title));
    }
    // What the style mask is made of.
    let mut style = false;
    for (value, cell) in [
        (a.resizable, &held.resizable),
        (a.minimizable, &held.minimizable),
        (a.closable, &held.closable),
    ] {
        if let Some(v) = value {
            cell.set(v);
            style = true;
        }
    }
    if let Some(frame) = a.frame {
        held.frame.set(frame);
        style = true;
    }
    if let Some(activate) = a.activate {
        held.activate.set(activate);
        style |= is_panel(kind);
    }
    // Configuring titlebar or zoom button chrome on the deferred host window
    // materializes its real style mask first so AppKit has the titlebar views.
    if id == ROOT_ID
        && held.deferred_chrome.get()
        && (style || a.title_bar.is_some() || a.maximizable.is_some())
    {
        style = true;
    }
    if style {
        let was_deferred = id == ROOT_ID && held.deferred_chrome.replace(false);
        let content_size =
            was_deferred.then(|| window.contentRectForFrameRect(window.frame()).size);
        let hidden = held.title_bar.style.get() == TitleBarStyle::Hidden;
        let mask = style_mask(&StyleInputs {
            kind,
            frame: held.frame.get(),
            title_bar_hidden: hidden,
            resizable: held.resizable.get(),
            minimizable: held.minimizable.get(),
            closable: held.closable.get(),
            activate: held.activate.get(),
        });
        // Only AppKit may change FullScreen, during a full screen transition.
        window.setStyleMask(mask | (window.styleMask() & NSWindowStyleMask::FullScreen));
        if let Some(size) = content_size {
            window.setContentSize(size);
        }
    }
    if let Some(title_bar) = &a.title_bar {
        crate::chrome::set_title_bar(surface, id, &held.title_bar, window, title_bar);
    }
    if let Some(min) = a.min_size {
        window.setContentMinSize(min.map_or(NSSize::new(0.0, 0.0), ns_size));
    }
    if let Some(max) = a.max_size {
        window.setContentMaxSize(max.map_or(NSSize::new(f64::MAX, f64::MAX), ns_size));
    }
    if let Some(ratio) = a.aspect_ratio {
        set_aspect_ratio(window, ratio);
    }
    if let Some(movable) = a.movable {
        window.setMovable(movable);
    }
    if let Some(focusable) = a.focusable {
        set_focusable(window, focusable);
    }
    if let Some(v) = a.close_on_press {
        held.close_on_press.set(v);
    }
    if let Some(v) = a.close_on_escape {
        held.close_on_escape.set(v);
    }
    if let Some(v) = a.close_on_blur {
        held.close_on_blur.set(v);
    }
    let mut behavior = false;
    if let Some(level) = a.level {
        held.level.set(level);
        window.setLevel(ns_level(level));
        behavior = true;
    }
    if let Some(taskbar) = a.taskbar {
        held.taskbar.set(taskbar);
        window.setExcludedFromWindowsMenu(!taskbar);
        behavior = true;
    }
    if let Some(workspaces) = a.workspaces {
        held.workspaces.set(workspaces);
        behavior = true;
    }
    if let Some(maximizable) = a.maximizable {
        held.maximizable.set(maximizable);
        if let Some(zoom) = window.standardWindowButton(NSWindowButton::ZoomButton) {
            zoom.setEnabled(maximizable);
        }
        behavior = true;
    }
    if behavior {
        window.setCollectionBehavior(collection_behavior(
            held.level.get(),
            held.workspaces.get(),
            held.taskbar.get(),
            held.maximizable.get(),
        ));
    }
    if let Some(pointer) = a.pointer_events {
        crate::input::set_ignores_mouse_events(
            surface,
            id,
            window,
            pointer == WindowPointerEvents::None,
        );
        // Not the window of a host the app is embedded in: it holds the
        // host's own views too.
        let own = id != ROOT_ID || surface.standalone.get();
        crate::box_none::set(
            surface,
            id,
            window,
            own && pointer == WindowPointerEvents::BoxNone,
        );
    }
    if let Some(shadow) = a.shadow {
        window.setHasShadow(shadow);
    }
    if let Some(capture) = a.capture {
        held.capture.set(Some(capture));
        window.setSharingType(sharing_type(capture));
        crate::popup::set_sharing_type(window, sharing_type(capture));
    }
    if a.transparent.is_some() || a.backdrop.is_some() {
        let transparent = a.transparent.unwrap_or(held.transparent.get());
        let backdrop = match a.backdrop {
            Some(b) => b,
            None => held
                .backdrop
                .borrow()
                .as_ref()
                .map_or(Backdrop::None, |v| backdrop_of(v.material())),
        };
        set_look(surface, id, window, held, transparent, backdrop);
    }
    if let Some(progress) = a.progress {
        dock::set(surface.key(), id, progress);
    }
}

/// The sharing type the panels of `window`'s overlays open with, `id` its
/// root view's node: what the app set (`capture`), else what the host gave
/// its own window. The getter does not tell the first: on macOS 27.2 it may
/// stay at `.none` once the window is back in captures.
pub(crate) fn overlay_sharing_type(
    surface: &Surface,
    id: NodeId,
    window: &NSWindow,
) -> NSWindowSharingType {
    with_held(surface, id, |held| held.capture.get())
        .flatten()
        .map_or_else(|| window.sharingType(), sharing_type)
}

/// The sharing type of a window that does (`capture`) or does not show in
/// screen captures and recordings: `.none` leaves it out of what other
/// processes read of the screen (screenshots, recordings, screen sharing).
fn sharing_type(capture: bool) -> NSWindowSharingType {
    if capture {
        NSWindowSharingType::ReadOnly
    } else {
        NSWindowSharingType::None
    }
}

/// The inputs of a window's style mask.
#[derive(Debug, Clone, Copy)]
struct StyleInputs {
    kind: WindowKind,
    frame: WindowFrameStyle,
    title_bar_hidden: bool,
    resizable: bool,
    minimizable: bool,
    closable: bool,
    activate: bool,
}

/// The style mask of a window.
fn style_mask(s: &StyleInputs) -> NSWindowStyleMask {
    let mut mask = match s.frame {
        WindowFrameStyle::None => NSWindowStyleMask::Borderless,
        _ => {
            let mut mask = NSWindowStyleMask::Titled;
            if s.closable {
                mask |= NSWindowStyleMask::Closable;
            }
            if s.minimizable {
                mask |= NSWindowStyleMask::Miniaturizable;
            }
            if s.kind == WindowKind::Panel {
                mask |= NSWindowStyleMask::UtilityWindow;
            }
            if s.title_bar_hidden {
                mask |= NSWindowStyleMask::FullSizeContentView;
            }
            mask
        }
    };
    if s.resizable {
        mask |= NSWindowStyleMask::Resizable;
    }
    if non_activating(s.kind, s.activate) {
        mask |= NSWindowStyleMask::NonactivatingPanel;
    }
    mask
}

/// Whether a window of `kind` is a non-activating panel: a panel that does
/// not activate the app, and every popup. A popup is a launcher, a tray
/// popover or a command palette: like Spotlight it takes the keyboard
/// without bringing the app front, so it shows over another app's full
/// screen space and that app stays the active one. A window that activates
/// the app would show on the app's own space instead.
fn non_activating(kind: WindowKind, activate: bool) -> bool {
    kind == WindowKind::Popup || (is_panel(kind) && !activate)
}

/// Whether the keyboard is in a non-activating panel of an app that is not
/// active (a launcher the user is typing in over another app): a window
/// that needs the app in front (a new window, a sheet) then takes the
/// activation as `focus()` does: the popup did not bring the app front,
/// and macOS may turn a mere request down.
fn keyboard_in_inactive_panel(app: &NSApplication) -> bool {
    !in_front(app)
        && app.keyWindow().is_some_and(|w| {
            w.styleMask()
                .contains(NSWindowStyleMask::NonactivatingPanel)
        })
}

/// Whether the app is the one in front. `NSApp.isActive` alone does not
/// say: while a non-activating panel of the app is key, AppKit reports the
/// app active though another app stays frontmost (its menu bar, its full
/// screen space).
fn in_front(app: &NSApplication) -> bool {
    app.isActive() && NSRunningApplication::currentApplication().isActive()
}

/// The AppKit level of `level`.
fn ns_level(level: WindowLevel) -> isize {
    match level {
        WindowLevel::Floating => NSFloatingWindowLevel,
        // Above the Dock and the menu bar.
        WindowLevel::AboveDock => NSStatusWindowLevel,
        WindowLevel::DesktopIcon => kCGDesktopIconWindowLevel as isize,
        WindowLevel::ScreenSaver => NSScreenSaverWindowLevel,
        _ => NSNormalWindowLevel,
    }
}

/// A window's collection behavior: which spaces it is on, whether it
/// takes part in Cmd+` and full screen.
fn collection_behavior(
    level: WindowLevel,
    workspaces: Workspaces,
    taskbar: bool,
    maximizable: bool,
) -> NSWindowCollectionBehavior {
    // A desktop widget is a part of the desktop, not a window: it sits on
    // every space, Mission Control does not list it (it could never be
    // raised above normal windows anyway) and Cmd+` cycles past it.
    if level == WindowLevel::DesktopIcon {
        return NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::IgnoresCycle;
    }
    let mut behavior = if workspaces == Workspaces::All {
        // Over other apps' full screen spaces too.
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
    } else if level != WindowLevel::Normal {
        // A floating window comes along to the space the app is used in.
        NSWindowCollectionBehavior::MoveToActiveSpace
    } else {
        NSWindowCollectionBehavior::empty()
    };
    if !taskbar {
        behavior |= NSWindowCollectionBehavior::IgnoresCycle;
    }
    if workspaces != Workspaces::All {
        behavior |= if maximizable {
            NSWindowCollectionBehavior::FullScreenPrimary
        } else {
            NSWindowCollectionBehavior::FullScreenNone
        };
    }
    behavior
}

/// The material of a backdrop.
fn material(backdrop: Backdrop) -> Option<NSVisualEffectMaterial> {
    match backdrop {
        Backdrop::Window => Some(NSVisualEffectMaterial::WindowBackground),
        Backdrop::Sidebar => Some(NSVisualEffectMaterial::Sidebar),
        Backdrop::Popover => Some(NSVisualEffectMaterial::Popover),
        Backdrop::Hud => Some(NSVisualEffectMaterial::HUDWindow),
        _ => None,
    }
}

/// The backdrop of a material.
fn backdrop_of(material: NSVisualEffectMaterial) -> Backdrop {
    match material {
        NSVisualEffectMaterial::WindowBackground => Backdrop::Window,
        NSVisualEffectMaterial::Sidebar => Backdrop::Sidebar,
        NSVisualEffectMaterial::Popover => Backdrop::Popover,
        NSVisualEffectMaterial::HUDWindow => Backdrop::Hud,
        _ => Backdrop::None,
    }
}

/// What a window's `transparent` and `backdrop` attributes ask of its
/// `NSWindow` and the root container's layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowLook {
    /// `NSWindow.isOpaque`: false only when the window itself is
    /// `transparent`. `NSVisualEffectView` with `BehindWindow` blends
    /// through an opaque window on its own, whereas clearing the window
    /// for a backdrop makes a standard title bar transparent behind the
    /// traffic lights and title.
    window_opaque: bool,
    /// Clear `NSWindow.backgroundColor` to `clearColor` (else keep or
    /// restore an opaque window background).
    clear_window_background: bool,
    /// Paint `surface.background` on the root container's layer behind the
    /// root (skipped when transparent or covered by a backdrop view).
    paint_container_background: bool,
}

fn window_look(transparent: bool, backdrop: Backdrop) -> WindowLook {
    let has_backdrop = backdrop != Backdrop::None;
    WindowLook {
        window_opaque: !transparent,
        clear_window_background: transparent,
        paint_container_background: !transparent && !has_backdrop,
    }
}

/// Keeps `color` only when it is fully opaque: an embedded surface's
/// transparent fallback (`rgba(0, 0, 0, 0)`) must never clear an opaque
/// `NSWindow`'s background color.
fn opaque_surface_color(color: Option<nsh_core::Color>) -> Option<nsh_core::Color> {
    color.filter(|c| c.0 & 0xff == 0xff)
}

/// The opaque `NSWindow` background color for `surface`: its opaque surface
/// background when it has one, else AppKit's standard window background.
fn window_background(color: Option<nsh_core::Color>) -> Retained<NSColor> {
    opaque_surface_color(color).map_or_else(NSColor::windowBackgroundColor, ns_color)
}

/// The window's background: transparent and its backdrop.
fn set_look(
    surface: &Surface,
    id: NodeId,
    window: &NSWindow,
    held: &Held,
    transparent: bool,
    backdrop: Backdrop,
) {
    let look = window_look(transparent, backdrop);
    let was_opaque = window.isOpaque();
    held.transparent.set(transparent);
    window.setOpaque(look.window_opaque);
    // The root's container: the view the root and the backdrop are in.
    let root = if id == ROOT_ID {
        Some(surface.root.clone())
    } else {
        surface
            .windows
            .try_borrow()
            .ok()
            .and_then(|w| w.get(&id).map(|w| w.view.clone()))
    };
    let container = root.as_ref().and_then(|r| crate::view::superview(r.ns()));
    if look.clear_window_background {
        window.setBackgroundColor(Some(&NSColor::clearColor()));
    } else {
        window.setBackgroundColor(Some(&window_background(surface.background.get())));
    }
    if let Some(layer) = container.as_ref().and_then(|c| c.layer()) {
        let cg = look
            .paint_container_background
            .then(|| opaque_surface_color(surface.background.get()).map(crate::text::cg_color))
            .flatten();
        crate::surface::quiet(|| layer.setBackgroundColor(cg.as_deref()));
    }
    let mut effect = held.backdrop.borrow_mut();
    match (material(backdrop), container) {
        (Some(material), Some(container)) => {
            let view = effect.get_or_insert_with(|| {
                let view = NSVisualEffectView::initWithFrame(
                    NSVisualEffectView::alloc(surface.mtm),
                    container.bounds(),
                );
                view.setAutoresizingMask(
                    NSAutoresizingMaskOptions::ViewWidthSizable
                        | NSAutoresizingMaskOptions::ViewHeightSizable,
                );
                view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
                // Under every subview.
                container.addSubview_positioned_relativeTo(
                    &view,
                    NSWindowOrderingMode::Below,
                    None,
                );
                view
            });
            view.setMaterial(material);
            // A popover's and a HUD's material shows active also in an
            // inactive window, as AppKit's own popovers and panels do.
            view.setState(match backdrop {
                Backdrop::Popover | Backdrop::Hud => NSVisualEffectState::Active,
                _ => NSVisualEffectState::FollowsWindowActiveState,
            });
        }
        _ => {
            if let Some(view) = effect.take() {
                view.removeFromSuperview();
            }
        }
    }
    if was_opaque != look.window_opaque && window.isVisible() {
        window.invalidateShadow();
    }
}

/// A request to window `id`. One whose AppKit call resizes the window
/// within it ([`leaves_batch`]), asked for by a batch, which holds the
/// mounter, waits for the main queue's next turn, and every request asked
/// for after it waits behind it, so they still apply in the order asked.
/// The others apply in the batch, with the content it changes.
fn request(surface: &Rc<Surface>, id: NodeId, request: &WindowRequest) {
    {
        let mut waiting = surface.window_requests.borrow_mut();
        if !waiting.is_empty()
            || (leaves_batch(request) && surface.mounter.try_borrow_mut().is_err())
        {
            let first = waiting.is_empty();
            waiting.push_back((id, request.clone()));
            drop(waiting);
            if first {
                schedule_requests(surface);
            }
            return;
        }
    }
    apply_request(surface, id, request);
}

/// Whether `request` must apply outside the batch that asked for it: AppKit
/// resizes the window within the call, and only outside the batch can that
/// resize wait for the layout at each new size (`Surface::await_layout`)
/// and its frames reach the screen (a batch is applied in one Core
/// Animation transaction, and frames are not drawn while it applies).
/// Leaving full screen, `toggleFullScreen:` resizes the window, and the
/// shrink animation showed the full screen content (#3494); a zoom runs
/// its animation's run loop within `zoom:` (#3175), as does an animated
/// `setFrame:display:animate:`, which otherwise jumped to its end (#5213).
fn leaves_batch(request: &WindowRequest) -> bool {
    match request {
        WindowRequest::SetMode(_) | WindowRequest::SetPlacement(_) => true,
        WindowRequest::SetBounds(frame) => frame.animated == Some(true),
        _ => false,
    }
}

/// Applies the waiting requests ([`request`]) on the main queue's next
/// turn.
fn schedule_requests(surface: &Surface) {
    let key = surface.key();
    DispatchQueue::main().exec_async(move || {
        if let Some(surface) = Surface::with_key(key) {
            apply_waiting(&surface);
        }
    });
}

/// Applies the waiting requests in order. Each stays first in line while it
/// applies, so a request asked for meanwhile (a batch applied in its
/// animation's run loop) waits behind it.
fn apply_waiting(surface: &Rc<Surface>) {
    loop {
        // Run from a batch's nested run loop: the next turn.
        if surface.mounter.try_borrow_mut().is_err() {
            return schedule_requests(surface);
        }
        let Some((id, request)) = surface.window_requests.borrow().front().cloned() else {
            return;
        };
        apply_request(surface, id, &request);
        surface.window_requests.borrow_mut().pop_front();
    }
}

/// Computes the resized frame for `WindowRequest::SetContentSize`.
///
/// Only axes explicitly requested (`Some`) are resized and clamped. When height
/// is requested and a screen `area` is supplied (`visibleFrame` for normal
/// windows, full screen minus safe-area insets for overlay levels above the
/// Dock/menu bar, or `None` when `keep_size` opts out of screen constraints),
/// the height is clamped to `[min_h, max_h]` and to `area.size.height` (without
/// violating `min_h` on very short screens). The top-left corner stays anchored
/// unless the window's bottom was already inside `area` and this resize would
/// push it below `area.origin.y`, in which case `origin.y` shifts up to
/// `area.origin.y`; edges already outside `area` are never pulled back in.
fn clamp_content_resize_frame(
    current: NSRect,
    requested_width: Option<f64>,
    requested_height: Option<f64>,
    min_size: NSSize,
    max_size: NSSize,
    visible: Option<NSRect>,
) -> NSRect {
    let min_w = if min_size.width.is_finite() && min_size.width > 0.0 {
        min_size.width
    } else {
        0.0
    };
    let min_h = if min_size.height.is_finite() && min_size.height > 0.0 {
        min_size.height
    } else {
        0.0
    };
    let max_w = if max_size.width.is_finite() && max_size.width > 0.0 {
        max_size.width.max(min_w)
    } else {
        f64::INFINITY
    };
    let max_h = if max_size.height.is_finite() && max_size.height > 0.0 {
        max_size.height.max(min_h)
    } else {
        f64::INFINITY
    };

    let width = match requested_width {
        Some(req_w) => {
            let safe_w = if req_w.is_finite() && req_w >= 0.0 {
                req_w
            } else {
                current.size.width.max(0.0)
            };
            safe_w.clamp(min_w, max_w)
        }
        None => current.size.width,
    };

    let (height, origin_y) = match requested_height {
        Some(req_h) => {
            let safe_h = if req_h.is_finite() && req_h >= 0.0 {
                req_h
            } else {
                current.size.height.max(0.0)
            };
            let mut height = safe_h.clamp(min_h, max_h);
            let top = current.origin.y + current.size.height;
            let origin_y = if let Some(visible) = visible
                && visible.origin.y.is_finite()
                && visible.size.height.is_finite()
                && visible.size.height > 0.0
            {
                if visible.size.height >= min_h {
                    height = height.min(visible.size.height);
                } else {
                    height = min_h;
                }
                let desired_y = top - height;
                if current.origin.y >= visible.origin.y && desired_y < visible.origin.y {
                    visible.origin.y
                } else {
                    desired_y
                }
            } else {
                // Cocoa's origin is the bottom left corner: the top left stays anchored.
                top - height
            };
            (height, origin_y)
        }
        None => (current.size.height, current.origin.y),
    };

    NSRect::new(
        NSPoint::new(current.origin.x, origin_y),
        NSSize::new(width, height),
    )
}

/// Carries out `request` to window `id`.
fn apply_request(surface: &Rc<Surface>, id: NodeId, request: &WindowRequest) {
    let Some(window) = window_of(surface, id) else {
        return log::debug!("window: no window for {id}");
    };
    let mtm = surface.mtm;
    match request {
        WindowRequest::Show => show(surface, id, &window, false),
        WindowRequest::Hide => hide(surface, id, &window),
        WindowRequest::Focus => show(surface, id, &window, true),
        WindowRequest::Close => close_request(surface, id, &window),
        WindowRequest::Minimize => {
            crate::input::window_hidden(surface, id);
            window.miniaturize(None);
            lost_key(surface, &window);
        }
        WindowRequest::Restore => {
            if window.isMiniaturized() {
                window.deminiaturize(None);
            }
        }
        WindowRequest::SetMode(mode) => {
            with_target_watch(surface, id, |watch| {
                crate::window_state::set_mode(watch, &window, *mode)
            });
        }
        WindowRequest::SetBounds(frame) => crate::chrome::set_frame(&window, frame),
        WindowRequest::SetContentSize { width, height } => {
            let frame = window.frame();
            let mut content = window.contentRectForFrameRect(frame);
            if let Some(width) = width {
                content.size.width = f64::from(width.0);
            }
            if let Some(height) = height {
                content.size.height = f64::from(height.0);
            }
            let requested = window.frameRectForContentRect(content).size;
            let frame_limit = |size: NSSize| {
                window
                    .frameRectForContentRect(NSRect::new(NSPoint::new(0.0, 0.0), size))
                    .size
            };
            let min_size = frame_limit(window.contentMinSize());
            let max_content = window.contentMaxSize();
            let max_width =
                if max_content.width.is_finite() && max_content.width < f64::from(f32::MAX) {
                    frame_limit(NSSize::new(max_content.width, 0.0)).width
                } else {
                    f64::INFINITY
                };
            let max_height =
                if max_content.height.is_finite() && max_content.height < f64::from(f32::MAX) {
                    frame_limit(NSSize::new(0.0, max_content.height)).height
                } else {
                    f64::INFINITY
                };
            let keep_size = window
                .downcast_ref::<NshWindow>()
                .is_some_and(|w| w.ivars().keep_size.get());
            let visible = (!keep_size)
                .then(|| window.screen())
                .flatten()
                .map(|screen| {
                    crate::popup::overlay_area(
                        screen.frame(),
                        screen.visibleFrame(),
                        screen.safeAreaInsets(),
                        nsh_platform_apple::headless::shown_level(window.level()),
                    )
                });
            let target = clamp_content_resize_frame(
                frame,
                width.map(|_| requested.width),
                height.map(|_| requested.height),
                min_size,
                NSSize::new(max_width, max_height),
                visible,
            );
            window.setFrame_display(target, true);
        }
        WindowRequest::SetPlacement(placement) => {
            with_target_watch(surface, id, |watch| {
                crate::window_state::set_placement(watch, &window, *placement)
            });
        }
        WindowRequest::Center { display } => {
            let screen = display
                .and_then(|d| crate::window_state::screen(mtm, d))
                .or_else(|| window.screen())
                .or_else(|| NSScreen::mainScreen(mtm));
            if let Some(screen) = screen {
                crate::window_state::center_on(&window, &screen);
            }
        }
        WindowRequest::RequestAttention { critical } => {
            NSApplication::sharedApplication(mtm).requestUserAttention(if *critical {
                NSRequestUserAttentionType::CriticalRequest
            } else {
                NSRequestUserAttentionType::InformationalRequest
            });
        }
    }
    report(surface, id);
}

/// `hide()` (and the main window's close with `keepAliveOnClose`): window
/// `id` is ordered out, one in full screen once it has left full screen
/// ([`crate::window_state::hide`]), so its space does not stay behind.
pub(crate) fn hide(surface: &Surface, id: NodeId, window: &NSWindow) {
    if let Some(w) = surface.windows.borrow().get(&id) {
        w.showing.set(Showing::Done);
    }
    let now = if id == ROOT_ID {
        crate::window_state::hide(&surface.window, window)
    } else {
        with_watch(surface, id, |watch| {
            crate::window_state::hide(watch, window)
        })
        .unwrap_or(true)
    };
    if now {
        crate::input::window_hidden(surface, id);
        window.orderOut(None);
        lost_key(surface, window);
        crate::app::sync_window_active(surface.key());
    }
}

/// A window the app hid in full screen is back on its desktop: it is
/// ordered out.
pub(crate) fn hidden_after_full_screen(surface: &Surface, target: Target) {
    let id = match target {
        Target::Main => ROOT_ID,
        Target::Own(id) => id,
    };
    let Some(window) = window_of(surface, id) else {
        return;
    };
    crate::input::window_hidden(surface, id);
    window.orderOut(None);
    lost_key(surface, &window);
    report(surface, id);
}

/// `f` with the watch of window `id` (the main window's for the root).
fn with_target_watch(surface: &Surface, id: NodeId, f: impl FnOnce(&Watch)) {
    if id == ROOT_ID {
        f(&surface.window);
    } else {
        with_watch(surface, id, f);
    }
}

/// Materializes the standalone host window's standard chrome before it is
/// shown (or configured with titlebar chrome), when [`crate::run_app`] created
/// it borderless and deferred because it does not show at launch. Call it only
/// right before the host shows: it records that ([`Held::shown`]).
pub(crate) fn ensure_main_chrome(surface: &Surface, window: &NSWindow) {
    let held = &surface.main_window;
    held.shown.set(true);
    if !held.deferred_chrome.replace(false) {
        return;
    }
    let content_size = window.contentRectForFrameRect(window.frame()).size;
    let hidden = held.title_bar.style.get() == TitleBarStyle::Hidden;
    window.setStyleMask(style_mask(&StyleInputs {
        kind: WindowKind::Normal,
        frame: held.frame.get(),
        title_bar_hidden: hidden,
        resizable: held.resizable.get(),
        minimizable: held.minimizable.get(),
        closable: held.closable.get(),
        activate: held.activate.get(),
    }));
    window.setContentSize(content_size);
}

/// Shows window `id` (`focus`: and makes it key); a new window waiting for
/// its first frame shows with it.
fn show(surface: &Surface, id: NodeId, window: &NSWindow, focus: bool) {
    if id == ROOT_ID {
        ensure_main_chrome(surface, window);
    }
    if let Some(w) = surface.windows.borrow().get(&id)
        && let Showing::Waiting(_) = w.showing.get()
    {
        // It shows with its first frame, focused if the app asks.
        if focus {
            w.focus_requested.set(true);
        }
        return;
    }
    let (activate, focusable) = with_held(surface, id, |h| h.activate.get())
        .map(|activate| (activate, window.canBecomeKeyWindow()))
        .unwrap_or((true, true));
    // A window that does not activate (a panel) shows without taking the
    // keyboard, unless the app focuses it.
    order_front(
        surface,
        window,
        activate,
        focus || (focusable && activate),
        focus,
    );
    // Shown again while it leaves full screen, it stays; hidden, it
    // enters the full screen asked for meanwhile.
    with_target_watch(surface, id, |watch| {
        crate::window_state::shown(watch, window)
    });
}

/// Whether a minimized key-capable window needs its restore and key steps
/// separated. `makeKeyAndOrderFront:` combines them into an AppKit transaction
/// that can produce stepped Dock frames for a large native window.
fn direct_restore(minimized: bool, key: bool, can_become_key: bool) -> bool {
    minimized && key && can_become_key
}

/// Orders `window` front: the app activates first when it may (ordering a
/// window front in an inactive app leaves it behind the front app's), the
/// window becomes key when it may.
fn order_front(surface: &Surface, window: &NSWindow, activate: bool, key: bool, focus: bool) {
    let app = NSApplication::sharedApplication(surface.mtm);
    let minimized = window.isMiniaturized();
    let can_become_key = window.canBecomeKeyWindow();
    let direct = direct_restore(minimized, key, can_become_key);
    if focus && minimized && !direct {
        window.deminiaturize(None);
    }
    // A non-activating panel takes the keyboard without the app coming
    // front (AppKit lets it be key in an inactive app).
    let activates = activate
        && !window
            .styleMask()
            .contains(NSWindowStyleMask::NonactivatingPanel);
    let take = focus || (activates && keyboard_in_inactive_panel(&app));
    let active = in_front(&app);
    // A window shown during a launch Launch Services owns does not ask;
    // `focus()` still takes the keyboard.
    let launching = launch_left_to_system(active) && !take;
    activation(
        active,
        in_background(surface.mtm) || launching,
        activates,
        take,
    )
    .apply(&app);
    end_launch();
    if key && can_become_key {
        if direct {
            window.deminiaturize(None);
            window.makeKeyWindow();
        } else {
            window.makeKeyAndOrderFront(None);
        }
        became_key(surface, window);
    } else {
        window.orderFront(None);
    }
    if !app.isActive() {
        // A window the app opens while another app is in front still
        // shows (a test's app never activates).
        window.orderFrontRegardless();
    }
    crate::box_none::shown(window);
    crate::shader::window_shown(surface);
}

/// How [`order_front`] activates the app (and [`panel_window`], for an
/// open or save panel or an alert shown alone).
#[derive(Debug, PartialEq, Eq)]
enum Activation {
    /// Not at all: it is active, the window does not activate it (a panel),
    /// or it runs in the background and never does.
    None,
    /// It asks macOS, which may turn it down: a window shown (`show()`, a
    /// new window) stays out of the way of the app the user is in.
    Ask,
    /// It takes the keyboard from the app in front (`focus()`, an open or
    /// save panel or an alert shown alone), as other toolkits' focus calls
    /// do.
    Take,
}

impl Activation {
    /// Activates `app` as it says.
    fn apply(self, app: &NSApplication) {
        match self {
            Activation::None => {}
            Activation::Ask => app.activate(),
            // `activate()` only asks since macOS 14, and macOS turns it down
            // after a click on the app's tray icon, even one made in the
            // click's action: the window would come front with the keyboard
            // still in the app the user was in.
            Activation::Take => {
                #[allow(deprecated)]
                app.activateIgnoringOtherApps(true);
            }
        }
    }
}

/// `background`: the app never activates, or (a window shown, not focused)
/// Launch Services still owns whether it comes front
/// ([`launch_left_to_system`]).
fn activation(active: bool, background: bool, activates: bool, focus: bool) -> Activation {
    if active || background || !activates {
        Activation::None
    } else if focus {
        Activation::Take
    } else {
        Activation::Ask
    }
}

/// `close()`: closes window `id` whatever `closeOnPress` says.
fn close_request(surface: &Rc<Surface>, id: NodeId, window: &NSWindow) {
    if id == ROOT_ID {
        // After the batch, as Windows posts WM_CLOSE and GTK waits for
        // idle: closing runs windowWillClose: at once, which stops the
        // surface while this batch still holds its mounter.
        let key = surface.key();
        DispatchQueue::main().exec_async(move || {
            if let Some(surface) = Surface::with_key(key)
                && !crate::app::close_main_window(key)
                && let Some(window) = surface.root.ns().window()
            {
                window.performClose(None);
            }
        });
        return;
    }
    // A window of the app's own goes when the app removes its root: it
    // hides until then.
    let _ = window;
    dismiss(surface, id, WindowCloseCause::ClosePress);
}

// --- Opening ------------------------------------------------------------------------------

/// Shows dialog root `view` in a new window.
fn open_window(surface: &Rc<Surface>, view: &NshView, open: &OpenWindow) {
    let id = view.id();
    if is_window(surface, id) {
        return;
    }
    let options = &open.options;
    let a = &options.attributes;
    let mtm = surface.mtm;
    // Presented over the main window by an insertion earlier in the batch:
    // it leaves the surface's modals.
    crate::navigation::release(surface, id);
    if view.has_parent() {
        view.unparent();
    }
    let kind = options.kind;
    let held = Held::default();
    held.frame.set(a.frame.unwrap_or_default());
    held.resizable.set(a.resizable.unwrap_or(true));
    held.minimizable.set(a.minimizable.unwrap_or(true));
    held.closable.set(a.closable.unwrap_or(true));
    held.activate.set(a.activate.unwrap_or(true));
    let hidden_bar = a
        .title_bar
        .is_some_and(|t| t.style == TitleBarStyle::Hidden);
    let style = style_mask(&StyleInputs {
        kind,
        frame: held.frame.get(),
        title_bar_hidden: hidden_bar,
        resizable: held.resizable.get(),
        minimizable: held.minimizable.get(),
        closable: held.closable.get(),
        activate: held.activate.get(),
    });
    let content = options.default_size.map_or(DEFAULT_SIZE, ns_size);
    let window = make_window(mtm, kind, style, content, a.focusable.unwrap_or(true));
    if let Some(panel) = window.downcast_ref::<NSPanel>() {
        // A panel stays when the app is not in front: a test's app never
        // is, and an inspector next to another app's window is common.
        panel.setHidesOnDeactivate(false);
        panel.setFloatingPanel(false);
        panel.setBecomesKeyOnlyIfNeeded(kind == WindowKind::Overlay);
    }
    // VoiceOver reads a dialog window as a dialog; the other kinds keep
    // their class's (standard, floating) subrole.
    if kind == WindowKind::Dialog {
        // SAFETY: an immutable AppKit constant.
        objc2_app_kit::NSAccessibility::setAccessibilitySubrole(
            &*window,
            Some(unsafe { objc2_app_kit::NSAccessibilityDialogSubrole }),
        );
    }
    let delegate: Retained<WindowDelegate> = {
        let d = WindowDelegate::alloc(mtm).set_ivars((surface.key(), id));
        // SAFETY: NSObject's initializer.
        unsafe { msg_send![super(d), init] }
    };
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // The root sits in a container, the backdrop under it.
    let container = NSView::initWithFrame(
        NSView::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), content),
    );
    container.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    container.setWantsLayer(true);
    view.ns()
        .setFrame(NSRect::new(NSPoint::new(0.0, 0.0), content));
    // Mounted views disable autoresizing translation to skip per-view Auto
    // Layout storage (`mount.rs`), so re-enable it here: once any descendant
    // (such as a glass or backdrop view) activates Auto Layout in this window,
    // AppKit otherwise ignores the root's autoresizing mask on resize.
    view.ns().setTranslatesAutoresizingMaskIntoConstraints(true);
    view.ns().setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    container.addSubview(view.ns());
    window.setContentView(Some(&container));
    // Nothing is focused until the user or the app focuses it: the root
    // holds the keyboard, so becoming key (a press, `focus()`) never lets
    // AppKit pick the first key view (a field, its text selected).
    window.setInitialFirstResponder(Some(view.ns()));
    crate::popup::make_first_responder(&window, Some(view.ns()));
    let parent = open.parent;
    let parent_window = parent.and_then(|p| window_of(surface, p));
    // Where it opens.
    match &open.placement {
        Some(placement) => {
            let primary = crate::window_state::primary_height(mtm);
            window.setFrame_display(
                crate::window_state::from_bounds(placement.bounds, primary),
                false,
            );
        }
        None => place(
            surface,
            &window,
            options.default_position,
            options.display,
            kind,
            parent_window.as_deref(),
        ),
    }
    surface.windows.borrow_mut().insert(
        id,
        AppWindow {
            window: window.clone(),
            _delegate: delegate,
            view: view.clone(),
            container,
            kind,
            parent,
            modal: options.modal && parent.is_some(),
            held,
            watch: Rc::default(),
            reported: Cell::new(None),
            state: Cell::new(None),
            title_bar_area: Cell::new(None),
            showing: Cell::new(Showing::Waiting(0)),
            focus_requested: Cell::new(false),
            opened: OPENED.with(|n| {
                n.set(n.get() + 1);
                n.get()
            }),
        },
    );
    {
        let windows = surface.windows.borrow();
        let w = windows.get(&id).expect("just inserted");
        apply(surface, id, &window, kind, &w.held, a);
        // It takes the app's appearance, as the main window's root does.
        window.setAppearance(surface.root.ns().appearance().as_deref());
        crate::window_state::observe(surface, Target::Own(id), &w.watch, Some(&window));
    }
    // The mode it opens in: zoomed now, in full screen once it shows.
    if let Some(mode) = open.placement.map(|p| p.mode).or(options.default_mode) {
        with_watch(surface, id, |watch| {
            crate::window_state::set_mode(watch, &window, mode)
        });
    }
    // Dialogs of its first render were presented before it was a window.
    crate::navigation::window_opened(surface, view);
    // A dialog stays above its parent and moves with it.
    if kind == WindowKind::Dialog
        && let Some(parent) = &parent_window
    {
        // SAFETY: both windows are AppKit's, alive while this runs.
        unsafe { parent.addChildWindow_ordered(&window, NSWindowOrderingMode::Above) };
    }
    // The size Core already laid this window's content out at in this batch,
    // before we overwrite `view.state().frame` with the AppKit window's size.
    let core_size = view.state().frame.size;
    // The view's own place is the window's: the core only sizes it.
    let size = window.contentRectForFrameRect(window.frame()).size;
    let actual_size = Size::new(Points(size.width as f32), Points(size.height as f32));
    view.state_mut().frame = Bounds::new(point(Points(0.0), Points(0.0)), actual_size);
    // When Core already laid out this window's Batch 1 content at the exact
    // content size AppKit gave the window (common when opening with
    // `defaultSize` or restored bounds), the current batch already has the
    // first frame: mark it ready so `batch_applied` shows the window at the
    // end of this batch instead of waiting for a second engine round-trip.
    if core_size.width.0 > 0.0
        && core_size.height.0 > 0.0
        && (core_size.width.0 - actual_size.width.0).abs() < 0.5
        && (core_size.height.0 - actual_size.height.0).abs() < 0.5
        && let Some(w) = surface.windows.borrow().get(&id)
    {
        w.showing.set(Showing::Waiting(1));
    }
    view.set_window_of(Rc::downgrade(surface));
    if let Some(appearance) = surface.root.ns().appearance() {
        view.ns().setAppearance(Some(&appearance));
    }
    if crate::file_drop::accepting(surface) {
        crate::file_drop::register(view.ns());
    }
    // Screen shaders of its first render were mounted on the root it was under.
    crate::shader::window_opened(surface, view);
    resized(surface, view);
    crate::fps::attach_for_surface(surface);
    // Shown with its first frame, or late.
    let key = surface.key();
    crate::surface::after(FIRST_FRAME_MS, move || {
        if let Some(surface) = Surface::with_key(key) {
            first_frame(&surface, id);
        }
    });
    report(surface, id);
}

/// Places a new window: at `position`, on `display`, by its `kind` and
/// over its parent.
fn place(
    surface: &Surface,
    window: &NSWindow,
    position: Option<WindowPosition>,
    display: Option<nsh_core::desktop::DisplayId>,
    kind: WindowKind,
    parent: Option<&NSWindow>,
) {
    let mtm = surface.mtm;
    let screen = display
        .and_then(|d| crate::window_state::screen(mtm, d))
        .or_else(|| parent.and_then(|p| p.screen()))
        .or_else(|| surface.root.ns().window().and_then(|w| w.screen()))
        .or_else(|| NSScreen::mainScreen(mtm));
    let Some(position) = opening_position(position, kind, parent.is_some(), display.is_some())
    else {
        // Cascaded from the parent's (or the main window's) top left.
        let step = CASCADE * (surface.windows.borrow().len() % 8 + 1) as f64;
        let from = parent
            .map(|p| p.frame())
            .or_else(|| surface.root.ns().window().map(|w| w.frame()));
        let top_left = from.map_or(NSPoint::new(step, step), |f| {
            NSPoint::new(f.origin.x + step, f.origin.y + f.size.height - step)
        });
        window.setFrameTopLeftPoint(top_left);
        return;
    };
    match position {
        WindowPosition::At(p) => {
            let primary = crate::window_state::primary_height(mtm);
            window.setFrameTopLeftPoint(NSPoint::new(f64::from(p.x.0), primary - f64::from(p.y.0)));
        }
        WindowPosition::ParentCenter if parent.is_some() => {
            let p = parent.expect("checked").frame();
            window.setFrameOrigin(crate::window_state::centered(window.frame().size, p));
        }
        _ => {
            if let Some(screen) = screen {
                crate::window_state::center_on(window, &screen);
            }
        }
    }
}

/// Where a window opens: the app's `position` (`WindowOptions`'
/// `default_position`) when it gives one, else its kind's default; `None`
/// cascades it from its parent's (or the main window's) top left. Kept
/// apart from placing the window, so a default is never chosen, and
/// applied, over the app's position.
fn opening_position(
    position: Option<WindowPosition>,
    kind: WindowKind,
    parent: bool,
    display: bool,
) -> Option<WindowPosition> {
    position.or(match kind {
        WindowKind::Dialog if parent => Some(WindowPosition::ParentCenter),
        WindowKind::Popup | WindowKind::Overlay => Some(WindowPosition::Center),
        _ if display => Some(WindowPosition::Center),
        _ => None,
    })
}

/// A batch was applied: the windows waiting for their first frame show
/// once one laid out at their size is in.
pub(crate) fn batch_applied(surface: &Rc<Surface>) {
    crate::box_none::batch_applied(surface);
    let ready: Vec<NodeId> = {
        let Ok(windows) = surface.windows.try_borrow() else {
            return;
        };
        windows
            .iter()
            .filter_map(|(id, w)| match w.showing.get() {
                Showing::Waiting(n) if n >= 1 => Some(*id),
                Showing::Waiting(n) => {
                    w.showing.set(Showing::Waiting(n + 1));
                    None
                }
                Showing::Done => None,
            })
            .collect()
    };
    for id in ready {
        first_frame(surface, id);
    }
}

/// The engine laid root `id` out at `size`, and the batch that came of it
/// was applied: a window waiting for its first frame at that size has it,
/// even when its content was in the commit that opened it and nothing
/// changed since (no batch follows to show it). Shown on the next turn of
/// the run loop: this may run while a resize waits for its layout
/// ([`Surface::await_layout`]).
pub(crate) fn laid_out(surface: &Surface, id: NodeId, size: Size<Points>) {
    let ready = surface.windows.try_borrow().is_ok_and(|windows| {
        windows.get(&id).is_some_and(|w| {
            matches!(w.showing.get(), Showing::Waiting(_)) && w.reported.get() == Some(size)
        })
    });
    if ready {
        let key = surface.key();
        crate::surface::after(0, move || {
            if let Some(surface) = Surface::with_key(key) {
                first_frame(&surface, id);
            }
        });
    }
}

/// Window `id` has its first frame (or waited long enough): it shows, in
/// the mode it opens in.
fn first_frame(surface: &Rc<Surface>, id: NodeId) {
    let Some((window, activate, focus)) = surface.windows.try_borrow().ok().and_then(|windows| {
        let w = windows.get(&id)?;
        if w.showing.get() == Showing::Done {
            return None;
        }
        w.showing.set(Showing::Done);
        Some((
            w.window.clone(),
            w.held.activate.get(),
            w.focus_requested.take(),
        ))
    }) else {
        return;
    };
    // A window that does not activate (a panel) shows without taking the
    // keyboard, unless the app focused it.
    let key = focus || (window.canBecomeKeyWindow() && activate);
    // The root has held the keyboard since the window was made (a field
    // the app focused meanwhile keeps it).
    order_front(surface, &window, activate, key, focus);
    // A mounted NSTextField can report focus before AppKit can install its editor.
    crate::text_input::end_batch(surface);
    with_watch(surface, id, |watch| {
        crate::window_state::shown(watch, &window)
    });
    report(surface, id);
}

/// Whether a window of the app's own is still opening, hidden until its
/// first frame ([`batch_applied`], [`laid_out`], or [`FIRST_FRAME_MS`] after it opened):
/// AppKit gives it no mouse events until it shows, so the test agent waits
/// for it (`nsh_testing::agent::Native::opening`).
#[cfg(feature = "dev")]
pub(crate) fn opening(surface: &Surface) -> bool {
    surface.windows.try_borrow().is_ok_and(|windows| {
        windows
            .values()
            .any(|w| matches!(w.showing.get(), Showing::Waiting(_)))
    })
}

/// The standalone app's main window is made: nsh.json `window`'s
/// attributes, size and place apply before it shows (`kept`: where the
/// user left it, `restoreBounds`).
pub(crate) fn launch_main(
    surface: &Surface,
    window: &NSWindow,
    launch: &MainWindowOptions,
    kept: Option<WindowPlacement>,
) {
    let mtm = surface.mtm;
    apply(
        surface,
        ROOT_ID,
        window,
        WindowKind::Normal,
        &surface.main_window,
        &launch.attributes,
    );
    if let Some(kept) = kept {
        let primary = crate::window_state::primary_height(mtm);
        window.setFrame_display(
            crate::window_state::from_bounds(kept.bounds, primary),
            false,
        );
        return;
    }
    let screen = launch
        .display
        .and_then(|d| crate::window_state::screen(mtm, d));
    match launch.default_position {
        Some(WindowPosition::At(p)) => {
            let primary = crate::window_state::primary_height(mtm);
            window.setFrameTopLeftPoint(NSPoint::new(f64::from(p.x.0), primary - f64::from(p.y.0)));
        }
        _ => match screen {
            Some(screen) => crate::window_state::center_on(window, &screen),
            None => window.center(),
        },
    }
}

/// The standalone app's main window launched (`shown`: and showed): it
/// takes the mode it opens in, zoomed at once, in full screen once it
/// shows.
pub(crate) fn launched_main(surface: &Surface, mode: Option<WindowMode>, shown: bool) {
    if let Some(mode) = mode
        && let Some(window) = surface.root.ns().window()
    {
        crate::window_state::set_mode(&surface.window, &window, mode);
        crate::window_state::changed(surface);
    }
    if shown {
        main_shown(surface);
    }
}

/// The standalone app's main window was ordered in by the app's runner
/// (the Dock icon, a link, a development host's first show): shown again
/// while it leaves full screen, it stays; hidden, it enters the full
/// screen asked for meanwhile, or the one it opens in.
pub(crate) fn main_shown(surface: &Surface) {
    if let Some(window) = surface.root.ns().window() {
        crate::window_state::shown(&surface.window, &window);
    }
    crate::shader::window_shown(surface);
}

// --- Reports ------------------------------------------------------------------------------

/// Reads window `id`'s state again and tells the app (the main window's
/// goes into the environment).
fn report(surface: &Surface, id: NodeId) {
    if id == ROOT_ID {
        crate::window_state::changed(surface);
    } else {
        state_changed(surface, id);
    }
}

/// Window `id` of the app's own changed: its title bar area and its state,
/// those that are new, go to the app on its root (the area first, so the
/// app has it with the state).
pub(crate) fn state_changed(surface: &Surface, id: NodeId) {
    let (area, state) = {
        let Ok(windows) = surface.windows.try_borrow() else {
            return;
        };
        let Some(w) = windows.get(&id) else {
            return;
        };
        crate::chrome::place_controls(surface, id, &w.held.title_bar, &w.window);
        let area = crate::chrome::title_bar_area(&w.held.title_bar, &w.window);
        let state = crate::window_state::read_window(&w.watch, &w.window);
        (
            (w.title_bar_area.replace(Some(area)) != Some(area)).then_some(area),
            (w.state.replace(Some(state)) != Some(state)).then_some(state),
        )
    };
    if let Some(area) = area {
        send(surface, id, WindowEvent::TitleBar(area));
    }
    if let Some(state) = state {
        send(surface, id, WindowEvent::State(Box::new(state)));
    }
}

/// The main window's state was read: its controls go back where the app
/// put them, and losing the focus closes it with `closeOnBlur`.
pub(crate) fn main_changed(surface: &Surface, state: Option<&WindowState>) {
    let Some(window) = surface.root.ns().window() else {
        return;
    };
    crate::chrome::place_controls(surface, ROOT_ID, &surface.main_window.title_bar, &window);
    let focused = state.is_some_and(|s| s.focused);
    let was = surface.main_window.focused.replace(focused);
    if was && !focused && surface.main_window.close_on_blur.get() {
        let key = surface.key();
        DispatchQueue::main().exec_async(move || {
            if let Some(surface) = Surface::with_key(key) {
                crate::app::close_main_window(surface.key());
            }
        });
    }
}

/// A window left full screen.
pub(crate) fn left_full_screen(surface: &Surface, target: Target) {
    match target {
        Target::Main => {
            if let Some(window) = surface.root.ns().window() {
                crate::chrome::place_controls(
                    surface,
                    ROOT_ID,
                    &surface.main_window.title_bar,
                    &window,
                );
            }
        }
        Target::Own(id) => {
            if let Some(w) = surface.windows.borrow().get(&id) {
                crate::chrome::place_controls(surface, id, &w.held.title_bar, &w.window);
            }
        }
    }
}

fn send(surface: &Surface, id: NodeId, event: WindowEvent) {
    surface.event(id, EventKind::Window, EventPayload::Window(Box::new(event)));
}

/// The root view of a window of the app's own was resized (it fills the
/// window's content view): the core lays the root out at its size, which
/// is applied before this returns unless the engine is late, as for the
/// host's root ([`Surface::await_layout`]): AppKit's full screen and zoom
/// animations otherwise grow the window around its old content.
pub(crate) fn resized(surface: &Rc<Surface>, view: &NshView) {
    let id = view.id();
    // The window's content (the container the root fills), whatever set
    // the root's own frame.
    let Some(bounds) = surface
        .windows
        .borrow()
        .get(&id)
        .map(|w| w.container.bounds())
    else {
        return;
    };
    // Outside the borrow: this resizes the root again, which comes back
    // here and may wait for the layout ([`Surface::await_layout`]).
    if view.ns().frame() != bounds {
        view.ns().setFrame(bounds);
    }
    let size = Size::new(
        Points(bounds.size.width as f32),
        Points(bounds.size.height as f32),
    );
    {
        let windows = surface.windows.borrow();
        let Some(w) = windows.get(&id) else {
            return;
        };
        if w.reported.replace(Some(size)) == Some(size) {
            return;
        }
    }
    view.state_mut().frame = Bounds::new(point(Points(0.0), Points(0.0)), size);
    crate::shader::root_resized(surface, view);
    surface.control(|c| c.set_root_size(id, size, EdgeInsets::default()));
    crate::navigation::window_resized(surface, view);
    // The primary window's size is the app's `windowSize()`.
    surface.window_environment();
    surface.await_layout(id, size);
}

/// The displays changed: the windows of the app's own read their state
/// again.
pub(crate) fn screens_changed(surface: &Surface) {
    let ids: Vec<NodeId> = surface
        .windows
        .try_borrow()
        .map(|w| w.keys().copied().collect())
        .unwrap_or_default();
    for id in ids {
        state_changed(surface, id);
    }
    // The primary window may be on a display of another scale now.
    surface.window_environment();
}

// --- The key window in the background -----------------------------------------------------

thread_local! {
    /// The window that has the keyboard while the app runs in the
    /// background (`AppOptions::background`, `nsh test`'s): AppKit makes
    /// no window of an app that never activates key, so the app keeps
    /// which one would be, the one the test agent's keys go to.
    static BACKGROUND_KEY: RefCell<Option<objc2::rc::Weak<NSWindow>>> = const { RefCell::new(None) };
    /// Whether the app runs in the background ([`in_background`]), once
    /// known: told by [`set_activation_policy`] or asked of AppKit once.
    static BACKGROUND: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Whether the app runs in the background: it never activates, and AppKit
/// gives none of its windows the keyboard. AppKit asks Launch Services for
/// the policy on every call (a round trip to another process, 0.5 ms and
/// more): a background app's display link asked it on every frame
/// ([`is_key`], from [`link_root`]), so it is asked once and kept. Only
/// [`crate::run_app`] makes an app Prohibited, and it says so
/// ([`set_activation_policy`]).
fn in_background(mtm: MainThreadMarker) -> bool {
    BACKGROUND.with(|b| {
        *b.get().get_or_insert_with(|| {
            NSApplication::sharedApplication(mtm).activationPolicy()
                == objc2_app_kit::NSApplicationActivationPolicy::Prohibited
        })
    })
}

thread_local! {
    /// Whether Launch Services launched the app and its launch is still
    /// going ([`launch_left_to_system`]), once known.
    static LAUNCH_PENDING: Cell<Option<bool>> = const { Cell::new(None) };
    /// When the app noted its launch ([`note_launch`]).
    static LAUNCHED_AT: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
}

/// How long a launch lasts at most ([`launch_left_to_system`]): an app
/// whose launch shows its first window within it, a TSX app's included.
const LAUNCH_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether a window shown now leaves it to Launch Services whether the app
/// comes front (`active`: it is in front now). Launch Services brings an app
/// it launches front itself, unless the launch asked it not to (`open -g`,
/// a background relaunch after an update): asking to activate as the first
/// window shows would override that whenever macOS grants it (#5491). The
/// windows the launch shows do not ask. An app run straight from a process
/// (`nsh run`, `cargo run`, a test) is not launched by Launch Services:
/// nothing brings it front but its own ask.
///
/// The launch ends once the app is in front, after the run loop turn its
/// first window showed in ([`end_launch`]), or [`LAUNCH_WINDOW`] after it
/// started: a window shown later (`show()` from a tray press hours on)
/// asks as before.
pub(crate) fn launch_left_to_system(active: bool) -> bool {
    // An embedded `AppView` never ran `run_app`: its launch starts now.
    note_launch();
    LAUNCH_PENDING.with(|pending| {
        let launched = pending.get().unwrap_or(false);
        let elapsed = LAUNCHED_AT.with(|at| at.get().map(|at| at.elapsed()));
        let left = launch_still_pending(launched, active, elapsed.unwrap_or_default());
        pending.set(Some(left));
        left
    })
}

/// Notes how the app was launched, before anything can reparent it (a
/// runner that exits leaves the app to launchd).
pub(crate) fn note_launch() {
    LAUNCH_PENDING.with(|pending| {
        if pending.get().is_none() {
            pending.set(Some(launched_by_launch_services()));
            LAUNCHED_AT.with(|at| at.set(Some(std::time::Instant::now())));
        }
    });
}

/// The launch's windows showed: it ends after this run loop turn, so the
/// other windows of the same batch show as the first did.
pub(crate) fn end_launch() {
    if LAUNCH_PENDING.with(|pending| pending.get() == Some(true)) {
        DispatchQueue::main()
            .exec_async(|| LAUNCH_PENDING.with(|pending| pending.set(Some(false))));
    }
}

/// The app became active (or resigned): a launch it came front from is
/// over ([`launch_left_to_system`]).
pub(crate) fn activity_changed(mtm: MainThreadMarker) {
    if LAUNCH_PENDING.with(|pending| pending.get() == Some(true)) {
        // `isActive` alone: AppKit's panel caveat ([`in_front`]) does not
        // matter to whether the app has been active.
        launch_left_to_system(NSApplication::sharedApplication(mtm).isActive());
    }
}

/// A launch stays pending while the app was launched by Launch Services,
/// has not been in front, and started less than [`LAUNCH_WINDOW`] ago.
fn launch_still_pending(launched: bool, active: bool, elapsed: std::time::Duration) -> bool {
    launched && !active && elapsed < LAUNCH_WINDOW
}

/// Whether Launch Services launched the app (Finder, the Dock, `open`, a
/// login item): launchd is its parent. A process that starts the app itself
/// is its parent instead.
fn launched_by_launch_services() -> bool {
    // SAFETY: getppid has no preconditions.
    unsafe { libc::getppid() == 1 }
}

/// The app was given an activation policy: it runs in the background when
/// that is `Prohibited` ([`in_background`]).
pub(crate) fn set_activation_policy(policy: objc2_app_kit::NSApplicationActivationPolicy) {
    BACKGROUND.with(|b| {
        b.set(Some(
            policy == objc2_app_kit::NSApplicationActivationPolicy::Prohibited,
        ))
    });
}

fn background_key() -> Option<Retained<NSWindow>> {
    BACKGROUND_KEY.with(|k| k.borrow().as_ref().and_then(|w| w.load()))
}

/// The app's window that has the keyboard: AppKit's key window, or the one
/// that would be in a background app.
pub(crate) fn app_key_window(mtm: MainThreadMarker) -> Option<Retained<NSWindow>> {
    NSApplication::sharedApplication(mtm)
        .keyWindow()
        // An overlay's panel holds the keyboard for its window.
        .map(crate::popup::key_window)
        .or_else(|| background_key().filter(|_| in_background(mtm)))
}

/// Whether `window` has the keyboard (`WindowState.focused`): it is the
/// key window, or the one that would be in a background app.
/// Whether any app window owned by `surface` currently holds the keyboard.
pub(crate) fn has_key_window(surface: &Surface) -> bool {
    surface
        .windows
        .try_borrow()
        .is_ok_and(|ws| ws.values().any(|w| is_key(&w.window)))
}

pub(crate) fn is_key(window: &NSWindow) -> bool {
    window.isKeyWindow()
        || crate::popup::panel_is_key(window)
        || (background_key().is_some_and(|k| &*k == window)
            && in_background(MainThreadMarker::from(window)))
}

/// `window` was made key (shown, focused, pressed). In a background app
/// AppKit leaves it as it was: it becomes the window that would be key,
/// and both it and the one that was report their state, as AppKit's key
/// changes do; the one that was hears that it lost the keyboard.
pub(crate) fn became_key(surface: &Surface, window: &NSWindow) {
    // An overlay's panel holds the keyboard for its window.
    let window = &*crate::popup::key_window(objc2::Message::retain(window));
    if !in_background(surface.mtm) || !window.canBecomeKeyWindow() {
        return;
    }
    let old = background_key();
    if old.as_deref() == Some(window) {
        return;
    }
    BACKGROUND_KEY.with(|k| *k.borrow_mut() = Some(objc2::rc::Weak::from(window)));
    if let Some(old) = old
        && let Some(id) = id_of(surface, &old)
    {
        report(surface, id);
        if id != ROOT_ID
            && let Some(blur) = pending_blur(surface, id)
        {
            resigned_key(surface, blur);
        }
    }
    if let Some(id) = id_of(surface, window) {
        report(surface, id);
    }
    crate::app::sync_window_active(surface.key());
}

/// `window` hid, minimized or closed: in a background app, when it was the
/// window that would be key, the main window becomes it, as AppKit gives
/// the keyboard to the next window.
fn lost_key(surface: &Surface, window: &NSWindow) {
    if background_key().as_deref() != Some(window) || !in_background(surface.mtm) {
        return;
    }
    BACKGROUND_KEY.with(|k| k.borrow_mut().take());
    match surface.root.ns().window() {
        Some(main) if main.isVisible() && !main.isMiniaturized() => became_key(surface, &main),
        _ => crate::app::sync_window_active(surface.key()),
    }
}

// --- Closing ------------------------------------------------------------------------------

/// How the user asked to close a window, from the event being handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// A key (Cmd+W, as the Close item's key equivalent).
    Key,
    /// A press in the window (its close button, a `windowControl`).
    MouseInWindow,
    /// A press elsewhere (a menu's item).
    MouseElsewhere,
    /// Nothing the user did right now (the system).
    Other,
}

fn close_reason(asked: Asked) -> CloseReason {
    match asked {
        Asked::Key => CloseReason::Shortcut,
        Asked::MouseInWindow => CloseReason::CloseButton,
        Asked::MouseElsewhere => CloseReason::Menu,
        Asked::Other => CloseReason::System,
    }
}

#[cfg(feature = "dev")]
thread_local! {
    /// The test agent is clicking a close button ([`press_close_button`]),
    /// with no event of the user's to tell it by.
    static CLOSE_BUTTON_PRESS: Cell<bool> = const { Cell::new(false) };
}

/// How the event being handled asked to close `window`.
fn asked(mtm: MainThreadMarker, window: &NSWindow) -> Asked {
    #[cfg(feature = "dev")]
    if CLOSE_BUTTON_PRESS.get() {
        return Asked::MouseInWindow;
    }
    let Some(event) = NSApplication::sharedApplication(mtm).currentEvent() else {
        return Asked::Other;
    };
    match event.r#type() {
        NSEventType::KeyDown => Asked::Key,
        NSEventType::LeftMouseDown | NSEventType::LeftMouseUp => {
            if event.window(mtm).as_deref() == Some(window) {
                Asked::MouseInWindow
            } else {
                Asked::MouseElsewhere
            }
        }
        _ => Asked::Other,
    }
}

/// The user asked to close window `id` (its close button, Cmd+W, the
/// menu): with `closeOnPress` it closes at once, and the app hears of the
/// press either way. Whether AppKit may close it now.
fn close_press(surface: &Rc<Surface>, id: NodeId, window: &NSWindow) -> bool {
    if blocked_window(surface, id) {
        bring_modal(surface, id);
        return false;
    }
    let reason = close_reason(asked(surface.mtm, window));
    if id == ROOT_ID {
        return main_close_press(surface, reason);
    }
    let close = with_held(surface, id, |h| h.close_on_press.get()).unwrap_or(true);
    send(surface, id, WindowEvent::ClosePress { reason });
    if close {
        dismiss(surface, id, WindowCloseCause::ClosePress);
    }
    false
}

/// The main window's close press: the app hears of it; with
/// `closeOnPress` the window closes once the app's turn is over (at most
/// [`CLOSE_GRACE_MS`] later), so its handler sees the window. Whether
/// AppKit may close it now (never: it closes later or not).
fn main_close_press(surface: &Surface, reason: CloseReason) -> bool {
    let held = &surface.main_window;
    if held.pending_close.get().is_some() {
        return false;
    }
    // The engine thread is gone, so it cannot emit Quit or answer a confirm.
    // Close on the main thread anyway: a last window must end the process
    // here, including when close would only have hidden a live engine.
    if !surface.engine_running() {
        let key = surface.key();
        held.pending_close.set(Some((held.serial.get(), true)));
        DispatchQueue::main().exec_async(move || {
            let _ = crate::app::close_main_window(key);
            crate::app::engine_thread_lost();
        });
        return false;
    }
    if crate::app::ask_main_window_quit(surface.key(), held.close_on_press.get()) {
        return false;
    }
    let serial = held.serial.get() + 1;
    held.serial.set(serial);
    let close = held.close_on_press.get();
    held.pending_close.set(Some((serial, close)));
    // Handlers read the actual last frame, a move still settling included.
    crate::window_state::changed(surface);
    let key = surface.key();
    let sent = Cell::new(false);
    surface.control(|control| {
        sent.set(true);
        control.dispatch_event(
            ROOT_ID,
            EventKind::Window,
            EventPayload::Window(Box::new(WindowEvent::ClosePress { reason })),
        );
        control.flush(move |_| {
            DispatchQueue::main().exec_async(move || complete_close(key, serial));
        });
    });
    if !sent.get() {
        // Out of windowShouldClose: before the close's own callbacks run.
        DispatchQueue::main().exec_async(move || complete_close(key, serial));
    } else if close {
        crate::surface::after(CLOSE_GRACE_MS, move || complete_close(key, serial));
    }
    false
}

/// The main window's close press `serial` is answered: it closes when its
/// policy said so.
fn complete_close(key: u64, serial: u64) {
    let Some(surface) = Surface::with_key(key) else {
        return;
    };
    let held = &surface.main_window;
    let Some((pending, close)) = held.pending_close.get() else {
        return;
    };
    if pending != serial {
        return;
    }
    held.pending_close.set(None);
    if close {
        crate::app::close_main_window(key);
    }
}

/// The standalone app's main window is asked to close (`windowShouldClose:`).
/// Whether AppKit may close it now.
pub(crate) fn main_should_close(surface: &Rc<Surface>, window: &NSWindow) -> bool {
    close_press(surface, ROOT_ID, window)
}

/// Window `id` of the app's own closes without the app closing it (a
/// close press, Escape, losing the focus, its parent closing): it hides,
/// the windows it owns close with it, and the app is told, which removes
/// the root (the window goes then, [`removed`]).
fn dismiss(surface: &Surface, id: NodeId, cause: WindowCloseCause) {
    let Some(window) = window_of(surface, id) else {
        return;
    };
    if let Some(w) = surface.windows.borrow().get(&id) {
        w.showing.set(Showing::Done);
    }
    crate::input::window_hidden(surface, id);
    window.orderOut(None);
    lost_key(surface, &window);
    for child in children(surface, id) {
        dismiss(surface, child, WindowCloseCause::ParentClose);
    }
    send(surface, id, WindowEvent::Closed { cause });
    state_changed(surface, id);
}

/// The windows of the app's own that window `id` owns.
fn children(surface: &Surface, id: NodeId) -> Vec<NodeId> {
    surface
        .windows
        .try_borrow()
        .map(|w| {
            w.iter()
                .filter(|(_, w)| w.parent == Some(id))
                .map(|(child, _)| *child)
                .collect()
        })
        .unwrap_or_default()
}

/// Whether `root`'s window opts into dismissal by an unused Escape.
pub(crate) fn closes_on_escape(surface: &Surface, root: &NshView) -> bool {
    with_held(surface, window_id(surface, root), |h| {
        h.close_on_escape.get()
    })
    .unwrap_or(false)
}

/// Escape reached `root`'s window with nothing in it taking it: with
/// `closeOnEscape` it closes. Whether it did.
pub(crate) fn escape(surface: &Rc<Surface>, root: &NshView) -> bool {
    let id = window_id(surface, root);
    if !with_held(surface, id, |h| h.close_on_escape.get()).unwrap_or(false) {
        return false;
    }
    if id == ROOT_ID {
        crate::app::close_main_window(surface.key())
    } else {
        dismiss(surface, id, WindowCloseCause::Escape);
        true
    }
}

/// Window `id` stopped being the key window: with `closeOnBlur` it
/// closes, unless the focus went to a window it owns.
fn pending_blur(surface: &Surface, id: NodeId) -> Option<PendingBlur> {
    with_held(surface, id, |held| PendingBlur::capture(id, held)).flatten()
}

fn resigned_key(surface: &Surface, blur: PendingBlur) {
    let id = blur.0;
    let Some(window) = window_of(surface, id) else {
        return;
    };
    if !window.isVisible() {
        return;
    }
    let key = app_key_window(surface.mtm)
        .as_deref()
        .and_then(|w| id_of(surface, w));
    let parent = key.and_then(|k| surface.windows.borrow().get(&k)?.parent);
    if with_held(surface, id, |held| blur.closes(held, key, parent)) == Some(true) {
        dismiss(surface, id, WindowCloseCause::Blur);
    }
}

/// Dialog root `view` was removed: its window goes, and the windows it
/// owns close. Whether it had one.
pub(crate) fn removed(surface: &Surface, view: &NshView) -> bool {
    let id = view.id();
    let Some(w) = surface.windows.borrow_mut().remove(&id) else {
        return false;
    };
    for child in children(surface, id) {
        dismiss(surface, child, WindowCloseCause::ParentClose);
    }
    crate::input::window_hidden(surface, id);
    dock::set(surface.key(), id, None);
    crate::input::window_closed(surface, &w.view);
    let window = w.window.clone();
    close(w);
    lost_key(surface, &window);
    crate::app::sync_window_active(surface.key());
    // A link made from its root would neither fire nor let the root go.
    surface.follow_windows();
    // Another window may be the primary one now.
    surface.window_environment();
    true
}

/// The surface stops (its main window closed, or its app ended): its
/// windows go with it.
pub(crate) fn close_all(surface: &Surface) {
    crate::popup::clear(surface);
    let windows: Vec<(NodeId, AppWindow)> = surface.windows.borrow_mut().drain().collect();
    for (id, w) in windows {
        dock::set(surface.key(), id, None);
        let window = w.window.clone();
        close(w);
        lost_key(surface, &window);
    }
    dock::set(surface.key(), ROOT_ID, None);
    surface.main_window.reset();
    surface.follow_windows();
    surface.window_environment();
    crate::app::sync_window_active(surface.key());
}

fn close(w: AppWindow) {
    crate::box_none::forget(&w.window);
    w.watch.stop();
    w.view.set_window_of(std::rc::Weak::new());
    w.view.ns().unregisterDraggedTypes();
    if let Some(parent) = w.window.parentWindow() {
        parent.removeChildWindow(&w.window);
    }
    w.window.setDelegate(None);
    w.window.orderOut(None);
    w.view.ns().removeFromSuperview();
    w.window.setContentView(None);
    w.window.close();
    drop(w.container);
}

// --- Modal dialogs ------------------------------------------------------------------------

/// Whether window `id` is under a modal dialog of the app's own that
/// shows.
fn blocked_window(surface: &Surface, id: NodeId) -> bool {
    surface.windows.try_borrow().is_ok_and(|windows| {
        windows
            .values()
            .any(|w| w.modal && w.parent == Some(id) && w.window.isVisible())
    })
}

/// Whether the window of root `root` (`None`: the surface's own) is under
/// a modal dialog, without the beep [`blocked`] gives a press (a query, as
/// AppKit's `hitTest:`).
pub(crate) fn is_blocked(surface: &Surface, root: Option<&NshView>) -> bool {
    blocked_window(surface, root.map_or(ROOT_ID, |r| r.id()))
}

/// Whether an event of the root `root` (`None`: the surface's own) is held
/// back: its window is under a modal dialog. A press there beeps and
/// brings the dialog forward, as AppKit does for its modal windows.
pub(crate) fn blocked(surface: &Surface, root: Option<&NshView>) -> bool {
    let id = root.map_or(ROOT_ID, |r| r.id());
    if !blocked_window(surface, id) {
        return false;
    }
    let pressed = NSApplication::sharedApplication(surface.mtm)
        .currentEvent()
        .is_some_and(|e| {
            matches!(
                e.r#type(),
                NSEventType::LeftMouseDown | NSEventType::RightMouseDown
            )
        });
    if pressed {
        bring_modal(surface, id);
    }
    true
}

/// Beeps and brings the modal dialog over window `id` forward.
fn bring_modal(surface: &Surface, id: NodeId) {
    let dialog = surface.windows.try_borrow().ok().and_then(|windows| {
        windows
            .values()
            .find(|w| w.modal && w.parent == Some(id) && w.window.isVisible())
            .map(|w| w.window.clone())
    });
    if let Some(dialog) = dialog {
        objc2_app_kit::NSBeep();
        dialog.makeKeyAndOrderFront(None);
        became_key(surface, &dialog);
    }
}

// --- The app's look -----------------------------------------------------------------------

/// The root views of the surface's windows of the app's own.
pub(crate) fn roots(surface: &Surface) -> Vec<NshView> {
    surface
        .windows
        .try_borrow()
        .map(|windows| windows.values().map(|w| w.view.clone()).collect())
        .unwrap_or_default()
}

/// The root `window` shows, if it is one of the surface's windows.
pub(crate) fn root_in(surface: &Surface, window: &NSWindow) -> Option<NshView> {
    // An overlay's panel is in its window's ([`crate::popup`]).
    let window = &*crate::popup::key_window(objc2::Message::retain(window));
    if surface.root.ns().window().as_deref() == Some(window) {
        return Some(surface.root.clone());
    }
    let windows = surface.windows.try_borrow().ok()?;
    windows
        .values()
        .find(|w| &*w.window == window)
        .map(|w| w.view.clone())
}

/// The root of the window `view` is in: the surface's, or that of a
/// window of the app's own; `None` for another surface's view (or one in
/// no window's tree).
pub(crate) fn root_containing(surface: &Surface, view: &NshView) -> Option<NshView> {
    if view.is_within(surface.root.ns()) {
        return Some(surface.root.clone());
    }
    let windows = surface.windows.try_borrow().ok()?;
    windows
        .values()
        .find(|w| view.is_within(w.view.ns()))
        .map(|w| w.view.clone())
}

/// The app's appearance changed (`setColorScheme`): its windows follow, as
/// the main window's root does.
pub(crate) fn set_appearance(surface: &Surface, appearance: Option<&objc2_app_kit::NSAppearance>) {
    let Ok(windows) = surface.windows.try_borrow() else {
        return;
    };
    for w in windows.values() {
        w.window.setAppearance(appearance);
        w.view.ns().setAppearance(appearance);
    }
}

/// The surface's background behind the app (the color scheme's, or the
/// app's own that fills the main window): its windows show it behind their
/// root, as the main window does behind its root, but for those that show
/// through.
pub(crate) fn set_background(surface: &Surface, color: nsh_core::Color) {
    let ns = window_background(Some(color));
    let cg = opaque_surface_color(Some(color)).map(crate::text::cg_color);
    let Ok(windows) = surface.windows.try_borrow() else {
        return;
    };
    for w in windows.values().filter(|w| !w.held.transparent.get()) {
        w.window.setBackgroundColor(Some(&ns));
        if !w.held.has_backdrop()
            && let Some(layer) = w.container.layer()
        {
            crate::surface::quiet(|| layer.setBackgroundColor(cg.as_deref()));
        }
    }
}

fn ns_color(color: nsh_core::Color) -> Retained<NSColor> {
    let c = color.0;
    let f = |shift: u32| f64::from((c >> shift) & 0xff) / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(f(24), f(16), f(8), f(0))
}

/// Keeps the user's resizes of `window`'s content at `ratio` (width /
/// height), or lets them free (`None`). AppKit holds one of the content's
/// aspect ratio and its resize increments: the later set wins, so
/// increments of one point clear the ratio.
fn set_aspect_ratio(window: &NSWindow, ratio: Option<f32>) {
    match ratio {
        Some(r) if r.is_finite() && r > 0.0 => {
            window.setContentAspectRatio(NSSize::new(f64::from(r), 1.0))
        }
        _ => window.setContentResizeIncrements(NSSize::new(1.0, 1.0)),
    }
}

fn ns_size(size: Size<Points>) -> NSSize {
    NSSize::new(
        f64::from(size.width.0.max(1.0)),
        f64::from(size.height.0.max(1.0)),
    )
}

// --- View props ---------------------------------------------------------------------------

/// A `windowControl` view was pressed and released over it: it acts as
/// the system's button of its window.
pub(crate) fn control(surface: &Rc<Surface>, control: WindowControl, event: &NSEvent) {
    let option = event
        .modifierFlags()
        .contains(objc2_app_kit::NSEventModifierFlags::Option);
    if let Some(window) = window_of(surface, event_window(surface)) {
        control_window(surface, &window, control, option);
    }
}

/// `control` of `window` (`option`: with Option held), as the system's
/// button does it.
pub(crate) fn control_window(
    surface: &Rc<Surface>,
    window: &NSWindow,
    control: WindowControl,
    option: bool,
) {
    let Some(id) = id_of(surface, window) else {
        return;
    };
    match control {
        WindowControl::Minimize => window.miniaturize(None),
        WindowControl::Maximize => {
            // The green button: full screen, zoom with Option (or where
            // full screen is not allowed).
            let full_screen = !window
                .collectionBehavior()
                .contains(NSWindowCollectionBehavior::FullScreenNone);
            if option || !full_screen {
                window.zoom(None);
            } else {
                window.toggleFullScreen(None);
            }
        }
        WindowControl::Close => {
            if close_press(surface, id, window) {
                window.close();
            }
        }
    }
}

// --- Delegate -----------------------------------------------------------------------------

define_class!(
    /// The delegate of a window of the app's own: the user's close press,
    /// losing the focus.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = (u64, NodeId)]
    #[name = "NshOwnWindowDelegate"]
    struct WindowDelegate;

    unsafe impl NSObjectProtocol for WindowDelegate {}

    unsafe impl NSWindowDelegate for WindowDelegate {
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, window: &NSWindow) -> Bool {
            let (key, id) = *self.ivars();
            let Some(surface) = Surface::with_key(key) else {
                return Bool::YES;
            };
            if !is_window(&surface, id) {
                return Bool::YES;
            }
            Bool::new(close_press(&surface, id, window))
        }

        // Before a zoom: the frame it returns to (`crate::window_state`).
        #[unsafe(method(windowShouldZoom:toFrame:))]
        fn window_should_zoom(&self, window: &NSWindow, _frame: NSRect) -> Bool {
            let (key, id) = *self.ivars();
            if let Some(surface) = Surface::with_key(key) {
                with_watch(&surface, id, |watch| {
                    crate::window_state::will_zoom(watch, window);
                });
            }
            Bool::YES
        }

        // No notification says so: only the delegate hears that a full
        // screen transition failed (`crate::window_state`).
        #[unsafe(method(windowDidFailToEnterFullScreen:))]
        fn window_did_fail_to_enter_full_screen(&self, _window: &NSWindow) {
            let (key, id) = *self.ivars();
            if let Some(surface) = Surface::with_key(key) {
                crate::window_state::failed_to_enter_full_screen(&surface, Target::Own(id));
            }
        }

        #[unsafe(method(windowDidFailToExitFullScreen:))]
        fn window_did_fail_to_exit_full_screen(&self, _window: &NSWindow) {
            let (key, id) = *self.ivars();
            if let Some(surface) = Surface::with_key(key) {
                crate::window_state::failed_to_leave_full_screen(&surface, Target::Own(id));
            }
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn window_did_become_key(&self, _notification: &objc2_foundation::NSNotification) {
            let (key, _) = *self.ivars();
            crate::app::sync_window_active(key);
        }

        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, _notification: &objc2_foundation::NSNotification) {
            crate::pointer_lock::unlock_all();
            let (key, id) = *self.ivars();
            let Some(surface) = Surface::with_key(key) else {
                return;
            };
            let Some(blur) = pending_blur(&surface, id) else {
                return;
            };
            // After AppKit picked the next key window.
            DispatchQueue::main().exec_async(move || {
                crate::popup::resign_key_unfocused();
                if let Some(surface) = Surface::with_key(key) {
                    resigned_key(&surface, blur);
                }
                crate::app::sync_window_active(key);
            });
        }
    }
);

// --- The Dock tile's progress -------------------------------------------------------------

/// The Dock tile shows the progress of the window that set one last: the
/// Dock has one tile per app, not one per window.
pub(crate) mod dock {
    use super::*;

    thread_local! {
        static DOCK: RefCell<Dock> = RefCell::new(Dock::default());
    }

    #[derive(Default)]
    struct Dock {
        /// The windows' progress (surface key, root node), the last set
        /// last.
        entries: Vec<(u64, NodeId, WindowProgress)>,
        indicator: Option<Retained<NSProgressIndicator>>,
    }

    /// Window `id` of surface `key` shows `progress` (`None`: none).
    pub(crate) fn set(key: u64, id: NodeId, progress: Option<WindowProgress>) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        DOCK.with(|dock| {
            let mut dock = dock.borrow_mut();
            let had = !dock.entries.is_empty();
            dock.entries.retain(|(k, i, _)| !(*k == key && *i == id));
            if let Some(progress) = progress {
                dock.entries.push((key, id, progress));
            }
            if !had && dock.entries.is_empty() {
                return;
            }
            let shown = dock.entries.last().map(|(_, _, p)| *p);
            show(mtm, &mut dock, shown);
        });
    }

    fn show(mtm: MainThreadMarker, dock: &mut Dock, progress: Option<WindowProgress>) {
        let tile = NSApplication::sharedApplication(mtm).dockTile();
        let Some(progress) = progress else {
            dock.indicator = None;
            tile.setContentView(None);
            tile.display();
            return;
        };
        let indicator = dock.indicator.get_or_insert_with(|| {
            let size = tile.size();
            let view = TileView::view(mtm, NSRect::new(NSPoint::new(0.0, 0.0), size));
            let bar = NSProgressIndicator::initWithFrame(
                NSProgressIndicator::alloc(mtm),
                NSRect::new(
                    NSPoint::new(size.width * 0.1, size.height * 0.06),
                    NSSize::new(size.width * 0.8, size.height * 0.14),
                ),
            );
            bar.setStyle(NSProgressIndicatorStyle::Bar);
            bar.setMinValue(0.0);
            bar.setMaxValue(1.0);
            view.addSubview(&bar);
            tile.setContentView(Some(&view));
            bar
        });
        let indeterminate =
            progress.state == ProgressState::Indeterminate || progress.value.is_none();
        indicator.setIndeterminate(indeterminate);
        if let Some(value) = progress.value {
            indicator.setDoubleValue(f64::from(value.0));
        }
        tile.display();
    }

    define_class!(
        /// The Dock tile's view: the app's icon, under the progress bar.
        #[unsafe(super(NSView, NSResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "NshDockTileView"]
        struct TileView;

        unsafe impl NSObjectProtocol for TileView {}

        impl TileView {
            #[unsafe(method(drawRect:))]
            fn draw_rect(&self, _dirty: NSRect) {
                if let Some(icon) = NSApplication::sharedApplication(self.mtm()).applicationIconImage() {
                    icon.drawInRect(self.bounds());
                }
            }
        }
    );

    impl TileView {
        fn view(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
            let this = TileView::alloc(mtm).set_ivars(());
            // SAFETY: NSView's designated initializer.
            let view: Retained<TileView> = unsafe { msg_send![super(this), initWithFrame: frame] };
            Retained::into_super(view)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_blur_respects_the_policy_when_focus_was_lost() {
        let held = Held::default();
        let blur = PendingBlur::capture(4, &held);
        held.close_on_blur.set(true);
        assert!(!blur.is_some_and(|blur| blur.closes(&held, None, None)));
    }

    #[test]
    fn deferred_blur_checks_where_focus_settled() {
        let held = Held::default();
        held.close_on_blur.set(true);
        let blur = PendingBlur::capture(4, &held).unwrap();
        assert!(blur.closes(&held, None, None));
        assert!(!blur.closes(&held, Some(5), Some(4)));
        assert!(!blur.closes(&held, Some(4), None));
        held.close_on_blur.set(false);
        assert!(!blur.closes(&held, None, None));
    }

    #[test]
    fn a_window_opens_where_the_app_asks() {
        let at = WindowPosition::At(point(Points(1180.0), Points(720.0)));
        let kinds = [
            WindowKind::Normal,
            WindowKind::Dialog,
            WindowKind::Panel,
            WindowKind::Popup,
            WindowKind::Overlay,
        ];
        for kind in kinds {
            for parent in [false, true] {
                for display in [false, true] {
                    for asked in [at, WindowPosition::Center, WindowPosition::ParentCenter] {
                        assert_eq!(
                            opening_position(Some(asked), kind, parent, display),
                            Some(asked),
                            "{kind:?}, parent {parent}, display {display}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_window_without_a_position_opens_where_its_kind_does() {
        use WindowKind::{Dialog, Normal, Overlay, Panel, Popup};
        use WindowPosition::{Center, ParentCenter};
        // (kind, parent, display) -> default; `None` cascades. A parent
        // comes before a display for a dialog.
        let cases = [
            (Normal, false, false, None),
            (Normal, true, false, None),
            (Normal, false, true, Some(Center)),
            (Panel, true, false, None),
            (Panel, true, true, Some(Center)),
            (Dialog, false, false, None),
            (Dialog, false, true, Some(Center)),
            (Dialog, true, false, Some(ParentCenter)),
            (Dialog, true, true, Some(ParentCenter)),
            (Popup, false, false, Some(Center)),
            (Overlay, true, false, Some(Center)),
        ];
        for (kind, parent, display, expected) in cases {
            assert_eq!(
                opening_position(None, kind, parent, display),
                expected,
                "{kind:?}, parent {parent}, display {display}"
            );
        }
    }

    fn inputs(kind: WindowKind) -> StyleInputs {
        StyleInputs {
            kind,
            frame: WindowFrameStyle::Default,
            title_bar_hidden: false,
            resizable: true,
            minimizable: true,
            closable: true,
            activate: true,
        }
    }

    #[test]
    fn style_masks_follow_the_frame_and_the_buttons() {
        let normal = style_mask(&inputs(WindowKind::Normal));
        assert_eq!(
            normal,
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable
        );
        let dialog = style_mask(&StyleInputs {
            minimizable: false,
            resizable: false,
            title_bar_hidden: true,
            ..inputs(WindowKind::Dialog)
        });
        assert_eq!(
            dialog,
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::FullSizeContentView
        );
        // A panel's title bar is the small one; one that does not activate
        // the app is non-activating.
        let panel = style_mask(&StyleInputs {
            activate: false,
            ..inputs(WindowKind::Panel)
        });
        assert!(panel.contains(NSWindowStyleMask::UtilityWindow));
        assert!(panel.contains(NSWindowStyleMask::NonactivatingPanel));
        // Frameless: no title bar, its buttons with it.
        let popup = style_mask(&StyleInputs {
            frame: WindowFrameStyle::None,
            resizable: false,
            activate: false,
            ..inputs(WindowKind::Popup)
        });
        assert_eq!(popup, NSWindowStyleMask::NonactivatingPanel);
        // A popup never activates the app, whatever `activate` says: it
        // takes the keyboard without bringing the app front.
        let launcher = style_mask(&StyleInputs {
            frame: WindowFrameStyle::None,
            resizable: false,
            ..inputs(WindowKind::Popup)
        });
        assert_eq!(launcher, NSWindowStyleMask::NonactivatingPanel);
        // A panel that activates the app is an ordinary one.
        let inspector = style_mask(&inputs(WindowKind::Panel));
        assert!(!inspector.contains(NSWindowStyleMask::NonactivatingPanel));
        // Only panels are non-activating.
        let normal = style_mask(&StyleInputs {
            activate: false,
            ..inputs(WindowKind::Normal)
        });
        assert!(!normal.contains(NSWindowStyleMask::NonactivatingPanel));
    }

    #[test]
    fn collection_behaviors_follow_the_level_and_the_workspaces() {
        let normal = collection_behavior(WindowLevel::Normal, Workspaces::Current, true, true);
        assert_eq!(normal, NSWindowCollectionBehavior::FullScreenPrimary);
        let popup = collection_behavior(WindowLevel::Floating, Workspaces::All, false, false);
        assert!(popup.contains(NSWindowCollectionBehavior::CanJoinAllSpaces));
        assert!(popup.contains(NSWindowCollectionBehavior::FullScreenAuxiliary));
        assert!(popup.contains(NSWindowCollectionBehavior::IgnoresCycle));
        assert!(!popup.contains(NSWindowCollectionBehavior::FullScreenPrimary));
        let panel = collection_behavior(WindowLevel::Floating, Workspaces::Current, false, false);
        assert!(panel.contains(NSWindowCollectionBehavior::MoveToActiveSpace));
        assert!(panel.contains(NSWindowCollectionBehavior::FullScreenNone));
        let widget = collection_behavior(WindowLevel::DesktopIcon, Workspaces::Current, true, true);
        assert!(widget.contains(NSWindowCollectionBehavior::Stationary));
    }

    #[test]
    fn window_levels_order_desktop_icons_normal_windows_and_overlays() {
        use objc2_app_kit::NSPopUpMenuWindowLevel;

        assert!(ns_level(WindowLevel::DesktopIcon) < ns_level(WindowLevel::Normal));
        assert!(ns_level(WindowLevel::Normal) < ns_level(WindowLevel::Floating));
        assert!(ns_level(WindowLevel::Floating) < ns_level(WindowLevel::AboveDock));
        // The Dock is level 20, the menu bar 24.
        assert!(ns_level(WindowLevel::AboveDock) > 24);
        assert!(ns_level(WindowLevel::AboveDock) < NSPopUpMenuWindowLevel);
        assert!(NSPopUpMenuWindowLevel < ns_level(WindowLevel::ScreenSaver));
        assert_eq!(ns_level(WindowLevel::ScreenSaver), NSScreenSaverWindowLevel);
    }

    #[test]
    fn close_reasons_follow_what_the_user_did() {
        assert_eq!(close_reason(Asked::Key), CloseReason::Shortcut);
        assert_eq!(close_reason(Asked::MouseInWindow), CloseReason::CloseButton);
        assert_eq!(close_reason(Asked::MouseElsewhere), CloseReason::Menu);
        assert_eq!(close_reason(Asked::Other), CloseReason::System);
    }

    #[test]
    fn backdrops_map_to_materials_and_back() {
        for backdrop in [
            Backdrop::Window,
            Backdrop::Sidebar,
            Backdrop::Popover,
            Backdrop::Hud,
        ] {
            assert_eq!(backdrop_of(material(backdrop).unwrap()), backdrop);
        }
        assert_eq!(material(Backdrop::None), None);
    }

    #[test]
    fn window_look_keeps_backdrop_windows_opaque_and_clears_only_the_container() {
        assert_eq!(
            window_look(false, Backdrop::None),
            WindowLook {
                window_opaque: true,
                clear_window_background: false,
                paint_container_background: true,
            }
        );
        for backdrop in [
            Backdrop::Window,
            Backdrop::Sidebar,
            Backdrop::Popover,
            Backdrop::Hud,
        ] {
            assert_eq!(
                window_look(false, backdrop),
                WindowLook {
                    window_opaque: true,
                    clear_window_background: false,
                    paint_container_background: false,
                },
                "{backdrop:?} without transparent"
            );
            assert_eq!(
                window_look(true, backdrop),
                WindowLook {
                    window_opaque: false,
                    clear_window_background: true,
                    paint_container_background: false,
                },
                "{backdrop:?} with transparent"
            );
        }
        assert_eq!(
            window_look(true, Backdrop::None),
            WindowLook {
                window_opaque: false,
                clear_window_background: true,
                paint_container_background: false,
            }
        );
    }

    #[test]
    fn opaque_surface_color_rejects_transparent_fallbacks() {
        assert_eq!(opaque_surface_color(None), None);
        assert_eq!(
            opaque_surface_color(Some(nsh_core::Color::rgba(0, 0, 0, 0))),
            None
        );
        assert_eq!(
            opaque_surface_color(Some(nsh_core::Color::rgba(255, 255, 255, 128))),
            None
        );
        let solid = nsh_core::Color::rgba(10, 10, 10, 255);
        assert_eq!(opaque_surface_color(Some(solid)), Some(solid));
    }

    #[test]
    fn focus_takes_the_keyboard_where_show_asks_for_it() {
        // An inactive app, in front of the user, the window one that
        // activates it: `focus()` takes the keyboard, `show()` asks.
        assert_eq!(activation(false, false, true, true), Activation::Take);
        assert_eq!(activation(false, false, true, false), Activation::Ask);
        // Nothing to do for an active app, a background one (a test's,
        // which never activates) or a panel, focused or not.
        for focus in [true, false] {
            assert_eq!(activation(true, false, true, focus), Activation::None);
            assert_eq!(activation(false, true, true, focus), Activation::None);
            assert_eq!(activation(false, false, false, focus), Activation::None);
        }
    }

    #[test]
    fn a_launch_services_launch_is_pending_until_the_app_is_in_front_or_later() {
        // Launched by Launch Services (`open -g` included), not in front
        // yet: a window shown leaves activating to Launch Services.
        let now = std::time::Duration::ZERO;
        assert!(launch_still_pending(true, false, now));
        // In front once: windows ask as before.
        assert!(!launch_still_pending(true, true, now));
        // Long after the launch (a tray press's `show()`): it asks.
        assert!(!launch_still_pending(true, false, LAUNCH_WINDOW));
        // Started by another process (`nsh run`, a test): nothing brings
        // it front but its own ask.
        assert!(!launch_still_pending(false, false, now));
    }

    #[test]
    fn minimized_key_windows_restore_before_becoming_key() {
        assert!(direct_restore(true, true, true));
        assert!(!direct_restore(false, true, true));
        assert!(!direct_restore(true, false, true));
        assert!(!direct_restore(true, true, false));
    }

    #[test]
    fn panels_are_sheets_of_windows_in_sight_else_shown_alone() {
        let seen = Sight {
            shown: true,
            minimized: false,
            on_screen: true,
            occluded: false,
        };
        // A window the user sees takes the panel as a sheet, active app or
        // not, as it always did.
        for (active, background) in [(true, false), (false, false), (false, true)] {
            assert_eq!(
                panel_placement(Some(seen), active, background),
                PanelPlacement::Sheet
            );
        }
        // Hidden (a tray app's main window), minimized, off every screen
        // (a placeholder kept out of sight) or no window: a panel of its
        // own, the inactive app activated as `focus()` activates it; an
        // active app is in front already, a background one (a test's)
        // never activates.
        let out_of_sight = [
            Some(Sight {
                shown: false,
                ..seen
            }),
            Some(Sight {
                minimized: true,
                ..seen
            }),
            Some(Sight {
                on_screen: false,
                ..seen
            }),
            None,
        ];
        for sight in out_of_sight {
            assert_eq!(
                panel_placement(sight, false, false),
                PanelPlacement::Alone(Activation::Take)
            );
            assert_eq!(
                panel_placement(sight, true, false),
                PanelPlacement::Alone(Activation::None)
            );
            assert_eq!(
                panel_placement(sight, false, true),
                PanelPlacement::Alone(Activation::None)
            );
        }
    }

    #[test]
    fn the_display_link_follows_a_window_that_shows() {
        let seen = Sight {
            shown: true,
            minimized: false,
            on_screen: true,
            occluded: false,
        };
        // AppKit fires no link of a window hidden (a tray app's main
        // window, `defaultVisible: false`; also one just ordered out, which
        // the window server still reports visible), minimized, off every
        // screen or wholly covered (also with the screen locked, and one
        // just ordered in, which the window server has not reported
        // visible yet).
        let hidden = Sight {
            shown: false,
            ..seen
        };
        let minimized = Sight {
            minimized: true,
            occluded: true,
            ..seen
        };
        let off_screen = Sight {
            on_screen: false,
            occluded: true,
            ..seen
        };
        let covered = Sight {
            occluded: true,
            ..seen
        };
        for sight in [hidden, minimized, off_screen, covered] {
            assert!(!sight.seen(), "{sight:?}");
        }
        assert!(seen.seen());
        let own = |sight, key, current| LinkCandidate {
            sight,
            key,
            current,
        };
        // The main window while it shows, as always, whatever the app's
        // windows, which are not even read then.
        assert_eq!(
            link_window(Some(seen), [("a", own(seen, true, true))]),
            None
        );
        let mut read = false;
        let unread = std::iter::from_fn(|| {
            read = true;
            None::<(&str, LinkCandidate)>
        });
        assert_eq!(link_window(Some(seen), unread), None);
        assert!(!read, "the app's windows were read");
        // The main window out of sight, or the surface's root in no window
        // (an embedded view not yet in its host's): a window of the app's
        // own that shows.
        for main in [
            Some(hidden),
            Some(minimized),
            Some(off_screen),
            Some(covered),
            None,
        ] {
            assert_eq!(
                link_window(main, [("a", own(seen, false, false))]),
                Some("a")
            );
            // The key one first, then the one followed now (no new link
            // for nothing), then any; one out of sight is passed over,
            // key or followed.
            assert_eq!(
                link_window(
                    main,
                    [("a", own(seen, false, true)), ("b", own(seen, true, false))]
                ),
                Some("b")
            );
            assert_eq!(
                link_window(
                    main,
                    [
                        ("a", own(seen, false, false)),
                        ("b", own(seen, false, true)),
                        ("c", own(seen, false, false))
                    ]
                ),
                Some("b")
            );
            assert_eq!(
                link_window(
                    main,
                    [
                        ("a", own(hidden, true, true)),
                        ("b", own(covered, true, false)),
                        ("c", own(seen, false, false))
                    ]
                ),
                Some("c")
            );
            // None shows: no link fires wherever it is made, so it stays
            // on the window it follows...
            assert_eq!(
                link_window(
                    main,
                    [
                        ("a", own(covered, true, false)),
                        ("b", own(minimized, false, true))
                    ]
                ),
                Some("b")
            );
            // ...or on the main window, as when the one it followed closed.
            assert_eq!(link_window(main, [("a", own(hidden, true, false))]), None);
            assert_eq!(link_window::<&str>(main, []), None);
        }
        // The main window placed but covered: a covered window of the
        // app's own does not take its place.
        assert_eq!(
            link_window(Some(covered), [("a", own(covered, true, false))]),
            None
        );
    }

    /// A window whose occlusion is never reported as visible although it
    /// shows (#3505): while the main window is not even placed (the hidden
    /// host of window model v2), the link follows it, not the main window,
    /// whose link never fires.
    #[test]
    fn the_link_leaves_a_hidden_main_window_for_a_placed_one() {
        let seen = Sight {
            shown: true,
            minimized: false,
            on_screen: true,
            occluded: false,
        };
        let covered = Sight {
            occluded: true,
            ..seen
        };
        let hidden = Sight {
            shown: false,
            occluded: true,
            ..seen
        };
        let minimized = Sight {
            minimized: true,
            occluded: true,
            ..seen
        };
        let own = |sight, key, current| LinkCandidate {
            sight,
            key,
            current,
        };
        for main in [Some(hidden), Some(minimized), None] {
            assert_eq!(
                link_window(main, [("a", own(covered, false, false))]),
                Some("a")
            );
            // One that shows, or the one followed now, still goes first.
            assert_eq!(
                link_window(
                    main,
                    [
                        ("a", own(covered, true, false)),
                        ("b", own(seen, false, false))
                    ]
                ),
                Some("b")
            );
            assert_eq!(
                link_window(
                    main,
                    [
                        ("a", own(covered, true, false)),
                        ("b", own(hidden, false, true))
                    ]
                ),
                Some("b")
            );
            // A hidden or minimized one is still passed over.
            assert_eq!(link_window(main, [("a", own(hidden, false, false))]), None);
            assert_eq!(
                link_window(main, [("a", own(minimized, false, false))]),
                None
            );
        }
    }

    #[test]
    fn clamp_content_resize_frame_leaves_unrequested_axes_untouched() {
        let visible = NSRect::new(NSPoint::new(0.0, 40.0), NSSize::new(1440.0, 835.0));
        // Even if the window currently extends below visible.origin.y, a width-only
        // resize (height = None) must never alter height or origin.y.
        let current = NSRect::new(NSPoint::new(380.0, 10.0), NSSize::new(680.0, 400.0));
        let width_only = clamp_content_resize_frame(
            current,
            Some(520.0),
            None,
            NSSize::new(200.0, 100.0),
            NSSize::new(680.0, 560.0),
            Some(visible),
        );
        assert_eq!(width_only.origin.x, 380.0);
        assert_eq!(width_only.origin.y, 10.0);
        assert_eq!(width_only.size.width, 520.0);
        assert_eq!(width_only.size.height, 400.0);

        // Height-only resize (width = None) must preserve current width.
        let height_only = clamp_content_resize_frame(
            NSRect::new(NSPoint::new(380.0, 400.0), NSSize::new(720.0, 300.0)),
            None,
            Some(420.0),
            NSSize::new(200.0, 100.0),
            NSSize::new(680.0, 560.0),
            Some(visible),
        );
        assert_eq!(height_only.size.width, 720.0);
        assert_eq!(height_only.size.height, 420.0);
        assert_eq!(height_only.origin.y, 280.0);
    }

    #[test]
    fn clamp_content_resize_frame_keeps_top_anchored_when_space_is_ample() {
        let visible = NSRect::new(NSPoint::new(0.0, 40.0), NSSize::new(1440.0, 835.0));
        let current = NSRect::new(NSPoint::new(380.0, 400.0), NSSize::new(680.0, 300.0));
        // top = 700, visible = [40, 875] -> 480 fits cleanly below top.
        let result = clamp_content_resize_frame(
            current,
            Some(680.0),
            Some(480.0),
            NSSize::new(200.0, 100.0),
            NSSize::new(680.0, 560.0),
            Some(visible),
        );
        assert_eq!(result.origin.x, 380.0);
        assert_eq!(result.size.width, 680.0);
        assert_eq!(result.size.height, 480.0);
        assert_eq!(result.origin.y + result.size.height, 700.0);
        assert_eq!(result.origin.y, 220.0);
    }

    #[test]
    fn clamp_content_resize_frame_shifts_up_smoothly_at_bottom_to_preserve_full_height() {
        let visible = NSRect::new(NSPoint::new(0.0, 48.0), NSSize::new(1440.0, 820.0));
        let current = NSRect::new(NSPoint::new(380.0, 240.0), NSSize::new(680.0, 260.0));
        // top = 500, requested height = 560 -> keeping top would put bottom at -60 (< 48).
        // Shifting origin.y up to visible.origin.y (48) preserves the full 560pt height
        // while staying inside visible_top (868).
        let result = clamp_content_resize_frame(
            current,
            Some(680.0),
            Some(560.0),
            NSSize::new(0.0, 100.0),
            NSSize::new(680.0, 560.0),
            Some(visible),
        );
        assert_eq!(result.size.height, 560.0);
        assert_eq!(result.origin.y, 48.0);
        assert!(result.origin.y + result.size.height <= visible.origin.y + visible.size.height);

        // When requested height exceeds the entire visible screen height, clamp to visible height.
        let capped = clamp_content_resize_frame(
            current,
            None,
            Some(1400.0),
            NSSize::new(0.0, 100.0),
            NSSize::new(f64::INFINITY, f64::INFINITY),
            Some(visible),
        );
        assert_eq!(capped.size.height, 820.0);
        assert_eq!(capped.origin.y, 48.0);
    }

    #[test]
    fn clamp_content_resize_frame_preserves_min_height_on_screen_shorter_than_min() {
        // Screen visible height (150) is smaller than min_h (220): must keep min_h
        // without jumping or collapsing below min_h, and never panic on clamp bounds.
        let short_visible = NSRect::new(NSPoint::new(0.0, 40.0), NSSize::new(1280.0, 150.0));
        let current = NSRect::new(NSPoint::new(300.0, 50.0), NSSize::new(680.0, 140.0));
        let result = clamp_content_resize_frame(
            current,
            Some(680.0),
            Some(400.0),
            NSSize::new(200.0, 220.0),
            NSSize::new(680.0, 560.0),
            Some(short_visible),
        );
        assert_eq!(result.size.height, 220.0);
        assert_eq!(result.origin.y, 40.0);

        // NaN / negative inputs must remain finite and respect min_h.
        let safe = clamp_content_resize_frame(
            current,
            Some(f64::NAN),
            Some(-50.0),
            NSSize::new(200.0, 220.0),
            NSSize::new(680.0, 560.0),
            Some(short_visible),
        );
        assert!(safe.size.width.is_finite() && safe.size.width >= 200.0);
        assert_eq!(safe.size.height, 220.0);
        assert!(safe.origin.y.is_finite());
    }

    #[test]
    fn clamp_content_resize_frame_supports_negative_secondary_display_coordinates() {
        // Secondary display positioned below/left of primary display in Cocoa coordinates.
        let secondary = NSRect::new(NSPoint::new(-1440.0, -900.0), NSSize::new(1440.0, 860.0));
        let current = NSRect::new(NSPoint::new(-1060.0, -650.0), NSSize::new(680.0, 250.0));
        // top = -400, requested height = 560 -> desired_y = -960 (< -900), shifts up to -900.
        let result = clamp_content_resize_frame(
            current,
            Some(680.0),
            Some(560.0),
            NSSize::new(200.0, 100.0),
            NSSize::new(680.0, 560.0),
            Some(secondary),
        );
        assert_eq!(result.origin.x, -1060.0);
        assert_eq!(result.size.height, 560.0);
        assert_eq!(result.origin.y, -900.0);
        assert_eq!(result.origin.y + result.size.height, -340.0);
        assert!(result.origin.y + result.size.height <= secondary.origin.y + secondary.size.height);
    }

    #[test]
    fn clamp_content_resize_frame_honors_keep_size_and_overlay_level_areas() {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 900.0));
        let visible = NSRect::new(NSPoint::new(0.0, 64.0), NSSize::new(1440.0, 812.0));
        let zero_safe = objc2_foundation::NSEdgeInsets {
            top: 0.0,
            left: 0.0,
            bottom: 0.0,
            right: 0.0,
        };
        let current = NSRect::new(NSPoint::new(300.0, 120.0), NSSize::new(680.0, 200.0));

        // keep_size opts out of screen clamping (area = None): height taller than the screen
        // stays intact and keeps the top-left corner anchored.
        let keep = clamp_content_resize_frame(
            current,
            Some(680.0),
            Some(1200.0),
            NSSize::new(200.0, 100.0),
            NSSize::new(f64::INFINITY, f64::INFINITY),
            None,
        );
        assert_eq!(keep.size.height, 1200.0);
        assert_eq!(
            keep.origin.y + keep.size.height,
            current.origin.y + current.size.height
        );

        // Normal level uses visibleFrame (stops above the 64pt Dock).
        let normal_area =
            crate::popup::overlay_area(frame, visible, zero_safe, ns_level(WindowLevel::Normal));
        let normal = clamp_content_resize_frame(
            current,
            Some(680.0),
            Some(300.0),
            NSSize::new(200.0, 100.0),
            NSSize::new(f64::INFINITY, f64::INFINITY),
            Some(normal_area),
        );
        assert_eq!(normal.origin.y, 64.0);
        assert_eq!(normal.size.height, 300.0);

        // AboveDock and ScreenSaver overlays can extend over the Dock / full display.
        for level in [WindowLevel::AboveDock, WindowLevel::ScreenSaver] {
            let overlay_area =
                crate::popup::overlay_area(frame, visible, zero_safe, ns_level(level));
            let overlay = clamp_content_resize_frame(
                current,
                Some(680.0),
                Some(300.0),
                NSSize::new(200.0, 100.0),
                NSSize::new(f64::INFINITY, f64::INFINITY),
                Some(overlay_area),
            );
            // top = 320, height = 300 -> desired_y = 20 (>= 0.0 full display bottom).
            assert_eq!(overlay.origin.y, 20.0, "{level:?}");
            assert_eq!(overlay.size.height, 300.0, "{level:?}");
            let capped = clamp_content_resize_frame(
                current,
                None,
                Some(1200.0),
                NSSize::new(200.0, 100.0),
                NSSize::new(f64::INFINITY, f64::INFINITY),
                Some(overlay_area),
            );
            assert_eq!(capped.size.height, 900.0, "{level:?}");
            assert_eq!(capped.origin.y, 0.0, "{level:?}");
        }
    }

    #[test]
    fn clamp_content_resize_frame_never_pulls_in_edges_already_outside_area() {
        // 1440x900 screen with 25pt menu bar and 70pt Dock -> visibleFrame y in [70, 875].
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 900.0));
        let visible = NSRect::new(NSPoint::new(0.0, 70.0), NSSize::new(1440.0, 805.0));
        let min_s = NSSize::new(200.0, 40.0);
        let max_s = NSSize::new(f64::INFINITY, f64::INFINITY);

        // Normal window dragged half below screen (top=150, 300pt tall, bottom=-150):
        // shrinking 300 -> 200, growing 300 -> 301, or same size keeps top anchored at 150.
        let half_below = NSRect::new(NSPoint::new(100.0, -150.0), NSSize::new(400.0, 300.0));
        for req_h in [200.0, 300.0, 301.0] {
            let next = clamp_content_resize_frame(
                half_below,
                None,
                Some(req_h),
                min_s,
                max_s,
                Some(visible),
            );
            assert_eq!(next.origin.y + next.size.height, 150.0, "req_h={req_h}");
            assert_eq!(next.size.height, req_h);
        }

        // Normal window kept fully off-screen at y=-10000 (top=-9700, 300pt tall), same size asked.
        let off_screen = NSRect::new(NSPoint::new(100.0, -10000.0), NSSize::new(400.0, 300.0));
        let next = clamp_content_resize_frame(
            off_screen,
            Some(400.0),
            Some(300.0),
            min_s,
            max_s,
            Some(visible),
        );
        assert_eq!(next.origin.y + next.size.height, -9700.0);
        assert_eq!(next.origin.y, -10000.0);

        // AboveDock overlay at the very top of a screen with a 38pt camera housing (top=900, 40pt tall).
        let notch_safe = objc2_foundation::NSEdgeInsets {
            top: 38.0,
            left: 0.0,
            bottom: 0.0,
            right: 0.0,
        };
        let notch_area = crate::popup::overlay_area(
            frame,
            visible,
            notch_safe,
            ns_level(WindowLevel::AboveDock),
        );
        let top_overlay = NSRect::new(NSPoint::new(100.0, 860.0), NSSize::new(400.0, 40.0));
        let next = clamp_content_resize_frame(
            top_overlay,
            Some(400.0),
            Some(40.0),
            min_s,
            max_s,
            Some(notch_area),
        );
        assert_eq!(next.origin.y + next.size.height, 900.0);
        assert_eq!(next.size.height, 40.0);

        // Desktop-icon widget at the bottom behind the Dock (top=58, 48pt tall, bottom=10).
        let dock_widget = NSRect::new(NSPoint::new(100.0, 10.0), NSSize::new(400.0, 48.0));
        let next = clamp_content_resize_frame(
            dock_widget,
            Some(400.0),
            Some(48.0),
            min_s,
            max_s,
            Some(visible),
        );
        assert_eq!(next.origin.y + next.size.height, 58.0);
        assert_eq!(next.size.height, 48.0);

        // Window placed above the screen (top=1200, 200pt tall) shrinking to 150 stays at top=1200.
        let above_screen = NSRect::new(NSPoint::new(100.0, 1000.0), NSSize::new(400.0, 200.0));
        let next = clamp_content_resize_frame(
            above_screen,
            None,
            Some(150.0),
            min_s,
            max_s,
            Some(visible),
        );
        assert_eq!(next.origin.y + next.size.height, 1200.0);
        assert_eq!(next.size.height, 150.0);
    }
}
