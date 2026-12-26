use std::sync::Arc;

use nsh_macros::PropEnum;

use crate::{
    animation::{AnimationOp, AnimationProp},
    geometry::{Axis, Bounds, Point, Points, Size},
    ops::{
        AutoCapitalize, Command, EventMask, HeaderTitleAlign, ImageSource, KeyboardAppearance,
        KeyboardDismissMode, KeyboardTaps, KeyboardType, ModalAnimation, ModalPresentation, NodeId,
        PasteBehavior, ResizeMode, ReturnKeyType, ScreenAnimation, SnapAlignment, SubmitBehavior,
        WebSource,
    },
    props::{EdgeInsets, GestureValues, LayoutAnimation, ViewProps},
    style::{Color, TextAlign, ViewStyle},
    text::{AttributedText, ResolvedTextStyle, TextLayout},
};

/// Kind of native view to create.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewKind {
    /// A plain container view.
    View,
    /// A text label.
    Text,
    /// An image.
    Image,
    /// A scroll view (also used by lists).
    Scroll,
    /// A text input.
    Input,
    /// A navigation stack: its children are screens, pushed and popped
    /// natively.
    Stack,
    /// A screen of a stack (its root view; the platform also makes its
    /// header).
    Screen,
    /// The root view of a modal: inserting it presents the modal, removing
    /// it dismisses it.
    Modal,
    /// A view shown in a screen's header (its slot is in the screen's
    /// [`ScreenConfig`]).
    HeaderItem,
    /// A bar over the keyboard ([`InputConfig::accessory`]); its frame's
    /// size is its own, the platform places it.
    InputAccessory,
    /// A canvas ([`MountItem::Canvas`]).
    Canvas,
    /// A web view.
    WebView,
    /// The container of a registered native component: the platform
    /// creates the component in it ([`MountItem::Component`]) and fills it
    /// with the component's view; decoration and frames are the
    /// container's.
    Native,
    /// A video player.
    Video,
    /// An isolated plugin sub-surface running its own sandboxed QuickJS VM.
    PluginSurface,
}

/// A web view.
#[derive(Debug, Clone, PartialEq)]
pub struct WebProps {
    /// What it shows.
    pub source: WebSource,
    /// The `src` prop, which [`Self::source`] loads unless `html` is set.
    pub src: Option<Arc<str>>,
    /// The `baseUrl` prop, which [`Self::source`] holds while `html` is
    /// set.
    pub base_url: Option<Arc<str>>,
    /// The one origin this web view may show besides `webview.hosts`
    /// (`allowOrigin`, granted by `webview.runtimeOrigin`): a web view's
    /// backend checks its navigations with
    /// [`Access::allows_webview_with`](crate::access::Access::allows_webview_with).
    pub allow_origin: Option<crate::access::WebOrigin>,
    /// The hosts this web view may show, narrower than the app's grant
    /// (`allowNavigation`; none: not narrowed). Checked with
    /// [`Access::allows_webview_in`](crate::access::Access::allows_webview_in).
    pub allow_navigation: Option<crate::access::WebHosts>,
    /// Script run after each page loads.
    pub injected_js: Option<Arc<str>>,
    /// Script run before each page's own scripts.
    pub injected_js_before: Option<Arc<str>>,
    /// User agent; the platform's when `None`.
    pub user_agent: Option<Arc<str>>,
    /// The page scrolls.
    pub scrollable: bool,
    /// The page may run JavaScript.
    pub javascript_enabled: bool,
    /// Swipes go back and forward (iOS).
    pub back_forward_gestures: bool,
    /// Website data (cookies, storage, the cache) lives only as long as
    /// the web view, apart from the app's other web views (Android: no
    /// HTTP cache and no saved form data). Read when the platform makes the
    /// web view: the core keeps it from changing afterwards.
    pub incognito: bool,
    /// The person can pinch to zoom the page, past its viewport's scale
    /// limits. Read when the platform makes the web view, as `incognito`.
    pub zoomable: bool,
    /// The URL schemes the page loads from the app
    /// ([`crate::web_resource`]). Read when the platform makes the web
    /// view, as `incognito`.
    pub url_schemes: Vec<crate::web_resource::WebUrlScheme>,
    /// Internal: an `on_download` or `on_download_pending` listener asks
    /// the platform to hold every download for the core. Read by the
    /// web view's backend.
    #[doc(hidden)]
    pub defer_downloads: bool,
}

impl Default for WebProps {
    fn default() -> Self {
        Self {
            source: WebSource::None,
            src: None,
            base_url: None,
            allow_origin: None,
            allow_navigation: None,
            injected_js: None,
            injected_js_before: None,
            user_agent: None,
            scrollable: true,
            javascript_enabled: true,
            back_forward_gestures: false,
            incognito: false,
            zoomable: false,
            url_schemes: Vec::new(),
            defer_downloads: false,
        }
    }
}

/// What a video's sound does to the rest of the device's audio while it
/// plays: whether it plays in silent mode, whether other apps' audio pauses,
/// and whether the system treats it as speech. iOS sets the shared
/// `AVAudioSession` while such a video plays and restores it after; Android
/// marks the sound as speech and holds audio focus for `Playback`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum AudioSession {
    /// The app's audio settings (the platform's for video unless the app, or
    /// the app embedding NSH, set others): nothing is changed.
    #[default]
    Default,
    /// Plays speech: audible in silent mode, other apps' audio pauses while
    /// it plays (Apple's `playback` category, `spokenAudio` mode; Android's
    /// speech content type with transient audio focus).
    Playback,
    /// Plays speech over other apps' audio, which keeps playing
    /// (Apple's `playback` category with `mixWithOthers`; Android's speech
    /// content type without audio focus).
    MixWithOthers,
}

/// A video player.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoProps {
    /// The video's URL (or `asset:/` URI).
    pub source: Option<Arc<str>>,
    /// An image (URL or `asset:/` URI) shown while the video loads, until
    /// its first frame is ready.
    pub poster: Option<Arc<str>>,
    /// What its sound does to the rest of the device's audio.
    pub audio_session: AudioSession,
    /// Paused.
    pub paused: bool,
    /// Muted.
    pub muted: bool,
    /// Volume, 0..1.
    pub volume: f32,
    /// Playback rate.
    pub rate: f32,
    /// Loop.
    pub repeat: bool,
    /// How the picture fits the view.
    pub resize_mode: ResizeMode,
    /// Show the platform's playback controls.
    pub controls: bool,
    /// Milliseconds between `onProgress` events.
    pub progress_interval_ms: f32,
}

impl Default for VideoProps {
    fn default() -> Self {
        Self {
            source: None,
            poster: None,
            audio_session: AudioSession::default(),
            paused: false,
            muted: false,
            volume: 1.0,
            rate: 1.0,
            repeat: false,
            resize_mode: ResizeMode::Contain,
            controls: false,
            progress_interval_ms: 250.0,
        }
    }
}

/// Properties of an isolated `<PluginSurface>` sub-surface.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginSurfaceProps {
    /// JS source code compiled locally inside the guest sandbox.
    pub source: Option<String>,
    /// Optional content digest used as the local compilation cache key and integrity check.
    pub content_hash: Option<String>,
    /// The scoped renderer resolved by the parent engine.
    pub media: Option<crate::gpu::GpuSource>,
    /// Per-VM heap, stack, and CPU limits.
    pub limits: crate::space_bridge::PluginSurfaceLimits,
}

/// The properties of a native control.
#[derive(Debug, Clone, PartialEq)]
pub enum NativeProps {
    /// A web view.
    WebView(Box<WebProps>),
    /// A video player.
    Video(Box<VideoProps>),
    /// An isolated plugin sub-surface.
    PluginSurface(Box<PluginSurfaceProps>),
}

/// How a scroll view scrolls (React Native's ScrollView props).
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollBehavior {
    /// Stops at multiples of the viewport.
    pub paging: bool,
    /// Stops at multiples of this length (0: off).
    pub snap_interval: Points,
    /// Stops at these offsets.
    pub snap_offsets: Vec<Points>,
    /// Which point of a snap page aligns with the viewport.
    pub snap_alignment: SnapAlignment,
    /// Velocity kept per millisecond after a fling (0: platform default).
    pub deceleration: f32,
    /// The user can scroll it.
    pub enabled: bool,
    /// It overscrolls past its edges.
    pub bounces: bool,
    /// A tap at the top of the window scrolls it to its top (iOS:
    /// `UIScrollView.scrollsToTop`).
    pub scrolls_to_top: bool,
    /// A mouse wheel's notches glide (`smoothWheel`).
    pub smooth_wheel: bool,
    /// They scroll with momentum instead (`wheelMomentum`).
    pub wheel_momentum: bool,
    /// Points a mouse wheel's line scrolls; 0 for the platform's own
    /// (`wheelLineHeight`).
    pub wheel_line_height: Points,
    /// Room around the content.
    pub content_inset: EdgeInsets,
    /// How far the scroll indicator keeps from each edge of the view: its
    /// track runs between the top and bottom insets (a horizontal view's:
    /// left and right), and it moves in from the right (bottom) edge by
    /// the right (bottom) one. Platforms add the room they keep for the
    /// keyboard to the bottom.
    pub scrollbar_inset: EdgeInsets,
    /// How far the content fades out at each end of the axis
    /// (`fadingEdgeLength`); the indicator is not faded. Each end fades by
    /// [`crate::scroll::fading_edge_strength`] of the content beyond it.
    pub fading_edge: crate::FadingEdge,
    /// Whether taps dismiss the keyboard.
    pub keyboard_taps: KeyboardTaps,
    /// A fling moves one snap point at most (`disableIntervalMomentum`).
    pub one_step: bool,
    /// `minimumZoomScale`.
    pub min_zoom: f32,
    /// `maximumZoomScale`: pinching zooms the content when above
    /// `min_zoom` (`<scroll>` only, not lists).
    pub max_zoom: f32,
    /// `bouncesZoom`: pinching may go past the limits and springs back.
    pub bounces_zoom: bool,
    /// `zoomable`: the user can pinch to zoom.
    pub pinch: bool,
    /// `centerContent`: content smaller than the viewport is centered.
    pub center_content: bool,
    /// `refreshIndicator`: the height of the app's own pull-to-refresh
    /// indicator, which replaces the platform's spinner; `None` for the
    /// platform's.
    pub refresh_indicator: Option<Points>,
}

/// How far past the top a released pull refreshes with the platform's
/// spinner.
const REFRESH_PULL: Points = Points(64.0);
/// The room the platform's spinner keeps above the content while
/// refreshing.
const REFRESH_SPACE: Points = Points(56.0);

impl Default for ScrollBehavior {
    fn default() -> Self {
        Self {
            paging: false,
            snap_interval: Points::ZERO,
            snap_offsets: Vec::new(),
            snap_alignment: SnapAlignment::Start,
            deceleration: 0.0,
            enabled: true,
            bounces: true,
            scrolls_to_top: true,
            smooth_wheel: false,
            wheel_momentum: false,
            wheel_line_height: Points::ZERO,
            content_inset: EdgeInsets::default(),
            scrollbar_inset: EdgeInsets::default(),
            fading_edge: crate::FadingEdge::default(),
            keyboard_taps: KeyboardTaps::Never,
            one_step: false,
            min_zoom: 1.0,
            max_zoom: 1.0,
            bounces_zoom: true,
            pinch: true,
            center_content: false,
            refresh_indicator: None,
        }
    }
}

impl ScrollBehavior {
    /// Whether the content zooms (scrolling both ways while zoomed in).
    pub fn zooms(&self) -> bool {
        self.max_zoom > self.min_zoom
    }

    /// Whether a vertical scroll view dragged to `offset` (negative: pulled
    /// past its top) refreshes when the finger lifts, if it listens to
    /// `onRefresh` and is not refreshing yet.
    pub fn refreshes(&self, offset: Points) -> bool {
        offset.0 <= -self.refresh_threshold().0
    }

    /// How far past the top a released pull refreshes: the app's
    /// indicator's height, or the platform spinner's distance.
    pub fn refresh_threshold(&self) -> Points {
        self.refresh_indicator.unwrap_or(REFRESH_PULL)
    }

    /// The room kept above the content while it refreshes: the app's
    /// indicator's height, or the platform spinner's.
    pub fn refresh_inset(&self) -> Points {
        self.refresh_indicator.unwrap_or(REFRESH_SPACE)
    }

    /// Whether flings end at snap points.
    pub fn snaps(&self) -> bool {
        self.snap_interval.0 > 0.0 || !self.snap_offsets.is_empty()
    }

    /// Whether a touchpad scroll can move the view together with one that
    /// scrolls across it ([`crate::input::touchpad_target`]): it stays where
    /// the scroll leaves it, unlike one that snaps or pages, and has one
    /// axis, unlike one that zooms.
    #[doc(hidden)]
    pub fn pans_freely(&self) -> bool {
        !self.snaps() && !self.paging && !self.zooms()
    }

    /// The snap point a fling ends at, as in React Native: `offset` is
    /// where the drag ended, `projected` where the fling would glide to
    /// (both along the main axis, points) and `velocity` its speed (points
    /// per millisecond), for a viewport of `viewport` and content of
    /// `content` points. Pages (and `one_step`) move one snap point; other
    /// snapping rounds the projected offset in the fling's direction.
    /// `None` without snapping.
    pub fn snap_target(
        &self,
        offset: Points,
        projected: Points,
        velocity: f32,
        viewport: Points,
        content: Points,
    ) -> Option<Points> {
        let (offset, projected, viewport) = (offset.0, projected.0, viewport.0);
        let max = (content.0 - viewport).max(0.0);
        let points: Vec<f32> = if self.snap_interval.0 > 0.0 {
            let interval = self.snap_interval.0;
            // Aligns the item at `k * interval` with the viewport.
            let shift = match self.snap_alignment {
                SnapAlignment::Start => 0.0,
                SnapAlignment::Center => (viewport - interval) / 2.0,
                SnapAlignment::End => viewport - interval,
            };
            let n = ((max + shift) / interval).ceil().max(0.0) as usize;
            (0..=n)
                .map(|i| (i as f32 * interval - shift).clamp(0.0, max))
                .collect()
        } else if !self.snap_offsets.is_empty() {
            self.snap_offsets
                .iter()
                .map(|o| o.0.clamp(0.0, max))
                .collect()
        } else if self.paging {
            let page = viewport.max(1.0);
            (0..=(max / page).ceil() as usize)
                .map(|i| (i as f32 * page).min(max))
                .collect()
        } else {
            return None;
        };
        // Slower releases (points per ms) settle at the nearest point.
        const SLOW: f32 = 0.3;
        let step = self.one_step || (self.paging && !self.snaps());
        let target = if step {
            if velocity > SLOW {
                points.iter().copied().find(|&p| p > offset + 0.5)
            } else if velocity < -SLOW {
                points.iter().rev().copied().find(|&p| p < offset - 0.5)
            } else {
                nearest(&points, offset)
            }
        } else if velocity > SLOW {
            points.iter().copied().find(|&p| p >= projected - 0.5)
        } else if velocity < -SLOW {
            points.iter().rev().copied().find(|&p| p <= projected + 0.5)
        } else {
            nearest(&points, projected)
        };
        Some(Points(target.unwrap_or(if velocity > 0.0 {
            max
        } else {
            0.0
        })))
    }
}

fn nearest(points: &[f32], to: f32) -> Option<f32> {
    points
        .iter()
        .copied()
        .min_by(|a, b| (a - to).abs().total_cmp(&(b - to).abs()))
}

/// A sticky cell that sticks to the start of the viewport (or the list's
/// sticky offset from it), or, when `end` is before `start`, to its end less
/// the inset: at scroll offset `offset` (along the main axis) it shows
/// `offset - start` past where it is laid out, clamped between 0 and
/// `end - start`, or between `end - start` and 0.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub struct StickyCell {
    /// The cell.
    pub cell: NodeId,
    /// The scroll offset from which it moves with the scroll: its position
    /// in the content less the list's sticky offset, or its position plus
    /// its size and inset less the viewport for an end inset.
    pub start: Points,
    /// The scroll offset at which the next sticky cell pushes it out (may be
    /// infinite), or where its containing block starts for an end inset.
    pub end: Points,
    /// An animated value added to the scroll offset: it sticks that much
    /// further from the viewport's start (below a header that moves), at
    /// `clamp(offset + value - start, 0, end - start)`. The platforms read
    /// it from the animation graph whenever they pin, and pin again on the
    /// graph's frames.
    pub offset: Option<crate::animation::NodeId>,
    /// Pinned to the scroll view's viewport on both axes rather than
    /// sticky along its main axis: the whole content origin is cancelled,
    /// at negative offsets and under insets too. Such a cell's `start` and
    /// `end` are zero and it has no animated `offset`.
    pub pinned: bool,
}

impl StickyCell {
    /// Shift in content coordinates for a scroll container whose 2D content
    /// origin is `origin` (`scroll - content_inset`), scrolling along `horizontal`.
    pub fn shift(&self, origin: Point<Points>, horizontal: bool, extra: Points) -> Point<Points> {
        if self.pinned {
            return origin;
        }
        let along = if horizontal { origin.x.0 } else { origin.y.0 };
        let t = crate::scroll::sticky_shift(Points(along + extra.0), self.start, self.end);
        if horizontal {
            crate::geometry::point(t, Points::ZERO)
        } else {
            crate::geometry::point(Points::ZERO, t)
        }
    }
}

/// The header heights a platform without a native header gives the core
/// ([`crate::Core::set_header_heights`]; the desktops, the web): NSH draws
/// no header there. A page's `header` slot ([`ScreenConfig::header_view`])
/// is placed at its top instead, as wide as the page and as tall as it lays
/// out, and the content starts below it; the native header's options
/// (`title`, `headerLeft`, `headerStyle`, ...) are ignored.
pub const NO_NATIVE_HEADER: (Points, Points) = (Points::ZERO, Points::ZERO);

/// Measures the platform's header bar, normal and with a large title
/// ([`crate::Core::__set_header_heights_source`]).
#[doc(hidden)]
pub type HeaderHeightsSource = Box<dyn FnOnce() -> (Points, Points)>;

/// Options of a screen: its header and transitions.
///
/// The header options are the native header's (iOS, Android); a platform
/// without one ([`NO_NATIVE_HEADER`]) reads only `header_view`,
/// `header_height`, `prevent_back`, `gesture_enabled` and `animation`.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenConfig {
    /// Title in the header.
    pub title: Option<Arc<str>>,
    /// Show the native header.
    pub header_visible: bool,
    /// Large title (iOS; the content scrolls under the header).
    pub large_title: bool,
    /// The content extends under the header.
    pub header_transparent: bool,
    /// The hairline under the header (iOS).
    pub header_shadow_visible: bool,
    /// Where the title sits (Android; iOS's system bar always centers it and
    /// ignores this).
    pub title_align: HeaderTitleAlign,
    /// A transparent header shows its background once the content scrolls
    /// under it (iOS and Android).
    pub header_background_on_scroll: bool,
    /// The system tab bar leaves while this page is on top.
    pub hides_bottom_bar_when_pushed: bool,
    /// The opaque background in the window's color under the page's content
    /// (the desktops and the web; on by default).
    pub content_background: bool,
    /// Color of the back button and bar buttons.
    pub tint_color: Option<Color>,
    /// Header background.
    pub background_color: Option<Color>,
    /// Title color.
    pub title_color: Option<Color>,
    /// Label of the back button leading back to this screen.
    pub back_title: Option<Arc<str>>,
    /// Show the back button.
    pub back_visible: bool,
    /// The interactive back gesture (iOS swipe back, Android predictive back
    /// following the finger) is on; the back button pops either way
    /// (`popOnSwipe`).
    pub gesture_enabled: bool,
    /// The user cannot leave the screen (`popOnBack` false: no swipe, the
    /// back buttons do not pop): answered by the platform when the system
    /// asks, without JS. Every back press sends
    /// [`crate::EventKind::BackRequest`] either way.
    pub prevent_back: bool,
    /// Push / pop transition.
    pub animation: ScreenAnimation,
    /// The view the page zooms from and back into (`ios={{ zoomTransition
    /// }}`, iOS 18+): the shared element of that key showing outside the
    /// page, as the core found it when it sent the options.
    pub zoom_source: Option<NodeId>,
    /// The heroes of a page with `animation="shared"` and the views they go
    /// back into when the page is popped, as the core pairs them for a pop
    /// it makes, in the order they stack, the lowest first: a hero inside
    /// another listed one above it, the others by the size their sources
    /// end at, equal ones in their sources' tree order. The order is the
    /// one when the links were last sent: sizes changing alone do not send
    /// them again. A platform that pops the page itself, following the
    /// user's back gesture or a back button, can move each hero into its
    /// source along its own transition, and then tells the engine so before
    /// the page's [`crate::EventKind::Dismiss`]
    /// (`EngineControl::heroes_returned`):
    /// the core does not move them again when the app takes the page out.
    /// Empty on other pages, with reduced motion, and while no hero has a
    /// source. Sent again when a key, a scope, a hero's or source's
    /// `sharedResize` or `sharedBounds` changes, when a view with a hero's
    /// key is taken out (or what holds it is) or is itself inserted, when
    /// the pages under the page change, when reduced motion changes, and
    /// when the page is put back after being taken out with what holds it;
    /// not when views only change frames, nor when a view holding a source
    /// (not the source itself, nor the page) is put back.
    pub hero_links: Vec<HeroLink>,
    /// Leading header item view.
    pub left: Option<NodeId>,
    /// Trailing header item view.
    pub right: Option<NodeId>,
    /// UIKit's own bar button in the trailing slot instead of `right`'s
    /// view (iOS); a press on it presses `right`'s first pressable view.
    pub right_system_item: Option<crate::HeaderSystemItem>,
    /// UIKit's own bar button showing this SF Symbol in the trailing slot
    /// instead of `right`'s view (iOS); `right_system_item` wins over it.
    pub right_symbol: Option<Arc<str>>,
    /// As `right_system_item`, in the leading slot, pressing `left`.
    pub left_system_item: Option<crate::HeaderSystemItem>,
    /// As `right_symbol`, in the leading slot, pressing `left`.
    pub left_symbol: Option<Arc<str>>,
    /// Trailing UIKit bar buttons (`ios={{ headerRightItems }}`); a
    /// non-empty list wins over `right_system_item` / `right_symbol` and
    /// leaves `right`'s view out of the iOS bar. Empty is unset.
    pub right_items: Vec<crate::HeaderItem>,
    /// As `right_items`, the leading bar buttons (`ios={{ headerLeftItems
    /// }}`), over `left_system_item` / `left_symbol` and `left`'s view.
    pub left_items: Vec<crate::HeaderItem>,
    /// Custom title view.
    pub title_view: Option<NodeId>,
    /// The app's header (`header`): on a platform without a native header
    /// ([`NO_NATIVE_HEADER`]), a view at the top of the screen whose frame
    /// the core sets (as wide as the screen, as tall as it lays out),
    /// above the content.
    pub header_view: Option<NodeId>,
    /// Height of the header area at the top of the screen, as the core laid
    /// the content out below it: the native header's (status bar included),
    /// or the `header` view's without a native header.
    pub header_height: Points,
}

impl Default for ScreenConfig {
    fn default() -> Self {
        Self {
            title: None,
            header_visible: true,
            large_title: false,
            header_transparent: false,
            header_shadow_visible: true,
            title_align: HeaderTitleAlign::Left,
            header_background_on_scroll: false,
            hides_bottom_bar_when_pushed: false,
            content_background: true,
            tint_color: None,
            background_color: None,
            title_color: None,
            back_title: None,
            back_visible: true,
            gesture_enabled: true,
            prevent_back: false,
            animation: ScreenAnimation::Default,
            zoom_source: None,
            hero_links: Vec::new(),
            left: None,
            right: None,
            right_system_item: None,
            right_symbol: None,
            left_system_item: None,
            left_symbol: None,
            right_items: Vec::new(),
            left_items: Vec::new(),
            title_view: None,
            header_view: None,
            header_height: Points::ZERO,
        }
    }
}

/// A hero of a page with `animation="shared"` and the view of its key it
/// goes back into when the page is popped ([`ScreenConfig::hero_links`]).
/// A hero inside another listed hero whose source is inside that one's
/// source is not listed: it moves with that one. One whose source is
/// elsewhere is listed after it, to stack above it. The default links no
/// views (both ids 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct HeroLink {
    /// The shared element on the page.
    pub hero: NodeId,
    /// The view it goes back into, outside the page (on a page below it).
    pub source: NodeId,
    /// The source is keyed with `sharedBounds`: the bounds move, and the
    /// hero's content fades out as the source's fades in.
    pub bounds: bool,
    /// How the hero's content follows the moving bounds (`sharedResize`).
    pub hero_resize: crate::SharedResize,
    /// How the source's content follows them.
    pub source_resize: crate::SharedResize,
}

impl HeroLink {
    /// Hero `hero` goes back into `source`; neither is keyed with
    /// `sharedBounds`, and both lay their content out at both ends.
    pub fn new(hero: NodeId, source: NodeId) -> Self {
        Self {
            hero,
            source,
            bounds: false,
            hero_resize: crate::SharedResize::default(),
            source_resize: crate::SharedResize::default(),
        }
    }
}

/// Options of a modal (`Dialog`).
///
/// The modal itself has no look: on the desktops and the web it is a
/// transparent layer over the whole window (no card, scrim, shadow or
/// background; `presentation` is ignored), and what shows is the app's
/// popup and backdrop, which the runtime renders inside it.
#[derive(Debug, Clone, PartialEq)]
pub struct ModalConfig {
    /// Current shared view for an iOS dialog zoom.
    pub zoom_source: Option<NodeId>,
    /// Matching shared view inside the dialog, for UIKit's alignment rect.
    pub zoom_target: Option<NodeId>,
    /// How it appears.
    pub animation: ModalAnimation,
    /// How it covers the screen (iOS).
    pub presentation: ModalPresentation,
    /// Android: the content reaches under the status bar.
    pub status_bar_translucent: bool,
    /// iOS: the orientations it allows ([`ModalConfig::PORTRAIT`], ...);
    /// 0 keeps the presenter's.
    pub orientations: u8,
    /// Escape and the Android back button close it natively
    /// (`closeOnEscape`); either way they report
    /// [`crate::EventKind::RequestClose`] (reason `"cancel"`), and
    /// [`crate::EventKind::Dismiss`] after closing.
    pub close_on_escape: bool,
    /// A press on the backdrop closes it (`closeOnBackdropPress`): the
    /// runtime handles presses on the app's backdrop part; a platform
    /// reads it only for a backdrop of its own (a native sheet's).
    pub close_on_backdrop_press: bool,
    /// Swiping a sheet down closes it natively (`closeOnSwipe`).
    pub close_on_swipe: bool,
    /// The window it shows in (desktops): [`crate::ROOT_ID`], the main
    /// window, or the root of the app's window of its own that holds it
    /// (a dialog opened from a `<Window>`'s content shows over that
    /// window, not the main one). For a window's own root: the window
    /// holding its node. The core works it out from where the node is.
    pub window: NodeId,
    /// iOS sheets: the heights it rests at (`detents`); empty for the
    /// system's full height.
    pub detents: Vec<crate::SheetDetent>,
    /// iOS sheets: the detent the app keeps it at (`detent`); applied when
    /// it changes.
    pub detent: Option<crate::SheetDetent>,
    /// iOS sheets: the detent it opens at without [`Self::detent`]
    /// (`defaultDetent`); `None` for the smallest.
    pub default_detent: Option<crate::SheetDetent>,
    /// iOS sheets: the system's grabber shows (`grabber`).
    pub grabber: bool,
    /// iOS sheets: up to this detent what is behind is not dimmed and
    /// takes touches (`largestUndimmedDetent`).
    pub largest_undimmed_detent: Option<crate::SheetDetent>,
    /// Web: it is on its way out, mounted only for its component's own exit
    /// motion ([`crate::ModalProp::Closing`]), so it is no page to go back
    /// from any more.
    #[doc(hidden)]
    pub closing: bool,
}

impl Default for ModalConfig {
    fn default() -> Self {
        Self {
            zoom_source: None,
            zoom_target: None,
            animation: ModalAnimation::default(),
            presentation: ModalPresentation::default(),
            status_bar_translucent: false,
            orientations: 0,
            close_on_escape: true,
            close_on_backdrop_press: true,
            close_on_swipe: true,
            window: crate::ROOT_ID,
            detents: Vec::new(),
            detent: None,
            default_detent: None,
            grabber: false,
            largest_undimmed_detent: None,
            closing: false,
        }
    }
}

impl ModalConfig {
    /// `portrait`.
    pub const PORTRAIT: u8 = 1;
    /// `portrait-upside-down`.
    pub const PORTRAIT_UPSIDE_DOWN: u8 = 2;
    /// `landscape-left`.
    pub const LANDSCAPE_LEFT: u8 = 4;
    /// `landscape-right`.
    pub const LANDSCAPE_RIGHT: u8 = 8;
}

/// Everything about a text input except its text.
#[derive(Debug, Clone, PartialEq)]
pub struct InputConfig {
    /// Font and color of the text.
    pub style: ResolvedTextStyle,
    /// Alignment of the text.
    pub align: TextAlign,
    /// Shown while the text is empty.
    pub placeholder: String,
    /// Placeholder color; the platform's default when `None`.
    pub placeholder_color: Option<Color>,
    /// Hide the characters (passwords).
    pub secure: bool,
    /// Keyboard layout.
    pub keyboard: KeyboardType,
    /// The keyboard's look (iOS).
    pub keyboard_appearance: KeyboardAppearance,
    /// Label of the return key.
    pub return_key: ReturnKeyType,
    /// Automatic capitalization.
    pub auto_capitalize: AutoCapitalize,
    /// The system's corrections: spelling, smart quotes and dashes, text
    /// replacement.
    pub auto_correct: bool,
    /// Several lines (return inserts a line break).
    pub multiline: bool,
    /// The most characters the user's edits leave (`maxLength`), counted
    /// as Unicode scalar values ([`crate::text_edit::char_len`]); an
    /// insertion is cut by [`crate::text_edit::clip_chars`].
    pub max_length: Option<u32>,
    /// The user can edit the text.
    pub editable: bool,
    /// Return unfocuses a single-line input without a `submitBehavior`
    /// (always true from TS); [`InputConfig::submit`] resolves it.
    pub blur_on_submit: bool,
    /// `submitBehavior` as set; [`InputConfig::submit`] resolves it.
    pub submit_behavior: Option<SubmitBehavior>,
    /// What a paste does (`pasteBehavior`).
    pub paste_behavior: PasteBehavior,
    /// The largest pasted file read, in bytes (`pasteMaxSize`): a larger
    /// one goes to [`crate::PasteEvent::too_large`] unread. `None`: all.
    pub paste_max_size: Option<u64>,
    /// Focus once on screen.
    pub auto_focus: bool,
    /// Select the whole text when the input takes the focus
    /// (`selectTextOnFocus`).
    pub select_text_on_focus: bool,
    /// Selection highlight color (on iOS also the caret's, unless
    /// [`InputConfig::caret_color`] is set: UIKit tints both with one).
    pub selection_color: Option<Color>,
    /// Caret color; the platform's default when `None`.
    pub caret_color: Option<Color>,
    /// What the input holds, for autofill.
    pub auto_fill: crate::ops::AutoFill,
    /// The text runs right to left.
    pub rtl: bool,
    /// Active BCP 47 locale for platform glyph selection (such as CJK Han unification variants).
    pub locale: Option<crate::platform::Locale>,
    /// No caret is drawn (`caret={false}`).
    pub caret_hidden: bool,
    /// `inputAccessoryViewID` as set.
    pub accessory_id: Option<Box<str>>,
    /// The input accessory it names, if one is mounted.
    pub accessory: Option<NodeId>,
    /// A multiline input shows its scroll indicator (`scrollbar`; false
    /// while a built-in bar takes its place).
    pub scrollbar_visible: bool,
    /// A bar of the app's follows a multiline input's text (its built-in
    /// bar, or one the app placed that watches it, `watch_scroll`): the
    /// platform reports how far the text scrolled
    /// (`EngineControl::input_scroll`). Off, it reports nothing.
    pub report_scroll: bool,
}

impl InputConfig {
    /// What return does, as `submitBehavior` and `multiline` say
    /// together: the set behavior (a single line never takes line breaks),
    /// else a line break in a multiline input, else a submit that
    /// unfocuses unless [`InputConfig::blur_on_submit`] is false (Rust).
    pub fn submit(&self) -> SubmitBehavior {
        match self.submit_behavior {
            Some(SubmitBehavior::Newline) if !self.multiline => SubmitBehavior::BlurAndSubmit,
            Some(behavior) => behavior,
            None if self.multiline => SubmitBehavior::Newline,
            None if self.blur_on_submit => SubmitBehavior::BlurAndSubmit,
            None => SubmitBehavior::Submit,
        }
    }

    /// A password shown as plain text: the input holds a password
    /// ([`InputConfig::auto_fill`] `current-password` or `new-password`)
    /// but is not `secure`, as after a "show password" toggle. Platforms
    /// type it as it is: Android's visible password keyboard, iOS's ASCII
    /// keyboard, never capitalized, suggested or corrected.
    pub fn visible_password(&self) -> bool {
        !self.secure
            && matches!(
                self.auto_fill,
                crate::ops::AutoFill::Password | crate::ops::AutoFill::NewPassword
            )
    }
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            style: ResolvedTextStyle::default(),
            align: TextAlign::Auto,
            placeholder: String::new(),
            placeholder_color: None,
            secure: false,
            keyboard: KeyboardType::Default,
            keyboard_appearance: KeyboardAppearance::Default,
            return_key: ReturnKeyType::Default,
            auto_capitalize: AutoCapitalize::Sentences,
            auto_correct: true,
            multiline: false,
            max_length: None,
            editable: true,
            blur_on_submit: true,
            submit_behavior: None,
            paste_behavior: PasteBehavior::Insert,
            paste_max_size: None,
            auto_focus: false,
            select_text_on_focus: false,
            selection_color: None,
            caret_color: None,
            auto_fill: crate::ops::AutoFill::Default,
            rtl: false,
            locale: None,
            caret_hidden: false,
            accessory_id: None,
            accessory: None,
            scrollbar_visible: true,
            report_scroll: false,
        }
    }
}

/// How an image is shown, besides its source.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImageOptions {
    /// `placeholder`: shown until the image loads (and if it fails).
    pub placeholder: Option<ImageSource>,
    /// `blurRadius` in points (0: sharp).
    pub blur_radius: Points,
    /// `fadeDuration` in milliseconds; the platform's default when `None`
    /// (React Native: 300 on Android, none on iOS).
    pub fade_ms: Option<f32>,
    /// `objectPosition`: where the image sits in its box once the resize
    /// mode has sized it ([`crate::ResizeMode::fit`]).
    pub position: crate::style::ObjectPosition,
    /// `imageRendering`: how its pixels are scaled to the size it is drawn
    /// at (smoothly, or as sharp squares).
    #[doc(hidden)]
    pub rendering: crate::style::ImageRendering,
    /// The color an SVG source's `currentColor` paints with: the element's
    /// text color, for an `svg()` the platform draws as an image (the web
    /// runtime); `None` for an image, whose `currentColor` stays the SVG's.
    pub current_color: Option<crate::style::Color>,
}

/// How far the frame of a view that goes on with another's move
/// ([`MountItem::FrameFrom`]) is from its own place, by how far that one is
/// from where its move goes. The same holds for their speeds.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameCarry {
    /// `None`: each number by the same number of the other's. A side: all
    /// four by that side alone (a view in the other's content, which its
    /// size lays out).
    pub side: Option<Axis>,
    /// Of `x`, `y`, width and height.
    pub rates: [f32; 4],
}

impl FrameCarry {
    /// `[x, y, width, height]` (distances, or speeds) of the other's frame,
    /// carried over.
    pub fn carry(&self, by: [f32; 4]) -> [f32; 4] {
        std::array::from_fn(|i| {
            self.rates[i]
                * match self.side {
                    None => by[i],
                    Some(Axis::Horizontal) => by[2],
                    Some(Axis::Vertical) => by[3],
                }
        })
    }
}

/// One instruction for the platform backend.
///
/// Items must be applied in order: [`MountItem::Insert`] refers to views
/// created by the preceding items.
#[derive(Debug, Clone)]
pub enum MountItem {
    /// Mounted nodes in depth-first logical tree order, independent of native
    /// stacking (`Insert`); a list's cells, which it recycles, in the order
    /// they are on screen. Opt-in through `Core::set_tree_order_tracking`;
    /// emitted after structural changes and when a list's cells move, in the
    /// same batch as the affected views.
    TreeOrder(Vec<NodeId>),
    /// Create a native view. It starts detached and invisible.
    Create {
        /// Node id, used to address the view in later items.
        id: NodeId,
        /// View kind.
        kind: ViewKind,
    },
    /// Report the view's interaction states named by these bits
    /// (`tailwind::state`: pressed, hovered, focused, focus within) with
    /// `EngineControl::set_states`; 0 stops reporting. The states no
    /// longer tracked are forgotten on both sides (the core and the
    /// platform keep `states & tracked`), so the two never disagree about
    /// a state the platform stopped reporting.
    TrackStates {
        /// View id.
        id: NodeId,
        /// The states.
        states: u16,
    },
    /// The states the view shows as a part of a control (`tailwind::state`
    /// bits: a list's highlighted option is focused while the focus stays
    /// on its search field), for a platform that marks them itself. Opt-in
    /// through `Core::set_projected_state_mounting`; the platform shows
    /// them and never reports them back.
    ProjectStates {
        /// View id.
        id: NodeId,
        /// The states.
        states: u16,
    },
    /// Insert (or move) `child` into `parent`, below sibling `before` (or
    /// on top when `None`). Siblings rather than indices, so platform-owned
    /// subviews (refresh controls, scroll indicators) cannot shift positions.
    Insert {
        /// Parent view.
        parent: NodeId,
        /// Child view.
        child: NodeId,
        /// The app sibling to insert below.
        before: Option<NodeId>,
    },
    /// Remove a view from its superview, keeping it alive.
    Remove {
        /// View to detach.
        id: NodeId,
    },
    /// Destroy a view.
    Delete {
        /// View to destroy.
        id: NodeId,
    },
    /// Set the frame of a view, relative to its superview.
    Frame {
        /// View.
        id: NodeId,
        /// New frame.
        frame: Bounds<Points>,
    },
    /// `id` goes on with the frame move of `from`, whose place it takes (a
    /// shared element sent back on its way): its next [`MountItem::Frame`]
    /// in this batch, which does not animate, says where it would start had
    /// that move ended. It starts as far from there as `from` shows from
    /// where its move goes, and the frame after that, which animates, goes
    /// on at the speeds `from` moves at. Before anything the batch changes,
    /// so that `from` still shows and moves; nothing when it does not move.
    /// Several for one view add up to where it starts (a view carried by
    /// another on its way), with the speeds of the first that moves.
    FrameFrom {
        /// View.
        id: NodeId,
        /// The view whose move it goes on with (itself, when it is put in
        /// another view on its way).
        from: NodeId,
        /// What that move's numbers are to its own.
        by: FrameCarry,
    },
    /// How the content of a view follows its next [`MountItem::Frame`] in
    /// this batch, which moves it as a shared element
    /// ([`crate::SharedResize`]): while that frame animates, the view's
    /// children are clipped to its moving bounds (with its corners), and
    /// with [`crate::SharedResize::Scale`] drawn scaled from `size`, the
    /// size they are laid out at, to those bounds
    /// ([`crate::SharedResize::scale_to`]). Its own background, border and
    /// drawing follow the bounds as they do without it. When the
    /// animation ends (or a frame that does not animate replaces it), the
    /// children show as its style says again. A frame that does not
    /// animate drops it.
    FrameContent {
        /// View.
        id: NodeId,
        /// How the content follows.
        resize: crate::SharedResize,
        /// The size the children are laid out at.
        size: Size<Points>,
    },
    /// The area the view's descendants cover outside its bounds, in its
    /// own coordinates (it contains the bounds), while overflow is visible;
    /// `None` when they stay inside. It takes in the descendants' hit
    /// slop. UIKit and Android only look for the target of a touch inside a
    /// view's bounds: platforms look in the descendants of views with an
    /// area too, so children placed outside their parent (a dropdown under
    /// its field) and the slop reaching out of it can be touched. Sent only
    /// when it changes; from layout frames and hit slop (transforms are not
    /// included).
    Overflow {
        /// View.
        id: NodeId,
        /// The area, or `None`.
        extent: Option<Bounds<Points>>,
    },
    /// Set the visual style of a view.
    ViewStyle {
        /// View.
        id: NodeId,
        /// New style.
        style: Box<ViewStyle>,
    },
    /// Set the content of a text view.
    Text {
        /// Text view.
        id: NodeId,
        /// Content (for accessibility and debugging); shared, never copied.
        text: Arc<AttributedText>,
        /// The final layout, ready to draw.
        layout: TextLayout,
        /// Where `layout` goes inside the view (inside padding and border).
        content: Bounds<Points>,
    },
    /// Set which events the view must report.
    Events {
        /// View.
        id: NodeId,
        /// Event set.
        events: EventMask,
    },
    /// Set the source of an image view.
    Image {
        /// Image view.
        id: NodeId,
        /// Source; `None` clears the image.
        source: Option<ImageSource>,
        /// Fit mode.
        resize_mode: ResizeMode,
        /// How it is shown: placeholder, blur, fade.
        options: ImageOptions,
    },
    /// Configure a scroll view.
    ScrollConfig {
        /// Scroll view.
        id: NodeId,
        /// Scrolls horizontally.
        horizontal: bool,
        /// Shows the scroll indicator.
        scrollbar_visible: bool,
        /// A built-in bar of the app's takes the indicator's place (the
        /// core's, over the viewport): the platform shows none on either
        /// axis.
        replaced: bool,
        /// Native animation value fed with the main-axis offset.
        scroll_value: Option<crate::animation::NodeId>,
        /// Native animation value fed with how far it is pulled past its
        /// top (vertical views).
        pull_value: Option<crate::animation::NodeId>,
        /// When dragging dismisses the keyboard.
        keyboard_dismiss: KeyboardDismissMode,
        /// A horizontal list laid out right to left: the platform mirrors
        /// the scroll view and each of its cells (so the list's offsets
        /// stay left to right).
        mirrored: bool,
    },
    /// Set the scrollable content size.
    ScrollContent {
        /// Scroll view.
        id: NodeId,
        /// Content size.
        size: Size<Points>,
    },
    /// Shift the scroll position, keeping visible content in place when
    /// items above the viewport change size.
    ScrollBy {
        /// Scroll view.
        id: NodeId,
        /// Horizontal shift.
        dx: Points,
        /// Vertical shift.
        dy: Points,
    },
    /// The surface lays out right to left (or no longer): native controls
    /// mirror.
    LayoutDirection {
        /// Right to left.
        rtl: bool,
    },
    /// The app's appearance changed ([`crate::Core::set_appearance`]):
    /// native controls (alerts, the status bar's default style, system
    /// views) show it instead of the system's.
    Appearance {
        /// What the app asks for.
        appearance: crate::platform::Appearance,
    },
    /// The surface's keyboard shortcuts (replaces the previous table;
    /// empty: none). The platform matches every key it gets against it on
    /// the spot ([`crate::keymap::Keymap::find`]), consumes the keys that
    /// fire a binding and reports them with
    /// [`crate::EventKind::KeyCommand`] on the root.
    Keymap(std::sync::Arc<crate::keymap::Keymap>),
    /// The sticky cells of a list (replaces the previous set): each one
    /// is translated along the main axis by `clamp(offset - start, 0,
    /// end - start)` on every scroll, natively. The set is in the order
    /// the cells stack, bottom to top (a built-in scroll bar last).
    StickyCells {
        /// The list.
        id: NodeId,
        /// Cells and their travel.
        cells: Vec<StickyCell>,
    },
    /// Set how a scroll view or list scrolls.
    ScrollBehavior {
        /// Scroll view.
        id: NodeId,
        /// The behavior.
        behavior: Box<ScrollBehavior>,
    },
    /// Show or hide the pull-to-refresh spinner.
    Refreshing {
        /// Scroll view.
        id: NodeId,
        /// Spinner state.
        refreshing: bool,
    },
    /// What a canvas draws; its animated values come as
    /// [`crate::animation::AnimationProp::CanvasArg`] bindings.
    Canvas {
        /// The canvas.
        id: NodeId,
        /// The drawing.
        drawing: Arc<crate::canvas::Drawing>,
    },
    /// What a shader view draws under its children (`None`: nothing); the
    /// animated values among its uniforms come as
    /// [`crate::animation::AnimationProp::CanvasArg`] bindings of its
    /// [`crate::shader::ShaderLayer::slots`].
    Shader {
        /// The view.
        id: NodeId,
        /// The program and its uniforms.
        layer: Option<Arc<crate::shader::ShaderLayer>>,
    },
    /// The renderer of a GPU view (`None`: none, or a name no UI set
    /// registered: it draws nothing), sent after its `Create` and when it
    /// changes. Its own props come as [`MountItem::ComponentProps`] and
    /// [`MountItem::ComponentPropSlots`], as a native component's
    /// ([`crate::gpu`]).
    GpuView {
        /// The view.
        id: NodeId,
        /// What makes its renderer.
        source: Option<crate::gpu::GpuSource>,
    },
    /// A shader transition starts: its `value` changed. It comes first in
    /// its batch, so the platform takes the picture of what the view (the
    /// surface, for a screen transition) shows before the batch's other
    /// items, `sample_from`, and runs the layer's `nsh.progress` from 0 to
    /// 1 over `duration`, what it draws from then on as `sample_to`; once
    /// it ends the children show as they are.
    ShaderTransition {
        /// The transition.
        id: NodeId,
        /// How long it runs.
        duration: std::time::Duration,
        /// The value went back to the one the running transition left: the
        /// platform turns that run around from where it is (`nsh.progress`
        /// back toward 0, its `sample_from` kept and its `sample_to` held as
        /// it is) instead of starting a new one from what shows.
        reverse: bool,
    },
    /// The shader a page or a dialog comes and goes through
    /// (`transitionShader`; `None`: its `animation`): when it is pushed,
    /// popped, presented or dismissed, the platform draws the change through
    /// the layer for `duration`, the lower side's picture as `sample_from`
    /// and the upper's as `sample_to`, whatever the page's `animation`; its
    /// `animation` runs where it cannot and when the user asks for less
    /// motion, and a change that starts while one runs ends that one first
    /// (`docs/dev/shaders.md` "Pages and dialogs").
    NavShader {
        /// The page or dialog.
        id: NodeId,
        /// The layer (role [`crate::shader::ShaderRole::Transition`]) and
        /// how long it runs.
        shader: Option<NavShader>,
    },
    /// What a shader's pictures show changed, as far as the core knows: a
    /// view in an effect's or a transition's subtree was in the batch, or
    /// anything for a shader that reads what is behind it and for a screen
    /// effect or transition. The platform takes them again; what changes
    /// on its UI thread (animations, scrolling, loads) it notices itself.
    ShaderInput {
        /// The shader's view.
        id: NodeId,
    },
    /// Bind visual properties to native animation nodes.
    AnimationBindings {
        /// View.
        id: NodeId,
        /// Property bindings (replaces the previous set).
        bindings: Vec<(AnimationProp, crate::animation::NodeId)>,
    },
    /// Drive native animation values from gestures on the view.
    Gestures {
        /// View.
        id: NodeId,
        /// The driven values.
        values: GestureValues,
    },
    /// Set touch, accessibility and test properties.
    ViewProps {
        /// View.
        id: NodeId,
        /// The properties (replace the previous ones).
        props: Box<ViewProps>,
    },
    /// Change the accessibility label of a view whose [`ViewProps`] were
    /// mounted before, and nothing else: a label following app state
    /// changes alone, so the rest is not sent again.
    AccessibilityLabel {
        /// View.
        id: NodeId,
        /// `accessibilityLabel` (`None`: none).
        label: Option<Arc<str>>,
    },
    /// Animate the frame changes, insertions and removals that follow in
    /// this batch, until the next one replaces it: a batch may lead runs
    /// of frames with different ones, an empty one for frames that do not
    /// animate (`core/layout_scope.rs`). Platforms animate each frame with
    /// the one before it.
    LayoutAnimation(LayoutAnimation),
    /// An animation graph change, in order with the other items.
    Animation(AnimationOp),
    /// Configure a text input.
    Input {
        /// Input view.
        id: NodeId,
        /// The configuration; boxed because it is large.
        config: Box<InputConfig>,
    },
    /// Set the text of an input (from JS).
    InputValue {
        /// Input view.
        id: NodeId,
        /// The text.
        text: String,
        /// The input's edit count this value is based on: the platform drops
        /// it if the user typed since (see [`crate::EventPayload::Text`]).
        count: u32,
    },
    /// Where the text of an input goes (inside padding and border).
    InputContent {
        /// Input view.
        id: NodeId,
        /// Content box relative to the view.
        content: Bounds<Points>,
    },
    /// Configure a screen: in the batch that inserts it into its stack, and
    /// in each batch that changes its options. Its place in the batch is not
    /// fixed (it may come after the screen's `Insert`, at the end of the
    /// batch): a platform applies the stack's changes once the batch is
    /// applied, with the options the batch left each screen.
    ScreenConfig {
        /// Screen.
        id: NodeId,
        /// The options.
        config: Box<ScreenConfig>,
    },
    /// Configure a native control (web view, video).
    NativeProps {
        /// The control.
        id: NodeId,
        /// All its properties.
        props: NativeProps,
    },
    /// Configure a modal (sent before it is presented, and on changes).
    ModalConfig {
        /// Modal root view.
        id: NodeId,
        /// The options.
        config: ModalConfig,
    },
    /// Create the registered component `name` in a [`ViewKind::Native`]
    /// container (right after its `Create`). Unknown names leave the
    /// container empty.
    Component {
        /// The container.
        id: NodeId,
        /// The name it was registered by (`com.example.map`).
        name: Arc<str>,
    },
    /// The names of a registered native component's animated prop slots:
    /// `names[n]` is [`AnimationProp::ComponentSlot`]`(n)`. Sent before the
    /// [`MountItem::AnimationBindings`] that use new slots; slots keep their
    /// name for the component's life.
    ComponentPropSlots {
        /// The container.
        id: NodeId,
        /// The name of each slot.
        names: Vec<Arc<str>>,
    },
    /// Properties of a registered native component that changed (all of
    /// them after [`MountItem::Component`]); `None` removes one.
    ComponentProps {
        /// The container.
        id: NodeId,
        /// Name and value.
        props: Vec<(Arc<str>, Option<crate::JsonValue>)>,
    },
    /// An imperative call (`focus()`, `scrollTo()`...).
    Command {
        /// View; [`crate::ROOT_ID`] for surface-wide calls.
        id: NodeId,
        /// The call.
        command: Command,
    },
}

impl MountItem {
    /// The view the item changes (a parent for its children's insertions),
    /// if it is about one: what [`MountItem::ShaderInput`] is derived from.
    pub fn view(&self) -> Option<NodeId> {
        use MountItem as M;
        match self {
            M::Create { id, .. }
            | M::TrackStates { id, .. }
            | M::Remove { id }
            | M::Delete { id }
            | M::Frame { id, .. }
            | M::Overflow { id, .. }
            | M::ViewStyle { id, .. }
            | M::Text { id, .. }
            | M::Image { id, .. }
            | M::ScrollContent { id, .. }
            | M::Canvas { id, .. }
            | M::Shader { id, .. }
            | M::GpuView { id, .. }
            | M::ViewProps { id, .. }
            | M::Input { id, .. }
            | M::InputValue { id, .. }
            | M::NativeProps { id, .. }
            | M::Component { id, .. }
            | M::ComponentProps { id, .. } => Some(*id),
            M::Insert { parent, .. } => Some(*parent),
            _ => None,
        }
    }
}

/// A page's or a dialog's transition through a shader
/// ([`MountItem::NavShader`]). It has no `Default`: a layer holds a
/// compiled program, which has none; [`NavShader::new`] makes one.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct NavShader {
    /// The program and its uniforms.
    pub layer: Arc<crate::shader::ShaderLayer>,
    /// How long it runs.
    pub duration: std::time::Duration,
}

impl NavShader {
    /// `layer` running for `duration`.
    pub fn new(layer: Arc<crate::shader::ShaderLayer>, duration: std::time::Duration) -> Self {
        Self { layer, duration }
    }
}

/// All mount items produced by one commit.
#[derive(Debug, Default)]
pub struct MountBatch {
    /// Items, to be applied in order within one UI frame.
    pub items: Vec<MountItem>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::px;

    #[test]
    fn snap_targets() {
        let paging = ScrollBehavior {
            paging: true,
            ..Default::default()
        };
        // Pages of 300 in 1000 points of content (the last page is short):
        // one page per fling, wherever the fling would glide.
        assert_eq!(
            paging.snap_target(px(100.0), px(100.0), 0.0, px(300.0), px(1000.0)),
            Some(px(0.0))
        );
        assert_eq!(
            paging.snap_target(px(100.0), px(900.0), 1.0, px(300.0), px(1000.0)),
            Some(px(300.0))
        );
        assert_eq!(
            paging.snap_target(px(650.0), px(900.0), 1.0, px(300.0), px(1000.0)),
            Some(px(700.0))
        );
        assert_eq!(
            paging.snap_target(px(250.0), px(0.0), -1.0, px(300.0), px(1000.0)),
            Some(px(0.0))
        );
        let interval = ScrollBehavior {
            snap_interval: px(120.0),
            snap_alignment: SnapAlignment::Center,
            ..Default::default()
        };
        // Items of 120 centered in a 300 viewport: k * 120 - 90.
        assert_eq!(
            interval.snap_target(px(200.0), px(200.0), 0.0, px(300.0), px(2000.0)),
            Some(px(150.0))
        );
        // A fast fling glides past several items, rounded forward.
        assert_eq!(
            interval.snap_target(px(200.0), px(700.0), 2.0, px(300.0), px(2000.0)),
            Some(px(750.0))
        );
        let one = ScrollBehavior {
            one_step: true,
            ..interval.clone()
        };
        assert_eq!(
            one.snap_target(px(200.0), px(700.0), 2.0, px(300.0), px(2000.0)),
            Some(px(270.0))
        );
        let offsets = ScrollBehavior {
            snap_offsets: vec![px(0.0), px(500.0), px(900.0)],
            ..Default::default()
        };
        assert_eq!(
            offsets.snap_target(px(520.0), px(600.0), 2.0, px(300.0), px(2000.0)),
            Some(px(900.0))
        );
        assert_eq!(
            offsets.snap_target(px(520.0), px(520.0), 0.0, px(300.0), px(2000.0)),
            Some(px(500.0))
        );
        assert_eq!(
            ScrollBehavior::default().snap_target(px(10.0), px(10.0), 1.0, px(300.0), px(2000.0)),
            None
        );
    }
}
