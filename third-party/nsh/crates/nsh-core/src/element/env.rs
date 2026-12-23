//! What components read from the environment: the surface, system UI, the
//! user's settings ([`super::window`] and the like).

use crate::{
    EdgeInsets, Points, Size,
    platform::{Idiom, Lifecycle, Locale, LocaleSettings, Network, Os},
};

/// The environment of a surface, as the platform reports it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Environment {
    /// The surface's size in points.
    pub window: Size<Points>,
    /// Native horizontal size class, or `None` to use the window width at 600pt.
    pub horizontal_size_class: Option<crate::platform::SizeClass>,
    /// Native vertical size class, or `None` to use the window height at 600pt.
    pub vertical_size_class: Option<crate::platform::SizeClass>,
    /// The edges system UI covers.
    pub safe_area: EdgeInsets,
    /// The parts of the surface the device reserves
    /// ([`crate::platform::Environment::reserved_regions`]).
    pub reserved_regions: crate::platform::ReservedRegions,
    /// Space reserved for system controls in a custom desktop title bar.
    pub title_bar: crate::geometry::Edges<crate::geometry::Points>,
    /// The app's window: its bounds, mode and display (desktops).
    pub window_state: Option<crate::desktop::WindowState>,
    /// The software keyboard's height, 0 when hidden.
    pub keyboard_height: Points,
    /// How long the keyboard's show / hide animation takes, in milliseconds.
    pub keyboard_duration: f32,
    /// Dark appearance.
    pub dark: bool,
    /// The system's accent color, in a shade for each appearance
    /// ([`crate::platform::Environment::accent_color`]).
    pub accent_color: Option<super::AdaptiveColor>,
    /// The user's text size relative to the default.
    pub font_scale: f32,
    /// Less motion asked for.
    pub reduce_motion: bool,
    /// A screen reader runs.
    pub screen_reader: bool,
    /// The platform's screen readers follow active descendants
    /// ([`crate::platform::Environment::reads_active_descendants`]).
    pub reads_active_descendants: bool,
    /// The system's keyboard cues setting
    /// ([`crate::platform::Environment::keyboard_cues`]).
    pub keyboard_cues: Option<bool>,
    /// Right-to-left layout.
    pub rtl: bool,
    /// Device pixels per point.
    pub pixel_ratio: f32,
    /// The operating system.
    pub os: Os,
    /// The platform's name where it is not the OS's (a platform built
    /// outside NSH: [`crate::platform::Environment::platform`]).
    pub platform: Option<&'static str>,
    /// The OS version: major and minor (iOS), Android's API level and 0.
    pub os_version: (u16, u16),
    /// The kind of device.
    pub idiom: Idiom,
    /// The user's locale, for formatting numbers and dates.
    pub locale: Locale,
    /// The user's locale settings: the preferred languages, the time zone
    /// and the regional preferences.
    pub locale_settings: LocaleSettings,
    /// In a browser, it runs on an Apple platform: shortcuts follow Apple's
    /// conventions ([`crate::keymap::apple_keys`]); the other OSes imply
    /// theirs.
    pub apple_keyboard: bool,
    /// Ctrl stands in for Command: labels show Command as Ctrl
    /// ([`crate::platform::Environment::ctrl_for_command`]).
    pub ctrl_for_command: bool,
    /// The embedding app answers `nsh/host`'s calls
    /// ([`crate::platform::Environment::host`]).
    pub host: bool,
    /// Whether the app is in use: in the foreground, visible without the
    /// focus, or in the background.
    pub lifecycle: Lifecycle,
    /// How many times the system woke from sleep while the surface ran
    /// ([`crate::platform::Environment::wake_count`]).
    pub wake_count: u32,
    /// How the device reaches the network
    /// ([`crate::platform::Environment::network`]).
    pub network: Network,
    /// The platform picks colors from the screen
    /// ([`crate::platform::Environment::screen_color`]).
    pub screen_color: bool,
    /// The platform reports clipboard writes' results
    /// ([`crate::platform::Environment::clipboard_write_result`]).
    pub clipboard_write_result: bool,
    /// The platform renders canvas drawings offscreen into images
    /// ([`crate::platform::Environment::canvas_render`]).
    pub canvas_render: bool,
    /// The platform opens the app's page in the system's settings
    /// ([`crate::platform::Environment::app_settings`]).
    pub app_settings: bool,
    /// Links of the schemes the app claims reach it
    /// ([`field@crate::platform::Environment::scheme_links`], resolved: `true`
    /// on every OS but the web unless the platform says otherwise).
    pub scheme_links: bool,
    /// The platform shows file dialogs and opens, reveals and trashes local
    /// paths ([`crate::platform::Environment::file_requests`]).
    pub file_requests: bool,
    /// The platform shows notifications
    /// ([`crate::platform::Environment::notifications`]).
    pub notifications: bool,
    /// The platform plays sound
    /// ([`crate::platform::Environment::audio`]).
    pub audio: bool,
    /// The platform exposes system media controls
    /// ([`crate::platform::Environment::media_session`]).
    pub media_session: bool,
    /// The platform shows the system's tab bar on iOS and Android
    /// ([`crate::platform::Environment::tab_bar`]).
    pub tab_bar: bool,
    /// Whether the platform provides native Liquid Glass.
    pub liquid_glass: bool,
    /// The Cell size of a grid surface (a terminal): the core lays out in
    /// its Cells ([`crate::platform::Environment::cell`]); `None` elsewhere.
    pub cell: Option<Size<Points>>,
    /// The platform gives web views trusted input
    /// ([`crate::platform::Environment::web_input`]).
    pub web_input: bool,
    /// The platform answers awaitable WebView evaluations
    /// ([`crate::Command::Evaluate`]); false rejects as unavailable.
    pub web_evaluate: bool,
    /// The platform shows web views
    /// ([`crate::platform::Environment::web_views`]).
    pub web_views: bool,
    /// The platform carries out web view requests
    /// ([`crate::platform::Environment::webview_requests`]).
    pub webview_requests: bool,
    /// The platform draws shader views
    /// ([`crate::platform::Environment::shaders`]).
    pub shaders: bool,
}

impl Environment {
    /// The platform's name (TS: `platform.name`): a platform built outside
    /// NSH's own, else the OS's.
    pub fn platform_name(&self) -> &'static str {
        self.platform.unwrap_or(self.os.name())
    }
}

impl Default for Environment {
    fn default() -> Self {
        Self {
            window: crate::geometry::size_pt(0.0, 0.0),
            horizontal_size_class: None,
            vertical_size_class: None,
            safe_area: EdgeInsets::default(),
            reserved_regions: crate::platform::ReservedRegions::NONE,
            title_bar: crate::geometry::Edges::default(),
            window_state: None,
            keyboard_height: Points(0.0),
            keyboard_duration: 0.0,
            dark: false,
            accent_color: None,
            font_scale: 1.0,
            reduce_motion: false,
            screen_reader: false,
            reads_active_descendants: false,
            keyboard_cues: None,
            rtl: false,
            pixel_ratio: 1.0,
            os: Os::default(),
            platform: None,
            os_version: (0, 0),
            idiom: Idiom::Phone,
            locale: Locale::EN_US,
            locale_settings: LocaleSettings::default(),
            apple_keyboard: false,
            ctrl_for_command: false,
            host: false,
            lifecycle: Lifecycle::Active,
            wake_count: 0,
            network: Network::default(),
            screen_color: false,
            clipboard_write_result: false,
            canvas_render: false,
            app_settings: false,
            scheme_links: true,
            file_requests: false,
            notifications: false,
            audio: false,
            media_session: false,
            tab_bar: true,
            liquid_glass: false,
            cell: None,
            web_input: false,
            web_evaluate: false,
            web_views: true,
            webview_requests: false,
            shaders: true,
        }
    }
}
