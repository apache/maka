//! Surface-wide commands and the environment: dialogs, the clipboard,
//! exiting; the system's settings followed into
//! [`Environment`].
//!
//! Dialogs are drawn inside the surface, as items the root view
//! hosts over the app's views ([`Hosted`]), rather than as separate
//! windows (`MessageBox`, `TaskDialog`): they stay with the surface when it
//! is embedded in another app's window, never run a modal message loop of
//! their own (the engine and animations keep going), and look the same in
//! every host. They follow Windows 11's content dialogs: a rounded card
//! over a dimmed backdrop, the text above a footer of buttons, the default
//! action in the accent color. The root keeps them after its other hosted
//! items ([`end_batch`]), so nothing mounted later covers them.
//!
//! The environment follows, re-read on every `WM_SETTINGCHANGE` (and
//! theme, color and DWM colorization changes, [`settings_changed`]):
//! - the color scheme, whatever appearance the app forces over it
//!   (`nsh.json` `"appearance"`, `setColorScheme`; [`set_appearance`]: the
//!   core resolves it, and [`dark`] does for what this backend draws):
//!   `AppsUseLightTheme` (Settings > Personalization > Colors), live;
//! - the locale (`Intl`'s default): the user's regional format
//!   (`GetUserDefaultLocaleName`), what number and date formats follow on
//!   Windows. POSIX variables (`LANG`, `LC_*`) are not looked at: Windows
//!   programs do not, and shells like Git Bash set `LANG` regardless of
//!   the user's settings;
//! - the locale settings (`localeSettings()`): the preferred languages, the
//!   user's display languages, most preferred first
//!   (`GetUserPreferredUILanguages`: Settings > Time & language > Language
//!   & region), the locale alone when it lists none; the regional
//!   preferences, the regional format's time format, first day of the
//!   week and measurement system (`GetLocaleInfoEx`, with the user's
//!   changes to the format), over the region's; Windows has no temperature
//!   unit setting: the region's; the time zone, below;
//! - the font scale: Settings > Accessibility > Text size
//!   (`TextScaleFactor`, 100 to 225 percent);
//! - the accent color (`accentColor()`): Settings > Personalization >
//!   Colors > Accent color, the `AccentPalette`'s shades Windows 11's own
//!   accent buttons use on light and dark backgrounds, live
//!   (`WM_SETTINGCHANGE`, `WM_DWMCOLORIZATIONCOLORCHANGED`);
//! - reduce motion: Settings > Accessibility > Visual effects > Animation
//!   effects off (`SPI_GETCLIENTAREAANIMATION`);
//! - right to left: the reading direction of the UI language (what the
//!   shell's own layout follows);
//! - the screen reader: `SPI_GETSCREENREADER` (Narrator, NVDA and JAWS set
//!   it);
//! - keyboard cues: Settings > Accessibility > Keyboard > Underline access
//!   keys (`SPI_GETKEYBOARDCUES`): on, the keyboard focus shows whatever
//!   moved it; off, none shows until a key is typed;
//! - the pixel ratio: the window's DPI over 96;
//! - the OS version: `RtlGetVersion`'s major and minor version (10.0 on
//!   Windows 10 and 11 alike: Windows 11 kept the version number);
//! - the app's state, followed on `WM_ACTIVATEAPP` and the window's
//!   `WM_WINDOWPOSCHANGED` ([`app_activated`], [`lifecycle_changed`]); an
//!   embedded surface hears its root window's, whose procedure is
//!   subclassed to pass them on (`window::observe_root`): background while
//!   the window (an embedded surface's root window) is minimized or hidden,
//!   active while the app is the active one (its windows get
//!   `WM_ACTIVATEAPP`; before the first, the foreground window is the
//!   process's), inactive otherwise; background too while the user cannot
//!   see it: the session locked or without a display, the display off, the
//!   window on another virtual desktop ([`crate::presence`], followed from
//!   the system's notifications), and from the moment the session may end
//!   (signing out, shutting down: [`crate::session`]);
//! - the wake count (`wakeCount()`): one more on every
//!   `WM_POWERBROADCAST` with `PBT_APMRESUMEAUTOMATIC` ([`woke`]), which
//!   top-level windows get on every resume (an embedded surface's root
//!   window passes it on);
//! - the network (`network()`): Windows' active internet connection profile
//!   and cost (`Windows.Networking.Connectivity.NetworkInformation`,
//!   [`crate::network`]), live;
//! - the time zone (`localeSettings()`'s): the zone of the system's setting
//!   (`GetDynamicTimeZoneInformation`, its Windows key name) by its IANA
//!   name, which the ICU Windows ships knows
//!   (`ucal_getTimeZoneIDForWindowsID`, loaded when first needed: `UTC`
//!   without it); re-read on `WM_TIMECHANGE` too, which a change of the
//!   zone sends.
//!
//! Safe area and keyboard height are zero: desktop windows have neither.
//!
//! The surface's scheme in turn drives the title bar (dark or light, DWM's
//! immersive dark mode) and the root's background (white / neutral-950,
//! the default theme's), as the root view has none of its own.
//!
//! The status bar has no desktop equivalent. The clipboard is Win32's
//! (`CF_UNICODETEXT`); reads are synchronous, so `Clipboard.readText` is
//! answered at once.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use nsh_core::{
    AlertDialogRequest, Bounds, Color, Command, DialogButtonStyle, DialogInput, EventKind,
    EventPayload, NodeId, PayloadValue, Points, ROOT_ID, dialog_default_button,
    element::AdaptiveColor,
    geometry::px,
    platform::{Appearance, clipboard},
    text_edit::pasted,
};
use nsh_engine::{
    ColorScheme, Edges, Environment, HourCycle, Languages, Lifecycle, Locale, LocaleSettings,
    MeasurementSystem, TimeZone, Weekday,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Globalization::{
            GetLocaleInfoEx, GetUserDefaultLocaleName, GetUserDefaultUILanguage,
            GetUserPreferredUILanguages, LCIDToLocaleName, LOCALE_IFIRSTDAYOFWEEK, LOCALE_IMEASURE,
            LOCALE_IREADINGLAYOUT, LOCALE_SSHORTDATE, LOCALE_STIMEFORMAT, MUI_LANGUAGE_NAME,
        },
        Graphics::{
            Direct2D::{
                Common::D2D1_COMPOSITE_MODE_SOURCE_OVER, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_ROUNDED_RECT, ID2D1CommandList,
            },
            DirectWrite::{
                DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
                DWRITE_LINE_METRICS, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                DWRITE_READING_DIRECTION_LEFT_TO_RIGHT, DWRITE_READING_DIRECTION_RIGHT_TO_LEFT,
                DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteTextLayout,
            },
            Gdi::{ANSI_CHARSET, ClientToScreen},
        },
        System::{
            LibraryLoader::{
                GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
            },
            Registry::{
                HKEY, HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RegGetValueW,
            },
            SystemInformation::OSVERSIONINFOW,
            Threading::GetCurrentProcessId,
            Time::{
                DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation, TIME_ZONE_ID_INVALID,
            },
        },
        UI::{
            Controls::RichEdit::{
                CFM_CHARSET, CFM_COLOR, CFM_FACE, CFM_LCID, CFM_SIZE, CFM_WEIGHT, EM_CANREDO,
                EM_REDO, PFA_LEFT, PFM_ALIGNMENT, PFM_LINESPACING, PFM_RTLPARA,
                TXTBIT_CHARFORMATCHANGE, TXTBIT_CLIENTRECTCHANGE, TXTBIT_D2DDWRITE,
                TXTBIT_DISABLEDRAG, TXTBIT_EXTENTCHANGE, TXTBIT_HIDESELECTION,
                TXTBIT_PARAFORMATCHANGE, TXTBIT_RICHTEXT, TXTBIT_SCROLLBARCHANGE,
            },
            Input::Ime::{CPS_CANCEL, CPS_COMPLETE, ISC_SHOWUICOMPOSITIONWINDOW, NOTIFY_IME_INDEX},
            Shell::{SetCurrentProcessExplicitAppUserModelID, ShellExecuteW},
            WindowsAndMessaging::{
                DefWindowProcW, GA_ROOT, GetAncestor, GetForegroundWindow,
                GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW,
                SPI_GETCLIENTAREAANIMATION, SPI_GETKEYBOARDCUES, SPI_GETSCREENREADER,
                SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
                SystemParametersInfoW, WM_CLEAR, WM_CLOSE, WM_IME_COMPOSITION,
                WM_IME_ENDCOMPOSITION, WM_IME_SETCONTEXT, WM_IME_STARTCOMPOSITION,
                WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
            },
        },
    },
    core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, s, w},
};
use windows_numerics::{Matrix3x2, Vector2};

use crate::{
    geom::{Mat4, rect},
    input::{Cursor, KeyEvent, PointerKind},
    render::{DrawCx, rect_f},
    richedit::{self, Editor, LineMetrics, Props},
    surface::{Next, Surface},
    view::{Hosted, ItemPointer, NshView},
};

/// Fades of overlays, in seconds.
const FADE_IN: f64 = 0.167;
const FADE_OUT: f64 = 0.12;

/// Virtual keys a dialog answers.
const VK_BACK: u16 = 0x08;
const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;
const VK_ESCAPE: u16 = 0x1B;
const VK_SPACE: u16 = 0x20;
const VK_END: u16 = 0x23;
const VK_HOME: u16 = 0x24;
const VK_LEFT: u16 = 0x25;
const VK_UP: u16 = 0x26;
const VK_RIGHT: u16 = 0x27;
const VK_DOWN: u16 = 0x28;
const VK_INSERT: u16 = 0x2D;
const VK_DELETE: u16 = 0x2E;
const VK_APPS: u16 = 0x5D;
const VK_F10: u16 = 0x79;

/// RichEdit messages and scroll flags used by [`DialogField`].
#[cfg(feature = "dev")]
const EM_SETSEL: u32 = 0x00B1;
const EM_REPLACESEL: u32 = 0x00C2;
const EM_CANUNDO: u32 = 0x00C6;
const EM_UNDO: u32 = 0x00C7;
const EM_EMPTYUNDOBUFFER: u32 = 0x00CD;
const ES_AUTOHSCROLL: u32 = 0x0080;
const MK_LBUTTON: usize = 0x0001;
const MK_SHIFT: usize = 0x0004;
const MK_CONTROL: usize = 0x0008;
const DIALOG_FIELD_BITS: u32 =
    TXTBIT_D2DDWRITE | TXTBIT_RICHTEXT | TXTBIT_HIDESELECTION | TXTBIT_DISABLEDRAG;

thread_local! {
    /// The system appearance a test switched to (`nsh test --target`).
    static SIMULATED: Cell<Option<bool>> = const { Cell::new(None) };
    /// The dialogs of this thread's surfaces.
    static OVERLAYS: RefCell<Vec<Overlay>> = const { RefCell::new(Vec::new()) };
    /// The accent colors of the system's palette (light and dark).
    static ACCENT: Cell<Option<(Color, Color)>> = const { Cell::new(None) };
    /// Numbers overlays, to find them again from deferred calls.
    static NEXT_SERIAL: Cell<u64> = const { Cell::new(1) };
    /// Whether this thread's windows are the active app's, from the last
    /// `WM_ACTIVATEAPP` (sent per thread); unknown before the first.
    static ACTIVE: Cell<Option<bool>> = const { Cell::new(None) };
}

// ---------------------------------------------------------------------------
// The environment

/// What the system's settings say.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Settings {
    dark: bool,
    font_scale: f32,
    reduce_motion: bool,
    rtl: bool,
    screen_reader: bool,
    keyboard_cues: Option<bool>,
    locale: Locale,
    /// All but the time zone, which [`update`] reads ([`time_zone`]).
    locale_settings: LocaleSettings,
}

/// Makes the system look dark (or light) from now on (`nsh test
/// --target`'s color scheme).
#[cfg(feature = "dev")]
pub(crate) fn simulate_system_scheme(dark: bool) {
    SIMULATED.with(|s| s.set(Some(dark)));
}

/// True when the system's apps use the dark theme (Settings >
/// Personalization > Colors).
pub(crate) fn system_dark() -> bool {
    if let Some(dark) = SIMULATED.with(Cell::get) {
        return dark;
    }
    reg_dword(
        HKEY_CURRENT_USER,
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
        w!("AppsUseLightTheme"),
    ) == Some(0)
}

/// True when the taskbar is dark (Settings > Personalization > Colors,
/// "Windows mode"), which the tray's template icons are painted for.
pub(crate) fn taskbar_dark() -> bool {
    reg_dword(
        HKEY_CURRENT_USER,
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
        w!("SystemUsesLightTheme"),
    ) != Some(1)
}

/// True when the surface draws in its dark appearance: the app's, else the
/// system's. The environment is kept current by this module, so drawing
/// never reads the registry.
pub(crate) fn dark(surface: &Surface) -> bool {
    let system = surface.environment.get().color_scheme;
    surface.appearance.get().resolve(system) == ColorScheme::Dark
}

/// The color behind the app's views (the default theme's background).
pub(crate) fn window_background(surface: &Surface) -> Color {
    if surface.transparent() {
        Color::TRANSPARENT
    } else if dark(surface) {
        Color(0x0a0a_0aff)
    } else {
        Color(0xffff_ffff)
    }
}

/// Reads the environment and keeps it current (the window calls
/// [`settings_changed`] when the system's settings change).
pub(crate) fn watch_environment(surface: &Rc<Surface>) {
    crate::network::watch(surface);
    refresh_accent();
    update(surface, settings());
    environment_applied(surface);
}

/// The device's network connection changed (`network()`): every surface on
/// this thread updates its environment.
pub(crate) fn network_changed() {
    apply_network(crate::network::current());
}

/// Applies `network` to every live surface on this UI thread.
pub(crate) fn apply_network(network: nsh_core::platform::Network) {
    for surface in Surface::all() {
        surface.set_network(network);
    }
}

/// A system setting changed (`WM_SETTINGCHANGE`, `WM_THEMECHANGED`,
/// `WM_SYSCOLORCHANGE`, `WM_DWMCOLORIZATIONCOLORCHANGED`).
pub(crate) fn settings_changed(surface: &Rc<Surface>) {
    crate::text::invalidate_rendering_params();
    refresh_accent();
    update(surface, settings());
    // The taskbar's colors may have changed: a template tray icon follows.
    crate::tray::refresh(surface.hwnd());
    // The accent may have changed without the environment.
    surface.invalidate();
}

/// The environment changed (from the system, the app or a test): the
/// title bar and the root's background follow its scheme.
pub(crate) fn environment_applied(surface: &Surface) {
    let hwnd = surface.hwnd();
    if !hwnd.is_invalid() {
        crate::shell::set_color_scheme(surface, hwnd, Appearance::System);
    }
    crate::app_window::appearance_changed(surface);
    // Menus follow the scheme; the caption buttons are drawn again.
    crate::chrome::appearance_changed(surface);
    // Web views follow the scheme (`prefers-color-scheme`).
    crate::native::appearance_changed(surface);
}

/// `MountItem::Appearance`: the app forces light or dark (or follows the
/// system again).
pub(crate) fn set_appearance(surface: &Rc<Surface>, appearance: Appearance) {
    let first = !surface.appearance_set.replace(true);
    let changed = surface.appearance.replace(appearance) != appearance;
    if changed || first {
        update(surface, settings());
    }
    if changed {
        // What the backend draws follows it, though the system's stayed.
        environment_applied(surface);
    }
}

/// The taskbar groups the process's windows under `id`.
pub(crate) fn set_app_id(id: &str) {
    // SAFETY: a valid string.
    let _ = unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(id)) };
}

/// The host's current locale and regional preferences.
pub fn system_locale_settings() -> (Locale, LocaleSettings) {
    let name = user_locale_name();
    let locale = user_locale(name.as_deref());
    let mut preferences = locale_settings(locale, name.as_deref());
    preferences.time_zone = time_zone();
    (locale, preferences)
}

/// The system's settings now.
fn settings() -> Settings {
    let name = user_locale_name();
    let locale = user_locale(name.as_deref());
    Settings {
        dark: system_dark(),
        font_scale: text_scale(reg_dword(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Accessibility"),
            w!("TextScaleFactor"),
        )),
        // Animation effects off is Windows' reduce motion.
        reduce_motion: spi_bool(SPI_GETCLIENTAREAANIMATION) == Some(false),
        rtl: ui_language_rtl(),
        screen_reader: spi_bool(SPI_GETSCREENREADER) == Some(true),
        // Settings > Accessibility > Keyboard > Underline access keys: on,
        // Windows draws focus rectangles whatever moved the focus; off, a
        // window hides them until a key is typed in it (`UISF_HIDEFOCUS`).
        keyboard_cues: Some(spi_bool(SPI_GETKEYBOARDCUES) == Some(true)),
        locale,
        locale_settings: locale_settings(locale, name.as_deref()),
    }
}

/// The user's locale settings (`localeSettings()`) but the time zone: the
/// display languages (`locale` alone when Windows lists none), and the
/// regional format's (`name`'s, with the user's changes to it) time format,
/// short date format, first day of the week and measurement system, over
/// the region's.
fn locale_settings(locale: Locale, name: Option<&str>) -> LocaleSettings {
    let mut preferences = LocaleSettings::parse(name.unwrap_or_default());
    preferences.languages = preferred_languages(locale);
    if let Some(cycle) = locale_info(LOCALE_STIMEFORMAT).and_then(|f| HourCycle::of_pattern(&f)) {
        preferences.hour_cycle = cycle;
    }
    // A Windows date picture (`M/d/yyyy`), read as an ICU pattern.
    if let Some(pattern) =
        locale_info(LOCALE_SSHORTDATE).and_then(|p| nsh_engine::DatePattern::from_windows(&p))
    {
        preferences.short_date_pattern = pattern;
    }
    // 0 for Monday to 6 for Sunday.
    let first = locale_info(LOCALE_IFIRSTDAYOFWEEK).and_then(|d| d.trim().parse::<u8>().ok());
    if let Some(day) = first.and_then(|d| Weekday::from_number(d + 1)) {
        preferences.first_day_of_week = day;
    }
    // 0 metric (as the UK's units are, which Windows does not tell
    // apart), 1 US.
    match locale_info(LOCALE_IMEASURE).as_deref().map(str::trim) {
        Some("0") if preferences.measurement_system == MeasurementSystem::Us => {
            preferences.measurement_system = MeasurementSystem::Metric;
        }
        Some("1") => preferences.measurement_system = MeasurementSystem::Us,
        _ => {}
    }
    preferences
}

/// A value of the user's regional format, with the user's changes to it.
fn locale_info(kind: u32) -> Option<String> {
    let mut buf = [0u16; 80];
    // SAFETY: the buffer's length is passed with it; no name is the user's
    // default locale.
    let len = unsafe { GetLocaleInfoEx(PCWSTR::null(), kind, Some(&mut buf)) };
    // The length counts the terminating null.
    (len > 1).then(|| String::from_utf16_lossy(&buf[..len as usize - 1]))
}

/// The user's display languages, most preferred first; `locale` alone when
/// Windows lists none.
fn preferred_languages(locale: Locale) -> Languages {
    let (mut count, mut len) = (0u32, 0u32);
    // SAFETY: a size query: no buffer, the length written to `len`.
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut len) }
        .is_err()
        || len == 0
    {
        return Languages::one(locale);
    }
    let mut names = vec![0u16; len as usize];
    // SAFETY: a buffer of the `len` characters the query asked for.
    if unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            Some(PWSTR(names.as_mut_ptr())),
            &mut len,
        )
    }
    .is_err()
    {
        return Languages::one(locale);
    }
    // A list of null-terminated names, ended by an empty one.
    let names = String::from_utf16_lossy(&names);
    Languages::parse(names.split('\0')).unwrap_or(Languages::one(locale))
}

/// `WM_ACTIVATEAPP`: this thread's windows became the active app's
/// (`active`), or another app's window was activated.
pub(crate) fn app_activated(surface: &Surface, active: bool) {
    ACTIVE.with(|a| a.set(Some(active)));
    if !active {
        crate::input::app_deactivated(surface);
    }
    lifecycle_changed(surface);
}

/// The app may have changed state: activated, or its window shown, hidden,
/// minimized or restored (`WM_WINDOWPOSCHANGED`).
pub(crate) fn lifecycle_changed(surface: &Surface) {
    let mut env: Environment = surface.environment.get();
    env.lifecycle = lifecycle(surface, env.lifecycle);
    surface.set_environment(env);
    if let Some(surface) = Surface::by_key(surface.key()) {
        surface.visibility_changed();
    }
}

/// Whether any window of `surface` is currently shown on screen (visible, not
/// minimized, not cloaked on another virtual desktop) and the session/display
/// can be seen.
pub(crate) fn is_shown(surface: &Surface) -> bool {
    let hwnd = surface.display_hwnd();
    if hwnd.is_invalid() {
        return false;
    }
    let shown = (surface.placed() && window_shown(hwnd))
        || crate::app_window::hwnds(surface)
            .into_iter()
            .any(window_shown);
    let seen = surface.testing() || crate::presence::screen_seen();
    shown && seen
}

/// The system woke from sleep: `surface` counts it (`wakeCount()`).
pub(crate) fn woke(surface: &Surface) {
    let mut env: Environment = surface.environment.get();
    env.wake_count = env.wake_count.wrapping_add(1);
    surface.set_environment(env);
}

/// The app's state as `surface` sees it; `current` before its window
/// exists.
fn lifecycle(surface: &Surface, current: Lifecycle) -> Lifecycle {
    if crate::session::ending() {
        return Lifecycle::Background;
    }
    if let Some(active) = surface.terminal_active.get() {
        return if active {
            Lifecycle::Active
        } else {
            Lifecycle::Inactive
        };
    }
    let hwnd = surface.hwnd();
    if hwnd.is_invalid() {
        return current;
    }
    // SAFETY: plain calls on a window handle.
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    // The surface's root, or under window model v2 (whose host window
    // never shows) one of the app's own windows ([`crate::app_window`]).
    let shown = window_shown(root)
        || crate::app_window::hwnds(surface)
            .into_iter()
            .any(window_shown);
    // A test's app runs as it does on screen whatever the screen shows (a
    // locked or remote session), so its tests see what they see unlocked.
    let seen = surface.testing() || crate::presence::screen_seen();
    lifecycle_of(shown, seen, crate::session::ending(), || {
        ACTIVE.with(Cell::get).unwrap_or_else(foreground_is_ours)
    })
}

/// Whether `window` is on screen: visible (including embedded child visibility),
/// its top-level root neither minimized nor cloaked by the shell (on another
/// virtual desktop).
pub(crate) fn window_shown(window: HWND) -> bool {
    // SAFETY: plain calls on a window handle.
    unsafe {
        if !IsWindowVisible(window).as_bool() {
            return false;
        }
        let root = GetAncestor(window, GA_ROOT);
        !IsIconic(root).as_bool() && !crate::presence::cloaked(root)
    }
}

/// The app's state with its window `shown` (not minimized, hidden or on
/// another virtual desktop), the screen `seen` (the session unlocked and
/// connected, the display on: [`crate::presence`]), the session `ending`
/// ([`crate::session`]) and whether it is the `active` app.
fn lifecycle_of(shown: bool, seen: bool, ending: bool, active: impl FnOnce() -> bool) -> Lifecycle {
    if !shown || !seen || ending {
        Lifecycle::Background
    } else if active() {
        Lifecycle::Active
    } else {
        Lifecycle::Inactive
    }
}

/// Whether the foreground window is one of this process's.
fn foreground_is_ours() -> bool {
    let mut process = 0u32;
    // SAFETY: plain calls; `process` is an out value.
    unsafe {
        let window = GetForegroundWindow();
        !window.is_invalid()
            && GetWindowThreadProcessId(window, Some(&mut process as *mut u32)) != 0
            && process == GetCurrentProcessId()
    }
}

/// The embedding app set its appearance, locale or text size
/// ([`crate::AppView::set_appearance`], [`crate::AppView::set_locale`]): the system's settings are read again,
/// with the host's over them.
pub(crate) fn host_environment_changed(surface: &Surface) {
    update(surface, settings());
}

/// Writes `settings` and the surface's own values into its environment.
fn update(surface: &Surface, settings: Settings) {
    let mut env: Environment = surface.environment.get();
    // An embedding app's appearance stands in for the system's.
    let system = if surface.host_dark.get().unwrap_or(settings.dark) {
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
    env.accent_color = ACCENT
        .with(Cell::get)
        .map(|(light, dark)| AdaptiveColor::new(light, dark));
    env.locale = settings.locale;
    env.locale_settings = settings.locale_settings;
    env.locale_settings.time_zone = time_zone();
    env.font_scale = settings.font_scale;
    env.font_weight_offset = 0;
    env.reduce_motion = settings.reduce_motion;
    env.rtl = settings.rtl;
    env.screen_reader = settings.screen_reader;
    env.keyboard_cues = settings.keyboard_cues;
    if !surface.hwnd().is_invalid() {
        env.pixel_ratio = surface.app_scale();
    }
    env.os_version = os_version();
    env.safe_area = Edges::default();
    env.keyboard_height = px(0.0);
    env.lifecycle = lifecycle(surface, env.lifecycle);
    env.network = crate::network::current();
    surface.set_environment(env);
}

/// The system's time zone: the setting's Windows zone by its
/// IANA name.
fn time_zone() -> TimeZone {
    let mut info = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: an out structure of the size the call writes.
    if unsafe { GetDynamicTimeZoneInformation(&mut info) } == TIME_ZONE_ID_INVALID {
        return TimeZone::UTC;
    }
    let key = &info.TimeZoneKeyName;
    let len = key.iter().position(|&c| c == 0).unwrap_or(key.len());
    iana_name(&key[..len])
        .and_then(|name| TimeZone::parse(&name))
        .unwrap_or_default()
}

/// The IANA name of the Windows zone `key` (`W. Europe Standard Time`:
/// `Europe/Berlin`), from the ICU Windows ships (`icu.dll` since Windows 10
/// 1903, `icuin.dll` before), loaded at run time so that apps start where
/// it is missing.
fn iana_name(key: &[u16]) -> Option<String> {
    type ToIana = unsafe extern "C" fn(*const u16, i32, *const u8, *mut u16, i32, *mut i32) -> i32;
    // Looked up once for the process, not once per thread that asks (each
    // surface's own, when they run on several).
    static TO_IANA: std::sync::OnceLock<Option<ToIana>> = std::sync::OnceLock::new();
    let to_iana = (*TO_IANA.get_or_init(|| {
        // SAFETY: system libraries by name, from System32 only; the
        // function, if there, has the signature above (ICU's C API).
        unsafe {
            [w!("icu.dll"), w!("icuin.dll")]
                .into_iter()
                .find_map(|name| LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok())
                .and_then(|icu| GetProcAddress(icu, s!("ucal_getTimeZoneIDForWindowsID")))
                .map(|proc| std::mem::transmute::<_, ToIana>(proc))
        }
    }))?;
    let mut name = [0u16; 64];
    let mut status = 0i32;
    // SAFETY: `key` and `name` hold the lengths given; no region (ICU's
    // default mapping, `001`).
    let len = unsafe {
        to_iana(
            key.as_ptr(),
            key.len() as i32,
            std::ptr::null(),
            name.as_mut_ptr(),
            name.len() as i32,
            &mut status,
        )
    };
    // ICU's errors are positive codes, its warnings negative.
    if status > 0 || len <= 0 {
        return None;
    }
    String::from_utf16(name.get(..len as usize)?).ok()
}

/// A `REG_DWORD` value, if it is set.
fn reg_dword(key: HKEY, subkey: PCWSTR, value: PCWSTR) -> Option<u32> {
    let mut data: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: a DWORD out value of the size given.
    let result = unsafe {
        RegGetValueW(
            key,
            subkey,
            value,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    result.is_ok().then_some(data)
}

/// A `BOOL` system parameter, if the system answers.
fn spi_bool(action: SYSTEM_PARAMETERS_INFO_ACTION) -> Option<bool> {
    let mut value = BOOL(0);
    // SAFETY: a BOOL out value, as these actions take.
    unsafe {
        SystemParametersInfoW(
            action,
            0,
            Some(&mut value as *mut BOOL as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .ok()
    .map(|()| value.as_bool())
}

/// The text scale of `TextScaleFactor` (percent; unset means 100). Values
/// outside the range Settings offers are ignored.
fn text_scale(percent: Option<u32>) -> f32 {
    percent
        .filter(|p| (100..=225).contains(p))
        .map_or(1.0, |p| p as f32 / 100.0)
}

/// The user's regional format (`de-DE`), if the system has one.
fn user_locale_name() -> Option<String> {
    let mut buf = [0u16; 85];
    // SAFETY: the buffer's length is passed with it.
    let len = unsafe { GetUserDefaultLocaleName(&mut buf) };
    // The length counts the terminating null.
    (len > 1).then(|| String::from_utf16_lossy(&buf[..len as usize - 1]))
}

/// The locale of a Windows locale name (`en-US`, `zh-Hans-CN`,
/// `de-DE_phoneb` with a sort order); `en-US` without one (the invariant
/// locale's name is empty).
fn user_locale(name: Option<&str>) -> Locale {
    name.and_then(Locale::parse).unwrap_or_default()
}

/// True when the UI language is written right to left.
fn ui_language_rtl() -> bool {
    let mut name = [0u16; 85];
    // SAFETY: plain calls; buffers with their lengths.
    unsafe {
        let lcid = u32::from(GetUserDefaultUILanguage());
        if LCIDToLocaleName(lcid, Some(&mut name), 0) == 0 {
            return false;
        }
        let mut layout = [0u16; 4];
        let len = GetLocaleInfoEx(
            PCWSTR(name.as_ptr()),
            LOCALE_IREADINGLAYOUT,
            Some(&mut layout),
        );
        reading_layout_rtl(&String::from_utf16_lossy(
            &layout[..(len.max(1) as usize - 1).min(layout.len())],
        ))
    }
}

/// `LOCALE_IREADINGLAYOUT`: 0 left to right, 1 right to left, 2 and 3
/// vertical (which lays out left to right here).
fn reading_layout_rtl(value: &str) -> bool {
    value.trim() == "1"
}

/// The OS version (major, minor), as `RtlGetVersion` has it: unlike
/// `GetVersionEx` it does not depend on the executable's manifest.
fn os_version() -> (u16, u16) {
    let (major, minor, _) = os_info();
    (major, minor)
}

/// The OS build number (Windows 11's from 22000), read with
/// [`os_version`].
pub(crate) fn os_build() -> u32 {
    os_info().2
}

fn os_info() -> (u16, u16, u32) {
    thread_local! {
        static VERSION: (u16, u16, u32) = read_os_version();
    }
    VERSION.with(|v| *v)
}

fn read_os_version() -> (u16, u16, u32) {
    type RtlGetVersion = unsafe extern "system" fn(*mut OSVERSIONINFOW) -> i32;
    // SAFETY: ntdll is loaded in every process; `RtlGetVersion` has the
    // signature above and fills the structure whose size is set.
    unsafe {
        let Ok(ntdll) = GetModuleHandleW(w!("ntdll.dll")) else {
            return (0, 0, 0);
        };
        let Some(proc) = GetProcAddress(ntdll, s!("RtlGetVersion")) else {
            return (0, 0, 0);
        };
        let get: RtlGetVersion = std::mem::transmute(proc);
        let mut info = OSVERSIONINFOW {
            dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        if get(&mut info) != 0 {
            return (0, 0, 0);
        }
        (
            info.dwMajorVersion.min(u16::MAX as u32) as u16,
            info.dwMinorVersion.min(u16::MAX as u32) as u16,
            info.dwBuildNumber,
        )
    }
}

/// Reads the accent palette again (dialogs' default buttons).
fn refresh_accent() {
    ACCENT.with(|a| a.set(read_accent()));
}

/// The system's accent for light and dark backgrounds: the palette's
/// "dark 1" and "light 2" shades, which Windows 11's own accent buttons
/// use (Settings > Personalization > Colors > Accent color).
fn read_accent() -> Option<(Color, Color)> {
    let mut palette = [0u8; 32];
    let mut size = palette.len() as u32;
    // SAFETY: a binary out value of the size given.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent"),
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(palette.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
    };
    if result.is_err() || size < 24 {
        return None;
    }
    Some(accent_shades(&palette))
}

/// The light-theme and dark-theme accents of an `AccentPalette` (eight RGBX
/// colors: light 3, light 2, light 1, the accent, dark 1, dark 2, dark 3).
fn accent_shades(palette: &[u8]) -> (Color, Color) {
    let at = |i: usize| Color::rgba(palette[i * 4], palette[i * 4 + 1], palette[i * 4 + 2], 255);
    (at(4), at(1))
}

/// The accent a default button has in the light or dark theme.
fn accent(dark: bool) -> Color {
    let (light, dark_shade) = ACCENT
        .with(Cell::get)
        // Windows 11's default blue.
        .unwrap_or((Color(0x005f_b8ff), Color(0x60cd_ffff)));
    if dark { dark_shade } else { light }
}

// ---------------------------------------------------------------------------
// Commands

/// Opens `url` with the app registered for its scheme (`ShellExecuteW`'s
/// `open`): whether one took it. The URL passed `nsh_core::open_url`'s
/// check, so it names no file or program to run: `ShellExecuteW` would
/// run one given its path, which is why the check takes no `C:/…`.
pub(crate) fn open_url(url: &str) -> bool {
    // SAFETY: plain call with valid NUL-terminated strings.
    let instance = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(url),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // Above 32 is success; the rest are error codes.
    instance.0 as isize > 32
}

/// `Linking.openURL`: opens `url` on a thread of its own (a
/// single-threaded COM apartment, as `ShellExecuteW` asks) and answers
/// request `id` as a root `OpenUrl` event, as the file requests do
/// ([`crate::file_requests`]). `ShellExecuteW` runs the shell's handlers,
/// which pump the calling thread's messages: on the UI thread it ran in the
/// middle of a batch, and a wake-up dispatched there applied the engine's
/// next batch inside this one.
fn open_url_later(surface: &Rc<Surface>, id: u32, url: &str) {
    let mut control = None;
    surface.control(|c| control = Some(c.clone()));
    let url = url.to_owned();
    let spawned = std::thread::Builder::new()
        .name("nsh-open-url".into())
        .spawn(move || {
            let opened = crate::file_requests::with_com(|| open_url(&url)).unwrap_or_else(|e| {
                log::debug!("windows: no COM for opening a URL: {e}");
                open_url(&url)
            });
            if let Some(control) = control {
                control.dispatch_event(ROOT_ID, EventKind::OpenUrl, open_url_answer(id, opened));
            }
        });
    if let Err(e) = spawned {
        log::warn!("cannot open a URL: {e}");
        surface.event(ROOT_ID, EventKind::OpenUrl, open_url_answer(id, false));
    }
}

/// The answer to `Linking.openURL` request `id`.
fn open_url_answer(id: u32, opened: bool) -> EventPayload {
    EventPayload::Map(vec![
        ("id", PayloadValue::Number(id as f64)),
        ("opened", PayloadValue::Bool(opened)),
    ])
}

/// Reports a clipboard write's result (`clipboard_write_result`).
fn clipboard_written(surface: &Rc<Surface>, written: bool) {
    surface.event(
        ROOT_ID,
        EventKind::ClipboardWrite,
        EventPayload::Map(vec![("written", PayloadValue::Bool(written))]),
    );
}

/// A command not addressed to a kind of view.
pub(crate) fn command(surface: &Rc<Surface>, id: NodeId, command: &Command) {
    match command {
        Command::CloseDialog(dialog) => close_dialog(surface, *dialog),
        Command::SetClipboard(text) => {
            let written = set_clipboard_text(surface.hwnd(), text);
            if !written {
                log::debug!("windows: cannot set the clipboard");
            }
            clipboard_written(surface, written);
        }
        Command::ReadClipboard { id, has_only } => {
            let has = clipboard_has_text();
            let text = if has && !*has_only {
                clipboard_text()
            } else {
                None
            };
            surface.event(
                ROOT_ID,
                EventKind::Clipboard,
                clipboard_answer(*id, has, text),
            );
        }
        Command::SetClipboardItem(item) => {
            #[cfg(feature = "terminal")]
            if crate::terminal::clipboard_write(&item.text) {
                return;
            }
            let written = set_clipboard_item(surface.hwnd(), &item.text, item.html.as_deref());
            if !written {
                log::debug!("windows: cannot set the clipboard");
            }
            clipboard_written(surface, written);
        }
        Command::SetClipboardImage(uri) => {
            set_clipboard_image(surface.hwnd(), uri);
        }
        Command::ReadClipboardImage { id, has_only } => {
            let has = clipboard_has_image();
            let bytes = (has && !*has_only).then(clipboard_image).flatten();
            let image = bytes.as_deref().and_then(clipboard::Image::sniff);
            surface.event(
                ROOT_ID,
                EventKind::Clipboard,
                clipboard::image_answer(*id, has, image),
            );
        }
        Command::ReadClipboardFiles { id } => surface.event(
            ROOT_ID,
            EventKind::Clipboard,
            clipboard::files_answer(*id, &clipboard_files()),
        ),
        Command::PickImages { id, request } => crate::picker::pick_images(surface, *id, *request),
        Command::PickFiles { id, request } => {
            crate::file_requests::pick_files(surface, *id, request);
        }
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
        Command::OpenUrl { id, url } => open_url_later(surface, *id, url),
        Command::Back => crate::navigation::default_back(surface, id),
        Command::ExitApp => {
            // Closing destroys the window, whose handler stops the surface:
            // not while the surface is applying this batch, so the message
            // is posted. An embedded surface closes its top-level window,
            // as the app leaving would.
            let hwnd = surface.hwnd();
            if !hwnd.is_invalid() {
                // SAFETY: plain calls on a live window handle.
                unsafe {
                    let top = GetAncestor(hwnd, GA_ROOT);
                    let top = if top.is_invalid() { hwnd } else { top };
                    let _ = PostMessageW(Some(top), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        Command::Announce(text) => crate::access::announce(surface, text),
        Command::PerfMonitor(true) => surface.enable_fps(),
        Command::PerfMonitor(false) => surface.disable_fps(),
        Command::PerfMonitorMode(mode) => surface.set_fps_mode(*mode),
        Command::Notification(command) => crate::notifications::command(surface, command),
        Command::MediaSession(command) => crate::media_session::command(surface, command),
        Command::Audio(command) => {
            let base = surface.asset_base.borrow().clone();
            surface.control(|c| {
                crate::audio::command(&surface.audio, surface.key(), c, command, base.as_ref())
            })
        }
        Command::Desktop(command) => crate::chrome::command(surface, command),
        // The status bar is a phone's; layout animations arrive as mount
        // items.
        Command::StatusBar(_)
        | Command::SetStatusBar(_)
        | Command::LayoutAnimation(_)
        | Command::CancelPress
        // The app's address: this platform keeps none.
        | Command::SetAppUrl(_)
        | Command::PushAppUrl(_) => {}
        // The app's design tokens, for the platform's own controls: here
        // the menus are Win32's and the dialogs keep Windows 11's colors
        // and the system's accent (`Palette`); the app's views already
        // have the tokens resolved.
        Command::Tokens(_) => {}
        other => nsh_core::platform::warn_unsupported("windows", &other),
    }
}

/// The answer to `Clipboard.readText` / `hasString` read `id`.
fn clipboard_answer(id: u32, has: bool, text: Option<String>) -> EventPayload {
    let mut fields = vec![
        ("id", PayloadValue::Number(id as f64)),
        ("has", PayloadValue::Bool(has)),
    ];
    if let Some(text) = text {
        fields.push(("text", PayloadValue::Str(text)));
    }
    EventPayload::Map(fields)
}

/// The answer to dialog `id`: the button's index (-1 when dismissed), and
/// the text field's `value` when the dialog had one.
fn dialog_answer(id: u32, index: i32, value: Option<String>) -> EventPayload {
    let mut fields = vec![
        ("id", PayloadValue::Number(id as f64)),
        ("index", PayloadValue::Number(index as f64)),
    ];
    if let Some(value) = value {
        fields.push(("value", PayloadValue::Str(value)));
    }
    EventPayload::Map(fields)
}

// ---------------------------------------------------------------------------
// Overlays

/// A dialog over a surface.
struct Overlay {
    /// The surface's key.
    key: u64,
    serial: u64,
    kind: OverlayKind,
}

#[derive(Clone)]
enum OverlayKind {
    Dialog(Rc<DialogItem>),
}

impl OverlayKind {
    fn item(&self) -> Rc<dyn Hosted> {
        match self {
            OverlayKind::Dialog(d) => d.clone(),
        }
    }

    fn opacity(&self) -> &Cell<f32> {
        match self {
            OverlayKind::Dialog(d) => &d.opacity,
        }
    }
}

fn next_serial() -> u64 {
    NEXT_SERIAL.with(|n| n.replace(n.get() + 1))
}

/// The overlay `serial` (a clone of its kind).
fn find(serial: u64) -> Option<(u64, OverlayKind)> {
    OVERLAYS.with(|o| {
        o.borrow()
            .iter()
            .find(|o| o.serial == serial)
            .map(|o| (o.key, o.kind.clone()))
    })
}

/// The batch is applied: overlays stay over items hosted on the root
/// since (they are drawn in the order hosted).
pub(crate) fn end_batch(surface: &Surface) {
    let ours: Vec<Rc<dyn Hosted>> = OVERLAYS.with(|o| {
        o.borrow()
            .iter()
            .filter(|o| o.key == surface.key())
            .map(|o| o.kind.item())
            .collect()
    });
    if ours.is_empty() {
        return;
    }
    let mut state = surface.root.state_mut();
    let natives = &mut state.natives;
    let n = natives.len();
    let last = natives
        .iter()
        .rposition(|n| !ours.iter().any(|o| Rc::ptr_eq(o, &n.item)));
    let first_ours = natives
        .iter()
        .position(|n| ours.iter().any(|o| Rc::ptr_eq(o, &n.item)));
    if let (Some(last), Some(first)) = (last, first_ours)
        && last > first
    {
        // Stable: overlays keep their own order, after everything else.
        let (mut others, mut overlays): (Vec<_>, Vec<_>) = natives
            .drain(..)
            .partition(|n| !ours.iter().any(|o| Rc::ptr_eq(o, &n.item)));
        others.append(&mut overlays);
        *natives = others;
        debug_assert_eq!(natives.len(), n);
        drop(state);
        surface.root.changed();
    }
}

/// The surface is `width` × `height`: overlays follow.
pub(crate) fn surface_resized(surface: &Surface, width: f32, height: f32) {
    let ours: Vec<OverlayKind> = OVERLAYS.with(|o| {
        o.borrow()
            .iter()
            .filter(|o| o.key == surface.key())
            .map(|o| o.kind.clone())
            .collect()
    });
    for kind in ours {
        place(surface, &kind, width, height);
    }
}

/// The app stopped: its dialogs go too.
pub(crate) fn clear(surface: &Surface) {
    let active: Vec<Rc<DialogItem>> = OVERLAYS.with(|o| {
        o.borrow()
            .iter()
            .rev()
            .filter_map(|o| match &o.kind {
                OverlayKind::Dialog(d) if o.key == surface.key() && !d.closing.get() => {
                    Some(d.clone())
                }
                _ => None,
            })
            .collect()
    });
    for dialog in active {
        dialog.deactivate_field(surface);
    }
    let removed: Vec<Overlay> = OVERLAYS.with(|o| {
        let mut o = o.borrow_mut();
        let (removed, kept) = std::mem::take(&mut *o)
            .into_iter()
            .partition(|o| o.key == surface.key());
        *o = kept;
        removed
    });
    let had_removed = !removed.is_empty();
    for overlay in removed {
        let OverlayKind::Dialog(d) = &overlay.kind;
        d.deactivate_field(surface);
        if let Some(root) = overlay_root(surface, &overlay.kind) {
            root.remove_native(&overlay.kind.item());
        }
    }
    if had_removed {
        crate::text_input::update_ime(surface);
        crate::text_input::update_blink();
        crate::access::system_dialog_cleared(surface);
    }
}

/// The root view for `window`: the app window's root, else the main
/// window's (the app root).
fn window_root(surface: &Surface, window: NodeId) -> Option<NshView> {
    if window != ROOT_ID {
        crate::app_window::root_view(surface, window)
    } else {
        Some(surface.root.clone())
    }
}

/// The root view overlay `kind` is hosted in: the window that presented
/// it, else the main window's (the app root).
fn overlay_root(surface: &Surface, kind: &OverlayKind) -> Option<NshView> {
    match kind {
        OverlayKind::Dialog(d) => window_root(surface, d.window),
    }
}

/// Hosts the overlay where it goes in a `width` × `height` surface; one a
/// window presented fills that window.
fn place(surface: &Surface, kind: &OverlayKind, width: f32, height: f32) {
    // Its window is gone: nothing to place it over.
    let Some(root) = overlay_root(surface, kind) else {
        return;
    };
    let (width, height) = match kind {
        OverlayKind::Dialog(d) if d.window != ROOT_ID => {
            let size = root.state().frame.size;
            (size.width.0, size.height.0)
        }
        _ => (width, height),
    };
    let r = match kind {
        OverlayKind::Dialog(_) => rect(0.0, 0.0, width, height),
    };
    root.set_native(&kind.item(), r);
}

/// The window `id` is `width` × `height` points now: the dialogs it
/// presented follow.
pub(crate) fn window_resized(surface: &Surface, id: NodeId, width: f32, height: f32) {
    let ours: Vec<Rc<DialogItem>> = OVERLAYS.with(|o| {
        o.borrow()
            .iter()
            .filter_map(|o| match &o.kind {
                OverlayKind::Dialog(d) if o.key == surface.key() && d.window == id => {
                    Some(d.clone())
                }
                _ => None,
            })
            .collect()
    });
    for d in ours {
        let kind = OverlayKind::Dialog(d);
        if let Some(root) = overlay_root(surface, &kind) {
            root.set_native(&kind.item(), rect(0.0, 0.0, width, height));
        }
    }
}

/// Hosts a new overlay over `surface`'s views and fades it in.
fn add_overlay(surface: &Rc<Surface>, serial: u64, kind: OverlayKind) {
    let OverlayKind::Dialog(d) = &kind;
    let window = d.window;
    let env = surface.environment.get();
    if let Some(prev) = topmost_dialog_in(surface.key(), window) {
        prev.deactivate_field(surface);
    }
    place(surface, &kind, env.window.width.0, env.window.height.0);
    OVERLAYS.with(|o| {
        o.borrow_mut().push(Overlay {
            key: surface.key(),
            serial,
            kind: kind.clone(),
        })
    });
    // Suspend any focused background text field so RichEdit/TSF has one active
    // editor in `window` while the modal dialog shows.
    crate::text_input::suspend_for_dialog(surface, window);
    // Its keys (Return, Escape) are the window's, not a page's.
    crate::native::take_keyboard(surface, window);
    d.activate_field(surface);
    crate::text_input::update_ime(surface);
    crate::text_input::update_blink();
    crate::access::system_dialog_shown(surface, serial, d.focus.get());
    if env.reduce_motion {
        kind.opacity().set(1.0);
    } else {
        kind.opacity().set(0.0);
        fade(surface, serial, 1.0, FADE_IN, false);
    }
}

/// Window `id` is closing: the dialogs it showed are dismissed (`-1`), so
/// nothing is left over another window or takes its keys.
pub(crate) fn window_closing(surface: &Surface, id: NodeId) {
    let ours: Vec<Rc<DialogItem>> = OVERLAYS.with(|overlays| {
        overlays
            .borrow()
            .iter()
            .filter_map(|overlay| match &overlay.kind {
                OverlayKind::Dialog(d) if overlay.key == surface.key() && d.window == id => {
                    Some(d.clone())
                }
                _ => None,
            })
            .collect()
    });
    for dialog in ours {
        dialog.answer(-1);
    }
}

/// Takes back the dialog [`show_dialog`] showed as `id`
/// (`Command::CloseDialog`): it fades out as an answered one does, and
/// reports nothing (the core answered it).
fn close_dialog(surface: &Rc<Surface>, id: u32) {
    let serial = OVERLAYS.with(|o| {
        o.borrow().iter().find_map(|o| match &o.kind {
            OverlayKind::Dialog(d) if o.key == surface.key() && d.id == id && !d.closing.get() => {
                Some(o.serial)
            }
            _ => None,
        })
    });
    if let Some(serial) = serial {
        remove_overlay(surface, serial);
    }
}

/// Fades overlay `serial` out, then removes it. No-op when it is gone.
fn remove_overlay(surface: &Rc<Surface>, serial: u64) {
    let Some((_, kind)) = find(serial) else {
        return;
    };
    let OverlayKind::Dialog(d) = &kind;
    let window = d.window;
    if !d.closing.get() {
        d.deactivate_field(surface);
    }
    d.closing.set(true);
    if surface.environment.get().reduce_motion {
        drop_overlay(surface, serial);
    } else {
        fade(surface, serial, 0.0, FADE_OUT, true);
    }
    if let Some(next) = topmost_dialog_in(surface.key(), window) {
        next.activate_field(surface);
        crate::text_input::update_ime(surface);
        crate::text_input::update_blink();
    } else {
        crate::text_input::resume_after_dialog(surface, window);
        if crate::text_input::window_active_in(surface, window) {
            crate::keyboard::complete_activation(surface, window);
        }
    }
    crate::access::system_dialog_closed(surface, window);
}

/// Stops hosting overlay `serial` at once.
fn drop_overlay(surface: &Surface, serial: u64) {
    let removed = OVERLAYS.with(|o| {
        let mut o = o.borrow_mut();
        let i = o.iter().position(|o| o.serial == serial)?;
        Some(o.remove(i))
    });
    if let Some(overlay) = removed
        && let Some(root) = overlay_root(surface, &overlay.kind)
    {
        root.remove_native(&overlay.kind.item());
    }
}

/// Animates overlay `serial`'s opacity to `to` over `secs` (eased out) on
/// the surface's frames; removes it at the end when `remove`.
fn fade(surface: &Rc<Surface>, serial: u64, to: f32, secs: f64, remove: bool) {
    let Some((_, kind)) = find(serial) else {
        return;
    };
    let from = kind.opacity().get();
    let mut start = None;
    surface.on_frame(move |surface, now| {
        let Some((_, kind)) = find(serial) else {
            return Next::Done;
        };
        let t0 = *start.get_or_insert(now);
        let t = ((now - t0) / secs).clamp(0.0, 1.0) as f32;
        let eased = 1.0 - (1.0 - t) * (1.0 - t);
        kind.opacity().set(from + (to - from) * eased);
        if let Some(root) = overlay_root(surface, &kind) {
            root.changed();
        }
        if t < 1.0 {
            // A newer fade took over (a dialog answered while fading in).
            if matches!(&kind, OverlayKind::Dialog(d) if d.closing.get() && !remove) {
                return Next::Done;
            }
            return Next::At(t0 + secs + 0.001);
        }
        if remove {
            drop_overlay(surface, serial);
        }
        Next::Done
    });
}

// ---------------------------------------------------------------------------
// Drawing helpers

/// One piece of text laid out by DirectWrite.
struct Label {
    layout: IDWriteTextLayout,
}

impl Label {
    /// `text` in the UI font at `size` points and `weight`, wrapped at
    /// `max_width` (or on one line when `wrap` is false).
    fn new(
        text: &str,
        size: f32,
        weight: i32,
        align: DWRITE_TEXT_ALIGNMENT,
        wrap: bool,
    ) -> Option<Label> {
        let factory = crate::gfx::dwrite();
        let family = HSTRING::from(&*crate::text::ui_family());
        let units: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: COM calls with valid strings.
        unsafe {
            let format = factory
                .CreateTextFormat(
                    &family,
                    None,
                    DWRITE_FONT_WEIGHT(weight),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    &HSTRING::new(),
                )
                .ok()?;
            let _ = format.SetTextAlignment(align);
            if !wrap {
                let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            }
            let layout = factory
                .CreateTextLayout(&units, &format, 100_000.0, 100_000.0)
                .ok()?;
            crate::text::apply_variation_selectors_for_family(
                &layout,
                &units,
                None,
                weight as u16,
                false,
            );
            Some(Label { layout })
        }
    }

    /// Its size when at most `max_width` wide: the width of its widest
    /// line and its height.
    fn measure(&self, max_width: f32) -> (f32, f32) {
        let mut m = DWRITE_TEXT_METRICS::default();
        // SAFETY: COM calls; a local out value.
        unsafe {
            let _ = self.layout.SetMaxWidth(max_width.max(1.0));
            let _ = self.layout.GetMetrics(&mut m);
        }
        (m.width.ceil(), m.height.ceil())
    }

    /// Lays it out in a box `w` × `h` (alignment applies inside it).
    fn fit(&self, w: f32, h: f32) {
        // SAFETY: COM calls on a live layout.
        unsafe {
            let _ = self.layout.SetMaxWidth(w.max(1.0));
            let _ = self.layout.SetMaxHeight(h.max(1.0));
        }
    }

    fn draw(&self, cx: &DrawCx<'_>, x: f32, y: f32, color: Color) {
        // SAFETY: a COM call between BeginDraw and EndDraw.
        unsafe {
            cx.dc.DrawTextLayout(
                windows_numerics::Vector2 { X: x, Y: y },
                &self.layout,
                cx.solid(color),
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
    }
}

fn rounded(r: Bounds<Points>, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: rect_f(r.origin.x.0, r.origin.y.0, r.size.width.0, r.size.height.0),
        radiusX: radius,
        radiusY: radius,
    }
}

fn fill_rounded(cx: &DrawCx<'_>, r: Bounds<Points>, radius: f32, color: Color) {
    // SAFETY: a COM call between BeginDraw and EndDraw.
    unsafe {
        cx.dc
            .FillRoundedRectangle(&rounded(r, radius), cx.solid(color))
    };
}

fn stroke_rounded(cx: &DrawCx<'_>, r: Bounds<Points>, radius: f32, color: Color, width: f32) {
    let i = width / 2.0;
    let r = rect(
        r.origin.x.0 + i,
        r.origin.y.0 + i,
        r.size.width.0 - width,
        r.size.height.0 - width,
    );
    // SAFETY: a COM call between BeginDraw and EndDraw.
    unsafe {
        cx.dc.DrawRoundedRectangle(
            &rounded(r, (radius - i).max(0.0)),
            cx.solid(color),
            width,
            None,
        )
    };
}

/// A soft shadow under a card: rounded rectangles growing outward with
/// falling opacity (Direct2D's blur would need an offscreen target in the
/// middle of the pass).
fn draw_shadow(cx: &DrawCx<'_>, r: Bounds<Points>, radius: f32, dy: f32, alpha: f32) {
    const STEPS: usize = 14;
    for i in (0..STEPS).rev() {
        let grow = (i + 1) as f32 * 2.0;
        let a = alpha * (1.0 - i as f32 / STEPS as f32).powi(2) / STEPS as f32 * 2.5;
        let shadow = rect(
            r.origin.x.0 - grow,
            r.origin.y.0 - grow + dy,
            r.size.width.0 + 2.0 * grow,
            r.size.height.0 + 2.0 * grow,
        );
        fill_rounded(cx, shadow, radius + grow, with_alpha(Color::BLACK, a));
    }
}

fn with_alpha(c: Color, alpha: f32) -> Color {
    Color((c.0 & 0xffff_ff00) | (alpha.clamp(0.0, 1.0) * 255.0).round() as u32)
}

/// `c` mixed with `other` by `t` (0 is `c`).
fn mix(c: Color, other: Color, t: f32) -> Color {
    let ch = |v: u32, s: u32| ((v >> s) & 0xff) as f32;
    let part = |s: u32| {
        let v = ch(c.0, s) + (ch(other.0, s) - ch(c.0, s)) * t;
        (v.round().clamp(0.0, 255.0) as u32) << s
    };
    Color(part(24) | part(16) | part(8) | part(0))
}

/// Windows 11's colors for dialogs in the light or dark theme.
struct Palette {
    scrim: Color,
    card: Color,
    footer: Color,
    stroke: Color,
    text: Color,
    secondary: Color,
    button: Color,
    button_hover: Color,
    button_pressed: Color,
    button_stroke: Color,
    button_disabled: Color,
    button_disabled_stroke: Color,
    button_disabled_text: Color,
    button_disabled_filled: Color,
    button_disabled_filled_text: Color,
    input_bg: Color,
    input_bg_hover: Color,
    input_bg_focused: Color,
    input_stroke: Color,
    input_bottom_stroke: Color,
    input_placeholder: Color,
    accent: Color,
    accent_text: Color,
    critical: Color,
    focus: Color,
    separator: Color,
    row_hover: Color,
}

impl Palette {
    fn new(dark: bool) -> Palette {
        if dark {
            Palette {
                scrim: Color(0x0000_0080),
                card: Color(0x2b2b_2bff),
                footer: Color(0x2020_20ff),
                stroke: Color(0x0000_0066),
                text: Color(0xffff_ffff),
                secondary: Color(0xc5c5_c5ff),
                button: Color(0x3737_37ff),
                button_hover: Color(0x3d3d_3dff),
                button_pressed: Color(0x3030_30ff),
                button_stroke: Color(0x4444_44ff),
                button_disabled: Color(0x2929_29ff),
                button_disabled_stroke: Color(0x3636_36ff),
                button_disabled_text: Color(0x7878_78ff),
                button_disabled_filled: Color(0x4343_43ff),
                button_disabled_filled_text: Color(0x9b9b_9bff),
                input_bg: Color(0x3333_33ff),
                input_bg_hover: Color(0x3a3a_3aff),
                input_bg_focused: Color(0x1e1e_1eff),
                input_stroke: Color(0x4545_45ff),
                input_bottom_stroke: Color(0x9a9a_9aff),
                input_placeholder: Color(0xa6a6_a6ff),
                accent: accent(true),
                accent_text: Color(0x0000_00ff),
                critical: Color(0xd134_38ff),
                focus: Color(0xffff_ffff),
                separator: Color(0x3d3d_3dff),
                row_hover: Color(0xffff_ff0f),
            }
        } else {
            Palette {
                scrim: Color(0x0000_004d),
                card: Color(0xffff_ffff),
                footer: Color(0xf3f3_f3ff),
                stroke: Color(0x0000_0024),
                text: Color(0x1a1a_1aff),
                secondary: Color(0x5d5d_5dff),
                button: Color(0xfbfb_fbff),
                button_hover: Color(0xf6f6_f6ff),
                button_pressed: Color(0xf0f0_f0ff),
                button_stroke: Color(0xe0e0_e0ff),
                button_disabled: Color(0xf5f5_f5ff),
                button_disabled_stroke: Color(0xe5e5_e5ff),
                button_disabled_text: Color(0x9e9e_9eff),
                button_disabled_filled: Color(0xc5c5_c5ff),
                button_disabled_filled_text: Color(0xffff_ffff),
                input_bg: Color(0xfcfc_fcff),
                input_bg_hover: Color(0xf6f6_f6ff),
                input_bg_focused: Color(0xffff_ffff),
                input_stroke: Color(0xe0e0_e0ff),
                input_bottom_stroke: Color(0x8686_86ff),
                input_placeholder: Color(0x5d5d_5dff),
                accent: accent(false),
                accent_text: Color(0xffff_ffff),
                critical: Color(0xc42b_1cff),
                focus: Color(0x0000_00e4),
                separator: Color(0xe5e5_e5ff),
                row_hover: Color(0x0000_000a),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Dialog layout

/// Sizes of dialogs (points), after Windows 11's content dialog.
mod metrics {
    pub(super) const GUTTER: f32 = 16.0;
    pub(super) const PAD: f32 = 24.0;
    pub(super) const MIN_WIDTH: f32 = 320.0;
    pub(super) const MAX_WIDTH: f32 = 548.0;
    pub(super) const TITLE_GAP: f32 = 12.0;
    pub(super) const INPUT_GAP: f32 = 12.0;
    pub(super) const INPUT_HEIGHT: f32 = 32.0;
    pub(super) const INPUT_PAD_X: f32 = 10.0;
    pub(super) const INPUT_PAD_Y: f32 = 5.0;
    pub(super) const BUTTON_HEIGHT: f32 = 32.0;
    pub(super) const BUTTON_PAD: f32 = 12.0;
    pub(super) const BUTTON_GAP: f32 = 8.0;
    pub(super) const RADIUS: f32 = 8.0;
    pub(super) const BUTTON_RADIUS: f32 = 4.0;
    pub(super) const SHEET_MAX_WIDTH: f32 = 420.0;
    pub(super) const SHEET_ROW: f32 = 40.0;
    pub(super) const SHEET_INSET: f32 = 4.0;
    pub(super) const SHEET_TEXT_PAD: f32 = 12.0;
}

/// A part of a dialog that has text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Title,
    Message,
    Input,
    Button(usize),
}

/// Where a dialog's parts go (surface coordinates).
#[derive(Debug, Default, Clone, PartialEq)]
struct Geometry {
    /// The cards (an alert's one; a sheet's options and its cancel card).
    cards: Vec<Bounds<Points>>,
    /// An alert's footer (the buttons' band at the bottom of the card).
    footer: Option<Bounds<Points>>,
    /// A sheet's line between its text and its options.
    separator: Option<Bounds<Points>>,
    title: Option<Bounds<Points>>,
    message: Option<Bounds<Points>>,
    /// An alert's text input box, below the title and message.
    input: Option<Bounds<Points>>,
    /// The buttons, by index.
    buttons: Vec<Bounds<Points>>,
    /// An alert's buttons are in one row (else a column).
    row: bool,
}

/// Lays out an alert in a surface of `view` size. `measure(part, width)`
/// gives the size of a part's text at most `width` wide (unbounded with
/// `f32::INFINITY`); `title` / `message` / `input` say which parts exist.
fn layout_alert(
    view: (f32, f32),
    title: bool,
    message: bool,
    input: bool,
    buttons: usize,
    measure: &dyn Fn(Part, f32) -> (f32, f32),
) -> Geometry {
    use metrics::*;
    let available = (view.0 - 2.0 * GUTTER).max(0.0);
    let button_widths: Vec<f32> = (0..buttons)
        .map(|i| measure(Part::Button(i), f32::INFINITY).0 + 2.0 * BUTTON_PAD)
        .collect();
    let widest_button = button_widths.iter().copied().fold(0.0, f32::max);
    let n = buttons.max(1) as f32;
    let natural = [
        title.then(|| measure(Part::Title, f32::INFINITY).0),
        message.then(|| measure(Part::Message, f32::INFINITY).0),
        Some(widest_button * n + BUTTON_GAP * (n - 1.0)),
    ]
    .into_iter()
    .flatten()
    .fold(0.0, f32::max)
        + 2.0 * PAD;
    let width = natural.clamp(MIN_WIDTH, MAX_WIDTH).min(available);
    let inner = (width - 2.0 * PAD).max(0.0);
    // Buttons share the footer in equal columns (as Windows' do) while
    // there are at most three and every label fits its column.
    let column = (inner - BUTTON_GAP * (n - 1.0)) / n;
    let row = buttons <= 3 && button_widths.iter().all(|w| *w <= column);

    let title_h = if title {
        measure(Part::Title, inner).1
    } else {
        0.0
    };
    let message_h = if message {
        measure(Part::Message, inner).1
    } else {
        0.0
    };
    let gap = if title && message { TITLE_GAP } else { 0.0 };
    let input_h = if input {
        measure(Part::Input, inner).1.max(INPUT_HEIGHT)
    } else {
        0.0
    };
    let input_gap = if input && (title || message) {
        INPUT_GAP
    } else {
        0.0
    };
    let body = PAD + title_h + gap + message_h + input_gap + input_h + PAD;
    let buttons_h = if row {
        BUTTON_HEIGHT
    } else {
        n * BUTTON_HEIGHT + (n - 1.0) * BUTTON_GAP
    };
    let footer_h = PAD + buttons_h + PAD;
    let height = body + footer_h;
    let x = ((view.0 - width) / 2.0).round();
    let y = ((view.1 - height) / 2.0).round().max(0.0);
    let card = rect(x, y, width, height);
    let footer = rect(x, y + body, width, footer_h);
    let buttons = (0..buttons)
        .map(|i| {
            let i = i as f32;
            if row {
                rect(
                    x + PAD + i * (column + BUTTON_GAP),
                    footer.origin.y.0 + PAD,
                    column,
                    BUTTON_HEIGHT,
                )
            } else {
                rect(
                    x + PAD,
                    footer.origin.y.0 + PAD + i * (BUTTON_HEIGHT + BUTTON_GAP),
                    inner,
                    BUTTON_HEIGHT,
                )
            }
        })
        .collect();
    Geometry {
        cards: vec![card],
        footer: Some(footer),
        separator: None,
        title: title.then(|| rect(x + PAD, y + PAD, inner, title_h)),
        message: message.then(|| rect(x + PAD, y + PAD + title_h + gap, inner, message_h)),
        input: input.then(|| {
            rect(
                x + PAD,
                y + PAD + title_h + gap + message_h + input_gap,
                inner,
                input_h,
            )
        }),
        buttons,
        row,
    }
}

/// Lays out an action sheet at the bottom of a surface of `view` size: its
/// text and options in one card, the cancel button (`cancel`) in its own
/// below.
fn layout_sheet(
    view: (f32, f32),
    title: bool,
    message: bool,
    buttons: usize,
    cancel: Option<usize>,
    measure: &dyn Fn(Part, f32) -> (f32, f32),
) -> Geometry {
    use metrics::*;
    let width = (view.0 - 2.0 * BUTTON_GAP).clamp(0.0, SHEET_MAX_WIDTH);
    let x = ((view.0 - width) / 2.0).round();
    let text_w = (width - 2.0 * SHEET_TEXT_PAD).max(0.0);
    let title_h = if title {
        measure(Part::Title, text_w).1
    } else {
        0.0
    };
    let message_h = if message {
        measure(Part::Message, text_w).1
    } else {
        0.0
    };
    let has_text = title || message;
    let header = if has_text {
        SHEET_TEXT_PAD
            + title_h
            + if title && message { 4.0 } else { 0.0 }
            + message_h
            + SHEET_TEXT_PAD
    } else {
        0.0
    };
    let options = (0..buttons).filter(|i| Some(*i) != cancel).count();
    let has_options_card = has_text || options > 0;
    let options_h = if has_options_card {
        header
            + if has_text && options > 0 { 1.0 } else { 0.0 }
            + if options > 0 {
                2.0 * SHEET_INSET + options as f32 * SHEET_ROW
            } else {
                0.0
            }
    } else {
        0.0
    };
    let cancel_h = if cancel.is_some() {
        2.0 * SHEET_INSET + SHEET_ROW
    } else {
        0.0
    };
    let gap = if has_options_card && cancel.is_some() {
        BUTTON_GAP
    } else {
        0.0
    };
    let bottom = (view.1 - 2.0 * BUTTON_GAP).max(options_h + gap + cancel_h);
    let cancel_y = bottom - cancel_h;
    let options_y = cancel_y - gap - options_h;
    let mut cards = Vec::new();
    if has_options_card {
        cards.push(rect(x, options_y, width, options_h));
    }
    if cancel.is_some() {
        cards.push(rect(x, cancel_y, width, cancel_h));
    }
    let row_w = width - 2.0 * SHEET_INSET;
    let first_row =
        options_y + header + if has_text && options > 0 { 1.0 } else { 0.0 } + SHEET_INSET;
    let mut k = 0.0;
    let buttons = (0..buttons)
        .map(|i| {
            if Some(i) == cancel {
                rect(x + SHEET_INSET, cancel_y + SHEET_INSET, row_w, SHEET_ROW)
            } else {
                let r = rect(x + SHEET_INSET, first_row + k * SHEET_ROW, row_w, SHEET_ROW);
                k += 1.0;
                r
            }
        })
        .collect();
    let title_y = options_y + SHEET_TEXT_PAD;
    Geometry {
        cards,
        footer: None,
        separator: (has_text && options > 0).then(|| rect(x, options_y + header, width, 1.0)),
        title: title.then(|| rect(x + SHEET_TEXT_PAD, title_y, text_w, title_h)),
        message: message.then(|| {
            rect(
                x + SHEET_TEXT_PAD,
                title_y + title_h + if title { 4.0 } else { 0.0 },
                text_w,
                message_h,
            )
        }),
        input: None,
        buttons,
        row: false,
    }
}

/// The button Enter presses at first: the last regular button of an alert
/// (its default action), else the first.
fn default_button(styles: &[DialogButtonStyle], sheet: bool) -> Option<usize> {
    if styles.is_empty() {
        return None;
    }
    if sheet {
        return Some(0);
    }
    Some(
        (0..styles.len())
            .rev()
            .find(|i| styles[*i] == DialogButtonStyle::Default)
            .unwrap_or(0),
    )
}

/// The buttons in focus order: a sheet's options, then its cancel button
/// (as drawn); an alert's in order.
fn focus_order(count: usize, cancel: Option<usize>, sheet: bool) -> Vec<usize> {
    let mut order: Vec<usize> = (0..count)
        .filter(|i| !sheet || Some(*i) != cancel)
        .collect();
    if sheet && let Some(c) = cancel {
        order.push(c);
    }
    order
}

/// The target after (`step` 1) or before (-1) `current` in `order`,
/// wrapping around.
fn step_focus<T: Copy + PartialEq>(order: &[T], current: Option<T>, step: isize) -> Option<T> {
    let n = order.len() as isize;
    if n == 0 {
        return None;
    }
    let at = current.and_then(|c| order.iter().position(|i| *i == c));
    let next = match at {
        Some(at) => (at as isize + step).rem_euclid(n),
        None if step < 0 => n - 1,
        None => 0,
    };
    Some(order[next as usize])
}

// ---------------------------------------------------------------------------
// Dialogs

/// Where keyboard focus sits inside an active drawn dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DialogFocus {
    Input,
    Button(usize),
}

/// What a press on a dialog started on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Input,
    Button(usize),
    Card,
    Outside,
}

struct DialogTexts {
    title: Option<Label>,
    message: Option<Label>,
    buttons: Vec<Label>,
}

/// A dialog's laid-out state, made again when the surface's size or text
/// scale changes.
struct DialogLayout {
    size: (f32, f32),
    geometry: Geometry,
}

/// Inputs that invalidate a cached [`DialogField`] RichEdit recording.
#[derive(Clone, Copy, PartialEq, Eq)]
struct DialogFieldDrawnKey {
    gfx_gen: u64,
    font_gen: u64,
    params_gen: u64,
    text_params_ptr: usize,
    scale_bits: u32,
    size_px: (i32, i32),
    inset_y_px: i32,
    dark: bool,
    focused_origin: Option<(i32, i32)>,
}

struct DialogFieldDrawn {
    key: DialogFieldDrawnKey,
    list: ID2D1CommandList,
}

/// Measures single-line DirectWrite font metrics `(height, baseline)` in points
/// for the UI font at `font_size`.
fn measure_ui_font_line(font_size: f32) -> (f32, f32) {
    let factory = crate::gfx::dwrite();
    let family = HSTRING::from(&*crate::text::ui_family());
    let mut line = DWRITE_LINE_METRICS::default();
    let mut count = 0;
    // SAFETY: COM calls with valid strings and writable local out parameters.
    unsafe {
        if let Ok(format) = factory.CreateTextFormat(
            &family,
            None,
            DWRITE_FONT_WEIGHT(400),
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            font_size.max(1.0),
            &HSTRING::new(),
        ) && let Ok(layout) = factory.CreateTextLayout(&[], &format, 1.0e6, 1.0e6)
        {
            let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = layout.GetLineMetrics(Some(std::slice::from_mut(&mut line)), &mut count);
        }
    }
    if count > 0 && line.height > 0.0 {
        (line.height, line.baseline)
    } else {
        (font_size * 1.3, font_size)
    }
}

/// Inner content rectangle of the alert dialog's text input box (full box
/// height so single-line vertical centering matches `InputState`).
fn input_content_rect(r: Bounds<Points>) -> Bounds<Points> {
    rect(
        r.origin.x.0 + metrics::INPUT_PAD_X,
        r.origin.y.0,
        (r.size.width.0 - 2.0 * metrics::INPUT_PAD_X).max(1.0),
        r.size.height.0.max(1.0),
    )
}

/// Packs window client pixels `(x, y)` into a Win32 mouse message `LPARAM`.
fn mouse_lparam(x: i32, y: i32) -> isize {
    ((x as u16 as u32) | ((y as u16 as u32) << 16)) as i32 as isize
}

/// Cached single-line DirectWrite layout for an alert dialog input's placeholder.
struct PlaceholderLayout {
    width: f32,
    font_gen: u64,
    rtl: bool,
    layout: IDWriteTextLayout,
    height: f32,
}

/// The windowless RichEdit text field inside an alert dialog (`AlertDialogInput`).
struct DialogField {
    window: NodeId,
    editor: Option<Editor>,
    /// Fallback text if `msftedit.dll` could not create `editor`.
    fallback_text: RefCell<String>,
    placeholder_text: Option<String>,
    placeholder: RefCell<Option<PlaceholderLayout>>,
    font_size: f32,
    font_line: Cell<(f32, f32)>,
    native_line: Cell<Option<LineMetrics>>,
    font_generation: Cell<u64>,
    required: bool,
    origin: Cell<(i32, i32)>,
    size: Cell<(f32, f32)>,
    scale: Cell<f32>,
    dark: Cell<Option<bool>>,
    rtl: Cell<bool>,
    focused: Cell<bool>,
    active: Cell<bool>,
    caret_on: Cell<bool>,
    dragging: Cell<bool>,
    drawn: RefCell<Option<DialogFieldDrawn>>,
    last_text: RefCell<String>,
    last_selection: Cell<(u32, u32)>,
    #[cfg(feature = "dev")]
    test_composing: Cell<bool>,
    #[cfg(feature = "dev")]
    test_comp_range: Cell<Option<(u32, u32)>>,
}

impl DialogField {
    fn new(
        surface: &Surface,
        window: NodeId,
        serial: u64,
        spec: &DialogInput,
        font_size: f32,
    ) -> DialogField {
        let surface_key = surface.key();
        let redraw = move || {
            if let Some(surface) = Surface::by_key(surface_key)
                && let Some(root) = window_root(&surface, window)
            {
                root.changed();
            }
        };
        let after_timer = move || {
            if let Some(surface) = Surface::by_key(surface_key)
                && let Some((_, OverlayKind::Dialog(dialog))) = find(serial)
                && !dialog.closing.get()
            {
                dialog.sync_field(&surface);
            }
        };
        let editor = Editor::new(
            surface.hwnd(),
            Props {
                bits: DIALOG_FIELD_BITS,
                scroll: ES_AUTOHSCROLL,
                ..Props::default()
            },
            Box::new(redraw),
            Box::new(after_timer),
        );
        if let Some(e) = &editor {
            crate::text_input::configure_editor(e);
            e.show_in(shown_hwnd(surface, window));
        } else {
            log::error!("windows: no RichEdit for alert dialog input");
        }
        let font_line = measure_ui_font_line(font_size);
        let initial = pasted(&spec.text, false);
        let field = DialogField {
            window,
            editor,
            fallback_text: RefCell::new(initial.clone()),
            placeholder_text: spec.placeholder.clone(),
            placeholder: RefCell::new(None),
            font_size,
            font_line: Cell::new(font_line),
            native_line: Cell::new(None),
            font_generation: Cell::new(crate::text::font_generation()),
            required: spec.required,
            origin: Cell::new((0, 0)),
            size: Cell::new((0.0, 0.0)),
            scale: Cell::new(0.0),
            dark: Cell::new(None),
            rtl: Cell::new(surface.environment.get().rtl),
            focused: Cell::new(true),
            active: Cell::new(false),
            caret_on: Cell::new(true),
            dragging: Cell::new(false),
            drawn: RefCell::new(None),
            last_text: RefCell::new(initial.clone()),
            last_selection: Cell::new((0, 0)),
            #[cfg(feature = "dev")]
            test_composing: Cell::new(false),
            #[cfg(feature = "dev")]
            test_comp_range: Cell::new(None),
        };
        let scale = window_scale(surface, window);
        let is_dark = dark(surface);
        field.apply_formats(surface, scale, is_dark);
        if let Some(e) = &field.editor {
            let _drawing = e.drawing();
            if !initial.is_empty() {
                let _ = e.try_set_text(&initial);
                let _ = e.send(EM_EMPTYUNDOBUFFER, 0, 0);
            }
            if spec.select_all {
                e.select_all();
            } else {
                let len = field.utf16().len().min(i32::MAX as usize) as u32;
                let _ = e.try_set_selection(len, len);
            }
            e.clamp_selection();
            e.take_notes();
        }
        field.last_selection.set(field.selection());
        field
    }

    fn box_height(&self) -> f32 {
        metrics::INPUT_HEIGHT
            .max(self.font_line.get().0 + 2.0 * metrics::INPUT_PAD_Y)
            .ceil()
    }

    fn utf16(&self) -> Vec<u16> {
        let Some(e) = &self.editor else {
            return self.fallback_text.borrow().encode_utf16().collect();
        };
        let mut units = e.text_units();
        for u in &mut units {
            if *u == u16::from(b'\r') {
                *u = u16::from(b'\n');
            }
        }
        units
    }

    fn text(&self) -> String {
        String::from_utf16_lossy(&self.utf16())
    }

    fn is_empty(&self) -> bool {
        match &self.editor {
            Some(e) => e.is_empty(),
            None => self.fallback_text.borrow().is_empty(),
        }
    }

    fn is_composing(&self) -> bool {
        #[cfg(feature = "dev")]
        if self.test_composing.get() {
            return true;
        }
        self.editor.as_ref().is_some_and(Editor::is_composing)
    }

    fn selection(&self) -> (u32, u32) {
        let Some(e) = &self.editor else {
            let len = self.fallback_text.borrow().encode_utf16().count() as u32;
            return (len, len);
        };
        let (a, b) = e.selection();
        (a.min(b), a.max(b))
    }

    fn select_all(&self) {
        if let Some(e) = &self.editor {
            e.select_all();
            e.clamp_selection();
        }
    }

    fn set_selection(&self, start: u32, end: u32) {
        if let Some(e) = &self.editor {
            let _ = e.try_set_selection(start, end);
            e.clamp_selection();
        }
    }

    fn set_text(&self, text: &str) {
        let clean = pasted(text, false);
        if let Some(e) = &self.editor {
            let _ = e.try_set_text(&clean);
            let len = clean.encode_utf16().count().min(i32::MAX as usize) as u32;
            let _ = e.try_set_selection(len, len);
            e.clamp_selection();
        } else {
            *self.fallback_text.borrow_mut() = clean;
        }
    }

    fn selected_text(&self) -> Option<String> {
        let (start, end) = self.selection();
        let (start, end) = (start as usize, end as usize);
        if start >= end {
            return None;
        }
        let units = self.utf16();
        let start = start.min(units.len());
        let end = end.min(units.len());
        (start < end).then(|| String::from_utf16_lossy(&units[start..end]))
    }

    fn replace_selection(&self, text: &str) {
        if let Some(e) = &self.editor {
            let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
            e.send(EM_REPLACESEL, 1, wide.as_ptr() as isize);
        } else {
            self.fallback_text.borrow_mut().push_str(text);
        }
    }

    fn wake_caret(&self) {
        self.caret_on.set(true);
        crate::text_input::restart_blink();
    }

    fn client(&self) -> RECT {
        let (ox, oy) = self.origin.get();
        let s = self.scale.get().max(0.01);
        let (w, h) = self.size.get();
        let rw = (w * s).round().clamp(0.0, 32_000.0) as i32;
        let height = (h * s).round().clamp(0.0, 32_000.0) as i32;
        let (line_h, baseline) = self.font_line.get();
        let center_px = (((h - line_h) / 2.0) * s).round() as i64;
        let mut top = i64::from(oy).saturating_add(center_px);
        let extent = if let Some(native) = self.native_line.get() {
            let base_px = (baseline * s).round() as i64;
            top = top
                .saturating_add(base_px)
                .saturating_sub(i64::from(native.ascent));
            height.max(native.height.clamp(0, 32_000))
        } else {
            height
        };
        let top = top.clamp(-32_000, 32_000) as i32;
        RECT {
            left: ox,
            top,
            right: ox.saturating_add(rw),
            bottom: top.saturating_add(extent.clamp(0, 32_000)),
        }
    }

    fn apply_formats(&self, surface: &Surface, scale: f32, is_dark: bool) {
        let Some(e) = &self.editor else {
            return;
        };
        let s = scale.max(0.01);
        let twips = 1440.0 / richedit::dpi(surface.hwnd());
        let p = Palette::new(is_dark);
        let rtl = surface.environment.get().rtl;
        let generation = crate::text::font_generation();
        if self.font_generation.replace(generation) != generation {
            self.font_line.set(measure_ui_font_line(self.font_size));
            self.placeholder.borrow_mut().take();
        }
        self.scale.set(s);
        self.dark.set(Some(is_dark));
        self.rtl.set(rtl);
        self.native_line.set(None);
        let family = crate::text::ui_family();
        let line_h = self.font_line.get().0;
        e.update(
            |props| {
                let cf = &mut props.char_format;
                cf.Base.dwMask =
                    CFM_FACE | CFM_CHARSET | CFM_SIZE | CFM_WEIGHT | CFM_COLOR | CFM_LCID;
                cf.Base.yHeight = (self.font_size * s * twips).round() as i32;
                cf.wWeight = 400;
                cf.Base.dwEffects = Default::default();
                cf.Base.crTextColor = crate::text_input::colorref(p.text);
                crate::text_input::copy_face_name(&mut cf.Base.szFaceName, &family);
                cf.Base.bCharSet = ANSI_CHARSET;
                cf.lcid = 0;
                let pf = &mut props.para_format;
                pf.Base.dwMask = PFM_ALIGNMENT | PFM_LINESPACING | PFM_RTLPARA;
                pf.Base.wAlignment = PFA_LEFT;
                pf.Base.Anonymous.wEffects = if rtl { 0x0001 } else { 0 };
                pf.bLineSpacingRule = 4;
                pf.dyLineSpacing = (line_h * s * twips).round() as i32;
                props.bits = DIALOG_FIELD_BITS;
                props.scroll = ES_AUTOHSCROLL;
                props.highlight = None;
            },
            TXTBIT_CHARFORMATCHANGE | TXTBIT_PARAFORMATCHANGE | TXTBIT_SCROLLBARCHANGE,
        );
    }

    fn update_client(&self, surface: &Surface, content: Bounds<Points>, scale: f32) {
        let Some(e) = &self.editor else {
            return;
        };
        let s = scale.max(0.01);
        let ox = (content.origin.x.0 * s).round().clamp(-32_000.0, 32_000.0) as i32;
        let oy = (content.origin.y.0 * s).round().clamp(-32_000.0, 32_000.0) as i32;
        self.origin.set((ox, oy));
        self.size.set((content.size.width.0, content.size.height.0));
        e.show_in(shown_hwnd(surface, self.window));
        if self.native_line.get().is_none() && !self.is_composing() {
            let width = (content.size.width.0 * s).round().clamp(0.0, 32_000.0) as i32;
            let height = (content.size.height.0 * s).round().clamp(0.0, 32_000.0) as i32;
            if width > 0
                && height > 0
                && let Ok(line) = e.line_metrics(width, height)
                && line.height > 0
            {
                self.native_line.set(Some(line));
            }
        }
        let client = self.client();
        let old = e.props().client;
        if old != client {
            let size = |r: RECT| (r.right - r.left, r.bottom - r.top);
            let resized = if size(old) != size(client) {
                TXTBIT_EXTENTCHANGE
            } else {
                0
            };
            if old != RECT::default() {
                e.shift_caret(client.left - old.left, client.top - old.top);
            }
            e.update(|p| p.client = client, TXTBIT_CLIENTRECTCHANGE | resized);
        }
    }

    fn placeholder_layout(&self, width: f32, rtl: bool) -> Option<(IDWriteTextLayout, f32)> {
        let text = self.placeholder_text.as_deref().filter(|t| !t.is_empty())?;
        let font_gen = crate::text::font_generation();
        if let Some(cached) = &*self.placeholder.borrow()
            && (cached.width - width).abs() < 0.25
            && cached.font_gen == font_gen
            && cached.rtl == rtl
        {
            return Some((cached.layout.clone(), cached.height));
        }
        let factory = crate::gfx::dwrite();
        let family = HSTRING::from(&*crate::text::ui_family());
        let units: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: COM calls with valid strings and live DirectWrite objects.
        let built = unsafe {
            let format = factory
                .CreateTextFormat(
                    &family,
                    None,
                    DWRITE_FONT_WEIGHT(400),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    self.font_size.max(1.0),
                    &HSTRING::new(),
                )
                .ok()?;
            let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = format.SetReadingDirection(if rtl {
                DWRITE_READING_DIRECTION_RIGHT_TO_LEFT
            } else {
                DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
            });
            let layout = factory
                .CreateTextLayout(&units, &format, width.max(1.0), 1.0e6)
                .ok()?;
            if let Ok(ellipsis) = factory.CreateEllipsisTrimmingSign(&format) {
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = layout.SetTrimming(&trim, Some(&ellipsis));
            }
            crate::text::apply_variation_selectors_for_family(&layout, &units, None, 400, false);
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut m);
            Some((layout, m.height))
        }?;
        *self.placeholder.borrow_mut() = Some(PlaceholderLayout {
            width,
            font_gen,
            rtl,
            layout: built.0.clone(),
            height: built.1,
        });
        Some(built)
    }

    fn record(
        &self,
        cx: &DrawCx<'_>,
        surface: &Surface,
        e: &Editor,
        bounds: RECT,
        key: DialogFieldDrawnKey,
    ) {
        let (ox, oy) = self.origin.get();
        let s = cx.scale.max(0.01);
        let list = crate::decor::layer::with_context(cx.gfx, |dc| {
            // SAFETY: COM calls on a command-list context nobody else draws with;
            // `EndDraw` follows `BeginDraw`, and the list is closed before use.
            unsafe {
                let list = dc.CreateCommandList().ok()?;
                dc.SetTarget(&list);
                dc.SetDpi(96.0 * s, 96.0 * s);
                let params = cx.dc.GetTextRenderingParams().ok();
                dc.SetTextRenderingParams(params.as_ref());
                dc.BeginDraw();
                let k = richedit::target_scale(surface.hwnd(), s);
                dc.SetTransform(&Matrix3x2 {
                    M11: k,
                    M12: 0.0,
                    M21: 0.0,
                    M22: k,
                    M31: -ox as f32 / s,
                    M32: -oy as f32 / s,
                });
                let drawn = e.draw(dc.as_raw(), bounds);
                let ended = dc.EndDraw(None, None);
                dc.SetTarget(None);
                (drawn && ended.is_ok() && list.Close().is_ok()).then_some(list)
            }
        })
        .flatten();
        if let Some(list) = list {
            *self.drawn.borrow_mut() = Some(DialogFieldDrawn { key, list });
            e.clear_visual_dirty();
        }
    }

    fn draw(&self, cx: &mut DrawCx<'_>, surface: &Surface, content: Bounds<Points>, p: &Palette) {
        let Some(e) = &self.editor else {
            return;
        };
        let _drawing = e.drawing();
        let fonts_changed = self.font_generation.get() != crate::text::font_generation();
        let scale_changed = self.scale.get() != cx.scale;
        let dark_changed = self.dark.get() != Some(cx.dark);
        let rtl = surface.environment.get().rtl;
        let rtl_changed = self.rtl.get() != rtl;
        if fonts_changed || scale_changed || dark_changed || rtl_changed {
            self.apply_formats(surface, cx.scale, cx.dark);
        }
        self.update_client(surface, content, cx.scale);
        let bounds = self.client();
        let key = DialogFieldDrawnKey {
            gfx_gen: crate::gfx::generation(),
            font_gen: self.font_generation.get(),
            params_gen: crate::text::rendering_params_generation(),
            text_params_ptr: cx.text_params.as_ref().map_or(0, |p| p.as_raw() as usize),
            scale_bits: cx.scale.to_bits(),
            size_px: (
                (bounds.right - bounds.left).max(0),
                (bounds.bottom - bounds.top).max(0),
            ),
            inset_y_px: bounds.top - self.origin.get().1,
            dark: cx.dark,
            focused_origin: self.focused.get().then(|| self.origin.get()),
        };
        {
            let mut drawn = self.drawn.borrow_mut();
            if drawn.as_ref().is_some_and(|d| d.key.gfx_gen != key.gfx_gen) {
                *drawn = None;
            }
        }
        if e.is_visual_dirty() || self.drawn.borrow().as_ref().is_none_or(|d| d.key != key) {
            self.record(cx, surface, e, bounds, key);
        }
        let world = cx.transform;
        cx.set_transform(
            Mat4::new()
                .translate(content.origin.x.0, content.origin.y.0)
                .then(&world),
        );
        cx.push_clip_rect(
            0.0,
            1.0,
            content.size.width.0,
            (content.size.height.0 - 3.0).max(1.0),
        );
        if e.is_empty()
            && let Some((placeholder, ph_h)) = self.placeholder_layout(content.size.width.0, rtl)
        {
            let y = (content.size.height.0 - ph_h) / 2.0;
            // SAFETY: a COM call between BeginDraw and EndDraw.
            unsafe {
                cx.dc.DrawTextLayout(
                    Vector2 { X: 0.0, Y: y },
                    &placeholder,
                    cx.solid(p.input_placeholder),
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }
        }
        if let Some(drawn) = &*self.drawn.borrow() {
            // SAFETY: a COM call between BeginDraw and EndDraw.
            unsafe {
                cx.dc.DrawImage(
                    &drawn.list,
                    None,
                    None,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    D2D1_COMPOSITE_MODE_SOURCE_OVER,
                );
            }
        }
        let caret = e.caret();
        if self.focused.get() && self.active.get() && self.caret_on.get() && caret.shown {
            let (ox, oy) = self.origin.get();
            let s = self.scale.get().max(0.01);
            let x = caret.x.saturating_sub(ox) as f32 / s;
            let y = caret.y.saturating_sub(oy) as f32 / s;
            let cw = (caret.width as f32 / s).max(1.0 / s);
            let ch = caret.height as f32 / s;
            let snap = (x * s).round() / s;
            // SAFETY: a COM call between BeginDraw and EndDraw.
            unsafe {
                cx.dc
                    .FillRectangle(&rect_f(snap, y, cw, ch), cx.solid(p.text));
            }
        }
        cx.pop();
        cx.set_transform(world);
    }

    fn set_editor_active(&self, active: bool) {
        if self.active.replace(active) != active {
            self.dragging.set(false);
            self.caret_on.set(true);
            if let Some(e) = &self.editor {
                let sel = (active && !self.is_composing()).then(|| self.selection());
                e.set_focus(active);
                if let Some((start, end)) = sel {
                    // Re-assert selection after WM_SETFOCUS so RichEdit UI
                    // activation never drops `select_all` or a prior selection.
                    self.set_selection(start, end);
                }
            }
            if active {
                self.wake_caret();
            }
        }
    }

    fn notify_composition(&self, surface: &Surface, action: NOTIFY_IME_INDEX) {
        #[cfg(feature = "dev")]
        if self.end_test_composition(action == CPS_CANCEL) {
            return;
        }
        let hwnd = shown_hwnd(surface, self.window);
        if hwnd.is_invalid() {
            return;
        }
        let dispatch_end = crate::text_input::notify_ime_hwnd(hwnd, action);
        #[cfg(test)]
        if dispatch_end && let Some(surface_rc) = Surface::by_key(surface.key()) {
            // Mirror `window.rs` synchronously dispatching WM_IME_ENDCOMPOSITION
            // while ImmNotifyIME is on the stack (`system::ime` before `text_input::ime`).
            if ime(
                &surface_rc,
                hwnd,
                WM_IME_ENDCOMPOSITION,
                WPARAM(0),
                LPARAM(0),
            )
            .is_none()
            {
                let _ = crate::text_input::ime(
                    &surface_rc,
                    hwnd,
                    WM_IME_ENDCOMPOSITION,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        let _ = dispatch_end;
    }

    #[cfg(feature = "dev")]
    fn end_test_composition(&self, cancel: bool) -> bool {
        if !self.test_composing.replace(false) {
            return false;
        }
        let Some(e) = &self.editor else {
            self.test_comp_range.set(None);
            return true;
        };
        if cancel && let Some((start, from_end)) = self.test_comp_range.get() {
            let len = self.utf16().len() as u32;
            let end = len.saturating_sub(from_end).max(start);
            e.send(EM_SETSEL, start as usize, end as isize);
            let empty = [0u16];
            e.send(EM_REPLACESEL, 0, empty.as_ptr() as isize);
        }
        self.test_comp_range.set(None);
        e.end_composition();
        true
    }
}

/// The native window currently showing dialog window `window`.
fn shown_hwnd(surface: &Surface, window: NodeId) -> HWND {
    if window != ROOT_ID {
        crate::app_window::hwnd_of(surface, window).unwrap_or_else(|| surface.hwnd())
    } else {
        surface.hwnd()
    }
}

/// DPI scale of `window` (points to device pixels).
fn window_scale(surface: &Surface, window: NodeId) -> f32 {
    if window != ROOT_ID
        && let Some(hwnd) = crate::app_window::hwnd_of(surface, window)
        && !hwnd.is_invalid()
    {
        return crate::window::dpi(hwnd) as f32 / 96.0;
    }
    surface.scale().max(0.01)
}

/// An alert or action sheet, hosted by the root over the whole surface
/// (it takes every pointer event: the dialog is modal).
struct DialogItem {
    /// The window of the app's own showing it (`ROOT_ID`: the main one).
    window: NodeId,
    key: u64,
    /// The UI thread of the surface: the answer is posted back to it.
    ui: crate::window::UiThread,
    serial: u64,
    id: u32,
    sheet: bool,
    cancelable: bool,
    cancel: Option<usize>,
    /// The accent button (an alert's default action).
    default: Option<usize>,
    /// The button Return chooses from the text field (`dialog_default_button`:
    /// last `DialogButtonStyle::Default`, `None` when the alert has none).
    return_button: Option<usize>,
    styles: Vec<DialogButtonStyle>,
    texts: DialogTexts,
    /// Optional single-line text field (`AlertDialogInput`, alerts only).
    field: Option<DialogField>,
    layout: RefCell<Option<DialogLayout>>,
    hover: Cell<Option<Target>>,
    pressed: Cell<Option<Target>>,
    focus: Cell<Option<DialogFocus>>,
    /// The focus was moved with the keyboard: a button's focus ring shows.
    keyboard: Cell<bool>,
    opacity: Cell<f32>,
    /// Answered: fading out, no more input.
    closing: Cell<bool>,
    /// The dialog's title text, for UI Automation.
    title: Option<String>,
    /// The dialog's message text, for UI Automation.
    message: Option<String>,
    /// The buttons' texts, in order.
    labels: Vec<String>,
}

impl DialogItem {
    fn button_enabled(&self, index: usize) -> bool {
        let Some(&style) = self.styles.get(index) else {
            return false;
        };
        let Some(field) = &self.field else {
            return true;
        };
        !field.required || style == DialogButtonStyle::Cancel || !field.is_empty()
    }

    fn focus_stops(&self) -> Vec<DialogFocus> {
        let mut stops = Vec::with_capacity(self.styles.len() + usize::from(self.field.is_some()));
        if self.field.is_some() {
            stops.push(DialogFocus::Input);
        }
        for index in focus_order(self.styles.len(), self.cancel, self.sheet) {
            if self.button_enabled(index) {
                stops.push(DialogFocus::Button(index));
            }
        }
        stops
    }

    fn button_stops(&self) -> Vec<DialogFocus> {
        focus_order(self.styles.len(), self.cancel, self.sheet)
            .into_iter()
            .filter(|&index| self.button_enabled(index))
            .map(DialogFocus::Button)
            .collect()
    }

    fn geometry(&self, size: (f32, f32)) -> Geometry {
        let mut layout = self.layout.borrow_mut();
        if let Some(l) = &*layout
            && l.size == size
        {
            return l.geometry.clone();
        }
        let t = &self.texts;
        let input_h = self.field.as_ref().map_or(0.0, DialogField::box_height);
        let measure = |part: Part, width: f32| match part {
            Part::Title => t.title.as_ref().map_or((0.0, 0.0), |l| l.measure(width)),
            Part::Message => t.message.as_ref().map_or((0.0, 0.0), |l| l.measure(width)),
            Part::Input => (0.0, input_h),
            Part::Button(i) => t.buttons.get(i).map_or((0.0, 0.0), |l| l.measure(width)),
        };
        let geometry = if self.sheet {
            layout_sheet(
                size,
                t.title.is_some(),
                t.message.is_some(),
                t.buttons.len(),
                self.cancel,
                &measure,
            )
        } else {
            layout_alert(
                size,
                t.title.is_some(),
                t.message.is_some(),
                self.field.is_some(),
                t.buttons.len(),
                &measure,
            )
        };
        if let (Some(l), Some(r)) = (&t.title, geometry.title) {
            l.fit(r.size.width.0, r.size.height.0);
        }
        if let (Some(l), Some(r)) = (&t.message, geometry.message) {
            l.fit(r.size.width.0, r.size.height.0);
        }
        for (l, r) in t.buttons.iter().zip(&geometry.buttons) {
            let pad = if self.sheet {
                metrics::SHEET_TEXT_PAD
            } else {
                metrics::BUTTON_PAD
            };
            l.fit(r.size.width.0 - 2.0 * pad, r.size.height.0);
        }
        *layout = Some(DialogLayout {
            size,
            geometry: geometry.clone(),
        });
        geometry
    }

    fn current_size(&self, surface: &Surface) -> (f32, f32) {
        let root_size = window_root(surface, self.window)
            .and_then(|r| {
                r.try_state()
                    .map(|s| (s.frame.size.width.0, s.frame.size.height.0))
            })
            .unwrap_or((0.0, 0.0));
        if root_size.0 > 0.0 && root_size.1 > 0.0 {
            root_size
        } else {
            let env = surface.environment.get();
            (env.window.width.0, env.window.height.0)
        }
    }

    fn sync_field_geometry(&self, surface: &Surface) -> Option<Bounds<Points>> {
        let field = self.field.as_ref()?;
        let size = self.current_size(surface);
        let input_rect = if size.0 > 0.0 && size.1 > 0.0 {
            self.geometry(size).input?
        } else {
            self.layout.borrow().as_ref()?.geometry.input?
        };
        let content = input_content_rect(input_rect);
        let scale = window_scale(surface, self.window);
        if let Some(e) = &field.editor {
            let _drawing = e.drawing();
            field.update_client(surface, content, scale);
        }
        Some(content)
    }

    fn activate_field(&self, surface: &Surface) {
        let Some(field) = &self.field else {
            return;
        };
        let _ = self.sync_field_geometry(surface);
        let focused = self.focus.get() == Some(DialogFocus::Input);
        field.focused.set(focused);
        let active = focused && crate::text_input::window_active_in(surface, self.window);
        field.set_editor_active(active);
    }

    fn deactivate_field(&self, surface: &Surface) {
        let Some(field) = &self.field else {
            return;
        };
        if field.is_composing() {
            field.notify_composition(surface, CPS_COMPLETE);
        }
        field.set_editor_active(false);
    }

    fn set_focus(
        &self,
        surface: &Rc<Surface>,
        next: Option<DialogFocus>,
        keyboard: bool,
        select_all_on_enter: bool,
    ) {
        let prev = self.focus.get();
        let was_input = prev == Some(DialogFocus::Input);
        let now_input = next == Some(DialogFocus::Input);
        if let Some(field) = &self.field
            && was_input
            && !now_input
        {
            if field.is_composing() {
                field.notify_composition(surface, CPS_COMPLETE);
                self.sync_field(surface);
            }
            field.focused.set(false);
            field.set_editor_active(false);
        }
        self.focus.set(next);
        self.keyboard.set(keyboard);
        if let Some(field) = &self.field {
            if was_input && !now_input {
                crate::text_input::update_ime(surface);
                crate::text_input::update_blink();
            } else if !was_input && now_input {
                let _ = self.sync_field_geometry(surface);
                field.focused.set(true);
                let active = crate::text_input::window_active_in(surface, self.window);
                field.set_editor_active(active);
                if select_all_on_enter {
                    field.select_all();
                }
                field.wake_caret();
                self.sync_field(surface);
                crate::text_input::update_ime(surface);
                crate::text_input::update_blink();
            }
        }
        self.invalidate();
        if prev != next {
            crate::access::system_dialog_focus_changed(surface, self.serial, next);
        }
    }

    /// Reconciles RichEdit edits/selection changes with required-button state
    /// and UI Automation notifications.
    fn sync_field(&self, surface: &Rc<Surface>) {
        let Some(field) = &self.field else {
            return;
        };
        if let Some(e) = &field.editor {
            let _ = e.take_notes();
            if !field.is_composing() {
                e.clamp_selection();
            }
        }
        let new_text = field.text();
        let new_sel = field.selection();
        let (text_changed, old_empty) = {
            let mut last = field.last_text.borrow_mut();
            let changed = *last != new_text;
            let was_empty = last.is_empty();
            if changed {
                *last = new_text.clone();
            }
            (changed, was_empty)
        };
        let sel_changed = field.last_selection.replace(new_sel) != new_sel;
        let mut enabled_changes = Vec::new();
        let mut move_focus_to_input = false;
        if text_changed && field.required {
            let now_empty = new_text.is_empty();
            if old_empty != now_empty {
                for (i, &style) in self.styles.iter().enumerate() {
                    if style != DialogButtonStyle::Cancel {
                        enabled_changes.push((i, !now_empty));
                    }
                }
                if let Some(Target::Button(i)) = self.hover.get()
                    && !self.button_enabled(i)
                {
                    self.hover.set(None);
                }
                if let Some(DialogFocus::Button(i)) = self.focus.get()
                    && !self.button_enabled(i)
                {
                    move_focus_to_input = true;
                }
            }
        }
        if text_changed || sel_changed || !enabled_changes.is_empty() {
            crate::access::system_dialog_input_changed(
                surface,
                self.serial,
                text_changed.then_some(new_text.as_str()),
                sel_changed,
                &enabled_changes,
            );
        }
        if move_focus_to_input {
            self.set_focus(
                surface,
                Some(DialogFocus::Input),
                self.keyboard.get(),
                false,
            );
        } else {
            self.invalidate();
        }
    }

    fn target(&self, x: f32, y: f32) -> Target {
        let Some(g) = self.layout.borrow().as_ref().map(|l| l.geometry.clone()) else {
            return Target::Outside;
        };
        let inside = |r: &Bounds<Points>| {
            x >= r.origin.x.0
                && y >= r.origin.y.0
                && x < r.origin.x.0 + r.size.width.0
                && y < r.origin.y.0 + r.size.height.0
        };
        if g.input.as_ref().is_some_and(inside) {
            Target::Input
        } else if let Some(i) = g.buttons.iter().position(inside) {
            Target::Button(i)
        } else if g.cards.iter().any(inside) {
            Target::Card
        } else {
            Target::Outside
        }
    }

    fn invalidate(&self) {
        if let Some(surface) = Surface::by_key(self.key)
            && let Some(root) = window_root(&surface, self.window)
        {
            root.changed();
        }
    }

    /// Answers with button `index` (-1: dismissed), once; after the
    /// current event, as answering removes the item.
    fn answer(&self, index: i32) {
        if self.closing.get() {
            return;
        }
        if let Some(surface) = Surface::by_key(self.key) {
            self.deactivate_field(&surface);
        }
        if self.closing.replace(true) {
            return;
        }
        let value = self.field.as_ref().map(DialogField::text);
        crate::access::clear_sibling_cache();
        let (key, serial, id) = (self.key, self.serial, self.id);
        self.ui.invoke(move || {
            let Some(surface) = Surface::by_key(key) else {
                return;
            };
            remove_overlay(&surface, serial);
            surface.event(ROOT_ID, EventKind::Dialog, dialog_answer(id, index, value));
        });
    }

    /// Escape: the cancel button, else dismissed when cancelable.
    fn escape(&self) {
        match self.cancel {
            Some(cancel) => self.answer(cancel as i32),
            None if self.cancelable => self.answer(-1),
            None => {}
        }
    }

    fn copy_field(&self, surface: &Surface) {
        if let Some(field) = &self.field
            && let Some(text) = field.selected_text()
        {
            let _ = write_dialog_clipboard_text(shown_hwnd(surface, self.window), &text);
        }
    }

    fn cut_field(&self, surface: &Rc<Surface>) {
        let Some(field) = &self.field else {
            return;
        };
        if field.is_composing() {
            return;
        }
        if let Some(text) = field.selected_text()
            && write_dialog_clipboard_text(shown_hwnd(surface, self.window), &text)
        {
            field.replace_selection("");
            field.wake_caret();
            self.sync_field(surface);
        }
    }

    fn paste_field(&self, surface: &Rc<Surface>) {
        let Some(field) = &self.field else {
            return;
        };
        if field.is_composing() {
            return;
        }
        let Some(text) = read_dialog_clipboard_text() else {
            return;
        };
        let clean = pasted(&text, false);
        if !clean.is_empty() {
            field.replace_selection(&clean);
            field.wake_caret();
            self.sync_field(surface);
        }
    }

    fn open_field_context_menu(&self, surface: &Rc<Surface>, at: Option<POINT>) {
        use nsh_core::desktop::MenuRole;

        use crate::chrome::{Action, LocalItem};
        let Some(field) = &self.field else {
            return;
        };
        if self.focus.get() != Some(DialogFocus::Input) {
            self.set_focus(surface, Some(DialogFocus::Input), false, false);
        }
        let (start, end) = field.selection();
        let len = field.utf16().len() as u32;
        let selected = start != end;
        let can_undo = field
            .editor
            .as_ref()
            .is_some_and(|e| e.send(EM_CANUNDO, 0, 0).0.0 != 0);
        let composing = field.is_composing();
        let serial = self.serial;
        let action = move |f: fn(&DialogItem, &Rc<Surface>)| -> Action {
            Rc::new(move |s: &Rc<Surface>| {
                if let Some(d) = dialog_if_active(s.key(), serial) {
                    f(&d, s);
                }
            })
        };
        let delete = surface.chrome.labels.borrow().delete.clone();
        let item =
            |role: Option<MenuRole>, label: &str, enabled: bool, action: Action| LocalItem::Item {
                role,
                label: label.to_owned(),
                enabled,
                action,
            };
        let items = vec![
            item(
                Some(MenuRole::Undo),
                "",
                can_undo,
                action(|d, s| {
                    if let Some(field) = &d.field
                        && let Some(e) = &field.editor
                    {
                        e.send(EM_UNDO, 0, 0);
                        field.wake_caret();
                        d.sync_field(s);
                    }
                }),
            ),
            LocalItem::Separator,
            item(
                Some(MenuRole::Cut),
                "",
                !composing && selected,
                action(DialogItem::cut_field),
            ),
            item(
                Some(MenuRole::Copy),
                "",
                selected,
                action(|d, s| d.copy_field(s)),
            ),
            item(
                Some(MenuRole::Paste),
                "",
                !composing && dialog_clipboard_has_text(),
                action(DialogItem::paste_field),
            ),
            item(
                None,
                delete.as_deref().unwrap_or("Delete"),
                selected,
                action(|d, s| {
                    if let Some(field) = &d.field
                        && let Some(e) = &field.editor
                    {
                        e.send(WM_CLEAR, 0, 0);
                        field.wake_caret();
                        d.sync_field(s);
                    }
                }),
            ),
            LocalItem::Separator,
            item(
                Some(MenuRole::SelectAll),
                "",
                len > 0 && !(start == 0 && end >= len),
                action(|d, s| {
                    if let Some(field) = &d.field {
                        field.select_all();
                        field.wake_caret();
                        d.sync_field(s);
                    }
                }),
            ),
        ];
        crate::chrome::popup_actions_at(
            surface,
            items,
            at,
            at.is_some() && surface.environment.get().rtl,
        );
    }

    fn field_menu_anchor(&self, surface: &Surface) -> Option<POINT> {
        let r = self.layout.borrow().as_ref()?.geometry.input?;
        let scale = window_scale(surface, self.window);
        let rtl = surface.environment.get().rtl;
        let x = if rtl {
            r.origin.x.0 + r.size.width.0
        } else {
            r.origin.x.0
        };
        let mut p = POINT {
            x: (x * scale).round() as i32,
            y: ((r.origin.y.0 + r.size.height.0) * scale).round() as i32,
        };
        let hwnd = shown_hwnd(surface, self.window);
        if hwnd.is_invalid() {
            return None;
        }
        // SAFETY: `hwnd` is a live window handle and `p` is a writable local point.
        unsafe { ClientToScreen(hwnd, &mut p).as_bool().then_some(p) }
    }

    fn key(&self, surface: &Rc<Surface>, event: &KeyEvent) {
        if !event.down || self.closing.get() {
            return;
        }
        let m = event.modifiers;
        if self.focus.get() == Some(DialogFocus::Input)
            && let Some(field) = &self.field
        {
            let _ = self.sync_field_geometry(surface);
            match event.vk {
                VK_TAB if !m.ctrl && !m.alt && !m.meta => {
                    if field.is_composing() {
                        field.notify_composition(surface, CPS_COMPLETE);
                        self.sync_field(surface);
                    }
                    let stops = self.focus_stops();
                    let next = step_focus(&stops, self.focus.get(), if m.shift { -1 } else { 1 });
                    self.set_focus(surface, next, true, next == Some(DialogFocus::Input));
                }
                VK_RETURN if !m.ctrl && !m.alt && !m.meta => {
                    if field.is_composing() {
                        field.notify_composition(surface, CPS_COMPLETE);
                        self.sync_field(surface);
                    } else if let Some(i) = self.return_button
                        && self.button_enabled(i)
                    {
                        self.answer(i as i32);
                    }
                }
                VK_ESCAPE => {
                    if field.is_composing() {
                        field.notify_composition(surface, CPS_CANCEL);
                        self.sync_field(surface);
                    } else {
                        self.escape();
                    }
                }
                VK_LEFT | VK_RIGHT | VK_HOME | VK_END if !m.alt => {
                    if let Some(e) = &field.editor {
                        crate::text_input::send_key_to(e, event.vk, m);
                        field.wake_caret();
                        self.sync_field(surface);
                    }
                }
                VK_BACK | VK_DELETE => {
                    if event.vk == VK_DELETE && m.shift && !m.ctrl && m.alt {
                        return;
                    }
                    if event.vk == VK_DELETE && m.shift && !m.ctrl {
                        self.cut_field(surface);
                    } else if let Some(e) = &field.editor {
                        crate::text_input::send_key_to(e, event.vk, m);
                        field.wake_caret();
                        self.sync_field(surface);
                    }
                }
                _ if m.ctrl && !m.alt => match event.vk {
                    0x41 if !m.shift => {
                        field.select_all();
                        field.wake_caret();
                        self.sync_field(surface);
                    }
                    0x43 | VK_INSERT if !m.shift => self.copy_field(surface),
                    0x58 if !m.shift => self.cut_field(surface),
                    0x56 => self.paste_field(surface),
                    0x5A if !m.shift => {
                        if let Some(e) = &field.editor {
                            e.send(EM_UNDO, 0, 0);
                            field.wake_caret();
                            self.sync_field(surface);
                        }
                    }
                    0x59 | 0x5A => {
                        if let Some(e) = &field.editor
                            && e.send(EM_CANREDO, 0, 0).0.0 != 0
                        {
                            e.send(EM_REDO, 0, 0);
                            field.wake_caret();
                            self.sync_field(surface);
                        }
                    }
                    _ => {}
                },
                VK_INSERT if m.shift && !m.ctrl && !m.alt => self.paste_field(surface),
                VK_APPS if !m.ctrl && !m.alt && !m.shift => {
                    let at = self.field_menu_anchor(surface);
                    self.open_field_context_menu(surface, at);
                    crate::input::mark_keyboard_context_menu_opened(surface);
                }
                VK_F10 if m.shift && !m.ctrl && !m.alt => {
                    let at = self.field_menu_anchor(surface);
                    self.open_field_context_menu(surface, at);
                    crate::input::mark_keyboard_context_menu_opened(surface);
                }
                _ => {}
            }
            return;
        }
        let (stops, step) = match event.vk {
            VK_TAB if !m.ctrl && !m.alt && !m.meta => {
                (self.focus_stops(), if m.shift { -1 } else { 1 })
            }
            VK_RIGHT | VK_DOWN => (self.button_stops(), 1),
            VK_LEFT | VK_UP => (self.button_stops(), -1),
            VK_RETURN | VK_SPACE => {
                if let Some(DialogFocus::Button(i)) = self.focus.get()
                    && self.button_enabled(i)
                {
                    self.answer(i as i32);
                }
                return;
            }
            VK_ESCAPE => return self.escape(),
            _ => return,
        };
        let next = step_focus(&stops, self.focus.get(), step);
        self.set_focus(surface, next, true, next == Some(DialogFocus::Input));
    }

    fn char_input(&self, surface: &Rc<Surface>, text: &str) {
        if self.closing.get() || self.focus.get() != Some(DialogFocus::Input) {
            return;
        }
        let Some(field) = &self.field else {
            return;
        };
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if text.is_empty() {
            return;
        }
        let _ = self.sync_field_geometry(surface);
        if let Some(e) = &field.editor {
            crate::text_input::type_text_to(e, &text);
        } else {
            field.fallback_text.borrow_mut().push_str(&text);
        }
        field.wake_caret();
        self.sync_field(surface);
    }

    fn ime(
        &self,
        surface: &Rc<Surface>,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        if self.closing.get() || self.focus.get() != Some(DialogFocus::Input) {
            return None;
        }
        let field = self.field.as_ref()?;
        let e = field.editor.as_ref()?;
        let lparam = if msg == WM_IME_SETCONTEXT {
            // The composition is drawn inside the field, not in the IME's own window.
            LPARAM(lparam.0 & !(ISC_SHOWUICOMPOSITIONWINDOW as isize))
        } else {
            lparam
        };
        if matches!(msg, WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION) {
            let _ = self.sync_field_geometry(surface);
        }
        let (result, handled) = e.send(msg, wparam.0, lparam.0);
        if matches!(
            msg,
            WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION
        ) {
            field.wake_caret();
            self.sync_field(surface);
        }
        if handled {
            Some(result)
        } else {
            // SAFETY: default handling of the window's IME message.
            Some(unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) })
        }
    }

    fn pointer_in_field(&self, surface: &Rc<Surface>, event: &ItemPointer) -> bool {
        let Some(field) = &self.field else {
            return false;
        };
        let Some(content) = self.sync_field_geometry(surface) else {
            return false;
        };
        let (ox, oy) = field.origin.get();
        let s = field.scale.get().max(0.01);
        let dx = (event.x - content.origin.x.0) * s;
        let dy = (event.y - content.origin.y.0) * s;
        let x = i64::from(ox)
            .saturating_add(if dx.is_finite() { dx.round() as i64 } else { 0 })
            .clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i32;
        let y = i64::from(oy)
            .saturating_add(if dy.is_finite() { dy.round() as i64 } else { 0 })
            .clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i32;
        let mut keys = 0;
        if event.modifiers.shift {
            keys |= MK_SHIFT;
        }
        if event.modifiers.ctrl {
            keys |= MK_CONTROL;
        }
        let msg = match event.kind {
            PointerKind::Down => {
                if self.focus.get() != Some(DialogFocus::Input) {
                    self.set_focus(surface, Some(DialogFocus::Input), false, false);
                } else if self.keyboard.replace(false) {
                    self.invalidate();
                }
                if field.is_composing() {
                    field.notify_composition(surface, CPS_COMPLETE);
                }
                if event.clicks >= 3 {
                    field.select_all();
                    field.wake_caret();
                    self.sync_field(surface);
                    return true;
                }
                field.dragging.set(true);
                keys |= MK_LBUTTON;
                if event.clicks == 2 {
                    WM_LBUTTONDBLCLK
                } else {
                    WM_LBUTTONDOWN
                }
            }
            PointerKind::Move => {
                if !field.dragging.get() {
                    return false;
                }
                keys |= MK_LBUTTON;
                WM_MOUSEMOVE
            }
            PointerKind::Up | PointerKind::Cancel => {
                if !field.dragging.replace(false) {
                    return false;
                }
                WM_LBUTTONUP
            }
            PointerKind::Leave => return false,
        };
        if let Some(e) = &field.editor {
            crate::text_input::with_modifiers(event.modifiers, || {
                e.send(msg, keys, mouse_lparam(x, y));
            });
            field.wake_caret();
        }
        self.sync_field(surface);
        true
    }
}

impl Hosted for DialogItem {
    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
        use metrics::*;
        let opacity = self.opacity.get();
        if opacity <= 0.0 {
            return;
        }
        let g = self.geometry(size);
        let p = Palette::new(cx.dark);
        if opacity < 1.0 {
            cx.push_opacity(opacity);
        }
        // SAFETY: a COM call between BeginDraw and EndDraw.
        unsafe {
            cx.dc
                .FillRectangle(&rect_f(0.0, 0.0, size.0, size.1), cx.solid(p.scrim))
        };
        // Opening and closing scale the cards a little around their middle.
        let world = cx.transform;
        if opacity < 1.0
            && let Some(first) = g.cards.first()
        {
            let last = g.cards.last().unwrap_or(first);
            let (mx, my) = (
                first.origin.x.0 + first.size.width.0 / 2.0,
                (first.origin.y.0 + last.origin.y.0 + last.size.height.0) / 2.0,
            );
            let s = 1.0 + 0.04 * (1.0 - opacity);
            cx.set_transform(
                Mat4::new()
                    .translate(mx, my)
                    .scale(s, s)
                    .translate(-mx, -my)
                    .then(&world),
            );
        }
        for card in &g.cards {
            draw_shadow(cx, *card, RADIUS, 8.0, if cx.dark { 0.6 } else { 0.25 });
            fill_rounded(cx, *card, RADIUS, p.card);
        }
        if let (Some(footer), Some(card)) = (g.footer, g.cards.first()) {
            // The footer's band, its bottom corners the card's.
            cx.push_clip_rounded_shapes(*card, nsh_core::CornerRadii::all(Points(RADIUS)));
            // SAFETY: a COM call between BeginDraw and EndDraw.
            unsafe {
                cx.dc.FillRectangle(
                    &rect_f(
                        footer.origin.x.0,
                        footer.origin.y.0,
                        footer.size.width.0,
                        footer.size.height.0,
                    ),
                    cx.solid(p.footer),
                )
            };
            cx.pop();
        }
        for card in &g.cards {
            stroke_rounded(cx, *card, RADIUS, p.stroke, 1.0);
        }
        if let Some(sep) = g.separator {
            // SAFETY: a COM call between BeginDraw and EndDraw.
            unsafe {
                cx.dc.FillRectangle(
                    &rect_f(
                        sep.origin.x.0,
                        sep.origin.y.0,
                        sep.size.width.0,
                        sep.size.height.0,
                    ),
                    cx.solid(p.separator),
                )
            };
        }
        let t = &self.texts;
        if let (Some(l), Some(r)) = (&t.title, g.title) {
            l.draw(
                cx,
                r.origin.x.0,
                r.origin.y.0,
                if self.sheet { p.secondary } else { p.text },
            );
        }
        if let (Some(l), Some(r)) = (&t.message, g.message) {
            l.draw(
                cx,
                r.origin.x.0,
                r.origin.y.0,
                if self.sheet { p.secondary } else { p.text },
            );
        }
        let hover = self.hover.get();
        if let (Some(field), Some(r)) = (&self.field, g.input) {
            let is_focused = self.focus.get() == Some(DialogFocus::Input);
            let fill = if is_focused {
                p.input_bg_focused
            } else if hover == Some(Target::Input) {
                p.input_bg_hover
            } else {
                p.input_bg
            };
            fill_rounded(cx, r, BUTTON_RADIUS, fill);
            stroke_rounded(cx, r, BUTTON_RADIUS, p.input_stroke, 1.0);
            // Windows 11 TextBox bottom border: 2 pt accent when focused, 1 pt strong stroke otherwise.
            cx.push_clip_rounded_shapes(r, nsh_core::CornerRadii::all(Points(BUTTON_RADIUS)));
            let bar_h = if is_focused { 2.0 } else { 1.0 };
            let bar_color = if is_focused {
                p.accent
            } else {
                p.input_bottom_stroke
            };
            // SAFETY: a COM call between BeginDraw and EndDraw.
            unsafe {
                cx.dc.FillRectangle(
                    &rect_f(
                        r.origin.x.0,
                        r.origin.y.0 + r.size.height.0 - bar_h,
                        r.size.width.0,
                        bar_h,
                    ),
                    cx.solid(bar_color),
                );
            }
            cx.pop();
            if let Some(surface) = Surface::by_key(self.key) {
                field.draw(cx, &surface, input_content_rect(r), &p);
            }
        }
        let hover_button = match hover {
            Some(Target::Button(i)) => Some(i),
            _ => None,
        };
        let pressed = match self.pressed.get() {
            Some(Target::Button(i)) => Some(i),
            _ => None,
        };
        for (i, (label, r)) in t.buttons.iter().zip(&g.buttons).enumerate() {
            let style = self.styles[i];
            let enabled = self.button_enabled(i);
            let (is_hover, is_pressed) = (
                enabled && hover_button == Some(i),
                enabled && pressed == Some(i) && hover_button == Some(i),
            );
            let text = if self.sheet {
                if is_hover || is_pressed {
                    let a = if is_pressed { 2.0 } else { 1.0 };
                    let c = p.row_hover;
                    fill_rounded(
                        cx,
                        *r,
                        BUTTON_RADIUS,
                        with_alpha(c, (c.0 & 0xff) as f32 / 255.0 * a),
                    );
                }
                match style {
                    DialogButtonStyle::Destructive => p.critical,
                    _ => p.text,
                }
            } else {
                let accent = Some(i) == self.default;
                let filled = accent || style == DialogButtonStyle::Destructive;
                if !enabled {
                    let (fill, text) = if filled {
                        (p.button_disabled_filled, p.button_disabled_filled_text)
                    } else {
                        (p.button_disabled, p.button_disabled_text)
                    };
                    fill_rounded(cx, *r, BUTTON_RADIUS, fill);
                    if !filled {
                        stroke_rounded(cx, *r, BUTTON_RADIUS, p.button_disabled_stroke, 1.0);
                    }
                    text
                } else {
                    let (fill, text) = match style {
                        DialogButtonStyle::Destructive => (p.critical, Color(0xffff_ffff)),
                        _ if accent => (p.accent, p.accent_text),
                        _ => (p.button, p.text),
                    };
                    let fill = match (filled, is_pressed, is_hover) {
                        (true, true, _) => mix(fill, p.card, 0.2),
                        (true, false, true) => mix(fill, p.card, 0.1),
                        (false, true, _) => p.button_pressed,
                        (false, false, true) => p.button_hover,
                        _ => fill,
                    };
                    fill_rounded(cx, *r, BUTTON_RADIUS, fill);
                    if !filled {
                        stroke_rounded(cx, *r, BUTTON_RADIUS, p.button_stroke, 1.0);
                    }
                    if is_pressed && !filled {
                        p.secondary
                    } else {
                        text
                    }
                }
            };
            let pad = if self.sheet {
                SHEET_TEXT_PAD
            } else {
                BUTTON_PAD
            };
            label.draw(cx, r.origin.x.0 + pad, r.origin.y.0, text);
            if self.keyboard.get() && self.focus.get() == Some(DialogFocus::Button(i)) {
                let ring = rect(
                    r.origin.x.0 - 3.0,
                    r.origin.y.0 - 3.0,
                    r.size.width.0 + 6.0,
                    r.size.height.0 + 6.0,
                );
                stroke_rounded(cx, ring, BUTTON_RADIUS + 3.0, p.focus, 2.0);
            }
        }
        cx.set_transform(world);
        if opacity < 1.0 {
            cx.pop();
        }
    }

    fn hit(&self, _x: f32, _y: f32, _size: (f32, f32)) -> bool {
        // Modal: nothing behind it takes the pointer, until it is answered.
        !self.closing.get()
    }

    fn bypasses_box_only(&self) -> bool {
        true
    }

    fn pointer(&self, event: &ItemPointer) -> bool {
        if self.closing.get() {
            return true;
        }
        let target = self.target(event.x, event.y);
        let over = match target {
            Target::Input => Some(Target::Input),
            Target::Button(i) if self.button_enabled(i) => Some(Target::Button(i)),
            _ => None,
        };
        let dragging_field = self.field.as_ref().is_some_and(|f| f.dragging.get());
        if dragging_field || (matches!(event.kind, PointerKind::Down) && target == Target::Input) {
            if let Some(surface) = Surface::by_key(self.key) {
                let _ = self.pointer_in_field(&surface, event);
            }
            let next_hover = if matches!(event.kind, PointerKind::Leave) {
                None
            } else if self.field.as_ref().is_some_and(|f| f.dragging.get()) {
                self.hover.get()
            } else {
                over
            };
            if self.hover.replace(next_hover) != next_hover {
                self.invalidate();
            }
            return true;
        }
        if self.hover.replace(over) != over {
            self.invalidate();
        }
        match event.kind {
            PointerKind::Down => {
                let press_target = match target {
                    Target::Button(i) if !self.button_enabled(i) => Target::Card,
                    other => other,
                };
                self.pressed.set(Some(press_target));
                // Pointer input hides the keyboard focus ring.
                if self.keyboard.replace(false) {
                    self.invalidate();
                }
                if over.is_some() {
                    self.invalidate();
                }
            }
            PointerKind::Up => {
                let pressed = self.pressed.take();
                match (pressed, target) {
                    (Some(Target::Button(a)), Target::Button(b))
                        if a == b && self.button_enabled(a) =>
                    {
                        self.answer(a as i32)
                    }
                    (Some(Target::Outside), Target::Outside) if self.cancelable => self.answer(-1),
                    _ => {}
                }
                self.invalidate();
            }
            PointerKind::Cancel | PointerKind::Leave => {
                self.pressed.set(None);
                self.hover.set(None);
                self.invalidate();
            }
            PointerKind::Move => {}
        }
        true
    }

    fn cursor(&self, x: f32, y: f32) -> Option<Cursor> {
        if self.target(x, y) == Target::Input {
            Some(Cursor::Text)
        } else {
            Some(Cursor::Arrow)
        }
    }
}

/// Shows `dialog` over the surface: a card in the middle (an alert) or at
/// the bottom (an action sheet) over a dimmed backdrop. Answers the
/// button's index; -1 when dismissed (a click outside or Escape, when
/// cancelable); Escape presses the cancel button when there is one.
pub(crate) fn show_dialog(surface: &Rc<Surface>, window: NodeId, dialog: &AlertDialogRequest) {
    // `AlertDialog` always brings the app's actions (it rejects none): no
    // label of NSH's own.
    let buttons = &dialog.buttons[..];
    let styles: Vec<DialogButtonStyle> = buttons.iter().map(|b| b.style).collect();
    let cancel = styles.iter().position(|s| *s == DialogButtonStyle::Cancel);
    let fs = surface.font_scale();
    let sheet = dialog.sheet;
    let (title_size, title_weight, text_align) = if sheet {
        (13.0, 400, DWRITE_TEXT_ALIGNMENT_CENTER)
    } else {
        (20.0, 600, DWRITE_TEXT_ALIGNMENT_LEADING)
    };
    let texts = DialogTexts {
        title: dialog
            .title
            .as_deref()
            .and_then(|t| Label::new(t, title_size * fs, title_weight, text_align, true)),
        message: dialog.message.as_deref().and_then(|t| {
            Label::new(
                t,
                if sheet { 13.0 } else { 14.0 } * fs,
                400,
                text_align,
                true,
            )
        }),
        buttons: buttons
            .iter()
            .filter_map(|b| {
                let weight = if sheet && b.style == DialogButtonStyle::Cancel {
                    600
                } else {
                    400
                };
                Label::new(
                    &b.text,
                    14.0 * fs,
                    weight,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    false,
                )
            })
            .collect(),
    };
    if texts.buttons.len() != buttons.len() {
        log::error!("windows: cannot lay out the dialog's text");
        let value = dialog
            .input
            .as_ref()
            .filter(|_| !sheet)
            .map(|input| input.text.clone());
        return surface.event(
            ROOT_ID,
            EventKind::Dialog,
            dialog_answer(dialog.id, -1, value),
        );
    }
    let default = default_button(&styles, sheet);
    let return_button = (!sheet).then(|| dialog_default_button(buttons)).flatten();
    let serial = next_serial();
    let field = dialog
        .input
        .as_ref()
        .filter(|_| !sheet)
        .map(|spec| DialogField::new(surface, window, serial, spec, 14.0 * fs));
    let initial_focus = if field.is_some() {
        Some(DialogFocus::Input)
    } else {
        default.map(DialogFocus::Button)
    };
    let item = Rc::new(DialogItem {
        window,
        key: surface.key(),
        ui: surface.ui_thread(),
        serial,
        id: dialog.id,
        sheet,
        cancelable: dialog.cancelable,
        cancel,
        default: if sheet { None } else { default },
        return_button,
        styles,
        texts,
        field,
        layout: RefCell::new(None),
        hover: Cell::new(None),
        pressed: Cell::new(None),
        focus: Cell::new(initial_focus),
        keyboard: Cell::new(false),
        opacity: Cell::new(0.0),
        closing: Cell::new(false),
        title: dialog.title.clone(),
        message: dialog.message.clone(),
        labels: buttons.iter().map(|b| b.text.clone()).collect(),
    });
    add_overlay(surface, serial, OverlayKind::Dialog(item));
}

/// Snapshot of an active drawn alert dialog's text input field, for UI Automation.
pub(crate) struct DialogInputAccess {
    /// Accessible name (placeholder when non-empty, else dialog title/message).
    pub(crate) name: Option<String>,
    /// Current UTF-16 text in the field.
    pub(crate) utf16: Vec<u16>,
    /// Current UTF-16 selection `(start, end)`.
    pub(crate) selection: (u32, u32),
    /// Laid-out input box rectangle in window root points.
    pub(crate) rect: Option<Bounds<Points>>,
    /// Whether the field is required (`AlertDialogInput::required`).
    pub(crate) required: bool,
}

/// Snapshot of an active drawn alert dialog or action sheet, for UI Automation.
pub(crate) struct DialogAccess {
    /// Window owning this dialog (`ROOT_ID`: the main window).
    pub(crate) window: NodeId,
    /// Unique serial identifying this dialog instance.
    pub(crate) serial: u64,
    /// True for an action sheet, false for a centered alert dialog.
    pub(crate) sheet: bool,
    /// Dialog title text.
    pub(crate) title: Option<String>,
    /// Dialog description/message text.
    pub(crate) message: Option<String>,
    /// Optional alert text field state.
    pub(crate) input: Option<DialogInputAccess>,
    /// Button labels, indexed by button index.
    pub(crate) labels: Vec<String>,
    /// Whether each button is currently enabled, indexed by button index.
    pub(crate) enabled: Vec<bool>,
    /// Currently focused dialog part (text field or button index), if any.
    pub(crate) focus: Option<DialogFocus>,
    /// Button indices in visual / keyboard focus order.
    pub(crate) order: Vec<usize>,
    /// Laid-out card rectangles in window root points.
    pub(crate) cards: Vec<Bounds<Points>>,
    /// Laid-out title rectangle in window root points.
    pub(crate) title_rect: Option<Bounds<Points>>,
    /// Laid-out message rectangle in window root points.
    pub(crate) message_rect: Option<Bounds<Points>>,
    /// Laid-out button rectangles in window root points, indexed by button index.
    pub(crate) buttons: Vec<Bounds<Points>>,
}

impl DialogAccess {
    pub(crate) fn button_enabled(&self, index: usize) -> bool {
        self.enabled.get(index).copied().unwrap_or(false)
    }
}

fn topmost_dialog_in(key: u64, window: NodeId) -> Option<Rc<DialogItem>> {
    OVERLAYS.with(|overlays| {
        overlays.borrow().iter().rev().find_map(|o| match &o.kind {
            OverlayKind::Dialog(d) if o.key == key && d.window == window && !d.closing.get() => {
                Some(d.clone())
            }
            _ => None,
        })
    })
}

fn dialog_if_active(key: u64, serial: u64) -> Option<Rc<DialogItem>> {
    let window = OVERLAYS.with(|overlays| {
        overlays.borrow().iter().find_map(|o| match &o.kind {
            OverlayKind::Dialog(d) if o.key == key && o.serial == serial && !d.closing.get() => {
                Some(d.window)
            }
            _ => None,
        })
    })?;
    topmost_dialog_in(key, window).filter(|d| d.serial == serial)
}

fn dialog_snapshot(surface: &Surface, d: &DialogItem) -> DialogAccess {
    let size = d.current_size(surface);
    let geometry = if size.0 > 0.0 && size.1 > 0.0 {
        d.geometry(size)
    } else {
        d.layout
            .borrow()
            .as_ref()
            .map(|l| l.geometry.clone())
            .unwrap_or_default()
    };
    let input = d.field.as_ref().map(|field| {
        let name = field
            .placeholder_text
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| d.title.as_deref().filter(|s| !s.is_empty()))
            .or_else(|| d.message.as_deref().filter(|s| !s.is_empty()))
            .map(str::to_owned);
        DialogInputAccess {
            name,
            utf16: field.utf16(),
            selection: field.selection(),
            rect: geometry.input,
            required: field.required,
        }
    });
    let enabled = (0..d.labels.len()).map(|i| d.button_enabled(i)).collect();
    DialogAccess {
        window: d.window,
        serial: d.serial,
        sheet: d.sheet,
        title: d.title.clone(),
        message: d.message.clone(),
        input,
        labels: d.labels.clone(),
        enabled,
        focus: d.focus.get(),
        order: focus_order(d.styles.len(), d.cancel, d.sheet),
        cards: geometry.cards,
        title_rect: geometry.title,
        message_rect: geometry.message,
        buttons: geometry.buttons,
    }
}

/// The active (topmost, non-closing) drawn dialog in `window`, for UI Automation.
pub(crate) fn active_dialog(surface: &Surface, window: NodeId) -> Option<DialogAccess> {
    let d = topmost_dialog_in(surface.key(), window)?;
    Some(dialog_snapshot(surface, &d))
}

/// The drawn dialog `serial` if it is still the active (topmost, non-closing)
/// dialog in its window, for UI Automation providers.
pub(crate) fn dialog_access(surface: &Surface, serial: u64) -> Option<DialogAccess> {
    let d = dialog_if_active(surface.key(), serial)?;
    Some(dialog_snapshot(surface, &d))
}

/// Moves focus to the text field of active drawn dialog `serial` (UIA `SetFocus`).
pub(crate) fn focus_dialog_input(surface: &Rc<Surface>, serial: u64) -> bool {
    let Some(d) = dialog_if_active(surface.key(), serial) else {
        return false;
    };
    if d.field.is_none() {
        return false;
    }
    d.set_focus(surface, Some(DialogFocus::Input), true, false);
    true
}

/// Moves focus to enabled button `index` of active drawn dialog `serial` (UIA `SetFocus`).
pub(crate) fn focus_dialog_button(surface: &Rc<Surface>, serial: u64, index: usize) -> bool {
    let Some(d) = dialog_if_active(surface.key(), serial) else {
        return false;
    };
    if !d.button_enabled(index) {
        return false;
    }
    d.set_focus(surface, Some(DialogFocus::Button(index)), true, false);
    true
}

/// Sets the text of active drawn dialog `serial`'s input field (UIA `IValueProvider::SetValue`).
pub(crate) fn set_dialog_input_value(surface: &Rc<Surface>, serial: u64, text: &str) -> bool {
    let Some(d) = dialog_if_active(surface.key(), serial) else {
        return false;
    };
    let Some(field) = &d.field else {
        return false;
    };
    if field.is_composing() {
        field.notify_composition(surface, CPS_CANCEL);
    }
    field.set_text(text);
    field.wake_caret();
    d.sync_field(surface);
    true
}

/// Sets the UTF-16 selection of active drawn dialog `serial`'s input field (UIA `ITextRangeProvider::Select`).
pub(crate) fn set_dialog_input_selection(
    surface: &Rc<Surface>,
    serial: u64,
    start: u32,
    end: u32,
) -> bool {
    let Some(d) = dialog_if_active(surface.key(), serial) else {
        return false;
    };
    let Some(field) = &d.field else {
        return false;
    };
    field.set_selection(start, end);
    if d.focus.get() == Some(DialogFocus::Input) {
        field.wake_caret();
    }
    d.sync_field(surface);
    true
}

/// Invokes enabled button `index` of active drawn dialog `serial` (UIA `IInvokeProvider`).
pub(crate) fn invoke_dialog_button(surface: &Surface, serial: u64, index: usize) -> bool {
    let Some(d) = dialog_if_active(surface.key(), serial) else {
        return false;
    };
    if !d.button_enabled(index) {
        return false;
    }
    d.answer(index as i32);
    true
}

/// Native windows on `surface` whose topmost active drawn dialog currently has
/// focus in its text field, so `text_input::update_ime` keeps their IME enabled.
pub(crate) fn ime_hwnds(surface: &Surface) -> Vec<HWND> {
    let mut windows: Vec<NodeId> = Vec::new();
    let mut hwnds = Vec::new();
    OVERLAYS.with(|overlays| {
        for overlay in overlays.borrow().iter().rev() {
            if overlay.key != surface.key() {
                continue;
            }
            let OverlayKind::Dialog(d) = &overlay.kind;
            if d.closing.get() || windows.contains(&d.window) {
                continue;
            }
            windows.push(d.window);
            if d.field.is_some() && d.focus.get() == Some(DialogFocus::Input) {
                let hwnd = shown_hwnd(surface, d.window);
                if !hwnd.is_invalid() && !hwnds.contains(&hwnd) {
                    hwnds.push(hwnd);
                }
            }
        }
    });
    hwnds
}

/// Updates RichEdit activation for active drawn dialogs on `surface` after a
/// Win32 window focus change (`WM_SETFOCUS` / `WM_KILLFOCUS`).
pub(crate) fn window_focus_changed(surface: &Surface) {
    let dialogs: Vec<Rc<DialogItem>> = {
        let mut seen = Vec::new();
        let mut out = Vec::new();
        OVERLAYS.with(|overlays| {
            for overlay in overlays.borrow().iter().rev() {
                if overlay.key != surface.key() {
                    continue;
                }
                let OverlayKind::Dialog(d) = &overlay.kind;
                if d.closing.get() || seen.contains(&d.window) {
                    continue;
                }
                seen.push(d.window);
                if d.field.is_some() {
                    out.push(d.clone());
                }
            }
        });
        out
    };
    for d in dialogs {
        if let Some(field) = &d.field {
            let active = d.focus.get() == Some(DialogFocus::Input)
                && crate::text_input::window_active_in(surface, d.window);
            field.set_editor_active(active);
            d.invalidate();
        }
    }
}

/// Whether any topmost active drawn dialog on this thread currently has a
/// blinking caret in its text field.
pub(crate) fn has_blinking_caret() -> bool {
    let mut seen: Vec<(u64, NodeId)> = Vec::new();
    OVERLAYS.with(|overlays| {
        for overlay in overlays.borrow().iter().rev() {
            let OverlayKind::Dialog(d) = &overlay.kind;
            if d.closing.get() || seen.contains(&(overlay.key, d.window)) {
                continue;
            }
            seen.push((overlay.key, d.window));
            if let Some(field) = &d.field
                && d.focus.get() == Some(DialogFocus::Input)
                && field.active.get()
                && let Some(surface) = Surface::by_key(overlay.key)
                && surface.composing()
            {
                return true;
            }
        }
        false
    })
}

/// Toggles the caret blink phase on every active drawn dialog text field.
pub(crate) fn toggle_caret_phase() {
    let dialogs: Vec<Rc<DialogItem>> = {
        let mut seen: Vec<(u64, NodeId)> = Vec::new();
        let mut out = Vec::new();
        OVERLAYS.with(|overlays| {
            for overlay in overlays.borrow().iter().rev() {
                let OverlayKind::Dialog(d) = &overlay.kind;
                if d.closing.get() || seen.contains(&(overlay.key, d.window)) {
                    continue;
                }
                seen.push((overlay.key, d.window));
                if let Some(field) = &d.field
                    && d.focus.get() == Some(DialogFocus::Input)
                    && field.active.get()
                    && let Some(surface) = Surface::by_key(overlay.key)
                    && surface.composing()
                {
                    out.push(d.clone());
                }
            }
        });
        out
    };
    for d in dialogs {
        if let Some(field) = &d.field {
            field.caret_on.set(!field.caret_on.get());
            d.invalidate();
        }
    }
}

/// Secondary click at `(x, y)` (input-root points): opens the edit context
/// menu when over an active dialog's text field, and swallows right-clicks
/// elsewhere while a modal dialog covers the window.
pub(crate) fn context_menu(surface: &Rc<Surface>, x: f32, y: f32) -> bool {
    let Some(dialog) = topmost_dialog_in(surface.key(), surface.input_root().id()) else {
        return false;
    };
    if dialog.target(x, y) == Target::Input {
        dialog.open_field_context_menu(surface, None);
    }
    true
}

/// Characters typed (`WM_CHAR`, test agent `type_text`): routes into an active
/// drawn dialog's focused text field and swallows typing while any modal dialog
/// covers the window so background inputs never receive it.
pub(crate) fn char_input(surface: &Rc<Surface>, text: &str) -> bool {
    let Some(dialog) = topmost_dialog_in(surface.key(), surface.input_root().id()) else {
        return false;
    };
    dialog.char_input(surface, text);
    true
}

/// IME messages for `hwnd`: `None` when no modal dialog covers that window;
/// `Some(result)` when a modal dialog owns the window (routing to its focused
/// text field or falling through to `DefWindowProcW`, never to background views).
pub(crate) fn ime(
    surface: &Rc<Surface>,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<Option<LRESULT>> {
    let window = crate::window::app_window_root(hwnd).unwrap_or(ROOT_ID);
    let dialog = topmost_dialog_in(surface.key(), window)?;
    Some(dialog.ime(surface, hwnd, msg, wparam, lparam))
}

/// Test agent paste into a focused alert dialog text field.
#[cfg(feature = "dev")]
pub(crate) fn paste_focused(
    surface: &Surface,
    content: nsh_core::PasteEvent,
) -> Result<(), String> {
    let dialog =
        topmost_dialog_in(surface.key(), surface.input_root().id()).ok_or("no dialog is shown")?;
    let field = dialog
        .field
        .as_ref()
        .filter(|_| dialog.focus.get() == Some(DialogFocus::Input))
        .ok_or("no focused dialog input to paste into")?;
    if field.is_composing() {
        return Ok(());
    }
    let clean = pasted(&content.text, false);
    if !clean.is_empty() {
        field.replace_selection(&clean);
        field.wake_caret();
        if let Some(surface) = Surface::by_key(surface.key()) {
            dialog.sync_field(&surface);
        }
    }
    Ok(())
}

/// Test agent IME composition in a focused alert dialog text field.
#[cfg(feature = "dev")]
pub(crate) fn compose_focused(surface: &Surface, text: &str) -> Result<(), String> {
    let dialog =
        topmost_dialog_in(surface.key(), surface.input_root().id()).ok_or("no dialog is shown")?;
    let field = dialog
        .field
        .as_ref()
        .filter(|_| dialog.focus.get() == Some(DialogFocus::Input))
        .ok_or("no focused dialog input to compose into")?;
    let e = field.editor.as_ref().ok_or("dialog input has no editor")?;
    if field.is_composing() && !field.test_composing.get() {
        return Err("an input method composes in the field already".into());
    }
    if !field.test_composing.get() && text.is_empty() {
        return Ok(());
    }
    if !field.test_composing.replace(true) {
        let (start, end) = field.selection();
        let len = field.utf16().len() as u32;
        field
            .test_comp_range
            .set(Some((start, len.saturating_sub(end))));
        e.start_composition();
    } else if let Some((start, from_end)) = field.test_comp_range.get() {
        let len = field.utf16().len() as u32;
        let end = len.saturating_sub(from_end).max(start);
        e.send(EM_SETSEL, start as usize, end as isize);
    }
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    e.send(EM_REPLACESEL, 0, wide.as_ptr() as isize);
    if text.is_empty() {
        field.test_composing.set(false);
        field.test_comp_range.set(None);
        e.end_composition();
    }
    if let Some(surface) = Surface::by_key(surface.key()) {
        dialog.sync_field(&surface);
    }
    Ok(())
}

/// Where a user presses to answer the newest dialog on `surface` (root
/// points): the middle of its button titled `button`, or outside its card
/// to close it without one (`None`; only a dialog that can be closed so).
#[cfg(feature = "dev")]
pub(crate) fn dialog_point(
    surface: &Rc<Surface>,
    button: Option<&str>,
) -> Result<(f32, f32), String> {
    let dialog = OVERLAYS
        .with(|o| {
            o.borrow().iter().rev().find_map(|o| match &o.kind {
                OverlayKind::Dialog(d) if o.key == surface.key() && !d.closing.get() => {
                    Some(d.clone())
                }
                _ => None,
            })
        })
        .ok_or("no dialog is shown")?;
    let layout = dialog.layout.borrow();
    let layout = layout.as_ref().ok_or("the dialog is not drawn yet")?;
    match button {
        Some(text) => {
            let index = dialog
                .labels
                .iter()
                .position(|l| l == text)
                .ok_or_else(|| format!("the dialog has no button {text:?}"))?;
            let r = layout
                .geometry
                .buttons
                .get(index)
                .ok_or("the dialog's button is not laid out")?;
            Ok((
                r.origin.x.0 + r.size.width.0 / 2.0,
                r.origin.y.0 + r.size.height.0 / 2.0,
            ))
        }
        None if dialog.cancelable => Ok((1.0, 1.0)),
        None => Err("the dialog can only be answered with a button".into()),
    }
}

/// Whether a dialog shows over `window` (and is not already closing).
pub(crate) fn dialog_shown_in(surface: &Surface, window: NodeId) -> bool {
    OVERLAYS.with(|overlays| {
        overlays.borrow().iter().any(|overlay| {
            overlay.key == surface.key()
                && matches!(&overlay.kind, OverlayKind::Dialog(d)
                    if d.window == window && !d.closing.get())
        })
    })
}

/// Whether a dialog shows over the app: it owns the keyboard, so a view
/// under it hears no key releases either.
pub(crate) fn dialog_shown(surface: &Surface) -> bool {
    // The dialog is modal over the window that showed it, not the app:
    // another window's keyboard is its own.
    dialog_shown_in(surface, surface.input_root().id())
}

/// Keys while a dialog shows over the app (it is modal: every key goes to
/// it). Enter and Space press the focused button (the default action at
/// first), Escape cancels, Tab and the arrows move between the buttons.
/// True when handled.
pub(crate) fn key(surface: &Rc<Surface>, event: &KeyEvent) -> bool {
    // The key belongs to the window that received it: a dialog in another
    // window does not hear it.
    let window = surface.input_root().id();
    let top = OVERLAYS.with(|o| {
        o.borrow().iter().rev().find_map(|o| match &o.kind {
            OverlayKind::Dialog(d)
                if o.key == surface.key() && d.window == window && !d.closing.get() =>
            {
                Some(d.clone())
            }
            _ => None,
        })
    });
    match top {
        Some(dialog) => {
            dialog.key(surface, event);
            true
        }
        None => false,
    }
}

// ---------------------------------------------------------------------------
// The clipboard

/// Bounded retry count for transient `OpenClipboard` contention.
const CLIPBOARD_OPEN_ATTEMPTS: usize = 6;
/// Delay between `OpenClipboard` retry attempts (at most ~25 ms total).
const CLIPBOARD_RETRY_DELAY: Duration = Duration::from_millis(5);

/// Opens the system clipboard with bounded retries to survive transient locks
/// held by clipboard managers or other processes.
fn open_clipboard(owner: Option<HWND>) -> bool {
    use windows::Win32::System::DataExchange::OpenClipboard;
    for attempt in 0..CLIPBOARD_OPEN_ATTEMPTS {
        // SAFETY: opens the process clipboard, optionally owned by `owner`.
        if unsafe { OpenClipboard(owner).is_ok() } {
            return true;
        }
        if attempt + 1 < CLIPBOARD_OPEN_ATTEMPTS {
            std::thread::sleep(CLIPBOARD_RETRY_DELAY);
        }
    }
    false
}

/// Puts `text` (Unicode text) and, when given, `html` (`HTML Format`) on
/// the clipboard together, owned by `owner`.
pub(crate) fn set_clipboard_item(owner: HWND, text: &str, html: Option<&str>) -> bool {
    let units: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let text: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    let unicode = u32::from(windows::Win32::System::Ole::CF_UNICODETEXT.0);
    let mut formats = vec![(unicode, text)];
    if let Some(html) = html {
        let mut html = clipboard::cf_html(html).into_bytes();
        html.push(0);
        formats.push((html_format(), html));
    }
    let formats: Vec<(u32, &[u8])> = formats
        .iter()
        .map(|(kind, bytes)| (*kind, bytes.as_slice()))
        .collect();
    set_clipboard_formats(owner, &formats)
}

/// Puts `text` on the clipboard (Unicode text), owned by `owner`.
pub(crate) fn set_clipboard_text(owner: HWND, text: &str) -> bool {
    #[cfg(feature = "terminal")]
    if crate::terminal::clipboard_write(text) {
        return true;
    }
    let unicode = u32::from(windows::Win32::System::Ole::CF_UNICODETEXT.0);
    let bytes: Vec<u8> = text
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    set_clipboard_formats(owner, &[(unicode, &bytes)])
}

fn write_dialog_clipboard_text(owner: HWND, text: &str) -> bool {
    #[cfg(test)]
    if let Some(written) = tests::try_write_dialog_clipboard(owner, text) {
        return written;
    }
    set_clipboard_text(owner, text)
}

fn read_dialog_clipboard_text() -> Option<String> {
    #[cfg(test)]
    if let Some(text) = tests::try_read_dialog_clipboard() {
        return text;
    }
    clipboard_text()
}

fn dialog_clipboard_has_text() -> bool {
    #[cfg(test)]
    if let Some(text) = tests::try_read_dialog_clipboard() {
        return text.is_some();
    }
    clipboard_has_text()
}

/// The clipboard's text, if it has some.
pub(crate) fn clipboard_text() -> Option<String> {
    #[cfg(feature = "terminal")]
    if let Some(text) = crate::terminal::clipboard_read() {
        return Some(text);
    }
    use windows::Win32::{
        Foundation::HGLOBAL,
        System::{
            DataExchange::{CloseClipboard, GetClipboardData, IsClipboardFormatAvailable},
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::CF_UNICODETEXT,
        },
    };
    // SAFETY: the clipboard is opened and closed here; the data is read
    // while locked and copied out.
    unsafe {
        IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)).ok()?;
        if !open_clipboard(None) {
            return None;
        }
        let text = GetClipboardData(u32::from(CF_UNICODETEXT.0))
            .ok()
            .and_then(|h| {
                let memory = HGLOBAL(h.0);
                let ptr = GlobalLock(memory) as *const u16;
                if ptr.is_null() {
                    return None;
                }
                let max = GlobalSize(memory) / 2;
                let units = std::slice::from_raw_parts(ptr, max);
                let len = units.iter().position(|u| *u == 0).unwrap_or(max);
                let text = String::from_utf16_lossy(&units[..len]);
                let _ = GlobalUnlock(memory);
                Some(text)
            });
        let _ = CloseClipboard();
        text
    }
}

/// The clipboard format browsers, Office and the Snipping Tool put PNG
/// images in.
fn png_format() -> u32 {
    use windows::{Win32::System::DataExchange::RegisterClipboardFormatW, core::w};
    // SAFETY: a plain registration of a constant name.
    unsafe { RegisterClipboardFormatW(w!("PNG")) }
}

/// The bytes of clipboard `format`, if it holds that format.
fn clipboard_bytes(format: u32) -> Option<Vec<u8>> {
    use windows::Win32::{
        Foundation::HGLOBAL,
        System::{
            DataExchange::{CloseClipboard, GetClipboardData, IsClipboardFormatAvailable},
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        },
    };
    // SAFETY: the clipboard is opened and closed here; the data is read
    // while locked and copied out.
    unsafe {
        IsClipboardFormatAvailable(format).ok()?;
        if !open_clipboard(None) {
            return None;
        }
        let bytes = GetClipboardData(format).ok().and_then(|h| {
            let memory = HGLOBAL(h.0);
            let ptr = GlobalLock(memory) as *const u8;
            if ptr.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(ptr, GlobalSize(memory)).to_vec();
            let _ = GlobalUnlock(memory);
            Some(bytes)
        });
        let _ = CloseClipboard();
        bytes
    }
}

/// Windows' `HTML Format` (CF_HTML).
fn html_format() -> u32 {
    use windows::{Win32::System::DataExchange::RegisterClipboardFormatW, core::w};
    // SAFETY: a plain registration of a constant name.
    unsafe { RegisterClipboardFormatW(w!("HTML Format")) }
}

/// The clipboard's HTML fragment (`CF_HTML`), if it holds one.
pub(crate) fn clipboard_html() -> Option<String> {
    clipboard_bytes(html_format()).and_then(|bytes| clipboard::cf_html_fragment(&bytes))
}

/// Maximum uncompressed 32bpp `CF_DIB` pixel buffer (256 MiB, aligned with
/// `image.rs` so tall exports succeed while crafted PNG headers return `None`).
const MAX_CLIPBOARD_DIB_BYTES: usize = 256 * 1024 * 1024;

/// Puts `bytes` on the clipboard as `format`, replacing what it holds.
#[cfg(test)]
fn set_clipboard_bytes(owner: HWND, format: u32, bytes: &[u8]) -> bool {
    set_clipboard_formats(owner, &[(format, bytes)])
}

/// Encoded PNG and/or 32-bit bottom-up `CF_DIB` ready to place on the
/// clipboard. At least one format is always `Some`.
struct ClipboardImage {
    png: Option<Vec<u8>>,
    dib: Option<Vec<u8>>,
}

/// Extracts the trimmed base media type before any `;param` parameters.
fn base_mime(mime: &str) -> &str {
    mime.split(';').next().unwrap_or(mime).trim()
}

/// True when `mime` is an `image/<subtype>` media type.
fn is_image_mime(mime: &str) -> bool {
    let base = base_mime(mime);
    matches!(
        base.split_once('/'),
        Some((kind, subtype))
            if kind.eq_ignore_ascii_case("image") && !subtype.is_empty() && !subtype.contains('/')
    )
}

fn write_dib_header(dib: &mut Vec<u8>, width: i32, height: i32, image_size: u32) {
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&width.to_le_bytes()); // biWidth
    dib.extend_from_slice(&height.to_le_bytes()); // biHeight (bottom-up)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
    dib.extend_from_slice(&image_size.to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&[0u8; 16]); // pels/meter, clrUsed, clrImportant
}

fn flip_rows_in_place(pixels: &mut [u8], row_bytes: usize) {
    let height = pixels.len() / row_bytes;
    for y in 0..height / 2 {
        let top = y * row_bytes;
        let bottom = (height - 1 - y) * row_bytes;
        let (head, tail) = pixels.split_at_mut(bottom);
        head[top..top + row_bytes].swap_with_slice(&mut tail[..row_bytes]);
    }
}

/// Composites premultiplied top-down BGRA pixels over white (since 32-bit
/// `BI_RGB` `CF_DIB` ignores alpha in legacy GDI targets) and flips rows
/// in place to bottom-up order.
fn finalize_pbgra_dib_pixels(pixels: &mut [u8], row_bytes: usize) {
    for px in pixels.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a < 255 {
            let bg = 255 - a;
            px[0] = px[0].saturating_add(bg);
            px[1] = px[1].saturating_add(bg);
            px[2] = px[2].saturating_add(bg);
            px[3] = 255;
        }
    }
    flip_rows_in_place(pixels, row_bytes);
}

/// Composites straight top-down BGRA pixels over white and flips rows in place
/// to bottom-up order for `CF_DIB`.
fn finalize_straight_bgra_dib_pixels(pixels: &mut [u8], row_bytes: usize) {
    for px in pixels.as_chunks_mut::<4>().0 {
        let a = u32::from(px[3]);
        if a < 255 {
            let inv = 255 - a;
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * a + 255 * inv + 127) / 255) as u8;
            }
            px[3] = 255;
        }
    }
    flip_rows_in_place(pixels, row_bytes);
}

/// Runs `f` with COM initialized on this thread when needed, balancing
/// `CoUninitialize` after `f` returns (and its local COM objects drop) so
/// caller threads never retain TLS COM objects or alter their COM apartment.
fn with_com_mta<T>(f: impl FnOnce() -> T) -> T {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    // SAFETY: initializes COM on this thread when needed; balanced below if
    // it succeeded (`S_OK` or `S_FALSE`), after all local COM objects drop.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let result = f();
    if com {
        // SAFETY: every COM object created in `f` has been dropped.
        unsafe { CoUninitialize() };
    }
    result
}

/// Decodes PNG bytes into a packed bottom-up 32-bit `CF_DIB` payload using a
/// local WIC factory so UI/caller threads never retain TLS COM objects across
/// `OleUninitialize` or alter their COM apartment.
fn png_to_dib(png: &[u8]) -> Option<Vec<u8>> {
    with_com_mta(|| decode_png_to_dib(png))
}

fn dib_buffer_layout(w: u32, h: u32) -> Option<(i32, i32, u32, u32, usize)> {
    if w == 0 || h == 0 {
        return None;
    }
    let width_i32 = i32::try_from(w).ok()?;
    let height_i32 = i32::try_from(h).ok()?;
    let stride = w.checked_mul(4)?;
    let image_bytes = (stride as usize).checked_mul(h as usize)?;
    if image_bytes > MAX_CLIPBOARD_DIB_BYTES {
        return None;
    }
    let image_size = u32::try_from(image_bytes).ok()?;
    let total = 40usize.checked_add(image_bytes)?;
    let _ = u32::try_from(14usize.checked_add(total)?).ok()?;
    Some((width_i32, height_i32, stride, image_size, total))
}

fn decode_png_to_dib(png: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::{
        Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource,
            IWICImagingFactory, WICConvertBitmapSource, WICDecodeMetadataCacheOnDemand,
        },
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    };
    // SAFETY: COM is initialized on this thread; `png` outlives the WIC stream
    // and decoder, and all COM objects drop before returning.
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = wic.CreateStream().ok()?;
        stream.InitializeFromMemory(png).ok()?;
        let decoder = wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let source: IWICBitmapSource =
            WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, &frame).ok()?;
        let (mut w, mut h) = (0, 0);
        source.GetSize(&mut w, &mut h).ok()?;
        let (width_i32, height_i32, stride, image_size, total) = dib_buffer_layout(w, h)?;
        let mut dib = Vec::new();
        dib.try_reserve_exact(total).ok()?;
        write_dib_header(&mut dib, width_i32, height_i32, image_size);
        dib.resize(total, 0);
        source
            .CopyPixels(std::ptr::null(), stride, &mut dib[40..])
            .ok()?;
        finalize_pbgra_dib_pixels(&mut dib[40..], stride as usize);
        Some(dib)
    }
}

/// Reads EXIF orientation (tag 274) from `frame` and maps orientations `2..=8`
/// to the WIC flip/rotate transform that orients pixels upright.
fn exif_transform(
    frame: &windows::Win32::Graphics::Imaging::IWICBitmapFrameDecode,
) -> Option<windows::Win32::Graphics::Imaging::WICBitmapTransformOptions> {
    use windows::Win32::{
        Graphics::Imaging::{
            WICBitmapTransformFlipHorizontal, WICBitmapTransformFlipVertical,
            WICBitmapTransformOptions, WICBitmapTransformRotate90, WICBitmapTransformRotate180,
            WICBitmapTransformRotate270,
        },
        System::{
            Com::StructuredStorage::{PROPVARIANT, PropVariantClear},
            Variant::VT_UI2,
        },
    };
    // SAFETY: `frame` is a live COM object; `prop` is zero-initialized and
    // cleared with `PropVariantClear` whenever `GetMetadataByName` succeeds.
    let orientation = unsafe {
        let reader = frame.GetMetadataQueryReader().ok()?;
        let mut found = None;
        for query in [w!("/app1/ifd/{ushort=274}"), w!("/ifd/{ushort=274}")] {
            let mut prop = PROPVARIANT::default();
            if reader.GetMetadataByName(query, &mut prop).is_ok() {
                let inner = &*prop.Anonymous.Anonymous;
                let value = (inner.vt == VT_UI2).then_some(inner.Anonymous.uiVal);
                let _ = PropVariantClear(&mut prop);
                if value.is_some() {
                    found = value;
                    break;
                }
            }
        }
        found
    }?;
    match orientation {
        2 => Some(WICBitmapTransformFlipHorizontal),
        3 => Some(WICBitmapTransformRotate180),
        4 => Some(WICBitmapTransformFlipVertical),
        // WIC applies flip before rotation (`IWICBitmapFlipRotator::Initialize`).
        5 => Some(WICBitmapTransformOptions(
            WICBitmapTransformFlipHorizontal.0 | WICBitmapTransformRotate270.0,
        )),
        6 => Some(WICBitmapTransformRotate90),
        7 => Some(WICBitmapTransformOptions(
            WICBitmapTransformFlipHorizontal.0 | WICBitmapTransformRotate90.0,
        )),
        8 => Some(WICBitmapTransformRotate270),
        _ => None,
    }
}

/// Decodes an encoded image via WIC into a DIB-prefixed top-down straight BGRA
/// buffer (header in `0..40`, straight BGRA pixels in `40..`), applying EXIF
/// orientation and enforcing `MAX_CLIPBOARD_DIB_BYTES`.
fn decode_straight_bgra_wic(
    wic: &windows::Win32::Graphics::Imaging::IWICImagingFactory,
    bytes: &[u8],
) -> Option<(u32, u32, usize, Vec<u8>)> {
    use windows::{
        Win32::Graphics::Imaging::{
            GUID_WICPixelFormat32bppBGRA, IWICBitmapSource, WICConvertBitmapSource,
            WICDecodeMetadataCacheOnDemand,
        },
        core::Interface,
    };
    // SAFETY: COM is initialized on this thread; `bytes` outlives the WIC
    // stream and decoder, and all COM objects drop before returning.
    unsafe {
        let stream = wic.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut raw_w, mut raw_h) = (0, 0);
        frame.GetSize(&mut raw_w, &mut raw_h).ok()?;
        dib_buffer_layout(raw_w, raw_h)?;
        let mut source: IWICBitmapSource =
            WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGRA, &frame).ok()?;
        if let Some(transform) = exif_transform(&frame) {
            let rotator = wic.CreateBitmapFlipRotator().ok()?;
            rotator.Initialize(&source, transform).ok()?;
            source = rotator.cast().ok()?;
        }
        let (mut w, mut h) = (0, 0);
        source.GetSize(&mut w, &mut h).ok()?;
        let (width_i32, height_i32, stride, image_size, total) = dib_buffer_layout(w, h)?;
        let mut dib = Vec::new();
        dib.try_reserve_exact(total).ok()?;
        write_dib_header(&mut dib, width_i32, height_i32, image_size);
        dib.resize(total, 0);
        source
            .CopyPixels(std::ptr::null(), stride, &mut dib[40..])
            .ok()?;
        Some((w, h, stride as usize, dib))
    }
}

/// Fallback decoder using the `image` crate (for formats such as WebP when
/// Windows has no system WIC codec installed), producing the same DIB-prefixed
/// top-down straight BGRA buffer as [`decode_straight_bgra_wic`].
fn decode_straight_bgra_fallback(bytes: &[u8]) -> Option<(u32, u32, usize, Vec<u8>)> {
    use image::ImageDecoder;
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let (raw_w, raw_h) = decoder.dimensions();
    dib_buffer_layout(raw_w, raw_h)?;
    let orientation = decoder.orientation().ok();
    let mut decoded = image::DynamicImage::from_decoder(decoder).ok()?;
    if let Some(orientation) = orientation {
        decoded.apply_orientation(orientation);
    }
    let rgba = decoded.into_rgba8();
    let (w, h) = rgba.dimensions();
    let (width_i32, height_i32, stride, image_size, total) = dib_buffer_layout(w, h)?;
    let raw = rgba.into_raw();
    if raw.len() != image_size as usize {
        return None;
    }
    let mut dib = Vec::new();
    dib.try_reserve_exact(total).ok()?;
    write_dib_header(&mut dib, width_i32, height_i32, image_size);
    dib.extend_from_slice(&raw);
    for px in dib[40..].as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Some((w, h, stride as usize, dib))
}

/// Encodes packed top-down straight BGRA `pixels` as PNG with WIC.
fn encode_bgra_to_png_wic(
    wic: &windows::Win32::Graphics::Imaging::IWICImagingFactory,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> Option<Vec<u8>> {
    use windows::Win32::{
        Graphics::Imaging::{
            GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA, WICBitmapEncoderNoCache,
        },
        System::Com::{STREAM_SEEK_END, STREAM_SEEK_SET, StructuredStorage::IPropertyBag2},
        UI::Shell::SHCreateMemStream,
    };
    let stride = width.checked_mul(4)?;
    let expected = (stride as usize).checked_mul(height as usize)?;
    if pixels.len() < expected {
        return None;
    }
    // SAFETY: COM is initialized on this thread; `pixels` holds at least
    // `height` rows of `stride` bytes, and all COM objects drop before returning.
    unsafe {
        let stream = SHCreateMemStream(None)?;
        let encoder = wic
            .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
            .ok()?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
        let mut frame = None;
        encoder
            .CreateNewFrame(&mut frame, std::ptr::null_mut())
            .ok()?;
        let frame = frame?;
        frame.Initialize(None::<&IPropertyBag2>).ok()?;
        frame.SetSize(width, height).ok()?;
        let mut pixel_format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut pixel_format).ok()?;
        if pixel_format != GUID_WICPixelFormat32bppBGRA {
            return None;
        }
        frame
            .WritePixels(height, stride, &pixels[..expected])
            .ok()?;
        frame.Commit().ok()?;
        encoder.Commit().ok()?;
        let mut size = 0u64;
        stream.Seek(0, STREAM_SEEK_END, Some(&raw mut size)).ok()?;
        stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
        let len = u32::try_from(size).ok()?;
        if len == 0 {
            return None;
        }
        let mut out = Vec::new();
        out.try_reserve_exact(len as usize).ok()?;
        out.resize(len as usize, 0);
        let mut read = 0u32;
        stream
            .Read(out.as_mut_ptr().cast(), len, Some(&raw mut read))
            .ok()
            .ok()?;
        out.truncate(read as usize);
        (!out.is_empty()).then_some(out)
    }
}

/// Encodes a BMP, TIFF, or other image decoded by WIC (or the `image` crate
/// fallback) to lossless PNG, preserving straight alpha and applying EXIF
/// orientation.
pub(crate) fn image_to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::{
        Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory},
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    };
    with_com_mta(|| {
        // SAFETY: COM is initialized on this thread; `wic` drops before
        // `with_com_mta` calls `CoUninitialize`.
        let wic: IWICImagingFactory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .ok()?;
        let (w, h, _row_bytes, dib) = decode_straight_bgra_wic(&wic, bytes)
            .or_else(|| decode_straight_bgra_fallback(bytes))?;
        encode_bgra_to_png_wic(&wic, &dib[40..], w, h)
    })
}

/// Decodes a non-PNG image via WIC (with an `image` crate fallback), encodes it
/// to lossless PNG preserving straight alpha, and produces a bottom-up 32-bit
/// `CF_DIB` composited over white. If PNG encoding fails after decoding, keeps
/// the `CF_DIB` so legacy targets still receive the image.
fn transcode_image_to_png_and_dib(bytes: &[u8]) -> Option<ClipboardImage> {
    use windows::Win32::{
        Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory},
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    };
    with_com_mta(|| {
        // SAFETY: COM is initialized on this thread; `wic` drops before
        // `with_com_mta` calls `CoUninitialize`.
        let wic: Option<IWICImagingFactory> =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok();
        let (w, h, row_bytes, mut dib) = wic
            .as_ref()
            .and_then(|wic| decode_straight_bgra_wic(wic, bytes))
            .or_else(|| decode_straight_bgra_fallback(bytes))?;
        let png = wic
            .as_ref()
            .and_then(|wic| encode_bgra_to_png_wic(wic, &dib[40..], w, h));
        finalize_straight_bgra_dib_pixels(&mut dib[40..], row_bytes);
        Some(ClipboardImage {
            png,
            dib: Some(dib),
        })
    })
}

/// Prepares `"PNG"` and/or `CF_DIB` payloads for `Clipboard.writeImage`. PNG
/// inputs keep their original bytes without re-encoding (falling back to
/// `"PNG"` alone when `CF_DIB` cannot be built, e.g. above
/// [`MAX_CLIPBOARD_DIB_BYTES`]); other `image/*` formats are decoded and
/// transcoded to PNG alongside `CF_DIB`.
fn prepare_clipboard_image(mime: &str, bytes: Vec<u8>) -> Option<ClipboardImage> {
    if !is_image_mime(mime) {
        return None;
    }
    if base_mime(mime).eq_ignore_ascii_case("image/png")
        && matches!(
            clipboard::Image::sniff(&bytes),
            Some(img) if img.mime == "image/png" && img.width > 0 && img.height > 0
        )
    {
        let dib = png_to_dib(&bytes);
        return Some(ClipboardImage {
            png: Some(bytes),
            dib,
        });
    }
    transcode_image_to_png_and_dib(&bytes)
}

/// Puts `image` on the clipboard in `"PNG"` and/or `CF_DIB` formats so
/// modern and legacy Win32/GDI paste targets both read what could be built.
fn write_clipboard_image(owner: HWND, image: &ClipboardImage) -> bool {
    use windows::Win32::System::Ole::CF_DIB;
    let mut formats: [(u32, &[u8]); 2] = [(0, &[]), (0, &[])];
    let mut count = 0;
    if let Some(png) = &image.png {
        formats[count] = (png_format(), png.as_slice());
        count += 1;
    }
    if let Some(dib) = &image.dib {
        formats[count] = (u32::from(CF_DIB.0), dib.as_slice());
        count += 1;
    }
    count > 0 && set_clipboard_formats(owner, &formats[..count])
}

/// `Clipboard.writeImage`: decodes a base64 image `data:` URI and writes it to
/// the clipboard as `"PNG"` and `CF_DIB`.
fn set_clipboard_image(owner: HWND, uri: &str) -> bool {
    let Some((mime, bytes)) = clipboard::decode_data_uri(uri) else {
        log::warn!("Clipboard.writeImage: not a base64 data: URI");
        return false;
    };
    if !is_image_mime(mime) {
        log::warn!("Clipboard.writeImage: unsupported image type {mime}");
        return false;
    }
    let Some(prepared) = prepare_clipboard_image(mime, bytes) else {
        log::warn!("Clipboard.writeImage: failed to decode {mime} image");
        return false;
    };
    let written = write_clipboard_image(owner, &prepared);
    if !written {
        log::debug!("windows: cannot set the clipboard");
    }
    written
}

/// Puts each of `formats`' bytes on the clipboard as its format, together,
/// replacing what it holds: the same content in several formats. `owner`
/// becomes the clipboard's owner: `EmptyClipboard` takes it from the window
/// that opened the clipboard, and with none `SetClipboardData` fails.
fn set_clipboard_formats(owner: HWND, formats: &[(u32, &[u8])]) -> bool {
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE, HGLOBAL},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        },
    };
    // SAFETY: the clipboard is opened and closed here; each format's memory
    // is the clipboard's once `SetClipboardData` succeeds, freed here
    // otherwise.
    unsafe {
        if !open_clipboard(Some(owner)) {
            return false;
        }
        let mut ok = EmptyClipboard().is_ok();
        for &(format, bytes) in formats {
            if !ok {
                break;
            }
            ok = false;
            if let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) {
                let ptr = GlobalLock(memory) as *mut u8;
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
                    let _ = GlobalUnlock(memory);
                    ok = SetClipboardData(format, Some(HANDLE(memory.0))).is_ok();
                }
                if !ok {
                    let _ = GlobalFree(Some(HGLOBAL(memory.0)));
                }
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

/// Registered encoded image clipboard/OLE formats and their advertised MIME
/// types, checked in priority order before `CF_DIBV5` / `CF_DIB`.
pub(crate) fn image_drop_formats() -> [(u32, &'static str); 6] {
    use windows::{Win32::System::DataExchange::RegisterClipboardFormatW, core::w};
    // SAFETY: plain registrations of constant format names.
    unsafe {
        [
            (png_format(), "image/png"),
            (RegisterClipboardFormatW(w!("image/png")), "image/png"),
            (RegisterClipboardFormatW(w!("JPEG")), "image/jpeg"),
            (RegisterClipboardFormatW(w!("image/jpeg")), "image/jpeg"),
            (RegisterClipboardFormatW(w!("image/gif")), "image/gif"),
            (RegisterClipboardFormatW(w!("image/webp")), "image/webp"),
        ]
    }
}

/// Encoded clipboard image formats checked before falling back to `CF_DIB`.
fn registered_image_formats() -> [u32; 6] {
    image_drop_formats().map(|(format, _)| format)
}

/// True when the clipboard has an image (an encoded image format or a bitmap).
pub(crate) fn clipboard_has_image() -> bool {
    use windows::Win32::System::{DataExchange::IsClipboardFormatAvailable, Ole::CF_DIB};
    // SAFETY: plain queries.
    unsafe {
        registered_image_formats()
            .into_iter()
            .filter(|&format| format != 0)
            .any(|format| IsClipboardFormatAvailable(format).is_ok())
            || IsClipboardFormatAvailable(u32::from(CF_DIB.0)).is_ok()
    }
}

/// Picks the first registered image format whose bytes decode as a recognized
/// image (`PNG`, `JPEG`, `GIF`, `BMP`, `WebP`), else falls back to `CF_DIB` as BMP.
fn select_clipboard_image(
    formats: &[u32],
    read: impl Fn(u32) -> Option<Vec<u8>>,
    dib: impl FnOnce() -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    formats
        .iter()
        .copied()
        .filter(|&format| format != 0)
        .find_map(|format| read(format).filter(|bytes| clipboard::Image::sniff(bytes).is_some()))
        .or_else(|| dib().and_then(|dib| bmp_file(&dib)))
}

/// The clipboard's image: an encoded image format, else its bitmap as a BMP file.
pub(crate) fn clipboard_image() -> Option<Vec<u8>> {
    use windows::Win32::System::Ole::CF_DIB;
    select_clipboard_image(&registered_image_formats(), clipboard_bytes, || {
        clipboard_bytes(u32::from(CF_DIB.0))
    })
}

/// A BMP file of a packed device-independent bitmap (`CF_DIB` or `CF_DIBV5`):
/// the file header, which says where the pixels start, before it.
pub(crate) fn bmp_file(dib: &[u8]) -> Option<Vec<u8>> {
    let u32_at = |i: usize| Some(u32::from_le_bytes(dib.get(i..i + 4)?.try_into().ok()?));
    let header = u32_at(0)? as usize;
    if header < 40 || header > dib.len() {
        return None;
    }
    let bit_count = u32::from(u16::from_le_bytes(dib.get(14..16)?.try_into().ok()?));
    let compression = u32_at(16)?;
    let colors_used = u32_at(32)? as usize;
    // BI_BITFIELDS (3) and BI_ALPHABITFIELDS (6) after a BITMAPINFOHEADER (40)
    // place 3 or 4 channel masks after it; V4/V5 headers include them inside `header`.
    let masks = if header == 40 {
        match compression {
            3 => 12,
            6 => 16,
            _ => 0,
        }
    } else {
        0
    };
    let palette = match colors_used {
        0 if bit_count > 0 && bit_count <= 8 => (1usize << bit_count) * 4,
        n => n.checked_mul(4)?,
    };
    let offset = 14usize
        .checked_add(header)?
        .checked_add(masks)?
        .checked_add(palette)?;
    let size = 14usize.checked_add(dib.len())?;
    if offset > size {
        return None;
    }
    let mut file = Vec::with_capacity(size);
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&u32::try_from(size).ok()?.to_le_bytes());
    file.extend_from_slice(&[0; 4]);
    file.extend_from_slice(&u32::try_from(offset).ok()?.to_le_bytes());
    file.extend_from_slice(dib);
    Some(file)
}

/// The absolute file paths on the clipboard (`CF_HDROP`: files copied in Explorer).
fn clipboard_paths() -> Vec<std::path::PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};

    use windows::Win32::{
        System::{
            DataExchange::{CloseClipboard, GetClipboardData, IsClipboardFormatAvailable},
            Ole::CF_HDROP,
        },
        UI::Shell::{DragQueryFileW, HDROP},
    };
    let mut files = Vec::new();
    // SAFETY: the clipboard is opened and closed here; the HDROP is the
    // clipboard's and only read while it is open.
    unsafe {
        if IsClipboardFormatAvailable(u32::from(CF_HDROP.0)).is_err() || !open_clipboard(None) {
            return files;
        }
        if let Ok(handle) = GetClipboardData(u32::from(CF_HDROP.0)) {
            let drop = HDROP(handle.0);
            for index in 0..DragQueryFileW(drop, u32::MAX, None) {
                let length = DragQueryFileW(drop, index, None);
                let mut name = vec![0; length as usize + 1];
                let copied = DragQueryFileW(drop, index, Some(&mut name));
                if copied == 0 || copied != length {
                    continue;
                }
                let path = PathBuf::from(OsString::from_wide(&name[..copied as usize]));
                if path.is_absolute() {
                    files.push(path);
                }
            }
        }
        let _ = CloseClipboard();
    }
    files
}

fn file_urls(paths: Vec<std::path::PathBuf>) -> Vec<String> {
    paths
        .into_iter()
        .map(|path| clipboard::file_url(&path.to_string_lossy()))
        .collect()
}

/// The `file:` URLs of the files on the clipboard (`CF_HDROP`: files
/// copied in Explorer).
pub(crate) fn clipboard_files() -> Vec<String> {
    file_urls(clipboard_paths())
}

/// File URLs and fallback image for `onPaste`: avoids duplicating a copied
/// image file as both a file URI and an inline bitmap, while still falling
/// back to the clipboard image when a `CF_HDROP` path cannot be read.
pub(crate) fn clipboard_paste_files() -> (Vec<String>, Option<Vec<u8>>) {
    let paths = clipboard_paths();
    let (paths, image) = if paths.is_empty() || clipboard_has_image() {
        select_paste_files(paths, clipboard_image)
    } else {
        (paths, None)
    };
    (file_urls(paths), image)
}

fn select_paste_files(
    mut paths: Vec<std::path::PathBuf>,
    mut read_image: impl FnMut() -> Option<Vec<u8>>,
) -> (Vec<std::path::PathBuf>, Option<Vec<u8>>) {
    if paths.is_empty() {
        return (paths, read_image());
    }
    // The bitmap can be another representation of a copied file. Keep
    // non-files as paths and read the image once, only to replace unreadable files.
    let mut image = None;
    paths.retain(|path| {
        path.metadata().is_ok_and(|metadata| !metadata.is_file())
            || std::fs::File::open(path).is_ok()
            || image.get_or_insert_with(&mut read_image).is_none()
    });
    (paths, image.flatten())
}

/// True when the clipboard has text.
pub(crate) fn clipboard_has_text() -> bool {
    use windows::Win32::System::{DataExchange::IsClipboardFormatAvailable, Ole::CF_UNICODETEXT};
    // SAFETY: a plain query.
    unsafe { IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)) }.is_ok()
}

/// Whether the input can insert text or report a non-text paste to its listener.
pub(crate) fn clipboard_has_paste_payload(listens: bool) -> bool {
    use windows::Win32::System::{DataExchange::IsClipboardFormatAvailable, Ole::CF_HDROP};

    // SAFETY: plain format queries without opening the clipboard.
    let available = |format| format != 0 && unsafe { IsClipboardFormatAvailable(format) }.is_ok();
    clipboard_has_text()
        || (listens
            && (available(u32::from(CF_HDROP.0))
                || available(html_format())
                || clipboard_has_image()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ending_session_puts_the_app_in_the_background() {
        assert_eq!(lifecycle_of(true, true, false, || true), Lifecycle::Active);
        assert_eq!(
            lifecycle_of(true, true, false, || false),
            Lifecycle::Inactive
        );
        assert_eq!(
            lifecycle_of(false, true, false, || true),
            Lifecycle::Background
        );
        assert_eq!(
            lifecycle_of(true, true, true, || true),
            Lifecycle::Background
        );
        assert_eq!(
            lifecycle_of(true, true, true, || false),
            Lifecycle::Background
        );
    }

    #[test]
    fn a_screen_the_user_cannot_see_puts_the_app_in_the_background() {
        // Locked, disconnected or turned off: active or not, nothing shows.
        assert_eq!(
            lifecycle_of(true, false, false, || true),
            Lifecycle::Background
        );
        assert_eq!(
            lifecycle_of(true, false, false, || false),
            Lifecycle::Background
        );
        let locked = crate::presence::Screen::default()
            .session_changed(windows::Win32::UI::WindowsAndMessaging::WTS_SESSION_LOCK);
        assert_eq!(
            lifecycle_of(true, locked.seen(), false, || true),
            Lifecycle::Background
        );
    }

    #[test]
    fn bitmaps_become_bmp_files() {
        // A BITMAPINFOHEADER of a 2x1 32-bit bitmap, then its pixels.
        let mut dib = vec![0u8; 40];
        dib[0] = 40;
        dib[4] = 2;
        dib[8] = 1;
        dib[12] = 1;
        dib[14] = 32;
        dib.extend([0xFF; 8]);
        let file = bmp_file(&dib).unwrap();
        assert_eq!(&file[..2], b"BM");
        assert_eq!(u32::from_le_bytes(file[2..6].try_into().unwrap()), 62);
        assert_eq!(u32::from_le_bytes(file[10..14].try_into().unwrap()), 54);
        assert_eq!(clipboard::image_size(&file), Some((2, 1)));
    }

    #[test]
    fn clipboard_image_skips_unrecognized_encoded_formats_and_falls_back_to_dib() {
        let formats = registered_image_formats();
        assert_eq!(formats[0], png_format());
        assert!(formats.iter().all(|&f| f != 0), "formats: {formats:?}");

        // Valid 2x1 32-bit DIB used as the CF_DIB fallback.
        let mut dib = vec![0u8; 40];
        dib[0] = 40;
        dib[4] = 2;
        dib[8] = 1;
        dib[12] = 1;
        dib[14] = 32;
        dib.extend([0xFF; 8]);

        // Minimal valid 1x1 GIF89a header (recognized by Image::sniff).
        let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();

        // Corrupt image/jpeg alongside a valid CF_DIB must fall back to BMP.
        let jpeg_fmt = formats[3];
        let gif_fmt = formats[4];
        let picked = select_clipboard_image(
            &formats,
            |fmt| (fmt == jpeg_fmt).then(|| b"not a jpeg".to_vec()),
            || Some(dib.clone()),
        )
        .expect("fallback to CF_DIB BMP");
        assert_eq!(&picked[..2], b"BM");
        assert_eq!(clipboard::image_size(&picked), Some((2, 1)));

        // Corrupt image/jpeg alongside a valid later encoded format (image/gif)
        // skips the corrupt format and returns the valid encoded image before DIB.
        let picked = select_clipboard_image(
            &formats,
            |fmt| {
                if fmt == jpeg_fmt {
                    Some(b"not a jpeg".to_vec())
                } else if fmt == gif_fmt {
                    Some(gif.clone())
                } else {
                    None
                }
            },
            || Some(dib.clone()),
        )
        .expect("select valid encoded image");
        assert_eq!(picked, gif);
    }

    #[test]
    fn locales() {
        let tag = |name: Option<&str>| user_locale(name).as_str().to_owned();
        assert_eq!(tag(Some("de-DE")), "de-DE");
        assert_eq!(tag(Some("zh-Hans-CN")), "zh-Hans-CN");
        assert_eq!(tag(Some("sr-Latn-RS")), "sr-Latn-RS");
        // A sort order is no part of the tag.
        assert_eq!(tag(Some("de-DE_phoneb")), "de-DE");
        assert_eq!(tag(Some("es-419")), "es-419");
        // The invariant locale, or none.
        assert_eq!(tag(Some("")), "en-US");
        assert_eq!(tag(None), "en-US");
    }

    #[test]
    fn text_scales() {
        assert_eq!(text_scale(None), 1.0);
        assert_eq!(text_scale(Some(100)), 1.0);
        assert_eq!(text_scale(Some(150)), 1.5);
        assert_eq!(text_scale(Some(225)), 2.25);
        assert_eq!(text_scale(Some(0)), 1.0);
        assert_eq!(text_scale(Some(1000)), 1.0);
    }

    #[test]
    fn reading_layouts() {
        assert!(reading_layout_rtl("1"));
        assert!(!reading_layout_rtl("0"));
        assert!(!reading_layout_rtl("2"));
        assert!(!reading_layout_rtl(""));
    }

    #[test]
    fn accent_palette() {
        let mut palette = [0u8; 32];
        palette[4..8].copy_from_slice(&[0x99, 0xeb, 0xff, 0]);
        palette[16..20].copy_from_slice(&[0x00, 0x5a, 0x9e, 0]);
        let (light, dark) = accent_shades(&palette);
        assert_eq!(light, Color(0x005a_9eff));
        assert_eq!(dark, Color(0x99eb_ffff));
    }

    #[test]
    fn os_version_is_windows_10_or_later() {
        assert!(os_version().0 >= 10);
    }

    /// The window that owns the clipboard after `write` puts a text on it,
    /// then the clipboard's text, put back as it was.
    fn owner_after(write: impl FnOnce(HWND) -> bool) -> (HWND, HWND, Option<String>) {
        use windows::{
            Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP,
            },
            core::w,
        };
        let before = clipboard_text();
        // SAFETY: creates, and below destroys, a hidden window on this thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                None,
                None,
            )
            .expect("owner window")
        };
        assert!(write(hwnd), "the clipboard is written");
        // SAFETY: a plain query.
        let owner = unsafe { windows::Win32::System::DataExchange::GetClipboardOwner() }
            .unwrap_or_default();
        let text = clipboard_text();
        // SAFETY: `hwnd` is this test's own window.
        unsafe { DestroyWindow(hwnd) }.expect("destroy the owner window");
        if let Some(before) = before {
            set_clipboard_text(HWND::default(), &before);
        }
        (hwnd, owner, text)
    }

    /// The writes share the one system clipboard, so one test makes
    /// them in turn.
    #[test]
    fn what_a_window_puts_on_the_clipboard_is_owned_by_it() {
        let (hwnd, owner, text) = owner_after(|hwnd| set_clipboard_text(hwnd, "owned text"));
        assert_eq!(owner, hwnd, "text");
        assert_eq!(text.as_deref(), Some("owned text"));

        let (hwnd, owner, text) =
            owner_after(|hwnd| set_clipboard_item(hwnd, "owned item", Some("<b>owned item</b>")));
        assert_eq!(owner, hwnd, "text with HTML");
        assert_eq!(text.as_deref(), Some("owned item"));

        let (hwnd, owner, _) =
            owner_after(|hwnd| set_clipboard_bytes(hwnd, png_format(), b"\x89PNG"));
        assert_eq!(owner, hwnd, "image");

        let mut bmp_dib = Vec::with_capacity(40 + 4);
        write_dib_header(&mut bmp_dib, 1, 1, 4);
        bmp_dib.extend_from_slice(&[0, 255, 0, 255]);
        let bmp_uri = clipboard::data_uri("image/bmp", &bmp_file(&bmp_dib).unwrap());
        let (hwnd, owner, _) = owner_after(|hwnd| {
            assert!(set_clipboard_image(hwnd, &bmp_uri));
            let png = clipboard_bytes(png_format()).expect("PNG on clipboard");
            let sniffed = clipboard::Image::sniff(&png).expect("valid PNG");
            assert_eq!(
                (sniffed.mime, sniffed.width, sniffed.height),
                ("image/png", 1, 1)
            );
            let dib = clipboard_bytes(u32::from(windows::Win32::System::Ole::CF_DIB.0))
                .expect("CF_DIB on clipboard");
            assert_eq!(&dib[40..44], &[0, 255, 0, 255]);
            // Invalid inputs must not clobber the existing clipboard contents.
            assert!(!set_clipboard_image(hwnd, "data:text/plain;base64,aGk="));
            assert!(!set_clipboard_image(
                hwnd,
                "data:image/jpeg;base64,bm90IGpwZWc="
            ));
            assert_eq!(
                clipboard_bytes(png_format()).as_deref(),
                Some(png.as_slice())
            );
            // A PNG whose DIB exceeds MAX_CLIPBOARD_DIB_BYTES still writes "PNG" alone.
            let oversized_png = png_header_bytes(10_000, 7_000);
            let oversized_uri = clipboard::data_uri("image/png", &oversized_png);
            assert!(set_clipboard_image(hwnd, &oversized_uri));
            assert_eq!(
                clipboard_bytes(png_format()).as_deref(),
                Some(oversized_png.as_slice())
            );
            assert!(clipboard_bytes(u32::from(windows::Win32::System::Ole::CF_DIB.0)).is_none());
            // A DIB-only fallback writes CF_DIB without "PNG".
            assert!(write_clipboard_image(
                hwnd,
                &ClipboardImage {
                    png: None,
                    dib: Some(bmp_dib.clone()),
                },
            ));
            assert!(clipboard_bytes(png_format()).is_none());
            assert_eq!(
                clipboard_bytes(u32::from(windows::Win32::System::Ole::CF_DIB.0)).as_deref(),
                Some(bmp_dib.as_slice())
            );
            true
        });
        assert_eq!(owner, hwnd, "transcoded non-PNG image");

        owner_after(|hwnd| {
            let html = clipboard::cf_html("<b>hello</b>");
            assert!(set_clipboard_bytes(hwnd, html_format(), html.as_bytes()));
            assert!(!clipboard_has_paste_payload(false));
            assert!(clipboard_has_paste_payload(true));
            assert_eq!(clipboard_html().as_deref(), Some("<b>hello</b>"));

            // DROPFILES with a wide, double-NUL-terminated path list.
            let mut drop = vec![0u8; 20];
            drop[0] = 20;
            drop[16] = 1;
            drop.extend("C:\\test.txt\0\0".encode_utf16().flat_map(u16::to_le_bytes));
            let files = u32::from(windows::Win32::System::Ole::CF_HDROP.0);
            assert!(set_clipboard_bytes(hwnd, files, &drop));
            assert!(!clipboard_has_paste_payload(false));
            assert!(clipboard_has_paste_payload(true));
            assert_eq!(clipboard_paste_files().0, ["file:///C:/test.txt"]);

            assert!(set_clipboard_text(hwnd, "hello"));
            clipboard_has_paste_payload(false)
        });
    }

    /// Text 8 points per character, 20 points per line.
    fn measure(texts: &'static [&'static str]) -> impl Fn(Part, f32) -> (f32, f32) {
        move |part, width| {
            let text = match part {
                Part::Title => "Title",
                Part::Message => "A message that is quite long, long enough to wrap twice or more",
                Part::Input => return (0.0, metrics::INPUT_HEIGHT),
                Part::Button(i) => texts[i],
            };
            let natural = text.len() as f32 * 8.0;
            let lines = (natural / width).ceil().max(1.0);
            (natural.min(width), lines * 20.0)
        }
    }

    #[test]
    fn alert_layout() {
        let g = layout_alert(
            (1000.0, 800.0),
            true,
            true,
            false,
            2,
            &measure(&["Cancel", "OK"]),
        );
        let card = g.cards[0];
        // As wide as the message, up to the maximum, centered.
        assert_eq!(card.size.width.0, metrics::MAX_WIDTH);
        assert_eq!(
            card.origin.x.0,
            ((1000.0 - card.size.width.0) / 2.0).round()
        );
        assert!(g.row);
        // Equal columns in the footer.
        assert_eq!(g.buttons[0].size.width.0, g.buttons[1].size.width.0);
        assert_eq!(g.buttons[0].origin.y.0, g.buttons[1].origin.y.0);
        assert_eq!(
            g.buttons[1].origin.x.0 + g.buttons[1].size.width.0,
            card.origin.x.0 + card.size.width.0 - metrics::PAD
        );
        let footer = g.footer.unwrap();
        assert_eq!(
            footer.origin.y.0 + footer.size.height.0,
            card.origin.y.0 + card.size.height.0
        );
        // The message wraps at the inner width, below the title.
        let message = g.message.unwrap();
        assert_eq!(message.size.width.0, card.size.width.0 - 2.0 * metrics::PAD);
        assert!(message.size.height.0 > 20.0);
        assert_eq!(
            message.origin.y.0,
            g.title.unwrap().origin.y.0 + 20.0 + metrics::TITLE_GAP
        );
    }

    #[test]
    fn alert_buttons_wrap() {
        // More than three buttons stack.
        let g = layout_alert(
            (1000.0, 800.0),
            true,
            false,
            false,
            4,
            &measure(&["A", "B", "C", "D"]),
        );
        assert!(!g.row);
        assert!(
            g.buttons
                .windows(2)
                .all(|b| b[1].origin.y.0 > b[0].origin.y.0 && b[1].origin.x.0 == b[0].origin.x.0)
        );
        // So do labels too long for their column.
        let g = layout_alert(
            (360.0, 800.0),
            true,
            false,
            false,
            2,
            &measure(&["A rather long button label", "OK"]),
        );
        assert!(!g.row);
        // A narrow window: the card fits it, less the gutters.
        assert_eq!(g.cards[0].size.width.0, 360.0 - 2.0 * metrics::GUTTER);
    }

    #[test]
    fn sheet_layout() {
        let g = layout_sheet(
            (1000.0, 800.0),
            true,
            false,
            3,
            Some(1),
            &measure(&["Copy", "Cancel", "Delete"]),
        );
        assert_eq!(g.cards.len(), 2);
        let (options, cancel) = (g.cards[0], g.cards[1]);
        assert_eq!(options.size.width.0, metrics::SHEET_MAX_WIDTH);
        assert_eq!(
            cancel.origin.y.0 + cancel.size.height.0,
            800.0 - 2.0 * metrics::BUTTON_GAP
        );
        assert_eq!(
            options.origin.y.0 + options.size.height.0 + metrics::BUTTON_GAP,
            cancel.origin.y.0
        );
        // The options in order in the first card, the cancel button alone.
        assert!(g.buttons[0].origin.y.0 < g.buttons[2].origin.y.0);
        assert!(g.buttons[1].origin.y.0 > cancel.origin.y.0);
        assert!(g.separator.is_some());
    }

    #[nsh_core::prelude::component]
    fn ScaledDialogs() -> impl nsh_core::prelude::IntoElement {
        // The commands and the scale request reach the engine in one turn.
        nsh_core::element::set_font_scale(Some(1.5));
        for sheet in [false, true] {
            drop(nsh_core::element::dialog(AlertDialogRequest {
                id: 0,
                title: Some("Title".into()),
                message: Some("Message".into()),
                buttons: vec![nsh_core::DialogButton {
                    text: "OK".into(),
                    style: DialogButtonStyle::Default,
                }],
                cancelable: true,
                sheet,
                input: None,
            }));
        }
        nsh_core::prelude::view()
    }

    #[test]
    fn alerts_and_sheets_use_the_apps_font_scale() {
        let surface = Surface::new(Environment {
            window: nsh_core::Size::new(px(640.0), px(480.0)),
            font_scale: 1.25,
            reduce_motion: true,
            ..Environment::default()
        });
        surface.start(nsh_engine::EngineConfig::new(
            nsh_core::element::Root::new::<ScaledDialogs>(|| ()),
        ));
        let (tx, rx) = crossbeam_channel::bounded(1);
        surface.control(|control| control.flush(move |_| tx.send(()).unwrap()));
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        surface.drain();
        assert_eq!(surface.environment.get().font_scale, 1.25);
        let size = |label: &Label| {
            let mut points = 0.0;
            // SAFETY: each label has a live layout and nonempty text.
            unsafe { label.layout.GetFontSize(0, &mut points, None).unwrap() };
            points
        };
        OVERLAYS.with(|overlays| {
            let overlays = overlays.borrow();
            let mut seen = Vec::new();
            for overlay in overlays.iter().filter(|o| o.key == surface.key()) {
                let OverlayKind::Dialog(dialog) = &overlay.kind;
                let texts = &dialog.texts;
                let (title, message) = if dialog.sheet {
                    (13.0, 13.0)
                } else {
                    (20.0, 14.0)
                };
                assert_eq!(size(texts.title.as_ref().unwrap()), title * 1.5);
                assert_eq!(size(texts.message.as_ref().unwrap()), message * 1.5);
                assert_eq!(size(&texts.buttons[0]), 14.0 * 1.5);
                seen.push(dialog.sheet);
            }
            assert_eq!(seen, [false, true]);
        });
        surface.stop();
    }

    #[test]
    fn dialog_focus() {
        use DialogButtonStyle::*;
        assert_eq!(default_button(&[Cancel, Default, Default], false), Some(2));
        assert_eq!(default_button(&[Default, Destructive], false), Some(0));
        assert_eq!(default_button(&[Cancel, Destructive], false), Some(0));
        assert_eq!(default_button(&[], false), None);
        assert_eq!(focus_order(3, Some(0), true), vec![1, 2, 0]);
        assert_eq!(focus_order(3, Some(0), false), vec![0, 1, 2]);
        let order = [1, 2, 0];
        assert_eq!(step_focus(&order, Some(0), 1), Some(1));
        assert_eq!(step_focus(&order, Some(1), -1), Some(0));
        assert_eq!(step_focus(&order, None, -1), Some(0));
        assert_eq!(step_focus(&order, None, 1), Some(1));
        assert_eq!(step_focus::<usize>(&[], None, 1), None);
    }

    #[test]
    fn answers() {
        let field = |p: &EventPayload, key: &str| match p {
            EventPayload::Map(fields) => fields
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.clone()),
            _ => None,
        };
        let a = dialog_answer(7, -1, None);
        assert_eq!(field(&a, "id"), Some(PayloadValue::Number(7.0)));
        assert_eq!(field(&a, "index"), Some(PayloadValue::Number(-1.0)));
        assert_eq!(field(&a, "value"), None);
        let a_with_val = dialog_answer(7, 1, Some("Renamed".into()));
        assert_eq!(field(&a_with_val, "id"), Some(PayloadValue::Number(7.0)));
        assert_eq!(field(&a_with_val, "index"), Some(PayloadValue::Number(1.0)));
        assert_eq!(
            field(&a_with_val, "value"),
            Some(PayloadValue::Str("Renamed".into()))
        );
        let c = clipboard_answer(3, true, Some("hi".into()));
        assert_eq!(field(&c, "has"), Some(PayloadValue::Bool(true)));
        assert_eq!(field(&c, "text"), Some(PayloadValue::Str("hi".into())));
        assert_eq!(field(&clipboard_answer(3, true, None), "text"), None);
    }

    #[test]
    fn colors() {
        assert_eq!(with_alpha(Color(0x1020_30ff), 0.0), Color(0x1020_3000));
        assert_eq!(
            mix(Color(0x0000_00ff), Color(0xffff_ffff), 0.5),
            Color(0x8080_80ff)
        );
    }

    #[test]
    fn paste_prefers_readable_files_to_a_clipboard_image() {
        let file = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let (paths, image) = select_paste_files(vec![file.clone()], || {
            panic!("a readable file does not need the clipboard image")
        });
        assert_eq!((paths, image), (vec![file], None));
    }

    #[test]
    fn paste_replaces_unreadable_paths_only_if_the_image_is_available() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let file = dir.join("Cargo.toml");
        let missing = file.join("unavailable.png");
        let paths = vec![missing, file.clone(), dir.clone()];
        let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();
        assert_eq!(
            select_paste_files(paths.clone(), || Some(gif.clone())),
            (vec![file, dir], Some(gif))
        );
        assert_eq!(select_paste_files(paths.clone(), || None), (paths, None));
    }

    #[test]
    fn paste_keeps_an_image_without_file_paths() {
        let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();
        assert_eq!(
            select_paste_files(vec![], || Some(gif.clone())),
            (vec![], Some(gif))
        );
    }

    #[test]
    fn finalize_pbgra_dib_composites_alpha_over_white_and_flips_bottom_up() {
        // 2x2 top-down premultiplied BGRA:
        // top row: opaque red, 50% red (premultiplied);
        // bottom row: fully transparent, opaque blue.
        let top_left = [0, 0, 255, 255];
        let top_right = [0, 0, 128, 128];
        let bottom_left = [0, 0, 0, 0];
        let bottom_right = [255, 0, 0, 255];
        let mut dib = Vec::with_capacity(40 + 16);
        write_dib_header(&mut dib, 2, 2, 16);
        dib.extend_from_slice(&top_left);
        dib.extend_from_slice(&top_right);
        dib.extend_from_slice(&bottom_left);
        dib.extend_from_slice(&bottom_right);
        finalize_pbgra_dib_pixels(&mut dib[40..], 8);

        assert_eq!(dib.len(), 40 + 16);
        assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
        assert_eq!(i32::from_le_bytes(dib[4..8].try_into().unwrap()), 2);
        assert_eq!(i32::from_le_bytes(dib[8..12].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(dib[14..16].try_into().unwrap()), 32);
        assert_eq!(u32::from_le_bytes(dib[16..20].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(dib[20..24].try_into().unwrap()), 16);
        // Bottom row first; transparent becomes white, 50% red blends over white.
        assert_eq!(&dib[40..44], &[255, 255, 255, 255]);
        assert_eq!(&dib[44..48], &[255, 0, 0, 255]);
        assert_eq!(&dib[48..52], &[0, 0, 255, 255]);
        assert_eq!(&dib[52..56], &[127, 127, 255, 255]);

        let bmp = bmp_file(&dib).expect("wrapped BMP file");
        let sniffed = clipboard::Image::sniff(&bmp).expect("recognized BMP");
        assert_eq!(sniffed.mime, "image/bmp");
        assert_eq!((sniffed.width, sniffed.height), (2, 2));

        // Tall valid exports fit under the 256 MiB cap; crafted huge headers do not.
        assert!(dib_buffer_layout(1440, 16_000).is_some());
        assert!(dib_buffer_layout(65_535, 65_535).is_none());
        assert!(dib_buffer_layout(0, 10).is_none());
    }

    #[test]
    fn png_to_dib_decodes_opaque_and_transparent_pngs_without_poisoning_com() {
        // Minimal valid 1x1 opaque red PNG.
        const RED_1X1_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        // Minimal valid 1x1 fully transparent RGBA PNG.
        const TRANSPARENT_1X1_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];

        // Run on a fresh uninitialized thread and confirm STA `OleInitialize`
        // still succeeds afterward (COM apartment was not poisoned to MTA).
        std::thread::spawn(|| {
            let red = png_to_dib(RED_1X1_PNG).expect("opaque red PNG");
            assert_eq!(red.len(), 44);
            assert_eq!(&red[40..44], &[0, 0, 255, 255]);

            let transparent = png_to_dib(TRANSPARENT_1X1_PNG).expect("transparent PNG");
            assert_eq!(transparent.len(), 44);
            assert_eq!(&transparent[40..44], &[255, 255, 255, 255]);

            assert!(png_to_dib(b"not a png").is_none());

            // SAFETY: fresh thread with balanced uninitialization.
            let ole = unsafe { windows::Win32::System::Ole::OleInitialize(None) };
            assert!(
                ole.is_ok(),
                "png_to_dib must not poison thread COM apartment: {ole:?}"
            );
            // SAFETY: matches successful `OleInitialize` above.
            unsafe { windows::Win32::System::Ole::OleUninitialize() };
        })
        .join()
        .expect("worker thread completed");
    }

    /// Encodes a test image with WIC into the requested container format.
    fn encode_test_wic(
        container: &windows::core::GUID,
        pixel_format: &windows::core::GUID,
        pixels: &[u8],
        width: u32,
        height: u32,
        stride: u32,
    ) -> Vec<u8> {
        use windows::Win32::{
            Graphics::Imaging::{
                CLSID_WICImagingFactory, IWICImagingFactory, WICBitmapEncoderNoCache,
            },
            System::Com::{
                CLSCTX_INPROC_SERVER, CoCreateInstance, STREAM_SEEK_END, STREAM_SEEK_SET,
                StructuredStorage::IPropertyBag2,
            },
            UI::Shell::SHCreateMemStream,
        };
        with_com_mta(|| {
            // SAFETY: COM is initialized on this thread; `pixels` holds `height`
            // rows of `stride` bytes, and all COM objects drop before returning.
            unsafe {
                let wic: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
                let stream = SHCreateMemStream(None).unwrap();
                let encoder = wic.CreateEncoder(container, std::ptr::null()).unwrap();
                encoder
                    .Initialize(&stream, WICBitmapEncoderNoCache)
                    .unwrap();
                let mut frame = None;
                encoder
                    .CreateNewFrame(&mut frame, std::ptr::null_mut())
                    .unwrap();
                let frame = frame.unwrap();
                frame.Initialize(None::<&IPropertyBag2>).unwrap();
                frame.SetSize(width, height).unwrap();
                let mut fmt = *pixel_format;
                frame.SetPixelFormat(&mut fmt).unwrap();
                assert_eq!(fmt, *pixel_format);
                frame.WritePixels(height, stride, pixels).unwrap();
                frame.Commit().unwrap();
                encoder.Commit().unwrap();
                let mut size = 0u64;
                stream
                    .Seek(0, STREAM_SEEK_END, Some(&raw mut size))
                    .unwrap();
                stream.Seek(0, STREAM_SEEK_SET, None).unwrap();
                let mut out = vec![0u8; size as usize];
                let mut read = 0u32;
                stream
                    .Read(out.as_mut_ptr().cast(), size as u32, Some(&raw mut read))
                    .ok()
                    .unwrap();
                out.truncate(read as usize);
                out
            }
        })
    }

    /// Inserts an APP1 EXIF Orientation tag (274) right after JPEG's SOI marker.
    fn inject_jpeg_exif_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        let mut exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        exif.extend_from_slice(&orientation.to_le_bytes());
        exif.extend_from_slice(&[0; 6]);
        let seg_len = (2 + 6 + exif.len()) as u16;
        let mut out = Vec::with_capacity(jpeg.len() + 2 + seg_len as usize);
        out.extend_from_slice(&jpeg[..2]);
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&seg_len.to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(&exif);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    /// Minimal PNG signature + IHDR chunk declaring `width` × `height` pixels.
    fn png_header_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut png = Vec::with_capacity(33);
        png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0]);
        png.extend_from_slice(&[0; 4]);
        png
    }

    #[test]
    fn prepare_clipboard_image_keeps_png_fast_path_and_preserves_original_bytes() {
        const RED_1X1_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        for mime in ["image/png", "IMAGE/PNG", "image/png;charset=binary"] {
            let prepared = prepare_clipboard_image(mime, RED_1X1_PNG.to_vec())
                .expect("PNG fast path succeeds");
            assert_eq!(
                prepared.png.as_deref(),
                Some(RED_1X1_PNG),
                "original PNG bytes preserved without re-encoding for {mime}"
            );
            let dib = prepared.dib.as_deref().expect("CF_DIB built for 1x1 PNG");
            assert_eq!(dib.len(), 44);
            assert_eq!(&dib[40..44], &[0, 0, 255, 255]);
        }

        // A valid PNG whose 32bpp DIB exceeds MAX_CLIPBOARD_DIB_BYTES (280 MB > 256 MiB)
        // still succeeds on the PNG fast path with `"PNG"` alone (`dib == None`).
        let oversized_png = png_header_bytes(10_000, 7_000);
        let prepared = prepare_clipboard_image("image/png", oversized_png.clone())
            .expect("oversized PNG keeps PNG-only fallback");
        assert_eq!(prepared.png.as_deref(), Some(oversized_png.as_slice()));
        assert!(prepared.dib.is_none());

        // Mismatched MIME (BMP payload labelled image/png) transcodes to real PNG.
        let mut raw_dib = Vec::with_capacity(40 + 4);
        write_dib_header(&mut raw_dib, 1, 1, 4);
        raw_dib.extend_from_slice(&[255, 0, 0, 255]); // blue
        let bmp = bmp_file(&raw_dib).unwrap();
        let prepared = prepare_clipboard_image("image/png", bmp.clone())
            .expect("mismatched MIME still transcodes to PNG");
        let png = prepared.png.as_deref().expect("transcoded PNG");
        let dib = prepared.dib.as_deref().expect("transcoded CF_DIB");
        assert_ne!(png, bmp.as_slice());
        let sniffed = clipboard::Image::sniff(png).expect("valid PNG");
        assert_eq!(
            (sniffed.mime, sniffed.width, sniffed.height),
            ("image/png", 1, 1)
        );
        assert_eq!(&dib[40..44], &[255, 0, 0, 255]);
    }

    #[test]
    fn prepare_clipboard_image_transcodes_jpeg_bmp_tiff_and_gif_to_png_and_dib() {
        use windows::Win32::Graphics::Imaging::{
            GUID_ContainerFormatJpeg, GUID_ContainerFormatTiff, GUID_WICPixelFormat24bppBGR,
            GUID_WICPixelFormat32bppBGRA,
        };

        // 1. BMP (2x2 with distinct pixels per corner, bottom-up).
        let mut src_dib = Vec::with_capacity(40 + 16);
        write_dib_header(&mut src_dib, 2, 2, 16);
        src_dib.extend_from_slice(&[255, 0, 0, 255]); // bottom-left: blue
        src_dib.extend_from_slice(&[255, 255, 255, 255]); // bottom-right: white
        src_dib.extend_from_slice(&[0, 0, 255, 255]); // top-left: red
        src_dib.extend_from_slice(&[0, 255, 0, 255]); // top-right: green
        let bmp = bmp_file(&src_dib).unwrap();
        let from_bmp = prepare_clipboard_image("image/bmp", bmp).expect("BMP transcodes");
        let from_bmp_png = from_bmp.png.as_deref().expect("BMP -> PNG");
        let from_bmp_dib = from_bmp.dib.as_deref().expect("BMP -> CF_DIB");
        let sniffed = clipboard::Image::sniff(from_bmp_png).expect("PNG sniff");
        assert_eq!(
            (sniffed.mime, sniffed.width, sniffed.height),
            ("image/png", 2, 2)
        );
        let decoded_bmp_png = image::load_from_memory(from_bmp_png).unwrap().into_rgba8();
        assert_eq!(decoded_bmp_png.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(decoded_bmp_png.get_pixel(1, 0).0, [0, 255, 0, 255]);
        assert_eq!(decoded_bmp_png.get_pixel(0, 1).0, [0, 0, 255, 255]);
        assert_eq!(decoded_bmp_png.get_pixel(1, 1).0, [255, 255, 255, 255]);
        assert_eq!(from_bmp_dib, src_dib.as_slice());

        // 2. JPEG (16x8: left half red, right half blue) + EXIF Orientation 6 (90 CW -> 8x16).
        let mut bgr = Vec::with_capacity(16 * 8 * 3);
        for _y in 0..8 {
            for x in 0..16 {
                if x < 8 {
                    bgr.extend_from_slice(&[0, 0, 255]); // red
                } else {
                    bgr.extend_from_slice(&[255, 0, 0]); // blue
                }
            }
        }
        let jpeg = encode_test_wic(
            &GUID_ContainerFormatJpeg,
            &GUID_WICPixelFormat24bppBGR,
            &bgr,
            16,
            8,
            16 * 3,
        );
        let from_jpeg =
            prepare_clipboard_image("image/jpeg", jpeg.clone()).expect("JPEG transcodes");
        let from_jpeg_png = from_jpeg.png.as_deref().expect("JPEG -> PNG");
        let from_jpeg_dib = from_jpeg.dib.as_deref().expect("JPEG -> CF_DIB");
        let sniffed = clipboard::Image::sniff(from_jpeg_png).expect("JPEG -> PNG");
        assert_eq!(
            (sniffed.mime, sniffed.width, sniffed.height),
            ("image/png", 16, 8)
        );
        assert_eq!(
            i32::from_le_bytes(from_jpeg_dib[4..8].try_into().unwrap()),
            16
        );
        assert_eq!(
            i32::from_le_bytes(from_jpeg_dib[8..12].try_into().unwrap()),
            8
        );
        // Bottom-left pixel (x=2, y=0 in bottom-up DIB) is red; bottom-right (x=13) is blue.
        let left_px = &from_jpeg_dib[40 + 2 * 4..40 + 3 * 4];
        let right_px = &from_jpeg_dib[40 + 13 * 4..40 + 14 * 4];
        assert!(
            left_px[2] > 200 && left_px[0] < 50,
            "expected red: {left_px:?}"
        );
        assert!(
            right_px[0] > 200 && right_px[2] < 50,
            "expected blue: {right_px:?}"
        );

        let rotated_jpeg = inject_jpeg_exif_orientation(&jpeg, 6);
        let from_rot = prepare_clipboard_image("image/jpeg", rotated_jpeg)
            .expect("EXIF-rotated JPEG transcodes");
        let from_rot_png = from_rot.png.as_deref().expect("rotated JPEG -> PNG");
        let from_rot_dib = from_rot.dib.as_deref().expect("rotated JPEG -> CF_DIB");
        let sniffed = clipboard::Image::sniff(from_rot_png).expect("rotated JPEG -> PNG");
        assert_eq!(
            (sniffed.mime, sniffed.width, sniffed.height),
            ("image/png", 8, 16)
        );
        assert_eq!(
            i32::from_le_bytes(from_rot_dib[4..8].try_into().unwrap()),
            8
        );
        assert_eq!(
            i32::from_le_bytes(from_rot_dib[8..12].try_into().unwrap()),
            16
        );
        // After 90 CW: left (red) becomes top (row 15 in bottom-up DIB), right (blue) becomes bottom (row 0).
        let bottom_row_px = &from_rot_dib[40 + 4 * 4..40 + 5 * 4];
        let top_row_px = &from_rot_dib[40 + (14 * 8 + 4) * 4..40 + (14 * 8 + 5) * 4];
        assert!(
            bottom_row_px[0] > 200 && bottom_row_px[2] < 50,
            "expected blue at bottom: {bottom_row_px:?}"
        );
        assert!(
            top_row_px[2] > 200 && top_row_px[0] < 50,
            "expected red at top: {top_row_px:?}"
        );

        // 3. TIFF (2x1 with straight semi-transparent red + fully transparent pixel).
        let tiff_bgra = [0u8, 0, 255, 128, 0, 0, 0, 0];
        let tiff = encode_test_wic(
            &GUID_ContainerFormatTiff,
            &GUID_WICPixelFormat32bppBGRA,
            &tiff_bgra,
            2,
            1,
            8,
        );
        let from_tiff = prepare_clipboard_image("image/tiff", tiff).expect("TIFF transcodes");
        let from_tiff_png = from_tiff.png.as_deref().expect("TIFF -> PNG");
        let from_tiff_dib = from_tiff.dib.as_deref().expect("TIFF -> CF_DIB");
        let decoded_tiff_png = image::load_from_memory(from_tiff_png).unwrap().into_rgba8();
        assert_eq!(decoded_tiff_png.get_pixel(0, 0).0, [255, 0, 0, 128]);
        assert_eq!(decoded_tiff_png.get_pixel(1, 0).0, [0, 0, 0, 0]);
        // CF_DIB composites 50% red over white and transparent over white.
        assert_eq!(&from_tiff_dib[40..44], &[127, 127, 255, 255]);
        assert_eq!(&from_tiff_dib[44..48], &[255, 255, 255, 255]);

        // 4. GIF (2x1: exact opaque red + fully transparent) — tests both full path and `image` fallback.
        const RED_AND_TRANSPARENT_2X1_GIF: &[u8] = &[
            b'G', b'I', b'F', b'8', b'9', b'a', // header
            0x02, 0x00, 0x01, 0x00, 0x80, 0x01, 0x00, // 2x1, 2-entry GCT
            0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, // GCT: [0]=red, [1]=black
            0x21, 0xF9, 0x04, 0x01, 0x00, 0x00, 0x01, 0x00, // GCE: index 1 transparent
            0x2C, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x01, 0x00, 0x00, // 2x1 image
            0x02, 0x02, 0x44, 0x0A, 0x00, // LZW min=2: Clear(4), 0, 1, EOI(5)
            0x3B, // trailer
        ];
        let from_gif = prepare_clipboard_image("image/gif", RED_AND_TRANSPARENT_2X1_GIF.to_vec())
            .expect("GIF transcodes");
        let from_gif_png = from_gif.png.as_deref().expect("GIF -> PNG");
        let from_gif_dib = from_gif.dib.as_deref().expect("GIF -> CF_DIB");
        let sniffed = clipboard::Image::sniff(from_gif_png).expect("GIF -> PNG");
        assert_eq!(
            (sniffed.mime, sniffed.width, sniffed.height),
            ("image/png", 2, 1)
        );
        let decoded_gif_png = image::load_from_memory(from_gif_png).unwrap().into_rgba8();
        assert_eq!(decoded_gif_png.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(decoded_gif_png.get_pixel(1, 0).0[3], 0);
        assert_eq!(&from_gif_dib[40..44], &[0, 0, 255, 255]);
        assert_eq!(&from_gif_dib[44..48], &[255, 255, 255, 255]);

        // Direct fallback check ensures `decode_straight_bgra_fallback` is exercised regardless of WIC codecs.
        let (fw, fh, fstride, fdib) = decode_straight_bgra_fallback(RED_AND_TRANSPARENT_2X1_GIF)
            .expect("GIF fallback decodes");
        assert_eq!((fw, fh, fstride), (2, 1, 8));
        assert_eq!(&fdib[40..44], &[0, 0, 255, 255]);
        assert_eq!(fdib[47], 0);
    }

    #[cfg(feature = "webp")]
    #[test]
    fn prepare_clipboard_image_transcodes_webp_with_alpha_and_fallback() {
        let mut webp = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
            .encode(
                &[0, 255, 0, 128, 0, 0, 255, 255],
                2,
                1,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();

        // Run on a fresh thread to verify COM apartment safety on transcode too.
        std::thread::spawn(move || {
            let prepared =
                prepare_clipboard_image("image/webp", webp.clone()).expect("WebP transcodes");
            let prepared_png = prepared.png.as_deref().expect("WebP -> PNG");
            let prepared_dib = prepared.dib.as_deref().expect("WebP -> CF_DIB");
            let sniffed = clipboard::Image::sniff(prepared_png).expect("WebP -> PNG");
            assert_eq!(
                (sniffed.mime, sniffed.width, sniffed.height),
                ("image/png", 2, 1)
            );
            let decoded_png = image::load_from_memory(prepared_png).unwrap().into_rgba8();
            assert_eq!(decoded_png.get_pixel(0, 0).0, [0, 255, 0, 128]);
            assert_eq!(decoded_png.get_pixel(1, 0).0, [0, 0, 255, 255]);
            assert_eq!(&prepared_dib[40..44], &[127, 255, 127, 255]);
            assert_eq!(&prepared_dib[44..48], &[255, 0, 0, 255]);

            let (fw, fh, fstride, fdib) =
                decode_straight_bgra_fallback(&webp).expect("WebP fallback decodes");
            assert_eq!((fw, fh, fstride), (2, 1, 8));
            assert_eq!(&fdib[40..44], &[0, 255, 0, 128]);
            assert_eq!(&fdib[44..48], &[255, 0, 0, 255]);

            // SAFETY: fresh thread with balanced uninitialization.
            let ole = unsafe { windows::Win32::System::Ole::OleInitialize(None) };
            assert!(
                ole.is_ok(),
                "transcode must not poison thread COM apartment: {ole:?}"
            );
            // SAFETY: matches successful `OleInitialize` above.
            unsafe { windows::Win32::System::Ole::OleUninitialize() };
        })
        .join()
        .expect("worker thread completed");
    }

    #[test]
    fn prepare_clipboard_image_rejects_non_image_corrupt_and_oversized_inputs() {
        assert!(!is_image_mime("text/plain"));
        assert!(!is_image_mime(""));
        assert!(!is_image_mime("image/"));
        assert!(!is_image_mime("image/png/extra"));
        assert!(is_image_mime("image/jpeg"));
        assert!(is_image_mime("IMAGE/WEBP;charset=utf-8"));

        // Non-image MIME types are rejected even if bytes are valid PNG.
        const RED_1X1_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        assert!(prepare_clipboard_image("text/plain", RED_1X1_PNG.to_vec()).is_none());
        assert!(prepare_clipboard_image("", RED_1X1_PNG.to_vec()).is_none());
        assert!(prepare_clipboard_image("image/", RED_1X1_PNG.to_vec()).is_none());

        // Corrupt and empty inputs return None cleanly.
        assert!(prepare_clipboard_image("image/png", Vec::new()).is_none());
        assert!(
            prepare_clipboard_image("image/png", b"\x89PNG\r\n\x1a\ncorrupt".to_vec()).is_none()
        );
        assert!(prepare_clipboard_image("image/jpeg", b"not a jpeg".to_vec()).is_none());
        assert!(prepare_clipboard_image("image/gif", b"GIF89a".to_vec()).is_none());
        assert!(prepare_clipboard_image("image/svg+xml", b"<svg/>".to_vec()).is_none());

        // Oversized crafted headers (> MAX_CLIPBOARD_DIB_BYTES) return None without OOM.
        let mut huge_dib = Vec::with_capacity(40);
        write_dib_header(&mut huge_dib, 65_535, 65_535, 0);
        let huge_bmp = bmp_file(&huge_dib).unwrap();
        assert!(prepare_clipboard_image("image/bmp", huge_bmp).is_none());

        let huge_gif = b"GIF89a\xFF\xFF\xFF\xFF\x00\x00\x00\x3B".to_vec();
        assert!(prepare_clipboard_image("image/gif", huge_gif).is_none());
    }

    #[test]
    fn bmp_file_validates_bounds_and_image_to_png_handles_dib_and_dibv5() {
        assert!(bmp_file(&[]).is_none());
        let mut short_header = vec![0u8; 40];
        short_header[0..4].copy_from_slice(&12u32.to_le_bytes());
        assert!(bmp_file(&short_header).is_none());

        let mut oversize_header = vec![0u8; 40];
        oversize_header[0..4].copy_from_slice(&124u32.to_le_bytes());
        assert!(bmp_file(&oversize_header).is_none());

        // Header claims BI_BITFIELDS masks that are missing from the buffer.
        let mut missing_masks = vec![0u8; 40];
        missing_masks[0..4].copy_from_slice(&40u32.to_le_bytes());
        missing_masks[14..16].copy_from_slice(&32u16.to_le_bytes());
        missing_masks[16..20].copy_from_slice(&3u32.to_le_bytes());
        assert!(bmp_file(&missing_masks).is_none());

        // 1x1 32bpp BI_RGB CF_DIB (BGRX with 0 alpha byte).
        let mut dib = Vec::with_capacity(44);
        write_dib_header(&mut dib, 1, 1, 4);
        dib.extend_from_slice(&[0x10, 0x20, 0xE0, 0x00]);
        let bmp = bmp_file(&dib).expect("valid CF_DIB");
        let png = image_to_png(&bmp).expect("CF_DIB encodes to PNG");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!(decoded.dimensions(), (1, 1));
        assert_eq!(decoded.get_pixel(0, 0).0, [0xE0, 0x20, 0x10, 0xFF]);

        // 1x1 32bpp BI_BITFIELDS BITMAPV5HEADER CF_DIBV5 with partial alpha.
        let mut dibv5 = vec![0u8; 124 + 4];
        dibv5[0..4].copy_from_slice(&124u32.to_le_bytes()); // bV5Size
        dibv5[4..8].copy_from_slice(&1i32.to_le_bytes()); // bV5Width
        dibv5[8..12].copy_from_slice(&1i32.to_le_bytes()); // bV5Height (bottom-up)
        dibv5[12..14].copy_from_slice(&1u16.to_le_bytes()); // bV5Planes
        dibv5[14..16].copy_from_slice(&32u16.to_le_bytes()); // bV5BitCount
        dibv5[16..20].copy_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        dibv5[20..24].copy_from_slice(&4u32.to_le_bytes()); // bV5SizeImage
        dibv5[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes()); // bV5RedMask
        dibv5[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes()); // bV5GreenMask
        dibv5[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes()); // bV5BlueMask
        dibv5[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes()); // bV5AlphaMask
        dibv5[56..60].copy_from_slice(&0x7352_4742u32.to_le_bytes()); // LCS_sRGB
        dibv5[124..128].copy_from_slice(&[0x10, 0x40, 0xC0, 0x80]); // BGRA
        let bmp5 = bmp_file(&dibv5).expect("valid CF_DIBV5");
        let png5 = image_to_png(&bmp5).expect("CF_DIBV5 encodes to PNG");
        let decoded5 = image::load_from_memory(&png5).unwrap().into_rgba8();
        assert_eq!(decoded5.dimensions(), (1, 1));
        assert_eq!(decoded5.get_pixel(0, 0).0, [0xC0, 0x40, 0x10, 0x80]);
    }

    #[test]
    fn dialog_in_app_window_invalidates_its_own_window_root() {
        use nsh_core::{
            AlertDialogRequest, DialogButton, DialogButtonStyle, ViewKind, desktop::DesktopCommand,
        };
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        surface.environment.set(env);

        let window_root = NshView::new(90, ViewKind::Modal);
        window_root.insert_before(&surface.root, None);
        crate::app_window::command(
            &surface,
            window_root.id(),
            Some(&window_root),
            &DesktopCommand::OpenWindow(Default::default()),
        );
        let app_hwnd = crate::app_window::hwnd_of(&surface, window_root.id()).unwrap();

        let req = AlertDialogRequest {
            id: 1,
            title: Some("Delete?".into()),
            message: None,
            buttons: vec![
                DialogButton {
                    text: "Cancel".into(),
                    style: DialogButtonStyle::Cancel,
                },
                DialogButton {
                    text: "Delete".into(),
                    style: DialogButtonStyle::Destructive,
                },
            ],
            cancelable: true,
            sheet: false,
            input: None,
        };
        show_dialog(&surface, window_root.id(), &req);

        let win_before = window_root.changes();
        let host_before = surface.root.changes();
        let tab = KeyEvent {
            vk: VK_TAB,
            scan: 0,
            extended: false,
            down: true,
            repeat: false,
            modifiers: crate::input::Modifiers::default(),
            sys: false,
            translated: false,
            time: None,
        };
        {
            let _guard = crate::app_window::enter(&surface, window_root.id());
            assert!(key(&surface, &tab));
        }
        let win_after_key = window_root.changes();
        assert!(
            win_after_key > win_before,
            "keyboard navigation must invalidate the dialog's own window root"
        );
        assert_eq!(
            surface.root.changes(),
            host_before,
            "keyboard navigation must not invalidate the hidden host root"
        );

        // Pointer hover over a button also invalidates the dialog's own window root.
        let dialog = OVERLAYS.with(|o| {
            o.borrow()
                .iter()
                .rev()
                .find_map(|o| match &o.kind {
                    OverlayKind::Dialog(d)
                        if o.key == surface.key() && d.window == window_root.id() =>
                    {
                        Some(d.clone())
                    }
                    _ => None,
                })
                .expect("app window dialog")
        });
        // Compute layout at a fixed surface size so `pointer()` can hit-test button 0
        // without running a full paint pass.
        let button0 = dialog.geometry((400.0, 300.0)).buttons[0];
        let mut hit = ItemPointer {
            kind: PointerKind::Move,
            x: button0.origin.x.0 + button0.size.width.0 / 2.0,
            y: button0.origin.y.0 + button0.size.height.0 / 2.0,
            button: 0,
            modifiers: crate::input::Modifiers::default(),
            clicks: 0,
            pointer: 1,
            touch: false,
            pen: false,
        };
        assert!(dialog.pointer(&hit));
        let win_after_hover = window_root.changes();
        assert!(
            win_after_hover > win_after_key,
            "pointer hover must invalidate the dialog's own window root"
        );
        hit.kind = PointerKind::Down;
        assert!(dialog.pointer(&hit));
        assert!(
            window_root.changes() > win_after_hover,
            "pointer press must invalidate the dialog's own window root"
        );
        assert_eq!(surface.root.changes(), host_before);

        clear(&surface);
        // SAFETY: destroys this test's own windows.
        unsafe {
            let _ = DestroyWindow(app_hwnd);
            let _ = DestroyWindow(app.hwnd());
        }
    }

    fn key_down(vk: u16, modifiers: crate::input::Modifiers) -> KeyEvent {
        KeyEvent {
            vk,
            scan: 0,
            extended: false,
            down: true,
            repeat: false,
            modifiers,
            sys: false,
            translated: false,
            time: None,
        }
    }

    fn pump_ui_messages() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        };
        let mut msg = MSG::default();
        // SAFETY: pumps messages queued for this test thread's windows.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            // SAFETY: dispatches the retrieved message to its window procedure.
            unsafe {
                let _ = DispatchMessageW(&msg);
            }
        }
    }

    fn test_app_surface() -> (Rc<crate::AppView>, Rc<Surface>) {
        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        env.window = nsh_core::Size::new(px(640.0), px(480.0));
        surface.environment.set(env);
        surface.root.state_mut().frame = rect(0.0, 0.0, 640.0, 480.0);
        (app, surface)
    }

    #[test]
    fn alert_layout_with_input_places_field_and_scales_height() {
        let without = layout_alert(
            (1000.0, 800.0),
            true,
            true,
            false,
            2,
            &measure(&["Cancel", "Rename"]),
        );
        let with_input = layout_alert(
            (1000.0, 800.0),
            true,
            true,
            true,
            2,
            &measure(&["Cancel", "Rename"]),
        );
        assert!(without.input.is_none());
        let input = with_input.input.expect("input rect");
        let message = with_input.message.expect("message rect");
        assert_eq!(
            input.origin.y.0,
            message.origin.y.0 + message.size.height.0 + metrics::INPUT_GAP
        );
        assert_eq!(input.size.width.0, message.size.width.0);
        assert_eq!(input.size.height.0, metrics::INPUT_HEIGHT);
        assert_eq!(
            with_input.cards[0].size.height.0,
            without.cards[0].size.height.0 + metrics::INPUT_GAP + metrics::INPUT_HEIGHT
        );

        // Tall font scales grow the input box above INPUT_HEIGHT.
        let scaled = layout_alert((1000.0, 800.0), true, false, true, 2, &|part, width| {
            if part == Part::Input {
                (0.0, 44.0)
            } else {
                measure(&["Cancel", "Rename"])(part, width)
            }
        });
        assert_eq!(scaled.input.unwrap().size.height.0, 44.0);

        // Input without title or message sits directly at the top padding.
        let bare = layout_alert((1000.0, 800.0), false, false, true, 1, &measure(&["OK"]));
        assert_eq!(
            bare.input.unwrap().origin.y.0,
            bare.cards[0].origin.y.0 + metrics::PAD
        );
    }

    #[test]
    fn alert_input_initial_focus_select_all_typing_and_return_target() {
        use nsh_core::{DialogButton, DialogInput};
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let (app, surface) = test_app_surface();
        let plain = crate::input::Modifiers::default();

        // select_all: true selects initial text so typing replaces it.
        show_dialog(
            &surface,
            ROOT_ID,
            &AlertDialogRequest {
                id: 1,
                title: Some("Rename".into()),
                message: None,
                buttons: vec![
                    DialogButton {
                        text: "Cancel".into(),
                        style: DialogButtonStyle::Cancel,
                    },
                    DialogButton {
                        text: "Save".into(),
                        style: DialogButtonStyle::Default,
                    },
                    DialogButton {
                        text: "Rename".into(),
                        style: DialogButtonStyle::Default,
                    },
                ],
                cancelable: true,
                sheet: false,
                input: Some(
                    DialogInput::new("Draft")
                        .placeholder("Name")
                        .select_all(true),
                ),
            },
        );
        let d = topmost_dialog_in(surface.key(), ROOT_ID).unwrap();
        assert_eq!(d.focus.get(), Some(DialogFocus::Input));
        assert_eq!(d.return_button, Some(2));
        assert_eq!(d.field.as_ref().unwrap().selection(), (0, 5));
        assert!(char_input(&surface, "Final"));
        assert_eq!(d.field.as_ref().unwrap().text(), "Final");
        assert!(key(&surface, &key_down(VK_RETURN, plain)));
        assert!(d.closing.get());
        pump_ui_messages();
        assert!(!dialog_shown(&surface));

        // select_all: false places caret at end so typing appends;
        // without any Default button, Return in the field does not submit.
        show_dialog(
            &surface,
            ROOT_ID,
            &AlertDialogRequest {
                id: 2,
                title: Some("Delete?".into()),
                message: None,
                buttons: vec![
                    DialogButton {
                        text: "Cancel".into(),
                        style: DialogButtonStyle::Cancel,
                    },
                    DialogButton {
                        text: "Delete".into(),
                        style: DialogButtonStyle::Destructive,
                    },
                ],
                cancelable: true,
                sheet: false,
                input: Some(DialogInput::new("Draft")),
            },
        );
        let d = topmost_dialog_in(surface.key(), ROOT_ID).unwrap();
        assert_eq!(d.focus.get(), Some(DialogFocus::Input));
        assert_eq!(d.return_button, None);
        assert_eq!(d.field.as_ref().unwrap().selection(), (5, 5));
        assert!(char_input(&surface, " 2"));
        assert_eq!(d.field.as_ref().unwrap().text(), "Draft 2");
        assert!(key(&surface, &key_down(VK_RETURN, plain)));
        assert!(
            !d.closing.get(),
            "Return must not activate Cancel or Destructive when no Default action exists"
        );
        assert!(key(&surface, &key_down(VK_ESCAPE, plain)));
        assert!(d.closing.get());
        pump_ui_messages();
        assert!(!dialog_shown(&surface));

        clear(&surface);
        // SAFETY: destroys this test's own window.
        unsafe {
            let _ = DestroyWindow(app.hwnd());
        }
    }

    #[test]
    fn alert_input_required_disables_non_cancel_actions_and_skips_in_tab() {
        use nsh_core::{DialogButton, DialogInput};
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let (app, surface) = test_app_surface();
        let plain = crate::input::Modifiers::default();

        show_dialog(
            &surface,
            ROOT_ID,
            &AlertDialogRequest {
                id: 3,
                title: Some("New folder".into()),
                message: None,
                buttons: vec![
                    DialogButton {
                        text: "Cancel".into(),
                        style: DialogButtonStyle::Cancel,
                    },
                    DialogButton {
                        text: "Create".into(),
                        style: DialogButtonStyle::Default,
                    },
                    DialogButton {
                        text: "Replace".into(),
                        style: DialogButtonStyle::Destructive,
                    },
                ],
                cancelable: false,
                sheet: false,
                input: Some(
                    DialogInput::new("")
                        .placeholder("Folder name")
                        .required(true),
                ),
            },
        );
        let d = topmost_dialog_in(surface.key(), ROOT_ID).unwrap();
        assert!(d.button_enabled(0));
        assert!(!d.button_enabled(1));
        assert!(!d.button_enabled(2));

        // Return while empty must not submit.
        assert!(key(&surface, &key_down(VK_RETURN, plain)));
        assert!(!d.closing.get());

        // Clicking a disabled button must not answer the dialog.
        let g = d.geometry((640.0, 480.0));
        let create_btn = g.buttons[1];
        let mut click = ItemPointer {
            kind: PointerKind::Down,
            x: create_btn.origin.x.0 + create_btn.size.width.0 / 2.0,
            y: create_btn.origin.y.0 + create_btn.size.height.0 / 2.0,
            button: 0,
            modifiers: plain,
            clicks: 1,
            pointer: 1,
            touch: false,
            pen: false,
        };
        assert!(d.pointer(&click));
        click.kind = PointerKind::Up;
        assert!(d.pointer(&click));
        assert!(!d.closing.get());

        // Tab skips disabled buttons: Input -> Cancel -> Input.
        assert!(key(&surface, &key_down(VK_TAB, plain)));
        assert_eq!(d.focus.get(), Some(DialogFocus::Button(0)));
        assert!(key(&surface, &key_down(VK_TAB, plain)));
        assert_eq!(d.focus.get(), Some(DialogFocus::Input));

        // Typing enables non-cancel buttons and restores full Tab cycle.
        assert!(char_input(&surface, "Docs"));
        assert!(d.button_enabled(1));
        assert!(d.button_enabled(2));
        assert!(key(&surface, &key_down(VK_TAB, plain)));
        assert_eq!(d.focus.get(), Some(DialogFocus::Button(0)));
        assert!(key(&surface, &key_down(VK_TAB, plain)));
        assert_eq!(d.focus.get(), Some(DialogFocus::Button(1)));
        assert!(key(&surface, &key_down(VK_TAB, plain)));
        assert_eq!(d.focus.get(), Some(DialogFocus::Button(2)));
        assert!(key(&surface, &key_down(VK_TAB, plain)));
        assert_eq!(d.focus.get(), Some(DialogFocus::Input));
        // Tabbing back into the input selects all text as in Windows dialogs.
        assert_eq!(d.field.as_ref().unwrap().selection(), (0, 4));

        // Deleting all text disables non-cancel actions again.
        assert!(key(&surface, &key_down(VK_BACK, plain)));
        assert!(d.field.as_ref().unwrap().text().is_empty());
        assert!(!d.button_enabled(1));
        assert!(!d.button_enabled(2));
        assert!(key(&surface, &key_down(VK_RETURN, plain)));
        assert!(!d.closing.get());

        // Escape still invokes Cancel while required field is empty.
        assert!(key(&surface, &key_down(VK_ESCAPE, plain)));
        assert!(d.closing.get());
        pump_ui_messages();
        assert!(!dialog_shown(&surface));

        clear(&surface);
        // SAFETY: destroys this test's own window.
        unsafe {
            let _ = DestroyWindow(app.hwnd());
        }
    }

    #[derive(Default)]
    struct TestDialogClipboardState {
        writable: bool,
        last_owner: Option<HWND>,
        text: Option<String>,
    }

    thread_local! {
        static TEST_DIALOG_CLIPBOARD: RefCell<Option<Rc<RefCell<TestDialogClipboardState>>>> =
            const { RefCell::new(None) };
    }

    pub(super) fn try_write_dialog_clipboard(owner: HWND, text: &str) -> Option<bool> {
        let sink = TEST_DIALOG_CLIPBOARD.with(|slot| slot.borrow().clone())?;
        let mut s = sink.borrow_mut();
        s.last_owner = Some(owner);
        if s.writable {
            s.text = Some(text.to_owned());
            Some(true)
        } else {
            Some(false)
        }
    }

    pub(super) fn try_read_dialog_clipboard() -> Option<Option<String>> {
        let sink = TEST_DIALOG_CLIPBOARD.with(|slot| slot.borrow().clone())?;
        Some(sink.borrow().text.clone())
    }

    struct TestDialogClipboard {
        state: Rc<RefCell<TestDialogClipboardState>>,
    }

    impl TestDialogClipboard {
        fn install() -> Self {
            let state = Rc::new(RefCell::new(TestDialogClipboardState {
                writable: true,
                ..Default::default()
            }));
            TEST_DIALOG_CLIPBOARD.with(|slot| *slot.borrow_mut() = Some(state.clone()));
            Self { state }
        }

        fn set_writable(&self, writable: bool) {
            self.state.borrow_mut().writable = writable;
        }

        fn set_text(&self, text: Option<&str>) {
            self.state.borrow_mut().text = text.map(str::to_owned);
        }

        fn last_owner(&self) -> Option<HWND> {
            self.state.borrow().last_owner
        }

        fn text(&self) -> Option<String> {
            self.state.borrow().text.clone()
        }
    }

    impl Drop for TestDialogClipboard {
        fn drop(&mut self) {
            TEST_DIALOG_CLIPBOARD.with(|slot| *slot.borrow_mut() = None);
        }
    }

    #[test]
    fn alert_input_editing_ime_modal_isolation_and_font_scale() {
        use nsh_core::{DialogButton, DialogInput, InputConfig, MountItem, ViewKind};
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let clip = TestDialogClipboard::install();
        let (app, surface) = test_app_surface();
        let mut env = surface.environment.get();
        env.font_scale = 1.5;
        surface.environment.set(env);

        // Mount and focus a background text input to verify modal isolation.
        {
            let mut m = surface.mounter.borrow_mut();
            for item in [
                MountItem::Create {
                    id: 42,
                    kind: ViewKind::Input,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 42,
                    before: None,
                },
                MountItem::Input {
                    id: 42,
                    config: Box::new(InputConfig::default()),
                },
                MountItem::InputValue {
                    id: 42,
                    text: "bg".into(),
                    count: 0,
                },
            ] {
                m.apply(&surface, &item);
            }
        }
        let bg_input = surface.view(42).unwrap();
        bg_input.state_mut().frame = rect(10.0, 10.0, 200.0, 32.0);
        crate::text_input::focus(&bg_input);
        assert_eq!(
            crate::text_input::focused_in(&surface, ROOT_ID).map(|v| v.id()),
            Some(42)
        );

        show_dialog(
            &surface,
            ROOT_ID,
            &AlertDialogRequest {
                id: 4,
                title: Some("Edit".into()),
                message: None,
                buttons: vec![
                    DialogButton {
                        text: "Cancel".into(),
                        style: DialogButtonStyle::Cancel,
                    },
                    DialogButton {
                        text: "OK".into(),
                        style: DialogButtonStyle::Default,
                    },
                ],
                cancelable: true,
                sheet: false,
                input: Some(DialogInput::new("Hello")),
            },
        );
        let d = topmost_dialog_in(surface.key(), ROOT_ID).unwrap();
        let field = d.field.as_ref().unwrap();
        assert_eq!(field.font_size, 14.0 * 1.5);
        assert_eq!(ime_hwnds(&surface), vec![surface.hwnd()]);

        let plain = crate::input::Modifiers::default();
        let ctrl = crate::input::Modifiers {
            ctrl: true,
            ..plain
        };
        let shift = crate::input::Modifiers {
            shift: true,
            ..plain
        };

        // Typing reaches the dialog field and leaves the background input untouched
        // and suspended while the modal dialog owns RichEdit focus.
        assert!(!crate::text_input::is_active_for_test(&bg_input));
        assert!(char_input(&surface, " World"));
        assert_eq!(field.text(), "Hello World");
        assert_eq!(
            crate::text_input::current_text(&bg_input).as_deref(),
            Some("bg")
        );

        // Ctrl+A / Ctrl+C / failed Ctrl+X preserves text / Ctrl+X / Ctrl+V / Ctrl+Z / Ctrl+Y.
        assert!(key(&surface, &key_down(0x41, ctrl)));
        assert_eq!(field.selection(), (0, 11));
        assert!(key(&surface, &key_down(0x43, ctrl)));
        assert_eq!(clip.text().as_deref(), Some("Hello World"));
        assert_eq!(clip.last_owner(), Some(surface.hwnd()));

        clip.set_writable(false);
        assert!(key(&surface, &key_down(0x58, ctrl)));
        assert_eq!(
            field.text(),
            "Hello World",
            "cut must not delete text when clipboard write fails"
        );
        clip.set_writable(true);

        assert!(key(&surface, &key_down(0x58, ctrl)));
        assert_eq!(field.text(), "");
        assert_eq!(clip.text().as_deref(), Some("Hello World"));
        assert!(key(&surface, &key_down(0x56, ctrl)));
        assert_eq!(field.text(), "Hello World");
        assert!(key(&surface, &key_down(0x5A, ctrl)));
        assert_eq!(field.text(), "");
        assert!(key(&surface, &key_down(0x59, ctrl)));
        assert_eq!(field.text(), "Hello World");

        // Single-line paste collapses line breaks.
        clip.set_text(Some("Line1\r\nLine2"));
        assert!(key(&surface, &key_down(0x41, ctrl)));
        assert!(key(&surface, &key_down(0x56, ctrl)));
        assert_eq!(field.text(), "Line1 Line2");

        // Tabbing to a button turns off dialog IME; Shift+Tab restores it.
        assert!(key(&surface, &key_down(VK_TAB, plain)));
        assert_eq!(d.focus.get(), Some(DialogFocus::Button(0)));
        assert!(ime_hwnds(&surface).is_empty());
        assert!(key(&surface, &key_down(VK_TAB, shift)));
        assert_eq!(d.focus.get(), Some(DialogFocus::Input));
        assert_eq!(ime_hwnds(&surface), vec![surface.hwnd()]);

        // Active IME composition prevents Return and Escape from dismissing the dialog.
        if let Some(editor) = &field.editor {
            editor.start_composition();
            assert!(field.is_composing());
            assert!(key(&surface, &key_down(VK_RETURN, plain)));
            assert!(
                !d.closing.get(),
                "Return during composition must not submit"
            );
            assert!(key(&surface, &key_down(VK_ESCAPE, plain)));
            assert!(
                !d.closing.get(),
                "Escape during composition must not dismiss"
            );
            editor.end_composition();
        }

        // Programmatic CloseDialog removes the overlay without sending an answer.
        close_dialog(&surface, 4);
        assert!(!dialog_shown(&surface));

        clear(&surface);
        // SAFETY: destroys this test's own window.
        unsafe {
            let _ = DestroyWindow(app.hwnd());
        }
    }

    static ALERT_ANSWER_TX: std::sync::Mutex<
        Option<crossbeam_channel::Sender<Result<nsh_base::AlertDialogResult, String>>>,
    > = std::sync::Mutex::new(None);

    #[nsh_core::prelude::component]
    fn AlertInputAnswerApp() -> impl nsh_core::prelude::IntoElement {
        use std::{cell::RefCell, rc::Rc};

        use nsh_core::prelude::*;

        let closer: Rc<RefCell<Option<DialogCloser>>> = Rc::default();
        let shown = nsh_base::alert_dialog()
            .title("Rename")
            .input(
                nsh_base::AlertDialogInput::new()
                    .default_value("Old")
                    .placeholder("Name")
                    .select_text_on_focus(true)
                    .required(true),
            )
            .cancel("cancel", "Cancel")
            .action("rename", "Rename")
            .show();
        *closer.borrow_mut() = shown.closer();
        spawn(async move {
            let reply = shown.await;
            if let Some(tx) = ALERT_ANSWER_TX.lock().unwrap().take() {
                let _ = tx.send(reply);
            }
        });
        view().child(view().test_id("close-dialog").on_press(move || {
            if let Some(c) = closer.borrow().as_ref() {
                c.close();
            }
        }))
    }

    #[test]
    fn alert_input_end_to_end_reports_edited_value_and_none_on_close_dialog() {
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let flush = |surface: &Rc<Surface>| {
            let (ftx, frx) = crossbeam_channel::bounded(1);
            surface.control(|c| c.flush(move |_| ftx.send(()).unwrap()));
            frx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            surface.drain();
            pump_ui_messages();
        };

        // 1. User replaces selected text and presses Return -> Some("New").
        let (app, surface) = test_app_surface();
        let (tx, rx) = crossbeam_channel::bounded(1);
        *ALERT_ANSWER_TX.lock().unwrap() = Some(tx);
        surface.start(nsh_engine::EngineConfig::new(
            nsh_core::element::Root::new::<AlertInputAnswerApp>(|| ()),
        ));
        for _ in 0..3 {
            flush(&surface);
            if dialog_shown(&surface) {
                break;
            }
        }
        assert!(dialog_shown(&surface));
        assert!(char_input(&surface, "New"));
        assert!(key(
            &surface,
            &key_down(VK_RETURN, crate::input::Modifiers::default())
        ));
        pump_ui_messages();
        let answer = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(answer.action.as_deref(), Some("rename"));
        assert_eq!(answer.value.as_deref(), Some("New"));
        surface.stop();
        // SAFETY: destroys this test's own window.
        unsafe {
            let _ = DestroyWindow(app.hwnd());
        }

        // 2. CloseDialog cancels programmatically -> action: None, value: None.
        let (app2, surface2) = test_app_surface();
        let (tx2, rx2) = crossbeam_channel::bounded(1);
        *ALERT_ANSWER_TX.lock().unwrap() = Some(tx2);
        surface2.start(nsh_engine::EngineConfig::new(
            nsh_core::element::Root::new::<AlertInputAnswerApp>(|| ()),
        ));
        for _ in 0..3 {
            flush(&surface2);
            if dialog_shown(&surface2) {
                break;
            }
        }
        assert!(dialog_shown(&surface2));
        let close_btn = surface2
            .root
            .child_views()
            .into_iter()
            .flat_map(|v| {
                let mut kids = v.child_views();
                kids.push(v);
                kids
            })
            .find(|v| {
                v.try_state()
                    .is_some_and(|s| s.props.test_id.as_deref() == Some("close-dialog"))
            })
            .expect("close-dialog view");
        surface2.event(close_btn.id(), EventKind::Press, EventPayload::None);
        for _ in 0..3 {
            flush(&surface2);
            if !dialog_shown(&surface2) {
                break;
            }
        }
        assert!(!dialog_shown(&surface2));
        let answer2 = rx2
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(answer2.action, None);
        assert_eq!(answer2.value, None);
        surface2.stop();
        // SAFETY: destroys this test's own window.
        unsafe {
            let _ = DestroyWindow(app2.hwnd());
        }
    }

    #[test]
    fn alert_input_sync_ime_commit_focus_hover_and_reactivation() {
        use nsh_core::{DialogButton, DialogInput, InputConfig, MountItem, ViewKind};
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let (app, surface) = test_app_surface();
        let hwnd = surface.hwnd();
        let plain = crate::input::Modifiers::default();

        // Mount two background inputs and focus the first one.
        {
            let mut m = surface.mounter.borrow_mut();
            for (id, value) in [(51, "bg1"), (52, "bg2")] {
                for item in [
                    MountItem::Create {
                        id,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: id,
                        before: None,
                    },
                    MountItem::Input {
                        id,
                        config: Box::new(InputConfig::default()),
                    },
                    MountItem::InputValue {
                        id,
                        text: value.into(),
                        count: 0,
                    },
                ] {
                    m.apply(&surface, &item);
                }
            }
        }
        let bg1 = surface.view(51).unwrap();
        let bg2 = surface.view(52).unwrap();
        bg1.state_mut().frame = rect(10.0, 10.0, 200.0, 32.0);
        bg2.state_mut().frame = rect(10.0, 50.0, 200.0, 32.0);
        crate::text_input::focus(&bg1);
        surface.record_events();

        let open_alert = |id: u32, text: &str, required: bool| {
            show_dialog(
                &surface,
                ROOT_ID,
                &AlertDialogRequest {
                    id,
                    title: Some("Rename".into()),
                    message: None,
                    buttons: vec![
                        DialogButton {
                            text: "Cancel".into(),
                            style: DialogButtonStyle::Cancel,
                        },
                        DialogButton {
                            text: "Rename".into(),
                            style: DialogButtonStyle::Default,
                        },
                    ],
                    cancelable: true,
                    sheet: false,
                    input: Some(DialogInput::new(text).required(required)),
                },
            );
            topmost_dialog_in(surface.key(), ROOT_ID).unwrap()
        };

        // 1. Tab while composing commits synchronously into the dialog field (never
        // leaking to the suspended background `<Input>`) before computing focus stops.
        let d1 = open_alert(10, "Alpha", false);
        let field1 = d1.field.as_ref().unwrap();
        assert!(
            ime(
                &surface,
                hwnd,
                WM_IME_STARTCOMPOSITION,
                WPARAM(0),
                LPARAM(0)
            )
            .is_some()
        );
        assert!(field1.is_composing());
        let ((), notes) =
            crate::text_input::record_composition_notifications_for_test(true, || {
                assert!(key(&surface, &key_down(VK_TAB, plain)));
            });
        assert_eq!(notes, vec![(hwnd, CPS_COMPLETE)]);
        assert!(!field1.is_composing());
        assert_eq!(d1.focus.get(), Some(DialogFocus::Button(0)));
        assert!(surface.take_events().is_empty());

        // 2. Answering with a button while composing commits into the dialog field
        // before marking it closing, so WM_IME_ENDCOMPOSITION never leaks to `bg1`.
        assert!(key(
            &surface,
            &key_down(
                VK_TAB,
                crate::input::Modifiers {
                    shift: true,
                    ..plain
                }
            )
        ));
        assert_eq!(d1.focus.get(), Some(DialogFocus::Input));
        assert!(
            ime(
                &surface,
                hwnd,
                WM_IME_STARTCOMPOSITION,
                WPARAM(0),
                LPARAM(0)
            )
            .is_some()
        );
        assert!(field1.is_composing());
        let ((), notes) =
            crate::text_input::record_composition_notifications_for_test(true, || {
                d1.answer(1);
            });
        assert_eq!(notes, vec![(hwnd, CPS_COMPLETE)]);
        assert!(!field1.is_composing());
        pump_ui_messages();
        let events = surface.take_events();
        assert!(
            events
                .iter()
                .all(|(id, kind, _)| *id == ROOT_ID && *kind == EventKind::Dialog),
            "no IME/text event may leak to background inputs: {events:?}"
        );

        // 3. Programmatic `text_input::focus` while a modal dialog is open must not
        // activate the background input's RichEdit; `CloseDialog` commits composition
        // cleanly without leaking to `bg2`.
        let d2 = open_alert(11, "Beta", false);
        let field2 = d2.field.as_ref().unwrap();
        crate::text_input::focus(&bg2);
        assert!(
            !crate::text_input::is_active_for_test(&bg2),
            "background input must stay inactive while a modal dialog is shown"
        );
        let _ = surface.take_events();
        assert!(
            ime(
                &surface,
                hwnd,
                WM_IME_STARTCOMPOSITION,
                WPARAM(0),
                LPARAM(0)
            )
            .is_some()
        );
        assert!(field2.is_composing());
        let ((), notes) =
            crate::text_input::record_composition_notifications_for_test(true, || {
                close_dialog(&surface, 11);
            });
        assert_eq!(notes, vec![(hwnd, CPS_COMPLETE)]);
        assert!(!field2.is_composing());
        assert!(!dialog_shown(&surface));
        assert!(surface.take_events().is_empty());

        // 4. Dragging inside the input and releasing outside refreshes hover state,
        // and deactivating/reactivating the editor preserves selection and wakes caret.
        let d3 = open_alert(12, "Gamma", false);
        let field3 = d3.field.as_ref().unwrap();
        let g = d3.geometry((640.0, 480.0));
        let input_r = g.input.unwrap();
        let btn0 = g.buttons[0];
        let pt = |kind: PointerKind, x: f32, y: f32| ItemPointer {
            kind,
            x,
            y,
            button: 0,
            modifiers: plain,
            clicks: 1,
            pointer: 1,
            touch: false,
            pen: false,
        };
        assert!(d3.pointer(&pt(
            PointerKind::Move,
            input_r.origin.x.0 + 8.0,
            input_r.origin.y.0 + 8.0,
        )));
        assert_eq!(d3.hover.get(), Some(Target::Input));
        assert!(d3.pointer(&pt(
            PointerKind::Down,
            input_r.origin.x.0 + 8.0,
            input_r.origin.y.0 + 8.0,
        )));
        assert!(field3.dragging.get());
        // Release over scrim/outside clears stale input hover.
        assert!(d3.pointer(&pt(PointerKind::Up, 2.0, 2.0)));
        assert!(!field3.dragging.get());
        assert_eq!(d3.hover.get(), None);
        // Release over an enabled button updates hover to that button.
        assert!(d3.pointer(&pt(
            PointerKind::Down,
            input_r.origin.x.0 + 8.0,
            input_r.origin.y.0 + 8.0,
        )));
        assert!(d3.pointer(&pt(
            PointerKind::Up,
            btn0.origin.x.0 + btn0.size.width.0 / 2.0,
            btn0.origin.y.0 + btn0.size.height.0 / 2.0,
        )));
        assert_eq!(d3.hover.get(), Some(Target::Button(0)));

        // Deactivating and reactivating preserves selection and wakes caret.
        field3.set_selection(1, 4);
        assert_eq!(field3.selection(), (1, 4));
        field3.caret_on.set(false);
        field3.set_editor_active(false);
        field3.set_editor_active(true);
        assert_eq!(field3.selection(), (1, 4));
        assert!(field3.caret_on.get());

        // `clear` also commits active composition while the dialog is still topmost.
        assert!(
            ime(
                &surface,
                hwnd,
                WM_IME_STARTCOMPOSITION,
                WPARAM(0),
                LPARAM(0)
            )
            .is_some()
        );
        assert!(field3.is_composing());
        let ((), notes) =
            crate::text_input::record_composition_notifications_for_test(true, || {
                clear(&surface);
            });
        assert_eq!(notes, vec![(hwnd, CPS_COMPLETE)]);
        assert!(!field3.is_composing());

        // SAFETY: destroys this test's own window.
        unsafe {
            let _ = DestroyWindow(app.hwnd());
        }
    }
}
