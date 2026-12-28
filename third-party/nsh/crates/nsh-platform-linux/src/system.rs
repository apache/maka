//! Surface-wide commands and the environment: dialogs, announcements,
//! the clipboard, exiting; the system appearance followed
//! into [`Environment`].
//!
//! Dialogs are drawn inside the surface, as GTK widgets the
//! root view hosts over the app's views (overlays), rather than as
//! separate windows: they stay with the surface when it is embedded,
//! never block the main loop, and look the same everywhere (like the web
//! backend's). The root keeps them after its other children
//! ([`end_batch`]), so views mounted later never cover them.
//!
//! The environment follows:
//! - the color scheme, whatever appearance the app forces over it
//!   (`nsh.json` `"appearance"`, `setColorScheme`; [`set_appearance`]: the
//!   core resolves it, and [`dark`] does for what this backend draws): the
//!   XDG desktop portal's `org.freedesktop.appearance color-scheme` (what
//!   GTK itself follows), live; before it answers, and without a portal,
//!   GTK's own `gtk-interface-color-scheme` (GTK 4.20+) or
//!   `gtk-application-prefer-dark-theme` as they were at start;
//! - the locale (`Intl`'s default): the POSIX locale of formats
//!   (`LC_ALL`, `LC_TIME`, `LC_NUMERIC`, `LC_MESSAGES`, `LANG`, the first
//!   set), else GLib's language names (`LANGUAGE` too), read once;
//! - the locale settings (`localeSettings()`): the preferred languages,
//!   GLib's language names, most preferred first (`LANGUAGE`'s list, else
//!   `LC_ALL`, `LC_MESSAGES` and `LANG`, each with its fallbacks:
//!   `de_DE.UTF-8` gives `de-DE`, then `de`), read once, as the locale; the
//!   regional preferences, the regions of the POSIX locales (`LC_TIME`'s
//!   for times and weeks, `LC_MEASUREMENT`'s for units, as POSIX picks
//!   them), read once, as the locale, with GNOME's time format over the
//!   hour cycle (`org.gnome.desktop.interface`'s `clock-format`, where the
//!   schema is installed), live; the time zone, below;
//! - the accent color (`accentColor()`): the portal's
//!   `org.freedesktop.appearance accent-color` (GNOME 47+, KDE Plasma),
//!   the same in light and dark, live; none without a portal or before it
//!   answers;
//! - the font scale: `gtk-xft-dpi` over 96 dpi;
//! - reduce motion: `gtk-enable-animations` off;
//! - the pixel ratio: the root's surface scale (fractional scales too);
//! - right to left: GTK's default text direction (the locale's);
//! - the screen reader: the AT-SPI bus's `ScreenReaderEnabled`;
//! - the OS version: the kernel's major and minor version (distributions
//!   number their releases in incomparable ways, some not at all);
//! - the app's state, from GDK's toplevel states, followed on the map and
//!   unmap of the root and of the app's own windows and on their
//!   toplevels' `state` ([`lifecycle_changed`]): background while neither
//!   the surface's window nor one of the app's own windows is shown (the
//!   host's window never shows under the desktop window model; a window
//!   unmapped, minimized, or suspended: on another workspace or covered,
//!   where the compositor says so), active while one of the app's windows
//!   has the focus, inactive otherwise; background too from the moment the
//!   session may end (signing out, shutting down: [`crate::session`]);
//! - the wake count (`wakeCount()`): one more for every surface when
//!   systemd's `logind` reports the end of a sleep
//!   (`org.freedesktop.login1.Manager`'s `PrepareForSleep` with `false`,
//!   on the system bus); without it (a container, a CI's virtual display)
//!   nothing counts;
//! - the time zone (`localeSettings()`'s): the process's own (the zone `TZ` names,
//!   `GMT` or `Europe/Berlin`, as the C library reads it:
//!   `TimeZone::posix`; its local times follow it), else the system's as
//!   systemd's `timedated` keeps it (`org.freedesktop.timedate1`'s
//!   `Timezone` on the system bus, live: a change of the setting comes as
//!   a property change), else the zone `/etc/localtime` links to, else
//!   `/etc/timezone`'s.
//!
//! Safe area and keyboard height are zero: desktop windows have neither.
//!
//! The surface's scheme in turn drives GTK's (`gtk-interface-color-scheme`
//! and `gtk-application-prefer-dark-theme`), so hosted GTK widgets match
//! the app, and the root's background (white / neutral-950, the default
//! theme's), as the root view has none of its own.
//!
//! The status bar has no desktop equivalent. (`AccessibilityFocus`, which
//! moves the screen reader's focus, is the mounter's: `access::focus`.)
//!
//! The clipboard is the display's (`GdkClipboard`, the "CLIPBOARD"
//! selection): `Clipboard.writeText` sets its text, reads are answered as
//! [`EventKind::Clipboard`] once GDK has the text (reading another app's
//! clipboard is asynchronous); `hasText` only looks at the formats on
//! offer.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    time::Duration,
};

use gtk4::{self as gtk, gdk, gio, glib, prelude::*};
use nsh_core::{
    AlertDialogRequest, Bounds, Color, Command, DialogButtonStyle, EventKind, EventPayload, NodeId,
    PayloadValue, Points, ROOT_ID,
    element::AdaptiveColor,
    geometry::{Point, Size, px},
    platform::clipboard,
};
use nsh_engine::{
    ColorScheme, Edges, Environment, HourCycle, Languages, Lifecycle, Locale, LocaleSettings,
    TimeZone,
};

use crate::{surface::Surface, view::NshView};

/// The GTK 4.20 setting of the system's color scheme.
const INTERFACE_SCHEME: &str = "gtk-interface-color-scheme";

/// Delay before attaching live D-Bus and GSettings change watchers so
/// connecting to the session/system buses and spawning GIO worker threads stay
/// off the first-frame startup critical path.
const WATCHER_DEFER: Duration = Duration::from_millis(200);

/// Fades of overlays, in milliseconds.
const FADE_IN: f64 = 150.0;
const FADE_OUT: f64 = 120.0;

/// The priority of the style sheets NSH draws its own widgets with: over the
/// user's `~/.config/gtk-4.0/gtk.css`, where many GTK themes are installed.
/// Of two sheets GTK takes the one of the higher priority, however specific
/// the other's selectors are, so a theme's `textview > text` or `.background`
/// would paint over what the app chose. The sheets of GTK's menus and window
/// buttons ([`crate::menu_style`]) and of the development overlays stay
/// below the user's.
///
/// Sheets that go over others take the next ones: [`UNCOMPOSITED_CSS`] and an
/// input's own `+ 1`, its animated color and a popup's reset `+ 2`, a popup's
/// shadow `+ 3`.
pub(crate) const STYLE_PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER + 1;

const CSS: &str = "
window.nsh-transparent { background: none; }
window.nsh-no-shadow, window.nsh-no-shadow.csd { box-shadow: none; }
/* An alert sits over the window undimmed, as a macOS sheet does: its card's
   shadow sets it apart. An action sheet dims what is behind it. */
.nsh-dialog-backdrop.sheet { background-color: rgba(0, 0, 0, 0.4); }
.nsh-dialog-card {
  border-radius: 12px; padding: 20px;
  background-color: #ffffff; color: #0a0a0a; border: 1px solid #e5e5e5;
  box-shadow: 0 10px 30px rgba(0, 0, 0, 0.25);
}
.nsh-dark .nsh-dialog-card { background-color: #171717; color: #fafafa; border-color: #262626; }
.nsh-dialog-card.sheet { padding: 6px; }
.nsh-dialog-title { font-size: 17px; font-weight: 600; color: inherit; }
.nsh-dialog-message { font-size: 14px; color: #737373; }
.nsh-dark .nsh-dialog-message { color: #a3a3a3; }
.nsh-dialog-card.sheet .nsh-dialog-title { font-size: 13px; color: #737373; }
.nsh-dark .nsh-dialog-card.sheet .nsh-dialog-title { color: #a3a3a3; }
.nsh-dialog-card.sheet .nsh-dialog-message { font-size: 13px; }
button.nsh-dialog-button {
  min-height: 0; padding: 7px 16px; border-radius: 8px; border: 1px solid #e5e5e5;
  background-image: none; background-color: #ffffff; color: #0a0a0a;
  box-shadow: none; font-size: 14px; font-weight: 500;
}
button.nsh-dialog-button > label { color: inherit; }
button.nsh-dialog-button:hover { background-color: #f5f5f5; }
button.nsh-dialog-button:active { background-color: #e5e5e5; }
.nsh-dark button.nsh-dialog-button { background-color: #171717; color: #fafafa; border-color: #262626; }
.nsh-dark button.nsh-dialog-button:hover { background-color: #262626; }
.nsh-dark button.nsh-dialog-button:active { background-color: #404040; }
button.nsh-dialog-button.default { background-color: #171717; color: #fafafa; border-color: #171717; }
button.nsh-dialog-button.default:hover { background-color: #262626; }
.nsh-dark button.nsh-dialog-button.default { background-color: #fafafa; color: #171717; border-color: #fafafa; }
.nsh-dark button.nsh-dialog-button.default:hover { background-color: #e5e5e5; }
button.nsh-dialog-button.destructive { background-color: #ef4444; color: #ffffff; border-color: #ef4444; }
button.nsh-dialog-button.destructive:hover { background-color: #dc2626; }
.nsh-dark button.nsh-dialog-button.destructive { background-color: #f87171; color: #0a0a0a; border-color: #f87171; }
.nsh-dialog-card.sheet button.nsh-dialog-button {
  padding: 11px 16px; border: none; border-radius: 8px; background-color: transparent;
  font-size: 16px; font-weight: 400; color: inherit;
}
.nsh-dialog-card.sheet button.nsh-dialog-button:hover { background-color: alpha(currentColor, 0.08); }
.nsh-dialog-card.sheet button.nsh-dialog-button.destructive { color: #ef4444; }
.nsh-dark .nsh-dialog-card.sheet button.nsh-dialog-button.destructive { color: #f87171; }
.nsh-dialog-card.sheet button.nsh-dialog-button.cancel { font-weight: 600; }
";

/// Supplemental rules applied only while the display has no compositor (such as
/// uncomposited X11 / Xvnc), dropping ARGB popup shadow/corner regions that X11
/// paints solid black and replacing `.solid-csd` bezels with a 1 px border on
/// NSH windows.
const UNCOMPOSITED_CSS: &str = "
.nsh-light popover, .nsh-dark popover {
  margin: 0; padding: 0; border-radius: 0; box-shadow: none; background: none;
}
.nsh-light popover > arrow, .nsh-dark popover > arrow {
  min-width: 0; min-height: 0; margin: 0; padding: 0;
  border: none; background: none; box-shadow: none;
}
.nsh-light popover > contents, .nsh-dark popover > contents {
  margin: 0; border-radius: 0; box-shadow: none;
}
tooltip, tooltip.background, tooltip.csd {
  margin: 0; border-radius: 0; box-shadow: none;
}
window.nsh-window.csd, window.nsh-window.solid-csd {
  margin: 0; padding: 0; border-radius: 0; box-shadow: none;
  border: 1px solid alpha(currentColor, 0.16);
}
window.nsh-window.csd.maximized, window.nsh-window.solid-csd.maximized,
window.nsh-window.csd.fullscreen, window.nsh-window.solid-csd.fullscreen,
window.nsh-window.csd.tiled, window.nsh-window.solid-csd.tiled,
window.nsh-window.nsh-no-shadow.csd, window.nsh-window.nsh-no-shadow.solid-csd,
window.nsh-window.nsh-transparent.csd, window.nsh-window.nsh-transparent.solid-csd {
  border: none;
}
";

/// What the system's settings say, for every surface.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Appearance {
    dark: bool,
    font_scale: f32,
    reduce_motion: bool,
    rtl: bool,
    screen_reader: bool,
}

/// A dialog over a surface.
struct Overlay {
    /// The root view that hosts it: the surface's, or that of the app's
    /// window of its own the user was in.
    root: NshView,
    widget: gtk::Widget,
    kind: OverlayKind,
}

enum OverlayKind {
    /// `sized` gets the width of the window less `gutter`, at most `max`.
    Dialog {
        sized: gtk::Widget,
        max: f32,
        gutter: f32,
        /// What closing it without a button does: `None` when it cannot
        /// be closed so.
        #[cfg_attr(not(feature = "dev"), allow(dead_code))]
        dismiss: Option<Rc<DialogAnswer>>,
    },
}

#[derive(Default)]
struct System {
    installed: bool,
    initial_dark_read: bool,
    watchers_scheduled: bool,
    watchers_installed: bool,
    surfaces: Vec<Weak<Surface>>,
    /// The portal's answer: `None` until it gives one (or without it).
    portal_dark: Option<bool>,
    /// The portal's `accent-color`: `None` until it gives one (or without
    /// it), `Some(None)` when the user has none.
    portal_accent: Option<Option<Color>>,
    /// GTK's scheme before this module set it.
    initial_dark: bool,
    screen_reader: bool,
    /// `timedated`'s zone: `None` until it gives one (or without it).
    time_zone: Option<TimeZone>,
    /// The D-Bus proxies, kept for their signals.
    proxies: Vec<gio::DBusProxy>,
    /// GNOME's interface settings, kept for their signal.
    interface: Option<gio::Settings>,
    overlays: Vec<Overlay>,
    /// The menus' style sheet, in the app's colors ([`crate::menu_style`]).
    menu_style: Option<gtk::CssProvider>,
    /// Supplemental style sheet attached only while `!display.is_composited()`.
    uncomposited_style: Option<gtk::CssProvider>,
    uncomposited_active: bool,
}

thread_local! {
    static SYSTEM: RefCell<System> = RefCell::default();
    /// The dialogs shown and not answered yet: what [`close_dialog`] takes
    /// back.
    static DIALOGS: RefCell<Vec<Rc<DialogAnswer>>> = const { RefCell::new(Vec::new()) };
    static OS_VERSION: (u16, u16) = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map_or((0, 0), |s| parse_version(&s));
    static LOCALE: Locale = user_locale(|name| std::env::var(name).ok(), || {
        glib::language_names()
            .into_iter()
            .map(|n| n.to_string())
            .collect()
    });
    /// The POSIX locales' regional preferences.
    static REGIONAL: LocaleSettings = posix_regional(
        |name| std::env::var(name).ok(),
        LOCALE.with(|l| *l),
    );
    static LANGUAGES: Languages = {
        let names: Vec<String> = glib::language_names().into_iter().map(|n| n.to_string()).collect();
        Languages::parse(names.iter().map(String::as_str))
            .unwrap_or_else(|| Languages::one(LOCALE.with(|l| *l)))
    };
}

/// Reads GTK's initial color scheme once, before [`environment_applied`] can
/// overwrite `gtk-application-prefer-dark-theme` or `gtk-interface-color-scheme`.
fn ensure_initial_dark() {
    if SYSTEM.with(|s| s.borrow().initial_dark_read) {
        return;
    }
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let settings = gtk::Settings::for_display(&display);
    let initial_dark = interface_scheme(&settings)
        .map_or(settings.is_gtk_application_prefer_dark_theme(), |s| {
            s == "dark"
        });
    SYSTEM.with(|s| {
        let mut s = s.borrow_mut();
        s.initial_dark = initial_dark;
        s.initial_dark_read = true;
    });
}

/// Populates `surface.environment` synchronously from the current GTK/POSIX
/// settings without installing style sheets or D-Bus watchers yet, so the
/// engine can start with the exact initial environment before GTK CSS work runs.
pub(crate) fn init_environment(surface: &Surface) {
    ensure_initial_dark();
    let mut env = build_environment(surface, appearance());
    surface.host_environment.get().apply(&mut env);
    surface.environment.set(env);
}

/// Completes environment setup after [`init_environment`]: installs shared
/// GTK style sheets and settings signals, connects `surface`'s lifecycle/scale
/// watchers, applies theme classes, and schedules deferred D-Bus/GSettings
/// change watchers.
pub(crate) fn finish_watch_environment(surface: &Rc<Surface>) {
    install();
    SYSTEM.with(|s| {
        let mut s = s.borrow_mut();
        s.surfaces.retain(|w| w.strong_count() > 0);
        s.surfaces.push(Rc::downgrade(surface));
    });
    schedule_watchers();
    let weak = Rc::downgrade(surface);
    surface.root.connect_scale_factor_notify(move |_| {
        if let Some(surface) = weak.upgrade() {
            update(&surface, appearance());
        }
    });
    // Fractional scales only show on the GDK surface, which exists once
    // the root is realized (in a window).
    let weak = Rc::downgrade(surface);
    surface.root.connect_realize(move |root| {
        let Some(gdk_surface) = root.native().and_then(|n| n.surface()) else {
            return;
        };
        let scaled = weak.clone();
        gdk_surface.connect_scale_notify(move |_| {
            if let Some(surface) = scaled.upgrade() {
                update(&surface, appearance());
            }
        });
        if let Some(toplevel) = gdk_surface.downcast_ref::<gdk::Toplevel>() {
            toplevel.connect_state_notify(|_| lifecycle_changed());
        }
        if let Some(surface) = weak.upgrade() {
            update(&surface, appearance());
        }
    });
    surface.root.connect_map(|_| lifecycle_changed());
    surface.root.connect_unmap(|_| lifecycle_changed());
    update(surface, appearance());
    environment_applied(surface);
}

/// Follows the system appearance (dark mode, text scale, scale factor)
/// into the surface's environment.
pub(crate) fn watch_environment(surface: &Rc<Surface>) {
    init_environment(surface);
    finish_watch_environment(surface);
}

/// Installs what every surface shares (once per thread): the style sheet
/// and the synchronous GTK settings signals.
pub(crate) fn install() {
    ensure_initial_dark();
    if SYSTEM.with(|s| std::mem::replace(&mut s.borrow_mut().installed, true)) {
        return;
    }
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    gtk::style_context_add_provider_for_display(&display, &provider, STYLE_PRIORITY);
    let menus = gtk::CssProvider::new();
    menus.load_from_string(&crate::menu_style::css(&Default::default()));
    gtk::style_context_add_provider_for_display(
        &display,
        &menus,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let uncomposited = gtk::CssProvider::new();
    uncomposited.load_from_string(UNCOMPOSITED_CSS);
    SYSTEM.with(|s| {
        let mut s = s.borrow_mut();
        s.menu_style = Some(menus);
        s.uncomposited_style = Some(uncomposited);
    });
    sync_composited(&display);
    display.connect_composited_notify(sync_composited);
    let settings = gtk::Settings::for_display(&display);
    settings.connect_gtk_xft_dpi_notify(|_| system_changed());
    settings.connect_gtk_enable_animations_notify(|_| system_changed());
}

/// Schedules the asynchronous D-Bus and GSettings live-change watchers once
/// startup has settled so they do not compete with the first frame.
fn schedule_watchers() {
    let already = SYSTEM.with(|s| {
        let mut s = s.borrow_mut();
        if s.watchers_installed || s.watchers_scheduled {
            true
        } else {
            s.watchers_scheduled = true;
            false
        }
    });
    if already {
        return;
    }
    glib::timeout_add_local_once(WATCHER_DEFER, || {
        let run = SYSTEM.with(|s| {
            let mut s = s.borrow_mut();
            s.watchers_scheduled = false;
            if s.watchers_installed {
                return false;
            }
            s.surfaces.retain(|w| w.strong_count() > 0);
            if s.surfaces.is_empty() {
                return false;
            }
            s.watchers_installed = true;
            true
        });
        if run {
            install_watchers();
        }
    });
}

fn install_watchers() {
    watch_portal();
    watch_screen_reader();
    watch_time_zone();
    watch_clock_format();
    watch_sleep();
}

/// Whether the system is in dark mode (the portal's answer, or GTK's
/// scheme at start), whatever the app's own appearance: the panels'.
pub(crate) fn system_dark() -> bool {
    SYSTEM.with(|s| {
        let s = s.borrow();
        s.portal_dark.unwrap_or(s.initial_dark)
    })
}

/// The system's settings now.
fn appearance() -> Appearance {
    let settings = gtk::Settings::default();
    let (dark, screen_reader) = SYSTEM.with(|s| {
        let s = s.borrow();
        (s.portal_dark.unwrap_or(s.initial_dark), s.screen_reader)
    });
    Appearance {
        dark,
        font_scale: settings
            .as_ref()
            .map_or(1.0, |s| font_scale(s.gtk_xft_dpi())),
        reduce_motion: settings
            .as_ref()
            .is_some_and(|s| !s.is_gtk_enable_animations()),
        rtl: gtk::Widget::default_direction() == gtk::TextDirection::Rtl,
        screen_reader,
    }
}

/// This thread's surfaces.
pub(crate) fn surfaces() -> Vec<Rc<Surface>> {
    SYSTEM.with(|s| {
        let mut s = s.borrow_mut();
        s.surfaces.retain(|w| w.strong_count() > 0);
        s.surfaces.iter().filter_map(Weak::upgrade).collect()
    })
}

/// A system setting changed: tells every surface.
fn system_changed() {
    let appearance = appearance();
    for surface in surfaces() {
        update(&surface, appearance);
    }
}

/// The system woke from sleep: every surface counts it (`wakeCount()`).
fn woke() {
    for surface in surfaces() {
        let mut env: Environment = surface.environment.get();
        env.wake_count = env.wake_count.wrapping_add(1);
        surface.set_environment(env);
    }
}

/// A surface's window was focused, minimized, suspended, shown or hidden,
/// or the session may end ([`crate::session`]): tells every surface, as
/// whether the app is the active one depends on all of its windows.
pub(crate) fn lifecycle_changed() {
    crate::session::focus_changed(app_focused());
    let mut background = true;
    for surface in surfaces() {
        let mut env: Environment = surface.environment.get();
        env.lifecycle = lifecycle(&surface);
        background &= env.lifecycle == Lifecycle::Background;
        surface.set_environment(env);
    }
    trim(background);
}

thread_local! {
    /// Whether the caches were let go since the app last showed.
    static TRIMMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Lets go of what is only kept to draw faster (baked shadows, decoded
/// images no view holds) once the app is in the background, once per
/// stay there.
fn trim(background: bool) {
    if TRIMMED.with(|t| t.replace(background)) || !background {
        return;
    }
    crate::decor::clear_caches();
    nsh_core::image::budget().clear();
}

/// The app's state as `surface` sees it: shown while its root shows or,
/// as the host's window never shows under the desktop window model, while
/// one of the app's own windows does ([`crate::window::any_shown`]).
pub(crate) fn lifecycle(surface: &Surface) -> Lifecycle {
    let shown = surface.root.is_mapped() && surface.root.native().is_none_or(|n| not_hidden(&n))
        || crate::window::any_shown(surface);
    lifecycle_of(shown, crate::session::ending(), app_focused)
}

/// Whether `native`'s toplevel is neither minimized nor suspended (or not
/// realized yet).
pub(crate) fn not_hidden(native: &gtk::Native) -> bool {
    let hidden = gdk::ToplevelState::MINIMIZED | gdk::ToplevelState::SUSPENDED;
    toplevel_state(native).is_none_or(|s| !s.intersects(hidden))
}

/// Whether one of the app's windows has the focus.
pub(crate) fn app_focused() -> bool {
    gtk::Window::list_toplevels().iter().any(|w| {
        w.downcast_ref::<gtk::Native>()
            .and_then(toplevel_state)
            .is_some_and(|s| s.contains(gdk::ToplevelState::FOCUSED))
    })
}

/// The app's state with the surface's window `shown` (mapped, not
/// minimized or suspended), the session `ending` ([`crate::session`]) and
/// whether one of the app's windows is `focused`.
fn lifecycle_of(shown: bool, ending: bool, focused: impl FnOnce() -> bool) -> Lifecycle {
    if !shown || ending {
        Lifecycle::Background
    } else if focused() {
        Lifecycle::Active
    } else {
        Lifecycle::Inactive
    }
}

/// The state of `native`'s toplevel surface, once it is realized.
fn toplevel_state(native: &gtk::Native) -> Option<gdk::ToplevelState> {
    let surface = native.surface()?;
    Some(surface.downcast_ref::<gdk::Toplevel>()?.state())
}

/// The embedding app set its appearance, locale or text size
/// ([`crate::AppView::set_appearance`], [`crate::AppView::set_locale`]): the system's settings are read again,
/// with the host's over them.
pub(crate) fn host_environment_changed(surface: &Surface) {
    update(surface, appearance());
}

/// Builds the next [`Environment`] for `surface` from `appearance` and the
/// current system state (before host overrides).
fn build_environment(surface: &Surface, appearance: Appearance) -> Environment {
    let mut env: Environment = surface.environment.get();
    // An embedding app's appearance stands in for the system's.
    let system = if surface.host_dark.get().unwrap_or(appearance.dark) {
        ColorScheme::Dark
    } else {
        ColorScheme::Light
    };
    // The core resolves the appearance the app set over it.
    env.color_scheme = if surface.appearance_set.get() {
        system
    } else {
        surface.appearance.get().resolve(system)
    };
    env.accent_color = SYSTEM
        .with(|s| s.borrow().portal_accent.flatten())
        .map(|accent| AdaptiveColor::new(accent, accent));
    env.locale = LOCALE.with(|l| *l);
    env.locale_settings = locale_settings();
    env.font_scale = appearance.font_scale;
    env.font_weight_offset = 0;
    env.reduce_motion = appearance.reduce_motion;
    env.rtl = appearance.rtl;
    env.screen_reader = appearance.screen_reader;
    env.pixel_ratio = crate::window::primary(surface)
        .map_or_else(|| pixel_ratio(&surface.root), |(_, ratio)| ratio);
    env.os_version = OS_VERSION.with(|v| *v);
    env.safe_area = Edges::default();
    env.keyboard_height = px(0.0);
    env.lifecycle = lifecycle(surface);
    env
}

/// Applies `host` overrides to `next` and returns `Some(next)` only when the
/// resolved environment differs from `current`, preventing redundant
/// `set_environment` round trips when a watcher resolves to unchanged values.
fn resolved_environment_change(
    current: Environment,
    mut next: Environment,
    host: nsh_core::platform::HostEnvironment,
) -> Option<Environment> {
    host.apply(&mut next);
    (next != current).then_some(next)
}

/// Writes `appearance` and the surface's own values into its environment
/// when anything changed.
fn update(surface: &Surface, appearance: Appearance) {
    let current = surface.environment.get();
    let next = build_environment(surface, appearance);
    let Some(env) = resolved_environment_change(current, next, surface.host_environment.get())
    else {
        return;
    };
    let old_ratio = current.pixel_ratio;
    surface.set_environment(env);
    // Images decoded for the old scale (a Wayland fractional scale arrives
    // after the first frame) decode again at the new one.
    if env.pixel_ratio != old_ratio {
        crate::image::rescaled(surface);
    }
}

/// Whether the surface shows in dark: the app's appearance, else the
/// system's as the engine was last told.
pub(crate) fn dark(surface: &Surface) -> bool {
    let system = surface.environment.get().color_scheme;
    surface.appearance.get().resolve(system) == ColorScheme::Dark
}

/// The surface's environment or the app's appearance changed (from the
/// system, the app or a test): GTK's theme and the root's background follow
/// the scheme shown.
pub(crate) fn environment_applied(surface: &Surface) {
    let dark = dark(surface);
    let root = &surface.root;
    // The main window's content: a `colorScheme` it fixes, else the app's.
    let (add, remove) = if crate::window::main_dark(surface) {
        ("nsh-dark", "nsh-light")
    } else {
        ("nsh-light", "nsh-dark")
    };
    root.remove_css_class(remove);
    root.add_css_class(add);
    // The app's windows of its own follow it.
    crate::window::schemes_applied(surface);
    if let Some((start, end)) = crate::chrome::window_controls(surface) {
        let dark = crate::window::main_dark(surface);
        crate::window::controls_scheme(&start, dark);
        crate::window::controls_scheme(&end, dark);
    }
    // The menu bar's menus are outside the root.
    if let Some(slot) = crate::chrome::menu_bar_slot(surface) {
        slot.remove_css_class(remove);
        slot.add_css_class(add);
    }
    // GTK's settings wait for `finish_watch_environment`, which applies them
    // once it has installed the style sheets: setting the interface color
    // scheme reloads the theme (~7 ms), which held the engine's start, as
    // `run_app` sizes its hidden main window before it loads the app.
    if !SYSTEM.with(|s| s.borrow().installed) {
        return;
    }
    let Some(settings) = gtk::Settings::default() else {
        return;
    };
    if settings.is_gtk_application_prefer_dark_theme() != dark {
        settings.set_gtk_application_prefer_dark_theme(dark);
    }
    // GTK 4.20+ themes follow this one rather than the above. Setting it
    // makes GTK stop following the portal, which this module does itself.
    // With no settings portal GTK starts at `unsupported`, never leaves it,
    // and draws the light theme unless it prefers dark: writing `light` there
    // only reloads the same theme CSS (~7 ms on the main thread before an
    // app's first frame). `default` is still written over: GTK would follow
    // a portal's later answer, which an app that fixes its scheme does not.
    let want = if dark { "dark" } else { "light" };
    let light_already = !dark && !settings.is_gtk_application_prefer_dark_theme();
    if interface_scheme(&settings)
        .is_some_and(|scheme| scheme != want && !(light_already && scheme == "unsupported"))
        && let Some(pspec) = settings.find_property(INTERFACE_SCHEME)
        && let Some(class) = glib::EnumClass::with_type(pspec.value_type())
        && let Some(value) = class.to_value_by_nick(want)
    {
        settings.set_property_from_value(INTERFACE_SCHEME, &value);
    }
}

/// Attaches [`UNCOMPOSITED_CSS`] only while `display` lacks a compositor, and
/// removes it if compositing starts later.
fn sync_composited(display: &gdk::Display) {
    // Overlays show beyond their windows only with a compositor.
    for surface in Surface::all() {
        crate::popup::sync(&surface);
    }
    let want = !display.is_composited();
    let toggle = SYSTEM.with(|s| {
        let mut s = s.borrow_mut();
        let provider = s.uncomposited_style.clone()?;
        if want == s.uncomposited_active {
            return None;
        }
        s.uncomposited_active = want;
        Some(provider)
    });
    if let Some(provider) = toggle {
        if want {
            gtk::style_context_add_provider_for_display(display, &provider, STYLE_PRIORITY + 1);
        } else {
            gtk::style_context_remove_provider_for_display(display, &provider);
        }
    }
}

/// GTK's `gtk-interface-color-scheme` (GTK 4.20+) as its nick: "default",
/// "dark", "light".
fn interface_scheme(settings: &gtk::Settings) -> Option<String> {
    settings.find_property(INTERFACE_SCHEME)?;
    let value = settings.property_value(INTERFACE_SCHEME);
    glib::EnumValue::from_value(&value).map(|(_, v)| v.nick().to_owned())
}

/// Tells the engine the window size and scale the app sees (`windowSize()`,
/// `pixelRatio()`, the size classes): its primary window's
/// ([`crate::window::primary`]), as the user resizes it, else the
/// surface's (an embedded view, or a host whose app shows no window). The
/// host's own window never shows under the desktop window model: reporting
/// it would lay the app out for a window nobody sees.
pub(crate) fn window_environment(surface: &Surface) {
    let (size, ratio) = crate::window::primary(surface)
        .unwrap_or_else(|| (surface.root.state().frame.size, pixel_ratio(&surface.root)));
    let mut env = surface.environment.get();
    if env.window == size && env.pixel_ratio == ratio {
        return;
    }
    let rescaled = env.pixel_ratio != ratio;
    env.window = size;
    env.pixel_ratio = ratio;
    // Only the size and scale: the appearance stays as it was applied,
    // which a live resize would otherwise apply again on every step.
    surface.environment.set(env);
    surface.control(|c| c.set_environment(env));
    if rescaled {
        crate::image::rescaled(surface);
    }
}

/// Device pixels per point of `root`'s window.
pub(crate) fn pixel_ratio(root: &NshView) -> f32 {
    root.native()
        .and_then(|n| n.surface())
        .map_or(root.scale_factor() as f64, |s| s.scale()) as f32
}

/// `gtk-xft-dpi` (1024ths of a dpi; -1 when unset) over GTK's 96 dpi.
fn font_scale(xft_dpi: i32) -> f32 {
    if xft_dpi <= 0 {
        1.0
    } else {
        xft_dpi as f32 / 1024.0 / 96.0
    }
}

/// The user's locale: the first POSIX locale variable set that applies to
/// formats (`var`), else the first of GLib's language names that is a
/// locale; `en-US` when neither is (`C`, `POSIX`).
fn user_locale(
    var: impl Fn(&str) -> Option<String>,
    language_names: impl FnOnce() -> Vec<String>,
) -> Locale {
    const VARS: [&str; 5] = ["LC_ALL", "LC_TIME", "LC_NUMERIC", "LC_MESSAGES", "LANG"];
    // As POSIX has it, the first variable set decides, even when it is `C`.
    if let Some(value) = VARS.iter().find_map(|v| var(v).filter(|s| !s.is_empty())) {
        return Locale::parse(&value).unwrap_or_default();
    }
    language_names()
        .iter()
        .find_map(|name| Locale::parse(name))
        .unwrap_or_default()
}

/// The regional preferences of the POSIX locales: `LC_TIME`'s region's
/// times and weeks, `LC_MEASUREMENT`'s units (each the first set of
/// `LC_ALL`, its own and `LANG`), `locale`'s where none is set. Its
/// languages and time zone are [`locale_settings`]'s to set.
fn posix_regional(var: impl Fn(&str) -> Option<String>, locale: Locale) -> LocaleSettings {
    let of = |category: &str| {
        ["LC_ALL", category, "LANG"]
            .iter()
            .find_map(|v| var(v).filter(|s| !s.is_empty()))
            .map_or_else(
                || LocaleSettings::of(locale),
                |name| LocaleSettings::parse(&name),
            )
    };
    let units = of("LC_MEASUREMENT");
    let mut regional = of("LC_TIME");
    regional.measurement_system = units.measurement_system;
    regional.temperature_unit = units.temperature_unit;
    regional
}

/// The user's locale settings now (`localeSettings()`): the preferred
/// languages, the time zone, and the POSIX locales' regional preferences,
/// with GNOME's time format (`24h`, `12h`) over the hour cycle where they
/// disagree.
fn locale_settings() -> LocaleSettings {
    let mut preferences = REGIONAL.with(|r| *r);
    preferences.languages = LANGUAGES.with(|l| *l);
    preferences.time_zone = time_zone();
    let format = SYSTEM.with(|s| {
        let s = s.borrow();
        s.interface.as_ref().map(|i| i.string("clock-format"))
    });
    let twelve = match format.as_deref() {
        Some("12h") => true,
        Some("24h") => false,
        _ => return preferences,
    };
    if preferences.hour_cycle.twelve_hour() != twelve {
        preferences.hour_cycle = if twelve {
            HourCycle::H12
        } else {
            HourCycle::H23
        };
    }
    preferences
}

/// Follows GNOME's time format (Settings > System > Date & Time), where
/// its schema is installed (looking it up first: `gio::Settings` aborts on
/// a schema it does not find).
fn watch_clock_format() {
    const SCHEMA: &str = "org.gnome.desktop.interface";
    let installed = gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(SCHEMA, true))
        .is_some_and(|schema| schema.has_key("clock-format"));
    if !installed {
        return;
    }
    let before = locale_settings().hour_cycle;
    let interface = gio::Settings::new(SCHEMA);
    interface.connect_changed(Some("clock-format"), |_, _| system_changed());
    SYSTEM.with(|s| s.borrow_mut().interface = Some(interface));
    if locale_settings().hour_cycle != before {
        system_changed();
    }
}

/// Major and minor version of a kernel release (`6.9.3-arch1-1`).
fn parse_version(release: &str) -> (u16, u16) {
    let mut parts = release
        .trim()
        .split(|c: char| !c.is_ascii_digit())
        .map(|p| p.parse::<u16>().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// Follows the portal's `color-scheme` (0: no preference, 1: dark, 2:
/// light) and `accent-color`.
fn watch_portal() {
    gio::DBusProxy::for_bus(
        gio::BusType::Session,
        gio::DBusProxyFlags::DO_NOT_LOAD_PROPERTIES,
        None,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
        gio::Cancellable::NONE,
        |proxy| {
            let proxy = match proxy {
                Ok(proxy) => proxy,
                Err(err) => return log::debug!("no settings portal: {err}"),
            };
            proxy.connect_g_signal(|_, _, signal, params| {
                if signal == "SettingChanged"
                    && let Some((namespace, key, value)) =
                        params.get::<(String, String, glib::Variant)>()
                    && namespace == "org.freedesktop.appearance"
                {
                    match key.as_str() {
                        "color-scheme" => portal_scheme(&value, false),
                        "accent-color" => portal_accent(&value, false),
                        _ => {}
                    }
                }
            });
            proxy.call(
                "ReadOne",
                Some(&("org.freedesktop.appearance", "color-scheme").to_variant()),
                gio::DBusCallFlags::NONE,
                1000,
                gio::Cancellable::NONE,
                |result| match result {
                    Ok(reply) => {
                        if let Some((value,)) = reply.get::<(glib::Variant,)>() {
                            portal_scheme(&value, true);
                        }
                    }
                    Err(err) => log::debug!("settings portal: no color-scheme: {err}"),
                },
            );
            proxy.call(
                "ReadOne",
                Some(&("org.freedesktop.appearance", "accent-color").to_variant()),
                gio::DBusCallFlags::NONE,
                1000,
                gio::Cancellable::NONE,
                |result| match result {
                    Ok(reply) => {
                        if let Some((value,)) = reply.get::<(glib::Variant,)>() {
                            portal_accent(&value, true);
                        }
                    }
                    Err(err) => log::debug!("settings portal: no accent-color: {err}"),
                },
            );
            SYSTEM.with(|s| s.borrow_mut().proxies.push(proxy));
        },
    );
}

/// The time zone (`localeSettings()`'s): the process's own (the zone `TZ` names),
/// else the system's.
fn time_zone() -> TimeZone {
    TimeZone::posix(std::env::var("TZ").ok().as_deref(), || {
        SYSTEM
            .with(|s| s.borrow().time_zone)
            .or_else(|| {
                std::fs::read_link("/etc/localtime")
                    .ok()
                    .and_then(|target| TimeZone::parse(&target.to_string_lossy()))
            })
            .or_else(|| {
                std::fs::read_to_string("/etc/timezone")
                    .ok()
                    .and_then(|name| TimeZone::parse(name.trim()))
            })
    })
}

/// Follows the system's time zone as `timedated` keeps it: a change of the
/// setting (the system's settings, `timedatectl`) comes as a change of its
/// `Timezone` property. Without a system bus or `timedated` (a container,
/// a CI's virtual display) the zone comes from `/etc` alone.
fn watch_time_zone() {
    gio::DBusProxy::for_bus(
        gio::BusType::System,
        gio::DBusProxyFlags::NONE,
        None,
        "org.freedesktop.timedate1",
        "/org/freedesktop/timedate1",
        "org.freedesktop.timedate1",
        gio::Cancellable::NONE,
        |proxy| {
            let proxy = match proxy {
                Ok(proxy) => proxy,
                Err(err) => return log::debug!("no timedated: {err}"),
            };
            timedated_zone(&proxy);
            proxy.connect_g_properties_changed(|proxy, _, _| timedated_zone(proxy));
            SYSTEM.with(|s| s.borrow_mut().proxies.push(proxy));
        },
    );
}

/// Follows the system's sleeps as `logind` reports them: `PrepareForSleep`
/// comes with `true` before a sleep and with `false` once the system woke
/// ([`woke`]).
fn watch_sleep() {
    gio::DBusProxy::for_bus(
        gio::BusType::System,
        gio::DBusProxyFlags::DO_NOT_LOAD_PROPERTIES,
        None,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
        gio::Cancellable::NONE,
        |proxy| {
            let proxy = match proxy {
                Ok(proxy) => proxy,
                Err(err) => return log::debug!("no logind: {err}"),
            };
            proxy.connect_g_signal(|_, _, signal, params| {
                if signal == "PrepareForSleep" && params.get::<(bool,)>() == Some((false,)) {
                    woke();
                }
            });
            SYSTEM.with(|s| s.borrow_mut().proxies.push(proxy));
        },
    );
}

/// `timedated`'s `Timezone` as the proxy has it now: every surface follows a
/// change only when the effective time zone actually changed.
fn timedated_zone(proxy: &gio::DBusProxy) {
    let zone = proxy
        .cached_property("Timezone")
        .and_then(|value| value.get::<String>())
        .and_then(|name| TimeZone::parse(&name));
    let before = time_zone();
    let stored_changed = SYSTEM.with(|s| {
        let mut s = s.borrow_mut();
        std::mem::replace(&mut s.time_zone, zone) != zone
    });
    if stored_changed && time_zone() != before {
        system_changed();
    }
}

/// Updates `portal_dark` from a portal `color-scheme` reply and returns
/// whether the effective system dark state changed.
///
/// `initial` is true for the one-shot `ReadOne` reply so a deferred initial
/// read never clobbers a value already delivered by `SettingChanged` (or a
/// test's `simulate_system_scheme`).
fn apply_portal_dark(
    initial_dark: bool,
    portal_dark: &mut Option<bool>,
    dark: bool,
    initial: bool,
) -> bool {
    if initial && portal_dark.is_some() {
        return false;
    }
    let was = portal_dark.unwrap_or(initial_dark);
    *portal_dark = Some(dark);
    was != dark
}

/// The portal's `color-scheme` value (a `u`, possibly boxed in a `v`).
fn portal_scheme(value: &glib::Variant, initial: bool) {
    let value = if value.is_type(glib::VariantTy::VARIANT) {
        value.as_variant().unwrap_or_else(|| value.clone())
    } else {
        value.clone()
    };
    let Some(scheme) = value.get::<u32>() else {
        return;
    };
    // No preference (0) is light, as GTK has it.
    let dark = scheme == 1;
    let changed = SYSTEM.with(|s| {
        let mut s = s.borrow_mut();
        let initial_dark = s.initial_dark;
        apply_portal_dark(initial_dark, &mut s.portal_dark, dark, initial)
    });
    if changed {
        system_changed();
        crate::tray::scheme_changed();
    }
}

/// The color of a portal `accent-color` value: red, green and blue in
/// `0.0..=1.0` (`(ddd)`, possibly boxed in a `v`); a channel out of that
/// range means the user chose none, as the portal's documentation has it.
fn accent_color(value: &glib::Variant) -> Option<Color> {
    let value = if value.is_type(glib::VariantTy::VARIANT) {
        value.as_variant().unwrap_or_else(|| value.clone())
    } else {
        value.clone()
    };
    let (r, g, b) = value.get::<(f64, f64, f64)>()?;
    let channel = |c: f64| (0.0..=1.0).contains(&c).then(|| (c * 255.0).round() as u8);
    Some(Color::rgba(channel(r)?, channel(g)?, channel(b)?, 255))
}

/// Takes a portal `accent-color` value. `initial` is true for the one-shot
/// `ReadOne` reply, which never replaces what `SettingChanged` delivered.
fn portal_accent(value: &glib::Variant, initial: bool) {
    let accent = accent_color(value);
    let changed = SYSTEM.with(|s| {
        let mut s = s.borrow_mut();
        if initial && s.portal_accent.is_some() {
            return false;
        }
        s.portal_accent.replace(accent) != Some(accent)
    });
    if changed {
        system_changed();
    }
}

/// Follows AT-SPI's `ScreenReaderEnabled` (Orca and the like set it).
fn watch_screen_reader() {
    gio::DBusProxy::for_bus(
        gio::BusType::Session,
        gio::DBusProxyFlags::NONE,
        None,
        "org.a11y.Bus",
        "/org/a11y/bus",
        "org.a11y.Status",
        gio::Cancellable::NONE,
        |proxy| {
            let proxy = match proxy {
                Ok(proxy) => proxy,
                Err(err) => return log::debug!("no accessibility bus: {err}"),
            };
            proxy.connect_g_properties_changed(|proxy, _, _| screen_reader(proxy));
            screen_reader(&proxy);
            SYSTEM.with(|s| s.borrow_mut().proxies.push(proxy));
        },
    );
}

fn screen_reader(proxy: &gio::DBusProxy) {
    let on = proxy
        .cached_property("ScreenReaderEnabled")
        .and_then(|v| v.get::<bool>())
        .unwrap_or(false);
    let changed = SYSTEM.with(|s| std::mem::replace(&mut s.borrow_mut().screen_reader, on) != on);
    if changed {
        system_changed();
    }
}

/// A command not addressed to a kind of view.
pub(crate) fn command(surface: &Rc<Surface>, id: NodeId, command: &Command) {
    match command {
        Command::Dialog(dialog) => show_dialog(surface, dialog),
        Command::CloseDialog(dialog) => close_dialog(surface, *dialog),
        // In the window the user is in: a screen reader reads that one.
        Command::Announce(text) => crate::access::announce(&crate::window::key_root(surface), text),
        Command::PerfMonitor(true) => surface.enable_fps(),
        Command::PerfMonitor(false) => surface.disable_fps(),
        Command::Desktop(command) => crate::chrome::command(surface, command),
        Command::SetClipboard(text) => {
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(text);
            }
        }
        Command::SetClipboardItem(item) => match &item.html {
            Some(html) => set_clipboard_html(&item.text, html),
            None => {
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_text(&item.text);
                }
            }
        },
        Command::ReadClipboard { id, has_only } => read_clipboard(surface, *id, *has_only),
        Command::SetClipboardImage(uri) => set_clipboard_image(uri),
        Command::ReadClipboardImage { id, has_only } => {
            read_clipboard_image(surface, *id, *has_only)
        }
        Command::ReadClipboardFiles { id } => read_clipboard_files(surface, *id),
        Command::PickImages { id, request } => pick_images(surface, *id, *request),
        Command::PickFiles { id, request } => {
            crate::file_requests::pick_files(surface, *id, request);
        }
        Command::OpenUrl { id, url } => open_url(surface, *id, url),
        Command::FileRequest { id, request } => {
            crate::file_requests::request(surface, *id, request)
        }
        Command::RenderCanvas {
            id,
            drawing,
            width,
            height,
            scale,
            format,
        } => crate::canvas::render_offscreen(
            surface,
            *id,
            drawing.clone(),
            (*width, *height),
            *scale,
            *format,
        ),
        Command::Audio(command) => surface.control(|c| {
            let base = surface.asset_base.borrow().clone();
            crate::audio::command(&surface.audio, c, command, base.as_ref())
        }),
        Command::Notification(command) => surface.control(|c| {
            let base = surface.asset_base.borrow().clone();
            crate::notifications::command(c, surface, command, base.as_ref());
        }),
        Command::MediaSession(command) => {
            surface.control(|c| crate::media_session::command(c, surface, command));
        }
        Command::Back => crate::navigation::default_back(surface, id),
        Command::Tokens(tokens) => {
            set_menu_tokens(tokens);
            surface
                .nav
                .borrow_mut()
                .set_background(surface, tokens.color("background").unwrap_or_default());
        }
        Command::ExitApp => {
            // Closing destroys the window, whose handler stops the surface:
            // not while the surface is applying this batch.
            if let Some(window) = surface.root.root().and_downcast::<gtk::Window>() {
                glib::idle_add_local_once(move || window.close());
            }
        }
        // The status bar is a phone's; layout animations arrive as mount
        // items.
        Command::StatusBar(_)
        | Command::SetStatusBar(_)
        | Command::LayoutAnimation(_)
        | Command::CancelPress
        // The app's address: this platform keeps none.
        | Command::SetAppUrl(_)
        | Command::PushAppUrl(_) => {}
        other => nsh_core::platform::warn_unsupported("linux", &other),
    }
}

/// The app's design tokens changed: the menus take their colors. One
/// style sheet serves every surface of the process, in the colors of the
/// last app to set them (an app's surfaces share its tokens).
fn set_menu_tokens(tokens: &nsh_core::element::Tokens) {
    let css = crate::menu_style::css(tokens);
    SYSTEM.with(|s| {
        if let Some(provider) = &s.borrow().menu_style {
            provider.load_from_string(&css);
        }
    });
}

/// The batch is applied: overlays stay over views mounted on the root.
pub(crate) fn end_batch(surface: &Surface) {
    let root = &surface.root;
    let Some(last) = root.last_child() else {
        return;
    };
    SYSTEM.with(|s| {
        let s = s.borrow();
        if s.overlays.iter().any(|o| o.widget == last) {
            return;
        }
        for overlay in s.overlays.iter().filter(|o| &o.root == root) {
            overlay.widget.insert_before(root, gtk::Widget::NONE);
        }
    });
}

/// The surface is `width` × `height`: overlays follow.
pub(crate) fn surface_resized(surface: &Surface, width: f32, height: f32) {
    root_resized(&surface.root, width, height);
}

/// Root view `root` (the surface's or a window's) is `width` ×
/// `height`: the overlays in it follow.
pub(crate) fn root_resized(root: &NshView, width: f32, height: f32) {
    SYSTEM.with(|s| {
        for overlay in s.borrow().overlays.iter().filter(|o| &o.root == root) {
            place(overlay, width, height);
        }
    });
}

/// The app stopped: its dialogs go too.
pub(crate) fn clear(surface: &Surface) {
    // Those in its windows of its own too (still open: they close after).
    let mut roots = vec![surface.root.clone()];
    roots.extend(crate::window::roots(surface).into_iter().map(|(_, r)| r));
    let removed: Vec<Overlay> = SYSTEM.with(|s| {
        let mut s = s.borrow_mut();
        let (removed, kept) = std::mem::take(&mut s.overlays)
            .into_iter()
            .partition(|o| roots.contains(&o.root));
        s.overlays = kept;
        removed
    });
    for overlay in removed {
        overlay.root.remove_native(&overlay.widget);
    }
}

fn place(overlay: &Overlay, width: f32, height: f32) {
    match &overlay.kind {
        OverlayKind::Dialog {
            sized, max, gutter, ..
        } => {
            sized.set_width_request((width - gutter).min(*max).max(0.0) as i32);
            overlay.root.set_native(
                &overlay.widget,
                Bounds {
                    origin: Point {
                        x: Points(0.0),
                        y: Points(0.0),
                    },
                    size: Size {
                        width: Points(width),
                        height: Points(height),
                    },
                },
            );
        }
    }
}

/// Hosts `widget` over the views of root view `root` (a window's) and
/// fades it in (at once with `reduce_motion`).
fn add_overlay(root: &NshView, widget: gtk::Widget, kind: OverlayKind, reduce_motion: bool) {
    widget.add_css_class("nsh-overlay");
    let overlay = Overlay {
        root: root.clone(),
        widget: widget.clone(),
        kind,
    };
    let size = root.state().frame.size;
    place(&overlay, size.width.0, size.height.0);
    SYSTEM.with(|s| s.borrow_mut().overlays.push(overlay));
    widget.set_opacity(0.0);
    fade(
        &widget,
        1.0,
        if reduce_motion { 0.0 } else { FADE_IN },
        || {},
    );
}

/// Fades `widget` out and removes it.
fn remove_overlay(widget: &gtk::Widget) {
    let found = SYSTEM.with(|s| {
        let mut s = s.borrow_mut();
        let i = s.overlays.iter().position(|o| &o.widget == widget)?;
        Some(s.overlays.remove(i))
    });
    let Some(overlay) = found else { return };
    // No more input while it fades.
    widget.set_can_target(false);
    let root = overlay.root;
    let w = widget.clone();
    fade(widget, 0.0, FADE_OUT, move || root.remove_native(&w));
}

/// Animates `widget`'s opacity to `to` over `ms` on its frame clock, then
/// calls `done`.
fn fade(widget: &gtk::Widget, to: f64, ms: f64, done: impl FnOnce() + 'static) {
    if ms <= 0.0 || !widget.is_mapped() {
        widget.set_opacity(to);
        return done();
    }
    let from = widget.opacity();
    let start = Cell::new(None::<i64>);
    let done = Cell::new(Some(done));
    widget.add_tick_callback(move |widget, clock| {
        let now = clock.frame_time();
        let t0 = start.get().unwrap_or(now);
        start.set(Some(t0));
        let t = ((now - t0) as f64 / 1000.0 / ms).min(1.0);
        // Ease out.
        let eased = 1.0 - (1.0 - t) * (1.0 - t);
        widget.set_opacity(from + (to - from) * eased);
        if t < 1.0 {
            return glib::ControlFlow::Continue;
        }
        if let Some(done) = done.take() {
            done();
        }
        glib::ControlFlow::Break
    });
}

/// Reports one dialog's answer, once, and closes it.
struct DialogAnswer {
    id: u32,
    surface: Weak<Surface>,
    backdrop: gtk::Widget,
    answered: Cell<bool>,
    /// What had the keyboard focus before the dialog took it.
    previous_focus: glib::WeakRef<gtk::Widget>,
}

impl DialogAnswer {
    fn answer(&self, index: i32) {
        if self.answered.replace(true) {
            return;
        }
        self.take_down();
        let Some(surface) = self.surface.upgrade() else {
            return;
        };
        surface.event(
            ROOT_ID,
            EventKind::Dialog,
            EventPayload::Map(vec![
                ("id", PayloadValue::Number(self.id as f64)),
                ("index", PayloadValue::Number(index as f64)),
            ]),
        );
    }

    /// Takes the dialog off the window.
    fn take_down(&self) {
        DIALOGS.with(|dialogs| {
            if let Ok(mut dialogs) = dialogs.try_borrow_mut() {
                dialogs.retain(|d| !std::ptr::eq(&**d, self));
            }
        });
        // The focus goes back where it was (as desktop dialogs do), not to
        // whatever GTK picks once the focused button goes.
        crate::key_focus::give_back(&self.backdrop, self.previous_focus.upgrade());
        remove_overlay(&self.backdrop);
    }
}

/// Whether `widget` is in an alert or action sheet, which gives the focus
/// back as it closes.
pub(crate) fn in_dialog(widget: &gtk::Widget) -> bool {
    DIALOGS.with(|dialogs| {
        dialogs
            .try_borrow()
            .is_ok_and(|dialogs| dialogs.iter().any(|d| widget.is_ancestor(&d.backdrop)))
    })
}

/// Takes back the dialog [`show_dialog`] showed as `id`
/// (`Command::CloseDialog`), reporting nothing: the core answered it.
fn close_dialog(surface: &Rc<Surface>, id: u32) {
    let shown = DIALOGS.with(|dialogs| {
        let mut dialogs = dialogs.borrow_mut();
        let at = dialogs
            .iter()
            .position(|d| d.id == id && std::ptr::eq(d.surface.as_ptr(), Rc::as_ptr(surface)))?;
        Some(dialogs.remove(at))
    });
    if let Some(shown) = shown
        && !shown.answered.replace(true)
    {
        shown.take_down();
    }
}

/// A dialog's card: a rounded box.
fn dialog_card(sheet: bool) -> gtk::Box {
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(if sheet { 0 } else { 6 })
        .css_classes(["nsh-dialog-card"])
        .accessible_role(gtk::AccessibleRole::AlertDialog)
        .build();
    if sheet {
        card.add_css_class("sheet");
    }
    card
}

/// A dialog's title or message.
fn dialog_label(text: &str, class: &str, sheet: bool) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        // Wrapped labels ask for their whole text's width otherwise; the
        // card's width request sets the width.
        .max_width_chars(1)
        .xalign(if sheet { 0.5 } else { 0.0 })
        .justify(if sheet {
            gtk::Justification::Center
        } else {
            gtk::Justification::Left
        })
        .css_classes([class])
        .build();
    if sheet {
        label.set_margin_top(8);
        label.set_margin_start(12);
        label.set_margin_end(12);
    }
    label
}

/// The alerts and action sheets shown over `root`, oldest first: they stay
/// over the app's modals ([`crate::navigation`] raises them with those).
pub(crate) fn overlays_on(root: &NshView) -> Vec<gtk::Widget> {
    SYSTEM.with(|system| {
        system
            .borrow()
            .overlays
            .iter()
            .filter(|o| &o.root == root)
            .map(|o| o.widget.clone())
            .collect()
    })
}

/// Native dialog controls own input over this NSH subtree until dismissal.
pub(crate) fn blocks_activation(view: &NshView) -> bool {
    SYSTEM.with(|system| {
        system.try_borrow().map_or(true, |system| {
            system.overlays.iter().any(|overlay| {
                matches!(overlay.kind, OverlayKind::Dialog { .. })
                    && (view == &overlay.root || view.is_ancestor(&overlay.root))
            })
        })
    })
}

/// Shows `dialog` over the surface: a card in the middle (an alert, the
/// window behind it not dimmed) or at the bottom (an action sheet, over a
/// dimmed backdrop). Answers the
/// button's index; -1 when dismissed (a click outside or Escape, when
/// cancelable); Escape presses the cancel button when there is one.
fn show_dialog(surface: &Rc<Surface>, dialog: &AlertDialogRequest) {
    let backdrop = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .css_classes(["nsh-dialog-backdrop"])
        .build();
    if dialog.sheet {
        backdrop.add_css_class("sheet");
    }
    let previous_focus = glib::WeakRef::new();
    // Shown in the window the user is in.
    let host = crate::window::key_root(surface);
    previous_focus.set(host.root().and_then(|r| r.focus()).as_ref());
    let answer = Rc::new(DialogAnswer {
        id: dialog.id,
        surface: Rc::downgrade(surface),
        backdrop: backdrop.clone().upcast(),
        answered: Cell::new(false),
        previous_focus,
    });
    DIALOGS.with(|dialogs| dialogs.borrow_mut().push(answer.clone()));
    // `AlertDialog` always brings the app's actions (it rejects none): no
    // label of NSH's own.
    let buttons = &dialog.buttons[..];
    let cancel = buttons
        .iter()
        .position(|b| b.style == DialogButtonStyle::Cancel);
    // The buttons in focus order, for keeping the focus inside.
    let order: Rc<RefCell<Vec<gtk::Button>>> = Rc::default();
    let make_button = |index: usize| {
        let b = &buttons[index];
        let button = gtk::Button::builder()
            .label(&b.text)
            .css_classes(["nsh-dialog-button"])
            .build();
        match b.style {
            DialogButtonStyle::Default => {}
            DialogButtonStyle::Cancel => button.add_css_class("cancel"),
            DialogButtonStyle::Destructive => button.add_css_class("destructive"),
        }
        let answer = answer.clone();
        button.connect_clicked(move |_| answer.answer(index as i32));
        order.borrow_mut().push(button.clone());
        button
    };

    let (sized, max, gutter, focus): (gtk::Widget, f32, f32, Option<gtk::Button>);
    if dialog.sheet {
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .vexpand(true)
            .valign(gtk::Align::End)
            .halign(gtk::Align::Center)
            .margin_bottom(8)
            .build();
        let options = dialog_card(true);
        if let Some(title) = &dialog.title {
            options.append(&dialog_label(title, "nsh-dialog-title", true));
        }
        if let Some(message) = &dialog.message {
            options.append(&dialog_label(message, "nsh-dialog-message", true));
        }
        if dialog.title.is_some() || dialog.message.is_some() {
            options.append(&gtk::Separator::builder().margin_top(8).build());
        }
        let mut first = None;
        for index in (0..buttons.len()).filter(|i| Some(*i) != cancel) {
            let button = make_button(index);
            first.get_or_insert_with(|| button.clone());
            options.append(&button);
        }
        if options.first_child().is_some() {
            column.append(&options);
        }
        if let Some(cancel) = cancel {
            let card = dialog_card(true);
            let button = make_button(cancel);
            first.get_or_insert_with(|| button.clone());
            card.append(&button);
            column.append(&card);
        }
        backdrop.append(&column);
        (sized, max, gutter, focus) = (column.upcast(), 420.0, 16.0, first);
    } else {
        let card = dialog_card(false);
        card.set_vexpand(true);
        card.set_valign(gtk::Align::Center);
        card.set_halign(gtk::Align::Center);
        if let Some(title) = &dialog.title {
            card.append(&dialog_label(title, "nsh-dialog-title", false));
        }
        if let Some(message) = &dialog.message {
            card.append(&dialog_label(message, "nsh-dialog-message", false));
        }
        // Up to three buttons in a row at the end, more in a column.
        let row = buttons.len() <= 3;
        let actions = gtk::Box::builder()
            .orientation(if row {
                gtk::Orientation::Horizontal
            } else {
                gtk::Orientation::Vertical
            })
            .spacing(8)
            .halign(if row {
                gtk::Align::End
            } else {
                gtk::Align::Fill
            })
            .margin_top(14)
            .build();
        // The last regular button is the default action (Enter).
        let default = (0..buttons.len())
            .rev()
            .find(|i| buttons[*i].style == DialogButtonStyle::Default);
        let mut focused = None;
        for index in 0..buttons.len() {
            let button = make_button(index);
            if Some(index) == default {
                button.add_css_class("default");
                focused = Some(button.clone());
            }
            actions.append(&button);
        }
        let focused = focused.or_else(|| actions.first_child().and_downcast());
        card.append(&actions);
        backdrop.append(&card);
        (sized, max, gutter, focus) = (card.upcast(), 340.0, 32.0, focused);
    }

    // A click outside the cards.
    let click = gtk::GestureClick::new();
    let cancelable = dialog.cancelable;
    {
        let answer = answer.clone();
        click.connect_released(move |gesture, _, x, y| {
            let Some(backdrop) = gesture.widget() else {
                return;
            };
            let outside = backdrop
                .pick(x, y, gtk::PickFlags::DEFAULT)
                .is_none_or(|w| w == backdrop || w.parent().as_ref() == Some(&backdrop));
            if cancelable && outside {
                answer.answer(-1);
            }
        });
    }
    backdrop.add_controller(click);
    let keys = gtk::EventControllerKey::new();
    {
        let answer = answer.clone();
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            // The dialog is modal: Tab and the arrows move between its
            // buttons, wrapping around, never to the views behind it.
            let step = match key {
                gdk::Key::Tab | gdk::Key::KP_Tab
                    if modifiers.contains(gdk::ModifierType::SHIFT_MASK) =>
                {
                    Some(-1)
                }
                gdk::Key::Tab | gdk::Key::KP_Tab | gdk::Key::Right | gdk::Key::Down => Some(1),
                gdk::Key::ISO_Left_Tab | gdk::Key::Left | gdk::Key::Up => Some(-1),
                _ => None,
            };
            if let Some(step) = step {
                let order = order.borrow();
                let n = order.len() as isize;
                if n > 0 {
                    let at = order
                        .iter()
                        .position(|b| b.has_focus())
                        .map_or(-1, |i| i as isize);
                    let next = if at < 0 && step < 0 {
                        n - 1
                    } else {
                        (at + step).rem_euclid(n)
                    };
                    order[next as usize].grab_focus();
                }
                return glib::Propagation::Stop;
            }
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            match cancel {
                Some(cancel) => answer.answer(cancel as i32),
                None if cancelable => answer.answer(-1),
                None => {}
            }
            glib::Propagation::Stop
        });
    }
    backdrop.add_controller(keys);

    add_overlay(
        &host,
        backdrop.upcast(),
        OverlayKind::Dialog {
            sized,
            max,
            gutter,
            dismiss: cancelable.then(|| answer.clone()),
        },
        surface.environment.get().reduce_motion,
    );
    if let Some(focus) = focus {
        focus.grab_focus();
    }
}

/// Answers the newest dialog on `surface` as a user does: presses its
/// button titled `button`, or closes it without one (`None`; only a dialog
/// that can be closed so).
#[cfg(feature = "dev")]
pub(crate) fn answer_dialog(surface: &Surface, button: Option<&str>) -> Result<(), String> {
    // The newest dialog of the surface: the main window's, or one of the
    // app's own windows' (a dialog is shown in the window the user is in,
    // `show_dialog`).
    let mut roots = vec![surface.root.clone()];
    roots.extend(crate::window::roots(surface).into_iter().map(|(_, r)| r));
    let (widget, dismiss) = SYSTEM
        .with(|s| {
            s.borrow()
                .overlays
                .iter()
                .rev()
                .find_map(|o| match &o.kind {
                    OverlayKind::Dialog { dismiss, .. }
                        if roots.contains(&o.root) && o.widget.can_target() =>
                    {
                        Some((o.widget.clone(), dismiss.clone()))
                    }
                    _ => None,
                })
        })
        .ok_or("no dialog is shown")?;
    let Some(text) = button else {
        let dismiss = dismiss.ok_or("the dialog can only be answered with a button")?;
        dismiss.answer(-1);
        return Ok(());
    };
    let found = descendants(&widget).find_map(|w| {
        let button = w.downcast::<gtk::Button>().ok()?;
        (button.label().as_deref() == Some(text)).then_some(button)
    });
    let button = found.ok_or_else(|| format!("the dialog has no button {text:?}"))?;
    button.emit_clicked();
    Ok(())
}

/// `widget` and every widget inside it, depth first.
#[cfg(feature = "dev")]
fn descendants(widget: &gtk::Widget) -> impl Iterator<Item = gtk::Widget> {
    let mut stack = vec![widget.clone()];
    std::iter::from_fn(move || {
        let w = stack.pop()?;
        let mut child = w.last_child();
        while let Some(c) = child {
            child = c.prev_sibling();
            stack.push(c);
        }
        Some(w)
    })
}

/// `Clipboard.readText` / `hasText`: answers read `id` with whether the
/// clipboard holds text and, unless `has_only`, the text.
/// Opens `url` with the app the desktop has for its scheme
/// (`GtkUriLauncher`: the desktop portal in a sandbox, `GAppInfo`
/// otherwise), parented to the surface's window, and reports whether it
/// did ([`EventKind::OpenUrl`]).
fn open_url(surface: &Rc<Surface>, id: u32, url: &str) {
    let window = crate::window::key_window(surface);
    let surface = Rc::downgrade(surface);
    gtk::UriLauncher::new(url).launch(window.as_ref(), gio::Cancellable::NONE, move |result| {
        if let Err(err) = &result {
            log::debug!("linux: opening a URL failed: {err}");
        }
        if let Some(surface) = surface.upgrade() {
            surface.event(
                ROOT_ID,
                EventKind::OpenUrl,
                EventPayload::Map(vec![
                    ("id", PayloadValue::Number(id as f64)),
                    ("opened", PayloadValue::Bool(result.is_ok())),
                ]),
            );
        }
    });
}

fn read_clipboard(surface: &Rc<Surface>, id: u32, has_only: bool) {
    let answer = move |surface: &Surface, has: bool, text: Option<String>| {
        let mut fields = vec![
            ("id", PayloadValue::Number(id as f64)),
            ("has", PayloadValue::Bool(has)),
        ];
        if let Some(text) = text {
            fields.push(("text", PayloadValue::Str(text)));
        }
        surface.event(ROOT_ID, EventKind::Clipboard, EventPayload::Map(fields));
    };
    let Some(display) = gdk::Display::default() else {
        return answer(surface, false, None);
    };
    let clipboard = display.clipboard();
    // Text on offer as a type (this app's own) or a format GDK reads as one.
    let has = clipboard
        .formats()
        .union_deserialize_types()
        .contains_type(glib::Type::STRING);
    if has_only || !has {
        return answer(surface, has, None);
    }
    let surface = Rc::downgrade(surface);
    glib::spawn_future_local(async move {
        let text = match clipboard.read_text_future().await {
            Ok(text) => text.map(String::from),
            Err(err) => {
                log::debug!("linux: clipboard read failed: {err}");
                None
            }
        };
        if let Some(surface) = surface.upgrade() {
            answer(&surface, text.is_some(), text);
        }
    });
}

/// `Clipboard.write`: `text` and `html` offered together, the HTML as
/// `text/html` and the text in GDK's text formats.
pub(crate) fn set_clipboard_html(text: &str, html: &str) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let providers = [
        gdk::ContentProvider::for_bytes("text/html", &glib::Bytes::from(html.as_bytes())),
        gdk::ContentProvider::for_value(&glib::Value::from(text)),
    ];
    let provider = gdk::ContentProvider::new_union(&providers);
    if let Err(err) = display.clipboard().set_content(Some(&provider)) {
        log::warn!("Clipboard.write: {err}");
    }
}

/// `Clipboard.writeImage`: the image of a `data:` URI as a GDK texture,
/// which GDK offers in the formats it encodes (PNG, TIFF, ...).
fn set_clipboard_image(uri: &str) {
    let Some((_, bytes)) = clipboard::decode_data_uri(uri) else {
        log::warn!("Clipboard.writeImage: not a base64 data: URI");
        return;
    };
    match gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)) {
        Ok(texture) => {
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_texture(&texture);
            }
        }
        Err(err) => log::warn!("Clipboard.writeImage: {err}"),
    }
}

/// `Clipboard.readImage` / `hasImage`: the clipboard's image as a GDK
/// texture (whatever format the app offering it put), answered as PNG.
fn read_clipboard_image(surface: &Rc<Surface>, id: u32, has_only: bool) {
    let answer = move |surface: &Surface, payload| {
        surface.event(ROOT_ID, EventKind::Clipboard, payload);
    };
    let Some(display) = gdk::Display::default() else {
        return answer(surface, clipboard::image_answer(id, false, None));
    };
    let board = display.clipboard();
    let has = board
        .formats()
        .union_deserialize_types()
        .contains_type(gdk::Texture::static_type());
    if has_only || !has {
        return answer(surface, clipboard::image_answer(id, has, None));
    }
    let surface = Rc::downgrade(surface);
    glib::spawn_future_local(async move {
        let png = match board.read_texture_future().await {
            Ok(texture) => texture.map(|t| t.save_to_png_bytes()),
            Err(err) => {
                log::debug!("linux: clipboard image read failed: {err}");
                None
            }
        };
        let image = png.as_deref().and_then(clipboard::Image::sniff);
        if let Some(surface) = surface.upgrade() {
            answer(&surface, clipboard::image_answer(id, true, image));
        }
    });
}

/// What `board` holds, read as the user pastes into an input (`onPaste`):
/// its text, its image (as PNG) and its local files' `file:` URIs. GTK
/// reads a clipboard asynchronously: `done` gets it once read.
pub(crate) fn read_pasted(
    board: gdk::Clipboard,
    done: impl FnOnce(nsh_core::PasteEvent) + 'static,
) {
    let types = board.formats().union_deserialize_types();
    let has_html = board.formats().contain_mime_type("text/html");
    let (has_image, has_files) = (
        types.contains_type(gdk::Texture::static_type()),
        types.contains_type(gdk::FileList::static_type()),
    );
    glib::spawn_future_local(async move {
        let text = board.read_text_future().await.ok().flatten();
        let mut paste = nsh_core::PasteEvent::new(text.map(|t| t.to_string()).unwrap_or_default());
        if has_html {
            paste.html = read_html(&board).await.unwrap_or_default();
        }
        // The listed files this app cannot open for reading: with an image
        // on the clipboard too, the image is theirs (a sandboxed app copies
        // a picture as its own file and the picture's data).
        let mut unreadable = Vec::new();
        if has_files
            && let Ok(value) = board
                .read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT)
                .await
            && let Ok(list) = value.get::<gdk::FileList>()
        {
            for file in list.files() {
                let Some(path) = file.path().filter(|path| path.is_absolute()) else {
                    continue;
                };
                if has_image && !prefer_file_url(&path) {
                    unreadable.push(file.uri().to_string());
                } else {
                    paste.uris.push(file.uri().to_string());
                }
            }
        }
        // A file list's icon is no image of the user's: the image is read
        // with no file list, or in place of the files that cannot be read.
        if has_image
            && (paste.uris.is_empty() || !unreadable.is_empty())
            && let Ok(Some(texture)) = board.read_texture_future().await
        {
            paste.files.push(nsh_core::PastedFile::image(
                texture.save_to_png_bytes().to_vec(),
            ));
        } else {
            // No image to stand in for them: the files are reported as they are.
            paste.uris.extend(unreadable);
        }
        done(paste);
    });
}

/// Whether a pasted file is reported as its URL rather than giving way to
/// the clipboard's image: a directory or a special file always, a regular
/// file when this process can open it for reading. Nothing is read.
fn prefer_file_url(path: &std::path::Path) -> bool {
    match path.metadata() {
        Ok(metadata) if !metadata.is_file() => true,
        _ => std::fs::File::open(path).is_ok(),
    }
}

/// The clipboard's `text/html`: UTF-8 (with or without a byte order mark), or
/// UTF-16 with a byte order mark as Firefox writes it.
async fn read_html(board: &gdk::Clipboard) -> Option<String> {
    let (stream, _) = board
        .read_future(&["text/html"], glib::Priority::DEFAULT)
        .await
        .ok()?;
    let out = gio::MemoryOutputStream::new_resizable();
    out.splice_future(
        &stream,
        gio::OutputStreamSpliceFlags::CLOSE_SOURCE | gio::OutputStreamSpliceFlags::CLOSE_TARGET,
        glib::Priority::DEFAULT,
    )
    .await
    .ok()?;
    let bytes = out.steal_as_bytes();
    Some(decode_html(&bytes))
}

/// Clipboard HTML bytes as text.
fn decode_html(bytes: &[u8]) -> String {
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn utf16(bytes: &[u8], word: fn([u8; 2]) -> u16) -> String {
    let words: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| word(*c)).collect();
    String::from_utf16_lossy(&words)
}

/// `Picker.pickImages`: GTK's file dialog (the portal's where there is
/// one), filtered to the image formats the request takes. The files are
/// read as they are, on a thread of their own (no scaling or conversion
/// here: `nsh_core::picker::read_files`).
fn pick_images(surface: &Rc<Surface>, id: u32, request: nsh_core::picker::PickRequest) {
    let mut control = None;
    surface.control(|c| control = Some(c.clone()));
    let Some(control) = control else { return };
    let filter = gtk::FileFilter::new();
    for extension in nsh_core::picker::dialog_extensions(&request) {
        filter.add_suffix(extension);
    }
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder().modal(true).build();
    dialog.set_filters(Some(&filters));
    dialog.set_default_filter(Some(&filter));
    // Over the window the user is in.
    let window = crate::window::key_window(surface);
    let read = move |paths: Vec<std::path::PathBuf>| {
        std::thread::spawn(move || {
            let files = nsh_core::picker::read_files(&paths, &request);
            control.dispatch_event(ROOT_ID, EventKind::Pick, EventPayload::Picked { id, files });
        });
    };
    if request.multiple() {
        dialog.open_multiple(window.as_ref(), gio::Cancellable::NONE, move |result| {
            let paths = result
                .map(|list| {
                    (0..list.n_items())
                        .filter_map(|i| list.item(i).and_downcast::<gio::File>())
                        .filter_map(|file| file.path())
                        .collect()
                })
                .unwrap_or_default();
            read(paths);
        });
    } else {
        dialog.open(window.as_ref(), gio::Cancellable::NONE, move |result| {
            read(
                result
                    .ok()
                    .and_then(|file| file.path())
                    .into_iter()
                    .collect(),
            );
        });
    }
}

/// `Clipboard.readFiles`: the `file:` URIs of a file list on the clipboard
/// (files copied in a file manager).
fn read_clipboard_files(surface: &Rc<Surface>, id: u32) {
    let answer = move |surface: &Surface, files: &[String]| {
        surface.event(
            ROOT_ID,
            EventKind::Clipboard,
            clipboard::files_answer(id, files),
        );
    };
    let Some(display) = gdk::Display::default() else {
        return answer(surface, &[]);
    };
    let board = display.clipboard();
    if !board
        .formats()
        .union_deserialize_types()
        .contains_type(gdk::FileList::static_type())
    {
        return answer(surface, &[]);
    }
    let surface = Rc::downgrade(surface);
    glib::spawn_future_local(async move {
        let files = match board
            .read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT)
            .await
        {
            Ok(value) => value
                .get::<gdk::FileList>()
                .map(|list| {
                    list.files()
                        .into_iter()
                        .filter(|file| file.path().is_some_and(|path| path.is_absolute()))
                        .map(|file| file.uri().to_string())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
            Err(err) => {
                log::debug!("linux: clipboard files read failed: {err}");
                Vec::new()
            }
        };
        if let Some(surface) = surface.upgrade() {
            answer(&surface, &files);
        }
    });
}

/// `MountItem::Appearance`: the app forces light or dark (or follows the
/// system again). The environment, GTK's theme (hosted widgets, dialogs)
/// and the root's background follow.
pub(crate) fn set_appearance(surface: &Rc<Surface>, appearance: nsh_core::platform::Appearance) {
    let first = !surface.appearance_set.replace(true);
    let changed = surface.appearance.replace(appearance) != appearance;
    if changed || first {
        update(surface, self::appearance());
    }
    if changed {
        // What the backend draws follows it, though the system's stayed.
        surface.nav.borrow().refresh_background(surface);
        environment_applied(surface);
    }
}

/// Tests: `surface` follows the app's state ([`lifecycle_changed`]), as
/// [`watch_environment`] makes it without installing the system watchers.
#[cfg(test)]
pub(crate) fn follow_lifecycle_for_test(surface: &Rc<Surface>) {
    SYSTEM.with(|s| s.borrow_mut().surfaces.push(Rc::downgrade(surface)));
}

/// Tests: the system's color scheme is now dark (or light), as the
/// portal would say.
#[cfg(feature = "dev")]
pub(crate) fn simulate_system_scheme(dark: bool) {
    SYSTEM.with(|s| s.borrow_mut().portal_dark = Some(dark));
    system_changed();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ending_session_puts_the_app_in_the_background() {
        assert_eq!(lifecycle_of(true, false, || true), Lifecycle::Active);
        assert_eq!(lifecycle_of(true, false, || false), Lifecycle::Inactive);
        assert_eq!(lifecycle_of(false, false, || true), Lifecycle::Background);
        assert_eq!(lifecycle_of(true, true, || true), Lifecycle::Background);
        assert_eq!(lifecycle_of(true, true, || false), Lifecycle::Background);
    }

    #[test]
    fn activation_query_fails_closed_during_overlay_mutation() {
        crate::gtk_test::run(|| {
            let surface = crate::gtk_test::surface();
            assert!(!blocks_activation(&surface.root));
            SYSTEM.with(|system| {
                let _borrow = system.borrow_mut();
                assert!(blocks_activation(&surface.root));
            });
            assert!(!blocks_activation(&surface.root));
        });
    }

    #[test]
    fn a_pasted_file_is_kept_as_its_url_when_it_can_be_opened() {
        let dir = std::env::temp_dir().join(format!("nsh-paste-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let readable = dir.join("notes.txt");
        std::fs::write(&readable, b"notes").unwrap();
        assert!(prefer_file_url(&readable));
        assert!(prefer_file_url(&dir), "a directory keeps its URL");
        assert!(!prefer_file_url(&dir.join("gone.jpg")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let denied = dir.join("denied.jpg");
            std::fs::write(&denied, b"jpeg").unwrap();
            std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000)).unwrap();
            // Root opens it whatever its mode.
            if std::fs::File::open(&denied).is_err() {
                assert!(!prefer_file_url(&denied));
            }
            std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Pastes a clipboard holding `files` and a 1×1 image: its URIs and how
    /// many images it reports. `None` without a display.
    fn paste_files_and_image(files: Vec<std::path::PathBuf>) -> Option<(Vec<String>, usize)> {
        crate::gtk_test::run(move || {
            let board = gdk::Display::default().expect("a display").clipboard();
            let image = gdk::MemoryTexture::new(
                1,
                1,
                gdk::MemoryFormat::R8g8b8a8,
                &glib::Bytes::from(&[0u8, 0, 0, 255]),
                4,
            );
            let list = gdk::FileList::from_array(
                &files.iter().map(gio::File::for_path).collect::<Vec<_>>(),
            );
            let provider = gdk::ContentProvider::new_union(&[
                gdk::ContentProvider::for_value(&list.to_value()),
                gdk::ContentProvider::for_value(&image.upcast::<gdk::Texture>().to_value()),
            ]);
            board
                .set_content(Some(&provider))
                .expect("the clipboard takes it");
            let read = Rc::new(RefCell::new(None));
            read_pasted(board, {
                let read = read.clone();
                move |paste| *read.borrow_mut() = Some((paste.uris, paste.files.len()))
            });
            let context = glib::MainContext::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while read.borrow().is_none() && std::time::Instant::now() < deadline {
                context.iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            read.take().expect("the paste is read")
        })
    }

    #[test]
    fn an_image_stands_in_for_pasted_files_that_cannot_be_opened() {
        let dir = std::env::temp_dir().join(format!("nsh-paste-image-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let readable = dir.join("notes.txt");
        std::fs::write(&readable, b"notes").unwrap();
        let gone = dir.join("photo.jpg");
        let uri = |path: &std::path::Path| gio::File::for_path(path).uri().to_string();
        // A file this app cannot open, beside the image's data: the image,
        // and the file that can be opened stays.
        if let Some((uris, images)) = paste_files_and_image(vec![gone.clone(), readable.clone()]) {
            assert_eq!(uris, [uri(&readable)]);
            assert_eq!(images, 1);
        }
        // Files that can all be opened: the files alone, as before (a file
        // list's icon is no image of the user's).
        if let Some((uris, images)) = paste_files_and_image(vec![readable.clone()]) {
            assert_eq!(uris, [uri(&readable)]);
            assert_eq!(images, 0);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Clipboard HTML is the markup, whichever encoding the app that copied
    /// it wrote: a byte order mark names the encoding and is not content.
    #[test]
    fn clipboard_html_is_decoded_without_its_byte_order_mark() {
        let utf16le =
            |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let utf16be =
            |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_be_bytes).collect() };
        let html = "<p>é中😀</p>";

        assert_eq!(decode_html(html.as_bytes()), html);
        assert_eq!(decode_html(b""), "");
        assert_eq!(
            decode_html(&[&[0xEF, 0xBB, 0xBF], html.as_bytes()].concat()),
            html
        );
        assert_eq!(
            decode_html(&[&[0xFF, 0xFE], &utf16le(html)[..]].concat()),
            html
        );
        assert_eq!(
            decode_html(&[&[0xFE, 0xFF], &utf16be(html)[..]].concat()),
            html
        );
    }

    #[test]
    fn kernel_versions() {
        assert_eq!(parse_version("7.2.5-3-omarchy\n"), (7, 2));
        assert_eq!(parse_version("6.8.0-45-generic"), (6, 8));
        assert_eq!(parse_version("5.15"), (5, 15));
        assert_eq!(parse_version(""), (0, 0));
    }

    #[test]
    fn locales() {
        let vars = |set: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                set.iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        let none = || vec!["C".to_owned()];
        let tag = |l: Locale| l.as_str().to_owned();
        assert_eq!(
            tag(user_locale(vars(&[("LANG", "de_DE.UTF-8")]), none)),
            "de-DE"
        );
        // Formats win over the language of messages.
        assert_eq!(
            tag(user_locale(
                vars(&[("LANG", "en_US.UTF-8"), ("LC_TIME", "zh_CN.UTF-8")]),
                none
            )),
            "zh-CN"
        );
        assert_eq!(
            tag(user_locale(
                vars(&[("LC_ALL", "pt_BR"), ("LANG", "en_US")]),
                none
            )),
            "pt-BR"
        );
        // `C` is no locale; empty variables are unset.
        assert_eq!(
            tag(user_locale(
                vars(&[("LC_ALL", "C.UTF-8"), ("LANG", "fr_FR")]),
                none
            )),
            "en-US"
        );
        assert_eq!(
            tag(user_locale(
                vars(&[("LC_ALL", ""), ("LANG", "fr_FR")]),
                none
            )),
            "fr-FR"
        );
        // Nothing set: GLib's names (`LANGUAGE`).
        assert_eq!(
            tag(user_locale(vars(&[]), || vec![
                "ja_JP.UTF-8".to_owned(),
                "ja".to_owned(),
                "C".to_owned()
            ])),
            "ja-JP"
        );
        assert_eq!(tag(user_locale(vars(&[]), none)), "en-US");
    }

    #[test]
    fn regional_preferences_follow_the_posix_locales() {
        let vars = |set: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                set.iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        let us = Locale::default();
        let regional = posix_regional(vars(&[("LANG", "de_DE.UTF-8")]), us);
        assert_eq!(regional.hour_cycle, HourCycle::H23);
        // Times and weeks are `LC_TIME`'s, units `LC_MEASUREMENT`'s.
        let mixed = posix_regional(
            vars(&[
                ("LANG", "en_US.UTF-8"),
                ("LC_TIME", "en_GB.UTF-8"),
                ("LC_MEASUREMENT", "de_DE.UTF-8"),
            ]),
            us,
        );
        assert_eq!(mixed.hour_cycle, HourCycle::H23);
        assert_eq!(mixed.first_day_of_week, nsh_engine::Weekday::Monday);
        assert_eq!(
            mixed.measurement_system,
            nsh_engine::MeasurementSystem::Metric
        );
        assert_eq!(
            posix_regional(vars(&[("LC_ALL", "en_US"), ("LC_TIME", "de_DE")]), us),
            LocaleSettings::default()
        );
        // Nothing set: the locale's.
        assert_eq!(posix_regional(vars(&[]), us), LocaleSettings::default());
    }

    #[test]
    fn font_scales() {
        assert_eq!(font_scale(-1), 1.0);
        assert_eq!(font_scale(96 * 1024), 1.0);
        assert_eq!(font_scale(120 * 1024), 1.25);
    }

    #[test]
    fn uncomposited_stylesheet_parses_and_scopes_to_nsh_surfaces() {
        assert!(UNCOMPOSITED_CSS.contains("window.nsh-window.csd, window.nsh-window.solid-csd"));
        assert!(
            UNCOMPOSITED_CSS
                .contains(".nsh-light popover > contents, .nsh-dark popover > contents")
        );
        assert!(UNCOMPOSITED_CSS.contains("tooltip, tooltip.background, tooltip.csd"));
        crate::gtk_test::run(|| {
            let provider = gtk::CssProvider::new();
            let errors = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let seen = errors.clone();
            provider.connect_parsing_error(move |_, section, error| {
                seen.borrow_mut()
                    .push(format!("{}: {error}", section.to_str()));
            });
            provider.load_from_string(UNCOMPOSITED_CSS);
            assert!(errors.borrow().is_empty(), "{:?}", errors.borrow());
        });
    }

    /// A theme in the user's `gtk.css` gives every window a ground, which
    /// would fill a transparent one outside what the app draws.
    #[test]
    fn a_user_theme_leaves_a_transparent_window_clear() {
        crate::gtk_test::run(|| {
            install();
            let ground = |transparent: bool| {
                let window = gtk::Window::new();
                window.set_decorated(false);
                window.set_default_size(40, 40);
                if transparent {
                    window.add_css_class("nsh-transparent");
                }
                window.present();
                assert!(crate::gtk_test::wait_until(|| window.width() > 0));
                let pixels = crate::gtk_test::pixels(&window);
                window.destroy();
                pixels.iter().any(|p| *p != [0; 4])
            };
            let _theme = crate::gtk_test::UserTheme::new(
                "window, .background { background-color: #ff0000; }",
            );
            assert!(ground(false), "the theme applies");
            assert!(!ground(true), "a transparent window has no ground");
        });
    }

    #[test]
    fn unchanged_environment_is_deduplicated() {
        let base = Environment::default();
        let host = nsh_core::platform::HostEnvironment::default();
        assert_eq!(resolved_environment_change(base, base, host), None);

        // Host override masks an underlying system locale change: still unchanged.
        let host_override = nsh_core::platform::HostEnvironment {
            locale: Locale::parse("ja-JP"),
            font_scale: Some(1.25),
            font_weight_offset: None,
            ui_scale: None,
        };
        let mut current = base;
        host_override.apply(&mut current);
        let mut next = base;
        next.locale = Locale::parse("de-DE").unwrap();
        next.font_scale = 1.5;
        assert_eq!(
            resolved_environment_change(current, next, host_override),
            None
        );

        // An actual effective change passes through.
        let mut dark = base;
        dark.color_scheme = ColorScheme::Dark;
        assert_eq!(resolved_environment_change(base, dark, host), Some(dark));

        let mut reader = base;
        reader.screen_reader = true;
        assert_eq!(
            resolved_environment_change(base, reader, host),
            Some(reader)
        );
    }

    #[test]
    fn portal_scheme_skips_redundant_and_stale_initial_replies() {
        // Initial ReadOne matching GTK's initial_dark emits no change.
        let mut portal_dark = None;
        assert!(!apply_portal_dark(false, &mut portal_dark, false, true));
        assert_eq!(portal_dark, Some(false));

        // Initial ReadOne differing from GTK's initial_dark emits a change.
        let mut portal_dark = None;
        assert!(apply_portal_dark(false, &mut portal_dark, true, true));
        assert_eq!(portal_dark, Some(true));

        // Stale initial ReadOne arriving after a live/simulated scheme never clobbers it.
        let mut portal_dark = Some(true);
        assert!(!apply_portal_dark(false, &mut portal_dark, false, true));
        assert_eq!(portal_dark, Some(true));

        // Live SettingChanged with same value emits no change; flipped value emits a change.
        assert!(!apply_portal_dark(false, &mut portal_dark, true, false));
        assert!(apply_portal_dark(false, &mut portal_dark, false, false));
        assert_eq!(portal_dark, Some(false));
    }

    #[test]
    fn a_portal_accent_is_its_color_and_out_of_range_is_none() {
        let accent = (0.2078_f64, 0.5176_f64, 0.8941_f64).to_variant();
        assert_eq!(accent_color(&accent), Some(Color::rgba(53, 132, 228, 255)));
        // `ReadOne` boxes it in a variant.
        assert_eq!(
            accent_color(&glib::Variant::from_variant(&accent)),
            Some(Color::rgba(53, 132, 228, 255))
        );
        // No accent chosen.
        assert_eq!(
            accent_color(&(-1.0_f64, -1.0_f64, -1.0_f64).to_variant()),
            None
        );
        // Not a color.
        assert_eq!(accent_color(&1_u32.to_variant()), None);
    }
}
