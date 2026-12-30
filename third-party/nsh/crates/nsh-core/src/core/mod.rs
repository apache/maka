mod apply;
#[cfg(not(target_arch = "wasm32"))]
mod audio_source;
mod canvas_render;
mod classes;
mod commit;
mod components;
mod config;
mod cull;
mod cut_text;
mod drag;
mod edge_pin;
mod focus;
mod focus_ring;
mod follow;
mod fonts;
mod frames;
mod helpers;
mod hot_focus;
mod input;
mod layout;
mod layout_cache;
mod layout_scope;
mod layout_tree;
mod list;
mod list_motion;
mod lists;
mod measure;
use measure::PressTarget;
mod mount;
mod nodes;
mod order;
mod overlay;
mod pace;
mod parent_viewport;
mod phases;
mod props;
mod reading;
mod relations;
mod renders;
mod resize_anchor;
mod scrollbars;
mod selection_ends;
mod services;
mod shared;
mod shared_layout;
mod slots;
mod sticky;
mod style;
#[cfg(not(target_arch = "wasm32"))]
mod temp_media;
mod terminal_layout;
#[cfg(test)]
mod tests;
mod text;
mod text_measure;
use text_measure::refresh_source_geometry;
mod touch;
mod tree;
mod ui_scale;
#[cfg(not(target_arch = "wasm32"))]
mod video_source;
mod viewport;
pub use viewport::ScrollListenerSnapshot;
mod views;
mod watch;
mod web_evaluation;
mod windows;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use audio_source::AudioWritten;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use video_source::VideoWritten;

use self::{helpers::*, text_measure::*};

/// The most network image checks [`Core`] remembers for its canvases; past
/// it, it starts over.
const CANVAS_IMAGES: usize = 1024;

/// The start of a player's error when the core refuses its source; the
/// capability that would grant it follows (`network`, `fs`).
pub(crate) const SOURCE_NOT_GRANTED: &str = "the source is not granted by capabilities.";

use std::{cmp::Reverse, collections::BinaryHeap, rc::Rc, sync::Arc};

use taffy::{AvailableSpace, NodeId as LayoutId, Overflow, Position};

#[doc(hidden)]
pub use self::apply::{PropRuns, TakenOps};
#[doc(hidden)]
pub use self::components::set_part_requester;
use self::{
    layout_tree::LayoutTree,
    list::{ExtraKind, Follow, ListState, PendingScroll, PinTarget},
    phases::{Phase, PhaseClock},
};
pub use self::{
    measure::{ListScrollPosition, Measurement},
    phases::CommitPhases,
};
use crate::{
    animation::AnimationProp,
    chunked_slab::Slab,
    geometry::{Bounds, Percentage, Point, Points, Size, rect, size_pt},
    mount::{
        InputConfig, ModalConfig, MountBatch, MountItem, NativeProps, ScreenConfig, ScrollBehavior,
        StickyCell, VideoProps, ViewKind,
    },
    ops::{
        CellSlot, Command, EventKind, EventMask, EventPayload, HeaderSlot, ImageProp, ImageSource,
        KeyboardDismissMode, ModalAnimation, ModalProp, NativeProp, NodeId, Op, PayloadValue, Prop,
        ROOT_ID, ResizeMode, ScreenAnimation, ScreenProp, ScrollProp, Tag,
    },
    props::{AccessibilityProp, EdgeInsets, GestureValues, LayoutAnimation, ViewProps},
    style::{Color, PaintStyle, Style, StylePatch, TextAlign, TextStyle, ViewStyle},
    tailwind::{ClassEnvironment, ClassList, ClassProps, Tailwind},
    text::{AttributedText, MeasureCache, ResolvedTextStyle, TextEngine, TextLayout},
    text_source::{SourceCollector, SourceGeometry, SourceMap},
};

/// Slab index of a node. Internal links use keys, never ids, to avoid the
/// id -> key indirection on hot paths.
type Key = u32;

type ZeroAdvanceKey = (
    Option<crate::style::FontFamily>,
    u32,
    u16,
    bool,
    crate::style::FontVariant,
    crate::style::FontFeatureSettings,
    crate::style::FontVariationSettings,
);

/// A font file registered while the WOFF decoder loads
/// ([`Core::register_font`]).
struct WaitingFont {
    data: Vec<u8>,
    /// What its registration gives once it is registered or refused.
    then: ThenFont,
}

/// What a font that waited for the WOFF decoder gives once it is
/// registered or refused: what its registration would have given then.
enum ThenFont {
    /// The answer of `register_font` (`registerFont`): its family name, or
    /// why it was refused.
    Answer(crate::element::AnswerSlot<Result<String, String>>),
    /// What the caller of [`Core::register_font_or_report`] does with the
    /// error it would have been returned.
    Report(Box<dyn FnOnce(String)>),
}

/// A raw text run with no node of its own ([`Core::runs`]).
struct Run {
    text: String,
    /// The block or span holding it; `NO_KEY` when it is not in the tree.
    block: Key,
}

/// A view's built-in scroll bar (`scrollbars.rs`) and the theme of its own
/// it was made with.
/// A view's built-in bar, and the theme of the view's own it was made
/// with (`None`: the app's).
type Bar = (NodeId, Option<crate::ScrollbarSetting>);

const NO_KEY: Key = Key::MAX;
/// The commits after its own a dialog that opened with no control in it
/// waits for its content to give it the keyboard focus
/// (`Core::focus_opened_modals`).
const MODAL_CONTENT_COMMITS: u8 = 2;

/// Rounds of binding the components' own lists per commit, at most.
const MAX_VIRTUAL_ROUNDS: u32 = 8;
/// The longest run without a line-break opportunity a multiline input's value is
/// measured with unbroken (`broken_runs`): longer than a line of any input,
/// so ordinary text measures as it is shown.
const MEASURED_RUN: usize = 1024;
/// Dirty flags, processed once per commit.
mod dirty {
    /// Emit [`crate::MountItem::ViewStyle`].
    pub(super) const VIEW: u32 = 1 << 0;
    /// Emit [`crate::MountItem::Events`].
    pub(super) const EVENTS: u32 = 1 << 1;
    /// Rebuild the attributed text of a text block.
    pub(super) const TEXT_BUILD: u32 = 1 << 2;
    /// Lay out the text block again and emit [`crate::MountItem::Text`].
    pub(super) const TEXT_MOUNT: u32 = 1 << 3;
    /// Emit [`crate::MountItem::Image`].
    pub(super) const IMAGE: u32 = 1 << 4;
    /// Emit [`crate::MountItem::ScrollConfig`].
    pub(super) const SCROLL: u32 = 1 << 5;
    /// Emit [`crate::MountItem::Refreshing`].
    pub(super) const REFRESHING: u32 = 1 << 6;
    /// Emit [`crate::MountItem::AnimationBindings`].
    pub(super) const ANIMATION: u32 = 1 << 7;
    /// Emit [`crate::MountItem::PanValues`].
    pub(super) const PAN: u32 = 1 << 8;
    /// Emit [`crate::MountItem::Input`].
    pub(super) const INPUT: u32 = 1 << 9;
    /// Emit [`crate::MountItem::InputValue`].
    pub(super) const INPUT_VALUE: u32 = 1 << 10;
    /// Emit [`crate::MountItem::ViewProps`].
    pub(super) const VIEW_PROPS: u32 = 1 << 11;
    /// Emit [`crate::MountItem::ScreenConfig`].
    pub(super) const SCREEN: u32 = 1 << 12;
    /// Emit [`crate::MountItem::ModalConfig`].
    pub(super) const MODAL: u32 = 1 << 13;
    /// Emit [`crate::MountItem::NativeProps`].
    pub(super) const NATIVE: u32 = 1 << 14;
    /// Emit [`crate::MountItem::ScrollBehavior`].
    pub(super) const SCROLL_BEHAVIOR: u32 = 1 << 15;
    /// Emit [`crate::MountItem::Canvas`].
    pub(super) const CANVAS: u32 = 1 << 16;
    /// Emit [`crate::MountItem::ComponentProps`].
    pub(super) const COMPONENT: u32 = 1 << 17;
    /// Emit [`crate::MountItem::AccessibilityLabel`] (unless
    /// [`VIEW_PROPS`] sends everything).
    pub(super) const LABEL: u32 = 1 << 18;
    /// Emit [`crate::MountItem::Shader`].
    pub(super) const SHADER: u32 = 1 << 19;
    /// Emit [`crate::MountItem::NavShader`].
    pub(super) const NAV_SHADER: u32 = 1 << 20;
    /// Measure an input whose view is not made yet
    /// ([`super::Core::measure_input`]).
    pub(super) const INPUT_MEASURE: u32 = 1 << 21;
    /// The screen's pending config changes its pop transition.
    pub(super) const SCREEN_ANIMATION: u32 = 1 << 22;
}

/// A layout root other than the surface's: screens, modals and header
/// items are laid out on their own, at a size their container gives them.
#[derive(Debug, Default)]
struct RootState {
    /// Size the platform reported for the root (modals).
    reported: Option<Size<Points>>,
    /// Safe-area insets the platform reported for the root (modals).
    insets: EdgeInsets,
    /// Height of the header the platform measured above the content
    /// (screens; until then, estimated from the bar's height and the safe
    /// area).
    header: Option<f32>,
    /// The size and header height the root was last laid out with.
    laid_out: Option<(Size<Points>, f32)>,
    /// Screen options (screens).
    screen: ScreenConfig,
    /// `ios={{ zoomTransition }}` (screens and dialogs): the shared element key the
    /// page zooms from; [`ScreenConfig::zoom_source`] is resolved from it.
    zoom_transition: Option<std::sync::Arc<str>>,
    /// The keys of the heroes on the page when its links were last looked
    /// for (`animation="shared"` screens): a view of one of them changing
    /// makes it look again ([`Core::hero_keys_changed`]).
    hero_names: Vec<std::sync::Arc<str>>,
    /// Modal options (modals).
    modal: ModalConfig,
    /// `autoFocus={false}` (modals): opening it focuses no control in it
    /// ([`Core::focus_opened_modals`]).
    keeps_focus: bool,
    /// A modal whose native view is taken off its parent while it or a
    /// view around it is `display: none` ([`Core::sync_hidden_modals`]).
    held: bool,
    /// `transitionShader` (screens and modals), as the platform gets it.
    nav_shader: Option<crate::NavShader>,
    /// Where a header item goes (header items).
    slot: HeaderSlot,
    /// A leading, trailing or title header item laid out with no width: nothing
    /// of it shows, so the screen's options leave it out of the bar.
    empty: bool,
    /// Whether an ancestor was `display: none` when the root was last laid out
    /// (zeroing its frames in [`Core::emit_frames`]).
    laid_out_hidden: bool,
    /// `nativeID` (input accessories).
    native_id: Option<Box<str>>,
    /// `statusBar` (screens and modals).
    status_bar: Option<crate::StatusBarSetting>,
    /// Its entry in the surface's status bars, while the node is in the
    /// tree ([`Core::sync_status_bars`]).
    status_bar_entry: Option<crate::element::status_bar::StatusBarEntry>,
    /// Placement and root view (overlays).
    overlay: Option<Box<overlay::OverlayState>>,
    /// Slot in [`Core::roots`] for non-overlay layout roots (O(1) removal).
    root_slot: Option<usize>,
}

/// Paragraph settings of a text block (or input).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Paragraph {
    /// `allowFontScaling`.
    allow_font_scaling: bool,
    /// `maxFontSizeMultiplier`; 0 means no limit.
    max_font_multiplier: f32,
    /// `selectionColor` of selectable text.
    selection_color: Option<crate::Color>,
    /// `adjustsFontSizeToFit`.
    fit: bool,
    /// `minimumFontScale`.
    min_font_scale: f32,
}

impl Default for Paragraph {
    fn default() -> Self {
        Self {
            allow_font_scaling: true,
            max_font_multiplier: 0.0,
            selection_color: None,
            fit: false,
            min_font_scale: 0.0,
        }
    }
}

impl Paragraph {
    /// The factor applied to font sizes for the user's text size setting.
    fn font_multiplier(&self, font_scale: f32) -> f32 {
        if !self.allow_font_scaling {
            return 1.0;
        }
        if self.max_font_multiplier >= 1.0 {
            font_scale.min(self.max_font_multiplier)
        } else {
            font_scale
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    View,
    Text,
    RawText,
    Image,
    Scroll,
    List,
    Cell,
    Input,
    Stack,
    Screen,
    Modal,
    HeaderItem,
    InputAccessory,
    Canvas,
    WebView,
    Video,
    Native,
    Overlay,
    Shader,
    /// A GPU view ([`crate::gpu`]): a view whose box its renderer draws
    /// under its children, with a native component's own props.
    GpuView,
    /// An isolated plugin sub-surface (`<PluginSurface>`).
    PluginSurface,
}

impl Kind {
    /// Kinds whose native view hosts child views.
    fn is_container(self) -> bool {
        matches!(
            self,
            Kind::View
                | Kind::Scroll
                | Kind::List
                | Kind::Cell
                | Kind::Stack
                | Kind::Screen
                | Kind::Modal
                | Kind::HeaderItem
                | Kind::InputAccessory
                | Kind::Overlay
                | Kind::Shader
                | Kind::GpuView
        )
    }

    /// Kinds laid out as their own root, not as part of their parent.
    fn is_root(self) -> bool {
        matches!(
            self,
            Kind::Screen | Kind::Modal | Kind::HeaderItem | Kind::InputAccessory | Kind::Overlay
        )
    }

    fn view_kind(self) -> ViewKind {
        match self {
            Kind::Text => ViewKind::Text,
            Kind::Image => ViewKind::Image,
            Kind::Scroll | Kind::List => ViewKind::Scroll,
            Kind::Input => ViewKind::Input,
            Kind::Stack => ViewKind::Stack,
            Kind::Screen => ViewKind::Screen,
            Kind::Modal => ViewKind::Modal,
            Kind::HeaderItem => ViewKind::HeaderItem,
            Kind::InputAccessory => ViewKind::InputAccessory,
            Kind::Canvas => ViewKind::Canvas,
            Kind::WebView => ViewKind::WebView,
            Kind::Video => ViewKind::Video,
            Kind::Native => ViewKind::Native,
            Kind::PluginSurface => ViewKind::PluginSurface,
            // A shader's view is a view the platform draws its layer in
            // (`MountItem::Shader`), under its children.
            // A GPU view's, the view the platform shows its frames in
            // (`MountItem::GpuView`), under its children.
            Kind::View
            | Kind::Cell
            | Kind::RawText
            | Kind::Overlay
            | Kind::Shader
            | Kind::GpuView => ViewKind::View,
        }
    }

    /// Kinds whose taffy style is derived from the JS style (and must keep
    /// the JS style around to re-derive it).
    fn of(tag: Tag) -> Self {
        match tag {
            Tag::View => Kind::View,
            Tag::Text => Kind::Text,
            Tag::Image => Kind::Image,
            Tag::Scroll => Kind::Scroll,
            Tag::List => Kind::List,
            Tag::Cell => Kind::Cell,
            Tag::Input => Kind::Input,
            Tag::Stack => Kind::Stack,
            Tag::Screen => Kind::Screen,
            Tag::Modal => Kind::Modal,
            Tag::HeaderItem => Kind::HeaderItem,
            Tag::InputAccessory => Kind::InputAccessory,
            Tag::Canvas => Kind::Canvas,
            Tag::WebView => Kind::WebView,
            Tag::Video => Kind::Video,
            Tag::Native => Kind::Native,
            Tag::Overlay => Kind::Overlay,
            Tag::Shader
            | Tag::ShaderEffect
            | Tag::ShaderTransition
            | Tag::ScreenEffect
            | Tag::ScreenTransition => Kind::Shader,
            Tag::GpuView => Kind::GpuView,
            Tag::PluginSurface => Kind::PluginSurface,
        }
    }

    /// Whether its layout node's style is derived from the one JS set,
    /// which the node then keeps too ([`Rare::base_layout`]).
    fn derives_layout(self) -> bool {
        matches!(
            self,
            Kind::Scroll | Kind::List | Kind::Cell | Kind::Screen | Kind::Modal | Kind::Overlay
        )
    }
}

/// The prop a native component's `accentColor` style reaches it as
/// ([`Core::sync_accent`]).
const ACCENT_PROP: &str = "accentColor";

/// A registered native component: its name and properties, as JS set them.
#[derive(Debug, Default)]
struct ComponentState {
    name: Option<Arc<str>>,
    props: Vec<(Arc<str>, crate::JsonValue)>,
    /// Properties changed since the last commit.
    changed: Vec<Arc<str>>,
    /// The names of its animated prop slots (`AnimationProp::ComponentSlot`):
    /// a name keeps its slot once given one.
    slots: Vec<Arc<str>>,
    /// The bound slots and their animation nodes. A bound prop's value in
    /// `props` is kept but not sent until it is unbound.
    bound: Vec<(u16, crate::animation::NodeId)>,
    /// `slots` changed since the platform was last told (a `Cell`: the
    /// commit clears it while it reads the node).
    slots_changed: std::cell::Cell<bool>,
    /// A GPU view's renderer ([`crate::gpu`]); a native component's is
    /// its `name`.
    source: Option<crate::gpu::GpuSource>,
}

impl ComponentState {
    fn is_bound(&self, name: &str) -> bool {
        self.bound
            .iter()
            .any(|(s, _)| &*self.slots[*s as usize] == name)
    }
}

fn scroll_axis_limits(scroll: &ScrollState, frame: Size<Points>) -> Option<(f32, f32)> {
    let content = scroll.content?;
    let zoomed = content * scroll.zoom;
    let inset = scroll.behavior.content_inset;
    let (leading, trailing, content_len, vp_len) = if scroll.horizontal {
        (inset.left.0, inset.right.0, zoomed.width.0, frame.width.0)
    } else {
        (inset.top.0, inset.bottom.0, zoomed.height.0, frame.height.0)
    };
    if vp_len <= 0.0 {
        return None;
    }
    let min = -leading;
    let max = (content_len + trailing - vp_len).max(min);
    Some((min, max))
}

#[derive(Debug)]
struct ScrollState {
    horizontal: bool,
    scrollbar: crate::ScrollbarSetting,
    /// Its built-in bar ([`Core::sync_scrollbars`]).
    bar: Option<Bar>,
    refreshing: bool,
    scroll_value: Option<crate::animation::NodeId>,
    pull_value: Option<crate::animation::NodeId>,
    keyboard_dismiss: KeyboardDismissMode,
    /// Last content size sent to the platform.
    content: Option<Size<Points>>,
    /// Where in the mount items the last `ScrollContent` was queued: a
    /// later size in the same batch replaces it, so a row relaid in two
    /// passes never sends the platform a transient size (which would clamp
    /// the offset before the content grows back). With the batch it is in
    /// ([`Core::batches`]).
    content_item: Option<(u64, usize)>,
    /// Extent and viewport direction before layout corrections in this batch.
    anchor_geometry: Option<(u64, f32, bool)>,
    /// Its content size laid out while it was culled
    /// ([`Core::cull_frames_in`]): the first its native view gets.
    culled_content: Option<Size<Points>>,
    behavior: ScrollBehavior,
    /// Minimum milliseconds between `onScroll` events.
    event_throttle_ms: f32,
    /// The zoom scale the platform reported.
    zoom: f32,
    /// The content offset the platform reported.
    offset: (f32, f32),
    /// How far the platform's last report moved it, when the user (not the
    /// core's own scrolls) did: what it makes reaches ahead by it
    /// ([`ScrollState::lead`]).
    step: (f32, f32),
    /// Scrolls the core sent a plain scroll view since its native view was
    /// made (`ScrollBy` items and `ScrollTo` commands; lists count theirs in
    /// their state): platforms report how many they applied.
    issued: u32,
    /// Where the last `ScrollTo` sent scrolls it, with its number in
    /// `issued` (moved by the `ScrollBy`s after it), until a report shows
    /// it applied: `reveal` starts from there.
    target: Option<(u32, (f32, f32))>,
    /// Where the last `ScrollTo` lands, kept for a view that listens to
    /// `onScrollEnd` ([`Core::scroll_landed`]).
    landing: Option<Box<parent_viewport::Landing>>,
    /// The lists virtualized against this scroll view (`viewport="parent"`;
    /// empty for nearly every scroll view).
    dependents: Vec<Key>,
    /// While it has such lists: the scrolls issued that the reports do not
    /// show applied yet.
    pending: Vec<(u32, PendingScroll)>,
    /// What its lists asked of it in this commit, sent at its end.
    asked: Option<parent_viewport::Asked>,
    /// The sticky cells it was last sent: its lists' (its own too, when it
    /// is a list), its sticky views' and its built-in bar's.
    page_sticky: Vec<list::StickyRange>,
    /// The ranges of the `position: sticky` views in it.
    view_sticky: Vec<list::StickyRange>,
    /// Views in its content are culled (`cull.rs`): it is in
    /// [`Core::culling`].
    culls: bool,
    /// The edge the user jumped it to (Home, End, a scrollbar flung to
    /// an end), kept while what was estimated is measured
    /// (`edge_pin.rs`).
    edge: Option<edge_pin::EdgePin>,
}

impl Default for ScrollState {
    fn default() -> Self {
        Self {
            horizontal: false,
            // React Native shows scroll indicators by default.
            scrollbar: crate::ScrollbarSetting::Shown,
            bar: None,
            refreshing: false,
            scroll_value: None,
            pull_value: None,
            keyboard_dismiss: KeyboardDismissMode::None,
            content: None,
            content_item: None,
            anchor_geometry: None,
            culled_content: None,
            behavior: ScrollBehavior::default(),
            event_throttle_ms: 0.0,
            zoom: 1.0,
            offset: (0.0, 0.0),
            step: (0.0, 0.0),
            issued: 0,
            target: None,
            landing: None,
            dependents: Vec::new(),
            pending: Vec::new(),
            asked: None,
            page_sticky: Vec::new(),
            view_sticky: Vec::new(),
            culls: false,
            edge: None,
        }
    }
}

/// The range one axis of a scroll view scrolls over, in the offsets platforms
/// report: the zoomed content and its trailing inset, starting before the
/// content by its leading inset. `None` content is not measured yet, so
/// its end is unbounded.
fn scroll_axis_range(
    content: Option<Points>,
    viewport: Points,
    lead: Points,
    trail: Points,
    zoom: f32,
) -> (f32, f32) {
    let min = -lead.0;
    let most = content.map_or(f32::INFINITY, |c| (c * zoom + trail - viewport).0);
    (min, most.max(min))
}

/// Where `ScrollToEnd` scrolls `node`, keeping its cross-axis offset: the
/// end of its zoomed content and trailing inset along its axis.
fn scroll_end_offset(node: &Node) -> Option<(f32, f32)> {
    let scroll = node.scroll.as_ref()?;
    let content = scroll.content?;
    let inset = scroll.behavior.content_inset;
    let (lead, trail, viewport, content) = if scroll.horizontal {
        (
            inset.left,
            inset.right,
            node.frame.size.width,
            content.width,
        )
    } else {
        (
            inset.top,
            inset.bottom,
            node.frame.size.height,
            content.height,
        )
    };
    if viewport.0.is_nan() {
        return None;
    }
    let (_, end) = scroll_axis_range(Some(content), viewport, lead, trail, scroll.zoom);
    Some(if scroll.horizontal {
        (end, scroll.offset.1)
    } else {
        (scroll.offset.0, end)
    })
}

#[derive(Debug, Default)]
struct InputState {
    value: String,
    /// JS set `value` (or `defaultValue`) at least once.
    value_set: bool,
    /// Edits reported by the platform.
    count: u32,
    /// What the input shows while an input method composes in it: its
    /// value with the composition at the caret, as the platform reports
    /// it ([`Core::input_composing`]). Measured in place of the value, so
    /// a composition that wraps a line grows the input as the text it
    /// commits will; the value and `onChangeText` stay as they are.
    composing: Option<String>,
    /// Everything but the text style, which comes from the node's style.
    config: InputConfig,
    /// Last content box sent to the platform.
    content: Option<Bounds<Points>>,
    /// Last size `onContentSizeChange` reported.
    content_size: Option<Size<Points>>,
    /// That size was measured with a composition ([`InputState::composing`]):
    /// the size of what the composition commits (or of what a cancel
    /// leaves) is reported once it ends even when it is the same, as an
    /// app may wait for the end of a composition to take it.
    composed_size: bool,
    /// The input is measured with its placeholder (its value is empty).
    placeholder_measured: bool,
    /// The size of an empty line in the style of the measured placeholder,
    /// by the placeholder text's `layout_hash`: what `onContentSizeChange`
    /// reports for an empty input.
    empty_line: Option<(u64, Size<Points>)>,
    /// `scrollbar`: a multiline input's bar.
    scrollbar: crate::ScrollbarSetting,
    /// Its built-in bar ([`Core::sync_scrollbars`]), beside it.
    bar: Option<Bar>,
    /// A scroll watch follows it (a bar of the app's own placed beside it,
    /// `watch_scroll`): its platform reports its scrolling as for a
    /// built-in bar ([`Core::sync_watched_inputs`]).
    watched: bool,
    /// Its selection is reported to the core whether or not the app listens
    /// (`hot_focus.rs`), and the last one it reported (UTF-16 units).
    reports_selection: bool,
    selection: Option<(u32, u32)>,
    /// How far the platform scrolled its text, while it has a built-in
    /// bar or a watch ([`Core::set_input_scroll`]).
    scroll: Option<InputScroll>,
}

/// A multiline input's scrolling, as its platform reports it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct InputScroll {
    offset: Point<Points>,
    content: Size<Points>,
    viewport: Size<Points>,
}

/// A shader node's props and the layer they make.
#[derive(Debug, Default)]
struct ShaderNode {
    /// `source`, as JS set it.
    source: Option<Arc<str>>,
    /// The program: `source` compiled, or what Rust set.
    shader: Option<crate::shader::Shader>,
    uniforms: crate::shader::ShaderUniforms,
    paused: bool,
    /// What the layer draws: the element it is (`Shader`, `ShaderEffect`, ...).
    role: crate::shader::ShaderRole,
    /// `progress` (effects).
    progress: crate::shader::ShaderProgress,
    /// `maxSampleOffset` (effects and transitions).
    overflow: Points,
    /// `renderScale` (`<Shader>`; `None`: 1).
    render_scale: Option<f32>,
    /// `frameRate` for a fill's time-driven redraws, in Hz.
    frame_rate: f32,
    /// `value` (transitions), and the one the transition last showed
    /// (`None` before the first: it starts no transition).
    value: Option<crate::shader::TransitionKey>,
    shown: Option<crate::shader::TransitionKey>,
    /// The run the platform shows, if it may still go: the value it left,
    /// when it started and for how long. A change back to that value turns
    /// the run around (`MountItem::ShaderTransition::reverse`).
    run: Option<(
        crate::shader::TransitionKey,
        crate::time::Instant,
        std::time::Duration,
    )>,
    /// `duration` in milliseconds (transitions).
    duration: Option<f32>,
    /// `fallback` (transitions).
    fallback: crate::TransitionFallback,
    /// What the platform shows (`None`: nothing, as a view).
    layer: Option<Arc<crate::shader::ShaderLayer>>,
    /// The fill source revision whose pipeline refusal was already reported.
    refused_revision: u64,
    /// The source revision whose first frame was reported (`onReady`).
    ready_revision: u64,
}

/// How long a shader transition runs by default.
const DEFAULT_TRANSITION_MS: f32 = 300.0;

/// How long a page's or a dialog's `transitionShader` runs by default.
const DEFAULT_NAV_SHADER_MS: f32 = 350.0;

/// The role of a shader element's layer.
fn shader_role(tag: Tag) -> Option<crate::shader::ShaderRole> {
    use crate::shader::ShaderRole as R;
    Some(match tag {
        Tag::Shader => R::Fill,
        Tag::ShaderEffect => R::Effect,
        Tag::ShaderTransition => R::Transition,
        Tag::ScreenEffect => R::Screen,
        Tag::ScreenTransition => R::ScreenTransition,
        _ => return None,
    })
}

#[derive(Debug, Default)]
struct ImageState {
    source: Option<ImageSource>,
    options: crate::mount::ImageOptions,
    /// An `svg()` the platform draws as an image: its mount item carries the
    /// text color ([`crate::mount::ImageOptions::current_color`]).
    svg_current_color: bool,
}

/// A style most nodes leave at its default: stored only once set to
/// something else, read through the shared default otherwise.
#[derive(Default)]
struct Sparse<T: 'static>(Option<Rc<T>>);

trait SharedDefault: Sized + PartialEq + 'static {
    fn shared_default() -> &'static Self;
}

impl SharedDefault for ViewStyle {
    fn shared_default() -> &'static Self {
        &ViewStyle::DEFAULT
    }
}

impl SharedDefault for TextStyle {
    fn shared_default() -> &'static Self {
        &TextStyle::DEFAULT
    }
}

impl<T: SharedDefault + Clone> Sparse<T> {
    fn set(&mut self, value: T) {
        // Mutate in place when uniquely owned; clear to `None` or replace
        // with a new `Rc` when shared with a cached resolved style.
        if let Some(rc) = &mut self.0 {
            if let Some(inner) = Rc::get_mut(rc) {
                *inner = value;
                return;
            }
            if value == *T::shared_default() {
                self.0 = None;
                return;
            }
            if **rc == value {
                return;
            }
            *rc = Rc::new(value);
        } else if value != *T::shared_default() {
            self.0 = Some(Rc::new(value));
        }
    }

    fn is_default(&self) -> bool {
        self.0.as_ref().is_none_or(|v| **v == *T::shared_default())
    }
}

impl<T: SharedDefault> std::ops::Deref for Sparse<T> {
    type Target = T;
    fn deref(&self) -> &T {
        match &self.0 {
            Some(rc) => rc,
            None => T::shared_default(),
        }
    }
}

impl<T: SharedDefault + std::fmt::Debug> std::fmt::Debug for Sparse<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(f)
    }
}

impl<T: SharedDefault> PartialEq<T> for Sparse<T> {
    fn eq(&self, other: &T) -> bool {
        **self == *other
    }
}

/// A node's flags about its children's positions among them (`first:`,
/// `odd:`…) and its own spacing among its siblings, kept in a byte: the
/// core keeps one record per node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Positional(u8);

impl Positional {
    const NONE: Self = Self(0);
    /// A child's classes read their position among siblings.
    const CHILDREN: Self = Self(1);
    /// Its children moved, and it waits in `Core::position_parents` for
    /// their positions to be looked at (`classes.rs` `flush_positions`).
    const QUEUED: Self = Self(2);
    /// Its children take its own position among its siblings
    /// (`Prop::PassPosition`), which `position_used` keeps while known.
    const PASS: Self = Self(4);
    /// Its `space-*` children moved and wait in `Core::position_parents`
    /// for their spacing margins to be synced (`classes.rs` `flush_positions`).
    const SPACING: Self = Self(8);
    /// It is styled with the margin its parent's `space-*` gives it.
    const SPACED: Self = Self(16);
    /// Detached from an `@container` subtree (`Core::detach`): its classes
    /// and those under it are resolved again on the next insert
    /// (`Core::container_moved`), not on detach.
    const LEFT_CONTAINER: Self = Self(32);

    fn has(self, flag: Self) -> bool {
        self.0 & flag.0 != 0
    }

    fn set(&mut self, flag: Self, on: bool) {
        if on {
            self.0 |= flag.0;
        } else {
            self.0 &= !flag.0;
        }
    }

    fn remove(&mut self, flag: Self) {
        self.0 &= !flag.0;
    }
}

impl std::ops::BitOrAssign for Positional {
    fn bitor_assign(&mut self, flag: Self) {
        self.0 |= flag.0;
    }
}

struct Node {
    id: NodeId,
    kind: Kind,
    /// Inside a text block: a nested `<text>` span or a raw text run.
    inline: bool,
    parent: Key,
    children: Vec<Key>,
    /// How many levels of views are under it, at most: what an insert
    /// under it raised it to, and what leaves it does not lower
    /// ([`Core::count_heights`] counts them when that matters). At least
    /// one more than each child's.
    height: u32,
    /// Layout node. Present exactly for nodes that render a native view.
    /// Raw text and spans have none.
    layout: Option<LayoutId>,
    view_style: Sparse<ViewStyle>,
    text_style: Sparse<TextStyle>,
    /// `class` / `classList` as set.
    class_names: Option<Box<classes::ClassNames>>,
    /// Their parsed form.
    classes: Option<std::rc::Rc<ClassList>>,
    /// Node props the classes set.
    class_props: Option<Rc<ClassProps>>,
    /// Interaction states (`tailwind::state` bits).
    states: u16,
    /// States the platform reports for the view.
    tracked: u16,
    /// States it shows as a part of a control (`Prop::ProjectedStates`):
    /// its classes read them with its own, nothing else does.
    projected: u16,
    /// `HOVERED` while a component's hit layer passes a pointer on to it
    /// (`ElementRef::hover_at`): its classes and the `group-hover:`
    /// classes inside it read it with its own states.
    passed_hover: bool,
    /// How many nodes inside it (not itself) read a group's states: their
    /// classes have `group-*:` variants or they show a group's press
    /// (`classes.rs` `count_group_readers`). A group whose subtree has none
    /// is not walked when its states change.
    group_inside: u32,
    /// A group's: the states the `group-*:` classes inside it were last
    /// told of (`classes.rs` `states_changed`): only the readers of the bits
    /// that differ from these are restyled. Kept here, not with what only
    /// some nodes have, as every group row of a list sets it on its first
    /// hover: that must not allocate.
    group_seen: u16,
    /// What only some nodes have: state styles, the styles of a page's
    /// header or a list's content ([`classes::NodeParts`]).
    parts: Option<Box<classes::NodeParts>>,
    /// What its children's positions among them are to it, and whether
    /// it is spaced among its siblings ([`Positional`]).
    positional: Positional,
    /// What the views above it passed on to it, as it took it last
    /// ([`Core::inherit`]): its texts, inputs and drawings read it, and its
    /// classes its color (`currentColor`). Taken out of the tree, it keeps
    /// what it took where it was. A raw text takes nothing: its block
    /// builds it.
    inherits: Rc<Inherited>,
    /// The `ch` its classes were resolved with (`max-w-prose`).
    ch: f32,
    /// Its classes contain a font-relative length.
    reads_ch: bool,
    /// The inherited text color its classes were resolved with
    /// (`currentColor`), and whether it waits in `Core::color_changed`.
    color_used: Option<Color>,
    color_queued: bool,
    /// The [`crate::tailwind::position`] bits its classes were resolved
    /// with (`first:`, `odd:`…); `0` while unplaced or not positional.
    position_used: u8,
    /// Its style says `position: fixed`.
    wants_fixed: bool,
    /// A view made an overlay by `position: fixed` (`overlay.rs` `fix_view`).
    fixed_view: bool,
    /// The built-in bar of the scroll view it is in (`scrollbars.rs`): laid
    /// out on its own over the viewport, not one of the view's children
    /// for their classes.
    decoration: bool,
    /// Its focus ring was last mounted inside its border box, as an
    /// ancestor would clip it outside (`focus_ring.rs`).
    ring_inside: bool,
    /// What its view takes from the `pointer-events-*` classes around it
    /// (`classes.rs` `update_pointer_events`); an explicit prop wins.
    class_pointer: crate::props::PointerEvents,
    /// A `pointer-events-auto` is inside it, under a `pointer-events-none`
    /// (scratch of `update_pointer_events`).
    pointer_auto_inside: bool,
    events: EventMask,
    /// `zIndex`: native views are ordered by it (stable) among siblings.
    z_index: i32,
    /// Laid out right to left (the resolved `direction`).
    rtl: bool,
    /// `direction`: `None` inherits.
    direction: Option<bool>,
    /// Start / end properties, if any (restyled on direction flip).
    has_logical: bool,
    /// Touch, accessibility and test properties; most views have none.
    props: Option<Box<ViewProps>>,
    /// Raw text content.
    text: String,
    scroll: Option<Box<ScrollState>>,
    list: Option<Box<ListState>>,
    input: Option<Box<InputState>>,
    /// Screens, modals and header items.
    root: Option<Box<RootState>>,
    /// Recycling slot (or role) of a list cell.
    slot: Option<CellSlot>,
    /// Keeps pan listeners and values while their native gesture is disabled.
    pan_enabled: bool,
    /// A drag source (`dragValue`): it listens to touches (`drag.rs`).
    drag_source: bool,
    /// The native view exists.
    created: bool,
    /// Held back in a scroll view's content, out of its window: no native
    /// view, its frame computed all the same (`cull.rs`).
    culled: bool,
    /// The stand-in of an `<Each>` row not rendered yet
    /// ([`Op::Placeholder`]); `row_asked`: JS was asked to render it.
    placeholder: bool,
    row_asked: bool,
    /// Last frame sent to the platform.
    frame: Bounds<Points>,
    dirty: u32,
    queued: bool,
    /// In `Core::pending_text`.
    text_queued: bool,
    /// A list cell whose views' frames the list emits when it places it
    /// next: its subtree was laid out again, or it was hidden with a view
    /// around it ([`Core::emit_frames_in`], or `Core::cull_frames_in` while
    /// it waits to be made).
    relaid: bool,
    /// Where its layout root had the origin of the view around it (its
    /// containing block), unrounded, and the ratio frames were rounded to
    /// ([`Core::frame_ratio`]), when its frame and
    /// its subtree's were last emitted, or laid out while it was culled
    /// ([`Core::cull_frames_in`]): while nothing in the subtree is laid
    /// out anew, a move of that origin by whole device pixels leaves every
    /// frame in it as it was ([`Core::frames_stand`]). `None` until
    /// emitted, or once they must be emitted again: when it is hidden, and
    /// when its native view is made ([`Core::mount_state`]).
    emitted: Option<(Origin, taffy::Size<f32>)>,
    /// A view in its subtree is placed in a containing block above it (a
    /// fixed one, or an absolute one in a static parent), so a move of the
    /// subtree can move it in its parent. As of its last frames, made or
    /// culled.
    escapes: bool,
    /// A list cell without an item, until the list places it again: it
    /// still shows its last row, so it is hidden from sight, touches and
    /// assistive technology ([`Core::set_spare`]).
    spare: bool,
    /// An attachment of a text inside a hidden span (`visibility:
    /// "hidden"`): hidden with the span's characters, from sight, touches
    /// and assistive technology ([`Core::hide_attachments`]).
    hidden_in_text: bool,
    /// A list cell the render window left behind as the list scrolled: it
    /// shows a row out of the window where that row was laid out last, so
    /// it is left in sight (it is out of it, and soon reused) but hidden
    /// from assistive technology, which reads the window's rows in their
    /// order ([`Core::set_left_behind`]).
    left_behind: bool,
    /// What the overlays have it listen to ([`overlay::watch`]): touches
    /// for an overlay's `onPressOutside`, the pointer for a hint's.
    overlay_watched: u8,
    /// Detached children wait in [`Self::children`] until compacted in one
    /// pass ([`Core::flush_detached_node`]).
    detached_children: bool,
    /// Upper bound on `index + 1` of any created rank-0 child in
    /// [`Self::children`]: every index `>= created_end` has no created rank-0
    /// child, so tail appends and culling avoid scanning uncreated siblings.
    created_end: u32,
    /// Number of overlay nodes (`Node::is_overlay`) in this node's subtree,
    /// including itself: lets inserts, unlinks, and `display: none` toggles
    /// skip overlay work in O(1) when zero.
    subtree_overlays: u32,
    /// Whether this node itself keeps its native view across scroll culling
    /// (`cull.rs` `node_keeps_view`).
    reclaim_self: bool,
    /// Count of nodes in this subtree (not crossing uncreated overlays) with
    /// [`Self::reclaim_self`] set: lets `reclaimable` reject in O(1).
    unreclaimable_count: u32,
    /// Count of nodes in this subtree visited by `reclaimable` (not crossing
    /// uncreated overlays): lets `RECLAIM_MAX_NODES` be checked in O(1).
    reclaim_nodes: u32,
    /// What few nodes set ([`Rare`]); `None` while all of it is default.
    rare: Option<Box<Rare>>,
}

/// The parts of a [`Node`] that few nodes set, kept apart so that the
/// others take no room for them: a long list holds many thousands of nodes.
struct Rare {
    /// The `style` prop as written, applied over the class styles.
    inline_style: StylePatch,
    /// `verticalAlign`: where it sits in its line as an attachment, or
    /// how far a span's baseline is shifted; most nodes keep the default.
    vertical_align: crate::style::VerticalAlign,
    image: Option<Box<ImageState>>,
    /// Switches, sliders, activity indicators, web views and videos.
    control: Option<Box<NativeProps>>,
    /// A registered native component (`<native>`).
    component: Option<Box<ComponentState>>,
    /// SVG's paint properties as written on the node (inherited by the
    /// canvases inside it); `None` while it sets none.
    paint: Option<Rc<PaintStyle>>,
    animated: Vec<(AnimationProp, crate::animation::NodeId)>,
    /// What a canvas draws.
    drawing: Option<Arc<crate::canvas::Drawing>>,
    /// Reference font size a fitted [`Self::drawing`]'s natural size scales
    /// from ([`Prop::CanvasFontSize`]).
    canvas_font_size: Option<Points>,
    /// A shader's program, uniforms and layer.
    shader: Option<Box<ShaderNode>>,
    /// The `data-*` attributes it shows as a part of a component
    /// (`Prop::ProjectedData`), sorted: its `data-*:` classes read them,
    /// and the `group-data-*:` classes inside it.
    data: Box<[&'static str]>,
    /// The inset padding and margin components set: added to the style's.
    insets: Option<Box<[EdgeInsets; 2]>>,
    /// Its padding's and margin's `env()` terms and the insets they came
    /// to when its style was last applied ([`Core::sync_env`]).
    env: Option<Box<(crate::style::EnvEdges, [EdgeInsets; 2])>>,
    /// In a terminal, its fill as it rests, while an interaction state
    /// (hover, press, focus) styles another: the terminal's layout reads
    /// this one, so a hover's fill never moves what is around it.
    resting_fill: Option<Color>,
    /// CSS's `perspective` its style gives its children.
    child_perspective: Option<Points>,
    /// In a terminal, the sides its layout gives a border Cell (bits: top,
    /// right, bottom, left): the others are mounted without a border, so
    /// the platform draws one exactly where the layout reserved it. `None`
    /// off a terminal: the border as styled.
    cell_border: Option<u8>,
    /// In a terminal, its layout laid it out as its accessibility label in
    /// place of its content (`terminal_layout`'s icon controls): mounted as
    /// [`ViewStyle::shows_label`], so the platform draws the label exactly
    /// where the layout gave it a row ([`ViewStyle::label_arrow_only`]
    /// when it is a popup trigger's arrow alone).
    cell_label: terminal_layout::Labelled,
    /// The multiline input a built-in bar is beside, at its frame and just
    /// above it (a bar of a scroll view draws above all of its children).
    beside: Key,
    /// `position: sticky`: its insets, where it sticks in the viewport of
    /// the scroll view around it ([`Core::update_sticky_views`]).
    sticky: Option<Box<taffy::Rect<taffy::LengthPercentageAuto>>>,
    /// The element its frame follows (`View::follow`, `follow.rs`).
    follow: Option<Box<follow::Following>>,
    /// `objectFit` (and the `object-*` classes): how its image or video
    /// fits its box.
    object_fit: Option<ResizeMode>,
    /// Keyboard ancestry for a portaled view: its logical parent, when the
    /// native parent it is inserted into differs (`sync_key_parents`).
    key_parent: Option<NodeId>,
    /// `copyText`: what a copy of its text gives in its place as an
    /// attachment (or as the content of a render placed there).
    copy_text: Option<Arc<str>>,
    /// It stands clear of the software keyboard: `env(keyboard-inset-height)`
    /// reads 0 in it and in its subtree (`Prop::ClearsKeyboard`).
    clears_keyboard: bool,
    /// Animated values driven by gestures on the view.
    gestures: GestureValues,
    /// The area descendants cover outside the bounds, as last mounted
    /// (`MountItem::Overflow`).
    overflow: Option<Bounds<Points>>,
    /// `android={{ elevation }}`.
    elevation: Points,
    /// Its corners follow its parent's ([`Prop::ParentCorners`]).
    parent_corners: bool,
    /// `ios={{ backdropMaterial }}`.
    backdrop_material: crate::BackdropMaterial,
    /// `macos={{ backdrop }}`.
    macos_backdrop: Option<crate::MacOsBackdrop>,
    /// `windows={{ backdrop }}`.
    windows_backdrop: Option<crate::WindowsBackdrop>,
    /// A text block: its attachments (inline views and images, in text
    /// order) whose native views are inside its own.
    attached: Vec<NodeId>,
    /// Resolved horizontal auto margins `(left, right)` for a text node's
    /// selection hit box ([`ViewProps::selection_margins`]).
    selection_margins: (Points, Points),
    /// Paragraph settings of a text block or input; most leave them all
    /// as they are by default.
    paragraph: Paragraph,
    /// The style JS set, for kinds whose taffy style is derived from it
    /// and views made overlays by `position: fixed`; for a span, which has
    /// no layout node, what a layout node takes when it is a block again.
    base_layout: Option<Box<taffy::Style>>,
    /// Children whose [`Node::stack_rank`] is not `(0, false)` (explicit
    /// `zIndex`, `position: sticky`, or a built-in scroll bar). Usually tiny,
    /// so rank-0 appends stay O(1) even beside ranked siblings.
    ranked_children: Vec<Key>,
    /// Whether [`Self::ranked_children`] is currently in [`Node::children`]
    /// sibling order.
    ranked_ordered: bool,
}

impl Rare {
    /// What a node of `kind` starts with, `None` for most kinds.
    fn of(kind: Kind) -> Option<Box<Self>> {
        let control = match kind {
            Kind::WebView => Some(NativeProps::WebView(Box::default())),
            Kind::Video => Some(NativeProps::Video(Box::<VideoProps>::default())),
            Kind::PluginSurface => Some(NativeProps::PluginSurface(Box::default())),
            _ => None,
        };
        let image = matches!(kind, Kind::Image);
        let shader = matches!(kind, Kind::Shader);
        let component = matches!(kind, Kind::Native | Kind::GpuView);
        (control.is_some() || image || shader || component).then(|| {
            Box::new(Self {
                image: image.then(Box::default),
                component: component.then(Box::default),
                control: control.map(Box::new),
                shader: shader.then(Box::default),
                ..Self::default()
            })
        })
    }
}

impl Default for Rare {
    fn default() -> Self {
        Self {
            inline_style: StylePatch::default(),
            vertical_align: crate::style::VerticalAlign::Baseline,
            image: None,
            component: None,
            control: None,
            animated: Vec::new(),
            data: Box::default(),
            paint: None,
            drawing: None,
            canvas_font_size: None,
            shader: None,
            insets: None,
            env: None,
            resting_fill: None,
            child_perspective: None,
            cell_border: None,
            cell_label: terminal_layout::Labelled::No,
            beside: NO_KEY,
            sticky: None,
            follow: None,
            object_fit: None,
            key_parent: None,
            copy_text: None,
            clears_keyboard: false,
            gestures: GestureValues::default(),
            overflow: None,
            elevation: Points::ZERO,
            parent_corners: false,
            backdrop_material: crate::BackdropMaterial::default(),
            macos_backdrop: None,
            windows_backdrop: None,
            attached: Vec::new(),
            selection_margins: (Points::ZERO, Points::ZERO),
            paragraph: Paragraph::default(),
            base_layout: None,
            ranked_children: Vec::new(),
            ranked_ordered: true,
        }
    }
}

crate::pooled_thread_local! {
    /// What a node without its [`Rare`] parts reads of them.
    static NO_RARE: &'static Rare = Box::leak(Box::default());
}

impl Node {
    /// It is styled with the margin its parent's `space-*` gives it.
    fn spaced(&self) -> bool {
        self.positional.has(Positional::SPACED)
    }

    /// Detached from an `@container` subtree (`Core::detach`).
    fn left_container(&self) -> bool {
        self.positional.has(Positional::LEFT_CONTAINER)
    }

    /// Its rare parts, the defaults while it has set none.
    fn rare(&self) -> &Rare {
        match &self.rare {
            Some(rare) => rare,
            None => NO_RARE.with(|r| *r),
        }
    }

    /// Its rare parts, to change.
    fn rare_mut(&mut self) -> &mut Rare {
        self.rare.get_or_insert_default()
    }

    /// Sets a rare part to `value`, keeping a node that has none without
    /// them while `value` is their default.
    fn set_rare<T: PartialEq>(&mut self, value: T, field: impl Fn(&mut Rare) -> &mut T) {
        if self.rare.is_none() && *field(&mut Rare::default()) == value {
            return;
        }
        *field(self.rare_mut()) = value;
    }
}

impl Node {
    fn is_overlay(&self) -> bool {
        self.kind == Kind::Overlay || self.fixed_view
    }

    fn is_layout_root(&self) -> bool {
        self.kind.is_root() || self.fixed_view || self.decoration
    }

    pub(super) fn has_ranked_children(&self) -> bool {
        self.rare
            .as_deref()
            .is_some_and(|r| !r.ranked_children.is_empty())
    }

    pub(super) fn ranked_children(&self) -> &[Key] {
        self.rare
            .as_deref()
            .map_or(&[], |r| r.ranked_children.as_slice())
    }

    pub(super) fn ranked_ordered(&self) -> bool {
        self.rare.as_deref().is_none_or(|r| r.ranked_ordered)
    }

    /// Its `scrollbar`, for a view that may show a built-in bar.
    fn scrollbar_setting(&self) -> Option<&crate::ScrollbarSetting> {
        match (&self.scroll, &self.input) {
            (Some(scroll), _) => Some(&scroll.scrollbar),
            (None, Some(input)) => Some(&input.scrollbar),
            _ => None,
        }
    }

    /// Its built-in bar.
    fn bar(&self) -> Option<&Bar> {
        match (&self.scroll, &self.input) {
            (Some(scroll), _) => scroll.bar.as_ref(),
            (None, Some(input)) => input.bar.as_ref(),
            _ => None,
        }
    }

    /// Where its built-in bar is kept, for a view that may show one.
    fn bar_slot(&mut self) -> Option<&mut Option<Bar>> {
        match (&mut self.scroll, &mut self.input) {
            (Some(scroll), _) => Some(&mut scroll.bar),
            (None, Some(input)) => Some(&mut input.bar),
            _ => None,
        }
    }

    /// The listeners as platforms take them: a `disabled` view takes no
    /// presses (React Native's `Pressable` / touchables), so it shows no
    /// press feedback either, and opens no context menu: a secondary click
    /// on it goes on to the nearest enabled listener around it.
    fn mounted_events(&self) -> EventMask {
        let mut events = self.events;
        if !self.pan_enabled {
            events.set(EventKind::PanStart, false);
            events.set(EventKind::PanEnd, false);
        }
        if self
            .root
            .as_ref()
            .and_then(|r| r.overlay.as_deref())
            .is_some_and(|s| s.closing)
        {
            events.set(EventKind::PressOutside, false);
        }
        // A text that can be cut only hears the pointer.
        if self.overlay_watched & !overlay::watch::CUT != 0 || self.drag_source {
            events.set(EventKind::Touch, true);
        }
        if self.input.as_ref().is_some_and(|i| i.reports_selection) {
            events.set(EventKind::SelectionChange, true);
        }
        // The core raises a drag's events itself (`drag.rs`).
        for e in drag::DRAG_EVENTS {
            events.set(e, false);
        }
        if self.overlay_watched & overlay::watch::HOST != 0 {
            events.set(EventKind::PressOutside, true);
        }
        if self.states & crate::tailwind::state::DISABLED != 0 {
            for e in DISABLED_OFF {
                events.set(e, false);
            }
        }
        // A disabled view still shows its hint, as the desktops' do.
        if self.overlay_watched & (overlay::watch::HINT | overlay::watch::CUT) != 0 {
            events.set(EventKind::MouseEnter, true);
            events.set(EventKind::MouseLeave, true);
        }
        // A list that follows its end listens to the scroll lifecycle
        // itself (`ListState::scroll_lifecycle`), whether JS subscribed
        // to these events or not.
        if self
            .list
            .as_ref()
            .is_some_and(|l| l.watches_scroll_ownership())
        {
            for event in list::SCROLL_OWNERSHIP_EVENTS {
                events.set(event, true);
            }
        }
        events
    }

    /// Where its native view goes among its siblings': by `zIndex`, then a
    /// sticky view above the others (as above a page's in-flow boxes),
    /// then in order; a built-in scroll bar above all of them (a list's
    /// sticky headers included), as it draws over the viewport.
    fn stack_rank(&self) -> (i32, bool) {
        if self.decoration && self.rare().beside == NO_KEY {
            return (i32::MAX, true);
        }
        (self.z_index, self.rare().sticky.is_some())
    }

    /// The view style as platforms take it: translations by a fraction of
    /// the size resolved with the current frame, a spare list cell hidden.
    fn mounted_view_style(&self) -> Box<ViewStyle> {
        let mut style = Box::new(self.view_style.clone());
        style.elevation = self.rare().elevation;
        style.backdrop_material = self.rare().backdrop_material;
        style.macos_backdrop = self.rare().macos_backdrop;
        style.windows_backdrop = self.rare().windows_backdrop;
        // A list in its parent's viewport is a plain view clipping its
        // cells (a scroll view clips its content).
        if self.list.as_ref().is_some_and(|l| l.parent) {
            style.overflow_hidden = true;
        }
        if self.spare || self.hidden_in_text {
            style.hidden = true;
        }
        // A text without a transition of its own eases the color it
        // inherits with the view that sets it ([`Inherited::color_transition`]).
        if self.kind == Kind::Text && style.transition.is_none() && self.text_style.color.is_none()
        {
            style.transition = self.inherits.color_transition;
        }
        style.shows_label = self.rare().cell_label != terminal_layout::Labelled::No;
        style.label_arrow_only = self.rare().cell_label == terminal_layout::Labelled::Arrow;
        if let Some(sides) = self.rare().cell_border {
            let w = &mut style.borders.widths;
            for (bit, side) in [&mut w.top, &mut w.right, &mut w.bottom, &mut w.left]
                .into_iter()
                .enumerate()
            {
                if sides & (1 << bit) == 0 {
                    *side = Points::ZERO;
                }
            }
        }
        // A canvas whose drawing fills with its background shows it there
        // only (`Painter::fill_background_from_view`).
        if self.kind == Kind::Canvas
            && self
                .rare()
                .drawing
                .as_ref()
                .is_some_and(|d| d.paints_background())
        {
            style.background_color = crate::style::Color::TRANSPARENT;
            style.clear_background_images();
        }
        if style.transform.has_fractions() {
            let size = if self.frame.size.width.is_nan() {
                Size::default()
            } else {
                self.frame.size
            };
            style.transform = style.transform.resolve_fractions(size);
        }
        style
    }

    /// Whether [`Self::mounted_props`] carries overlay-derived fields
    /// (`overlay_anchor`, `beyond_root`, `tab_after`) even when `self.props` is
    /// `None` (`beyond_root` is only ever set alongside `native_anchor`).
    fn has_overlay_props(&self) -> bool {
        self.root
            .as_ref()
            .and_then(|root| root.overlay.as_ref())
            .is_some_and(|overlay| overlay.native_anchor.is_some() || overlay.tab_after.is_some())
    }

    /// The touch, accessibility and test properties as platforms take
    /// them: the `pointer-events-*` classes around it apply unless a prop
    /// says otherwise, a `disabled` view is so for screen readers too (as a
    /// Rust component's `disabled` and React Native's `Pressable`), and
    /// screen readers skip a spare list cell.
    fn mounted_props(&self) -> Box<ViewProps> {
        let mut props = self.props.clone().unwrap_or_default();
        if let Some(overlay) = self.root.as_ref().and_then(|root| root.overlay.as_ref()) {
            props.overlay_anchor = overlay.native_anchor;
            props.beyond_root = overlay.beyond_root;
            props.tab_after = overlay.tab_after;
        }
        props.key_parent = self.rare().key_parent;
        props.selection_margins = self.rare().selection_margins;
        if props.pointer_events == crate::props::PointerEvents::Auto {
            props.pointer_events = self.class_pointer;
        }
        props.disabled = self.states & crate::tailwind::state::DISABLED != 0;
        if props.disabled {
            props.accessibility.state.disabled = true;
        }
        if self.spare || self.hidden_in_text || self.left_behind {
            props.accessibility.hidden = true;
        }
        if let Some(list) = self.list.as_ref().filter(|l| l.parent) {
            props.screen_order = Some(if list.horizontal {
                crate::geometry::Axis::Horizontal
            } else {
                crate::geometry::Axis::Vertical
            });
        }
        props
    }

    /// A node taking `inherited`, the root's ([`Core::base_inherited`]).
    fn new(id: NodeId, kind: Kind, inherited: &Rc<Inherited>) -> Self {
        Self {
            id,
            kind,
            inline: false,
            parent: NO_KEY,
            children: Vec::new(),
            height: 0,
            layout: None,
            view_style: Sparse::default(),
            text_style: Sparse::default(),
            class_names: None,
            classes: None,
            class_props: None,
            states: 0,
            // An input reports its focus from the start (`update_tracking`).
            tracked: if matches!(kind, Kind::Input) {
                crate::tailwind::state::FOCUSED
            } else {
                0
            },
            projected: 0,
            passed_hover: false,
            group_inside: 0,
            group_seen: 0,
            parts: None,
            positional: Positional::NONE,
            inherits: inherited.clone(),
            ch: 0.0,
            reads_ch: false,
            color_used: None,
            color_queued: false,
            position_used: 0,
            wants_fixed: false,
            fixed_view: false,
            decoration: false,
            ring_inside: false,
            class_pointer: crate::props::PointerEvents::Auto,
            pointer_auto_inside: false,
            events: EventMask::default(),
            z_index: 0,
            rtl: false,
            direction: None,
            has_logical: false,
            props: None,
            text: String::new(),
            scroll: matches!(kind, Kind::Scroll | Kind::List).then(Box::default),
            list: matches!(kind, Kind::List).then(|| Box::new(ListState::new())),
            input: matches!(kind, Kind::Input).then(Box::default),
            root: kind.is_root().then(Box::default),
            slot: None,
            pan_enabled: true,
            drag_source: false,
            created: false,
            culled: false,
            placeholder: false,
            row_asked: false,
            frame: Bounds::UNSET,
            overlay_watched: 0,
            detached_children: false,
            created_end: 0,
            subtree_overlays: 0,
            reclaim_self: false,
            unreclaimable_count: 0,
            reclaim_nodes: 1,
            rare: Rare::of(kind),
            dirty: 0,
            queued: false,
            text_queued: false,
            relaid: false,
            emitted: None,
            escapes: false,
            spare: false,
            hidden_in_text: false,
            left_behind: false,
        }
    }
}

/// Taffy context of a text block.
struct TextContext<P> {
    text: Arc<AttributedText>,
    sources: SourceMap,
    source_geometry: Option<SourceGeometry>,
    alignments: crate::AttachmentAlignments,
    /// What the block asks of its engine beyond its characters
    /// ([`crate::TextOptions`]: `textIndent`).
    options: crate::TextOptions,
    /// The UTF-16 offsets of the attachments of [`Self::text`] that are
    /// the horizontal padding of a span ([`span_padding`]), not views.
    spacers: Vec<u32>,
    /// `text.layout_hash()`, computed once per content.
    layout_hash: u64,
    /// Platform typesetting state, created on first use or taken from an
    /// equal text's ([`crate::text::SharedPrepared`]).
    prepared: Option<Rc<P>>,
    /// Natural width of the widest UAX #14 unbreakable segment.
    min_content: Option<Points>,
    /// Where the walk that found [`Self::min_content`] may go on when the
    /// text grows ([`min_content_width`]).
    min_content_walk: Option<Box<MinContentWalk>>,
    /// An input's [`FIELD_SAMPLE`] in its style: what its width comes from
    /// when nothing else gives it one.
    field: Option<Box<TextContext<P>>>,
    /// Last measurement: `(max_width, size)`.
    cache: Option<(Option<f32>, Size<Points>)>,
    /// Last first baseline asked for: `(width, baseline)`
    /// ([`TextEngine::first_baseline`]). Cleared with [`Self::cache`].
    baseline: Option<(f32, Option<Points>)>,
    /// The widths known to break its lines as the last measurement did
    /// ([`TextEngine::breaks_lines_greedily`]).
    same_lines: Option<SameLines>,
    /// Measuring ahead found a line taking another word: a long text finds
    /// one nearly every time, and would be typeset twice per width.
    no_ahead: bool,
    /// The commit of a resize that last found it near the screen
    /// ([`Core::mark_near_screen`]).
    near_screen: u32,
    /// Its size or layout waits for the resize to end.
    held: bool,
    /// [`Self::prepared`] outlives its commit: the text was laid out at
    /// another width, and the burst of width changes that did it has not
    /// ended ([`Core::set_resizing`]).
    kept: bool,
    /// In a scroll view's content far from its viewport, with no view yet
    /// (`cull.rs`): measured by an estimate, not typeset.
    deferred: bool,
    /// Earliest `commit_seq` (`> 0`) in which this text's size, minimum width,
    /// or baseline in layout came from a deferred estimate or omission
    /// (`cull.rs`); `0` when not estimated. Measured for real once its view is
    /// made, and only anchors scroll views when estimated in an earlier commit.
    estimated_at: u64,
    /// Last final layout sent to the platform and the content box it was
    /// made for (where in the view the text goes).
    laid_out: Option<LaidText>,
    /// The content box of its view when [`Core::flush_text`] last placed it:
    /// another one in the same frame (its padding or border changed) places
    /// it again ([`Core::emit_frames_in`]). [`LaidText::content`] is where
    /// its lines went, which can differ (`align-middle`, `text-nowrap`).
    content_box: Bounds<Points>,
    /// The width of the content box its attachments are laid out in (that
    /// of its last final layout, [`Core::fit_attachments`]); `None` until
    /// it has one, when they take their max-content width.
    attachment_width: Option<f32>,
    /// New test metadata must be mounted even when the glyphs are unchanged.
    metadata_changed: bool,
    /// `text-pretty`: a short last line takes words from the lines above
    /// ([`pretty_width`]). Boxed: few texts say it.
    pretty: Option<Box<Pretty<P>>>,
}

/// What `text-pretty` keeps of a text between layouts ([`pretty_width`]).
struct Pretty<P> {
    /// The last width asked for (`NAN` for none) and the width it gave.
    asked: f32,
    gave: Points,
    /// A clamped text prepared without its clamp, made the first time it is
    /// needed and dropped with [`TextContext::prepared`].
    unclamped: Option<P>,
}

impl<P> Pretty<P> {
    fn new() -> Self {
        Self {
            asked: f32::NAN,
            gave: Points::ZERO,
            unclamped: None,
        }
    }

    /// Forgets what it worked out: the text, or how it is typeset, changed.
    fn reset(&mut self) {
        self.asked = f32::NAN;
        self.unclamped = None;
    }
}

/// A text measures `size` at every maximum width from `narrowest` to
/// `widest`: a width that holds its widest line and is not above the one
/// measured breaks the lines at the same places.
#[derive(Clone, Copy)]
struct SameLines {
    narrowest: f32,
    widest: f32,
    size: Size<Points>,
}

/// How far past a growing width a text is measured, so that the next widths
/// of a window's resize need no typesetting ([`measure_text`]).
const SAME_LINES_AHEAD: f32 = 8.0;

/// What the views above a node pass on to it, as CSS inherits: the text
/// color and style, the wrapping and selection classes, the alignment and
/// indent, and the paint properties. A node keeps what it took
/// ([`Node::inherits`]): a change of what a view passes on goes down as far
/// as it changes what the nodes below take, and a node put under another
/// parent compares what it took with what that one passes on
/// ([`Core::inherit`]).
#[derive(Clone, Default, PartialEq)]
struct Inherited {
    /// The text color (`None`: React Native's black), CSS's `currentColor`
    /// unless a node sets its own.
    color: Option<Color>,
    /// The text style.
    style: ResolvedTextStyle,
    /// The wrapping (`whitespace-*`), the selection (`select-*`) and its
    /// highlight, and `text-pretty`, which goes with the wrapping
    /// ([`Core::inherited_text_props`]).
    wrap: Wrap,
    /// The nearest alignment ([`Core::inherited_text_align`]).
    align: Option<(TextAlign, bool)>,
    /// The indent in effect ([`Core::inherited_text_indent`]).
    indent: Option<Points>,
    /// The paint properties ([`Core::resolved_paint`]).
    paint: PaintStyle,
    /// The color transition of the nearest view that sets `color`: a text
    /// without a `transition` of its own eases its inherited color with
    /// it, as CSS's inherited `color` follows its parent's animated value
    /// ([`Node::mounted_view_style`]).
    color_transition: Option<crate::effects::Transition>,
}

/// The part of `style`'s transition that eases colors, which the texts
/// inside take for the color they inherit.
fn color_transition(style: &ViewStyle) -> Option<crate::effects::Transition> {
    use crate::effects::{Transition, TransitionProps};
    let &t = style
        .transitions()
        .find(|t| t.properties.has(TransitionProps::COLORS))?;
    Some(Transition {
        properties: TransitionProps(TransitionProps::COLORS),
        ..t
    })
}

/// Whether lines wrap, whether text is selectable, the selection's
/// highlight, and whether lines wrap `text-pretty`, where a view sets them.
type Wrap = (Option<bool>, Option<bool>, Option<Color>, Option<bool>);

/// `node`'s wrapping and selection ([`Wrap`]) over `inherited`: its classes
/// (and, but in a text or an input, its own selection color, over its
/// classes') where they say.
fn wrap_over(node: &Node, inherited: Wrap) -> Wrap {
    let (mut no_wrap, mut selectable, mut highlight, mut pretty) = (None, None, None, None);
    if !matches!(node.kind, Kind::Text | Kind::Input) {
        highlight = node.rare().paragraph.selection_color;
    }
    if let Some(c) = node.class_props.as_deref() {
        if c.no_wrap.is_some() {
            pretty = Some(c.pretty);
        }
        no_wrap = c.no_wrap;
        selectable = c.selectable;
        highlight = highlight.or(c.selection_color);
    }
    (
        no_wrap.or(inherited.0),
        selectable.or(inherited.1),
        highlight.or(inherited.2),
        if no_wrap.is_some() {
            pretty
        } else {
            inherited.3
        },
    )
}

/// The final text can have fitted font sizes, so retain it with its layout.
struct LaidText {
    content: Bounds<Points>,
    layout: TextLayout,
    text: Arc<AttributedText>,
    /// `(layout_hash, box_size)` when the layout is shareable: put back in
    /// the measure cache when the text changes, as another slot may ask for
    /// it in the same commit.
    shared: Option<(u64, Size<Points>)>,
}

impl<P> TextContext<P> {
    #[cfg(test)]
    fn new(text: Arc<AttributedText>) -> Self {
        Self::new_for(text, false)
    }

    fn new_for(text: Arc<AttributedText>, merge_paint_spans: bool) -> Self {
        Self {
            layout_hash: text.layout_hash_for(merge_paint_spans),
            alignments: Default::default(),
            options: Default::default(),
            spacers: Vec::new(),
            text,
            sources: SourceMap::default(),
            source_geometry: None,
            prepared: None,
            same_lines: None,
            no_ahead: false,
            near_screen: 0,
            held: false,
            kept: false,
            deferred: false,
            estimated_at: 0,
            min_content: None,
            min_content_walk: None,
            field: None,
            cache: None,
            baseline: None,
            laid_out: None,
            content_box: Bounds::default(),
            attachment_width: None,
            metadata_changed: false,
            pretty: None,
        }
    }
    /// A context measuring as this one does, for a copy of its node laid
    /// out at another size (`LayoutTree::copy_subtree`): what it measured
    /// and how it is typeset, none of what was sent for its view.
    fn copy_for_layout(&self) -> Self {
        Self {
            text: self.text.clone(),
            alignments: self.alignments.clone(),
            options: self.options,
            spacers: self.spacers.clone(),
            layout_hash: self.layout_hash,
            prepared: self.prepared.clone(),
            min_content: self.min_content,
            min_content_walk: None,
            field: self.field.as_deref().map(|f| Box::new(f.copy_for_layout())),
            cache: self.cache,
            baseline: self.baseline,
            same_lines: self.same_lines,
            no_ahead: self.no_ahead,
            near_screen: self.near_screen,
            held: false,
            kept: false,
            deferred: self.deferred,
            estimated_at: self.estimated_at,
            laid_out: None,
            sources: Default::default(),
            source_geometry: None,
            content_box: Bounds::default(),
            attachment_width: self.attachment_width,
            metadata_changed: false,
            pretty: self.pretty.as_ref().map(|_| Box::new(Pretty::new())),
        }
    }

    /// Records that this text used a deferred estimate in `commit_seq`,
    /// preserving the earliest commit in which its layout was estimated.
    #[inline]
    pub(super) fn mark_estimated(&mut self, commit_seq: u64) {
        if self.estimated_at == 0 {
            self.estimated_at = commit_seq.max(1);
        }
    }

    /// Remount metadata in the same box, keeping any fitted font sizes.
    fn remount_metadata(
        &mut self,
        content: Bounds<Points>,
    ) -> Option<(Arc<AttributedText>, TextLayout)> {
        if !self.metadata_changed {
            return None;
        }
        let laid = self.laid_out.as_mut().filter(|l| l.content == content)?;
        let text =
            if laid.text.spans == self.text.spans && laid.text.max_lines == self.text.max_lines {
                self.text.clone()
            } else {
                // A fitted text draws its scaled spans: the new metadata goes
                // on them.
                let mut text = (*laid.text).clone();
                text.set_metadata(&self.text);
                Arc::new(text)
            };
        laid.text = text.clone();
        self.metadata_changed = false;
        Some((text, laid.layout.clone()))
    }
}

/// What an input is as wide as when nothing gives it a width, whatever it
/// holds: as CSS's `<input size="20">`, twenty digits.
const FIELD_SAMPLE: &str = "00000000000000000000";

/// Measured leaves: text blocks and images with a known natural size.
enum LeafContext<P> {
    /// Boxed: a text's context is far larger than an image's, and a leaf
    /// slot of every node would carry the difference.
    Text(Box<TextContext<P>>),
    Image(Option<Size<Points>>),
    /// A registered native component's own size, once it reported one.
    Native(Option<Size<Points>>),
}

impl<P> LeafContext<P> {
    /// Whether it measures an image, or a drawing sized as one.
    fn is_image(&self) -> bool {
        matches!(self, LeafContext::Image(_))
    }

    /// A context measuring as this one does, for a copy of its node
    /// ([`TextContext::copy_for_layout`]).
    fn copy_for_layout(&self) -> Self {
        match self {
            LeafContext::Text(t) => LeafContext::Text(Box::new(t.copy_for_layout())),
            LeafContext::Image(size) => LeafContext::Image(*size),
            LeafContext::Native(size) => LeafContext::Native(*size),
        }
    }
}

/// A request for the JS runtime to render list items into cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListBind {
    /// The list.
    pub list: NodeId,
    /// `(slot, item index)` pairs.
    pub binds: Vec<(u32, u32)>,
}

/// Takes list `list`'s binds still queued (`Core::list_binds`, a
/// component's list's that a commit's last round asked for), as its items
/// change: the runtime moves its cells with the items before they could
/// run, so they would show items at indices that are no longer theirs. The
/// list asks for its cells again ([`ListState::unrequest`]). Returns their
/// slots.
fn take_queued_binds(binds: &mut Vec<ListBind>, list: NodeId) -> Vec<u32> {
    let mut slots = Vec::new();
    binds.retain(|b| {
        if b.list != list {
            return true;
        }
        slots.extend(b.binds.iter().map(|&(slot, _)| slot));
        false
    });
    slots
}

/// How deep views nest under the root: an insert that would put a view
/// deeper is refused ([`ApplyError::TooDeep`]). Layout, mounting and the
/// walks of the tree recurse once per level, on the native stack, which
/// neither the node quota nor the interpreter's stack limit bounds: without
/// this a chain of views overflows it and aborts the process. Far deeper
/// than a UI nests, and shallow enough for the engine thread's 8 MiB stack
/// in a debug build.
pub const MAX_TREE_DEPTH: usize = 1024;

/// The work a [`Core`] did since it was created ([`Core::work_counts`]):
/// counts that depend on the app and its input alone, not on the machine's
/// speed, so a test can hold them to a number (`nsh/test`'s
/// `App.workCounts()`). Each only grows; a test compares two readings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct WorkCounts {
    /// Ops applied ([`Core::apply`]).
    pub ops: u64,
    /// Commits that changed something ([`Core::commit`] returning a batch).
    pub commits: u64,
    /// Mount items in those commits' batches.
    pub mount_items: u64,
    /// Layouts of a node computed rather than taken from its cache.
    pub layouts: u64,
    /// Texts the text engine measured: a measurement neither the node nor
    /// the measure cache held.
    pub text_measures: u64,
    /// Layouts of a node taken from its cache: [`WorkCounts::layouts`]
    /// are the misses.
    pub layout_cache_hits: u64,
    /// Text measurements the node or the measure cache held:
    /// [`WorkCounts::text_measures`] are the misses.
    pub text_cache_hits: u64,
    /// Class styles taken from the resolved style cache.
    pub style_cache_hits: u64,
    /// Class styles resolved: not in the cache, or decided by more than
    /// its key (an inline style, `group-*`, `data-*`, ...).
    pub style_cache_misses: u64,
    /// List cells handed out to bind (JS's and the components' lists).
    pub list_binds: u64,
    /// Texts the text engine prepared for typesetting, in every place the
    /// core prepares one: in a batch, to measure or lay out, to fit the
    /// font, to sample a line's height, to break lines narrower, and the
    /// empty text of a hidden block. A text showing a string it showed
    /// before in the same box should not add one. A new text is prepared in
    /// the batch even when its content has a layout kept in another box.
    pub text_prepares: u64,
    /// Final layouts of a text taken from the measure cache, where another
    /// slot, or the same one earlier, laid out the same content in the
    /// same box.
    pub text_layout_shared: u64,
}

impl WorkCounts {
    /// The work done since `earlier`, an earlier reading of the same core.
    pub fn since(self, earlier: WorkCounts) -> WorkCounts {
        WorkCounts {
            ops: self.ops.saturating_sub(earlier.ops),
            commits: self.commits.saturating_sub(earlier.commits),
            mount_items: self.mount_items.saturating_sub(earlier.mount_items),
            layouts: self.layouts.saturating_sub(earlier.layouts),
            text_measures: self.text_measures.saturating_sub(earlier.text_measures),
            layout_cache_hits: self
                .layout_cache_hits
                .saturating_sub(earlier.layout_cache_hits),
            text_cache_hits: self.text_cache_hits.saturating_sub(earlier.text_cache_hits),
            style_cache_hits: self
                .style_cache_hits
                .saturating_sub(earlier.style_cache_hits),
            style_cache_misses: self
                .style_cache_misses
                .saturating_sub(earlier.style_cache_misses),
            list_binds: self.list_binds.saturating_sub(earlier.list_binds),
            text_prepares: self.text_prepares.saturating_sub(earlier.text_prepares),
            text_layout_shared: self
                .text_layout_shared
                .saturating_sub(earlier.text_layout_shared),
        }
    }
}

impl std::ops::AddAssign for WorkCounts {
    fn add_assign(&mut self, other: Self) {
        self.ops += other.ops;
        self.commits += other.commits;
        self.mount_items += other.mount_items;
        self.layouts += other.layouts;
        self.text_measures += other.text_measures;
        self.layout_cache_hits += other.layout_cache_hits;
        self.text_cache_hits += other.text_cache_hits;
        self.style_cache_hits += other.style_cache_hits;
        self.style_cache_misses += other.style_cache_misses;
        self.list_binds += other.list_binds;
        self.text_prepares += other.text_prepares;
        self.text_layout_shared += other.text_layout_shared;
    }
}

/// An op referenced a node in an impossible way. This is a renderer bug;
/// the op is skipped and the tree stays consistent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyError {
    /// The id is unknown (never created or already released).
    UnknownNode(NodeId),
    /// The id is already in use.
    DuplicateNode(NodeId),
    /// The child is not a child of the given parent.
    NotAChild(NodeId),
    /// The `before` sibling is not a child of the given parent.
    BadAnchor(NodeId),
    /// The insert would create a cycle.
    Cycle(NodeId),
    /// Creating the node would exceed the node quota ([`Core::set_max_nodes`]).
    TooManyNodes(usize),
    /// The insert would nest views deeper than the depth quota
    /// ([`MAX_TREE_DEPTH`]).
    TooDeep(usize),
    /// A new id far beyond the ids in use (ids index a table, so they must
    /// stay dense).
    IdOutOfRange(NodeId),
}

impl ApplyError {
    /// The app went over a quota or sent what no runtime sends: it should
    /// be stopped rather than continue.
    pub fn is_fatal(&self) -> bool {
        matches!(
            self,
            ApplyError::TooManyNodes(_) | ApplyError::TooDeep(_) | ApplyError::IdOutOfRange(_)
        )
    }
}

/// What [`Core::retag`] knows of the mount items of a round of renders,
/// which only grows at its end until the round is over.
#[derive(Default)]
struct Retags {
    /// The views whose `Create` is among the items looked at.
    made: rustc_hash::FxHashSet<NodeId>,
    /// The items looked at.
    seen: usize,
    /// The views that took another kind, with the number of items then:
    /// their `Create` and `Insert` before that go.
    retagged: rustc_hash::FxHashMap<NodeId, usize>,
    /// Last `(parent, pos)` looked up during in-place retags: sequential
    /// sibling retags find their index in O(1) without allocating a map.
    last_pos: Option<(Key, usize)>,
    /// Per-parent child -> index map built lazily for large containers when
    /// sequential hints miss; cleared whenever that parent's children change.
    child_pos: rustc_hash::FxHashMap<Key, rustc_hash::FxHashMap<Key, usize>>,
}

impl Retags {
    fn invalidate_parent(&mut self, parent: Key) {
        if self.last_pos.is_some_and(|(p, _)| p == parent) {
            self.last_pos = None;
        }
        if !self.child_pos.is_empty() {
            self.child_pos.remove(&parent);
        }
    }
}

/// A region reorder whose logical and layout child vectors were rebuilt at
/// once. While it is active, the inserts that move its rows still run all
/// of their node-level work but do not move the children in those vectors
/// again one by one.
struct ReorderBatch {
    parent: Key,
    /// Where every child is in the parent's rebuilt logical vector, by key.
    positions: rustc_hash::FxHashMap<Key, usize>,
}

/// A modal that opened with no control in it yet: its key and id, the
/// focus when it opened, and the commits left to wait for its content.
type AwaitingModal = (Key, NodeId, Option<(Key, NodeId)>, u8);

/// The shadow tree of one surface.
///
/// Feed it [`Op`]s with [`Core::apply`], then call [`Core::commit`] once per
/// JS turn to get the [`MountBatch`] for the platform. Lists may then ask
/// the runtime to render more items ([`Core::take_list_binds`]); the engine
/// runs those and commits again within the same frame.
pub struct Core<M: TextEngine> {
    nodes: measure::Nodes,
    /// Node id -> key + 1 (0 = none). Ids are dense, so this is a flat vec.
    slots: crate::id_table::IdTable<Key>,
    /// The extent reached by admitted ids. JS keeps issuing new ids after a page is freed.
    admitted_id_extent: usize,
    /// Raw text runs kept without a node (#1345): a run not in the tree,
    /// or the only child of a text block or span, which shows it. Any
    /// other use makes its node ([`Core::materialize_run`]).
    runs: rustc_hash::FxHashMap<NodeId, Run>,
    /// Text block or span -> the run it holds in [`Core::runs`].
    folded: rustc_hash::FxHashMap<Key, NodeId>,
    layout: LayoutTree<LeafContext<M::Prepared>>,
    /// The platform's text engine, typesetting at the UI scale
    /// ([`Core::set_ui_scale`]).
    text_engine: Rc<crate::text::UiScaled<M>>,
    /// The engine for [`crate::text::TextGeometry`] (`None` for an engine
    /// that is not `'static`).
    geometry_engine: Option<Rc<dyn crate::text::GeometryEngine>>,
    /// Final layouts kept for Rust components' `on_text_layout` until
    /// their `TextLayout` events are dispatched ([`keep_geometry`]).
    geometries: rustc_hash::FxHashMap<NodeId, crate::text::TextGeometry>,
    measure_cache: MeasureCache<M::Prepared>,
    /// Counts the commits of resizes ([`Core::mark_near_screen`]).
    resizing_commit: u32,
    /// The next layout follows a change of the viewport, or the text that
    /// waited through a burst of resizes: scroll views keep their place
    /// through it (`resize_anchor`).
    resize_settling: bool,
    /// Ops applied, commits and their mount items ([`Core::work_counts`]).
    work: WorkCounts,
    /// The time of the commit under way by phase ([`Core::set_phase_timing`]).
    phase_clock: PhaseClock,
    /// Text blocks whose final layout must be (re)made after layout.
    pending_text: Vec<Key>,
    /// Text blocks with non-empty `textSource`, for on-demand reading lookup.
    source_texts: Vec<Key>,
    /// Canonical source metadata of text nodes (sparse side table so `Node` stays within its size budget).
    text_sources: rustc_hash::FxHashMap<Key, Arc<crate::TextSource>>,
    /// Lists carrying `ListSourceRows`, for on-demand provider lookup.
    source_providers: Vec<Key>,
    #[cfg(test)]
    pub(super) source_geometry_walks: usize,
    /// Text blocks with attachments (checked for attachments laid out
    /// again).
    attachment_blocks: Vec<Key>,
    /// Live list nodes.
    lists: Vec<Key>,
    /// The lists in their parent's viewport (`viewport="parent"`), outer
    /// ones first ([`Core::resolve_outer`]).
    parent_lists: Vec<Key>,
    /// Views moved in a tree with such lists: their views are found again.
    outer_moved: bool,
    /// Frames can move after lists ran (followers), and scroll bounds can change without layout.
    outer_geometry_changed: bool,
    /// Such a list changed length: the commit lays the page out again.
    extent_changed: bool,
    /// Scroll views cull their content ([`Core::set_content_culling`]).
    culls_content: bool,
    /// The scroll views with culled views in their content (`cull.rs`).
    culling: Vec<Key>,
    /// One of them scrolled, or culled a view, since they were looked at.
    cull_dirty: bool,
    /// Culled views were made in this round: their styles go out in
    /// another.
    cull_made: bool,
    /// A list gave the views in a cell their frames in this round, after
    /// culling looked at the scroll views among them (`cull.rs`).
    cells_framed: bool,
    /// The walk of [`Core::sync_culled`], kept for its buffer: each view
    /// with where it is in the scroll view's content, how far the
    /// transforms around it may move it, and its active settle candidate (`cull.rs`).
    cull_scratch: Vec<(Key, f32, f32, f32, f32, Option<Key>)>,
    /// Reused buffers for [`Core::reclaim`].
    cull_reclaim_stack: Vec<Key>,
    cull_reclaim_order: Vec<Key>,
    /// The walk of `queue_overlays_in`, kept for its buffer.
    overlay_scratch: Vec<Key>,
    /// Raised by whatever may move a scroll view's content or change which
    /// of its views are made other than [`Core::sync_culled`] itself: an
    /// op, a layout, a frame set, a view made elsewhere. The columns
    /// culling found are kept while it stays (`cull.rs`).
    cull_epoch: u64,
    /// Raised when any node's intrinsic reclaimability changes without a
    /// `cull_epoch` bump (hover/press/focus state or overlay creation).
    reclaim_epoch: u64,
    /// Off-screen unreclaimable containers whose reclaimable descendants have
    /// already been reclaimed under `(cull_settled_epoch, cull_settled_reclaim_epoch,
    /// cull_settled_holders)`: skipped on subsequent scroll frames (`cull.rs`).
    cull_settled: rustc_hash::FxHashSet<Key>,
    cull_settled_epoch: u64,
    cull_settled_reclaim_epoch: u64,
    cull_settled_holders: Vec<Key>,
    /// [`Core::sync_culled`] is making views: those it makes it notes in
    /// its columns itself.
    cull_walking: bool,
    /// The long columns culling found in the scroll views' content, by
    /// parent, invalidated locally when that parent or a direct child changes
    /// (`cull.rs`).
    columns: rustc_hash::FxHashMap<Key, cull::Column>,
    /// Raised when a property affecting [`Core::find_hit_child`] ordering or
    /// hit clipping (`zIndex`, `sticky`, `overflow_hidden`, `fixed_view`)
    /// changes without a [`Core::cull_epoch`] bump.
    hit_epoch: u64,
    /// Cached hit-testing indices for large parents, as of
    /// `(cull_epoch, hit_epoch)` (`measure.rs`).
    hit_columns: std::cell::RefCell<measure::HitColumns>,
    /// How far the animation graph's values may go: how far an animated
    /// transform may move a view culling looks at
    /// (`animation/reach.rs`).
    reach: crate::animation::Reach,
    /// Views out of sight spread over turns (`pace.rs`).
    pace: pace::Pace,
    /// Lists' rows under this turn's layout animation (`list_motion.rs`).
    list_motion: list_motion::ListMotion,
    /// The placeholders of `<Each>` rows ([`Op::Placeholder`]), with their
    /// ids (a key may be another node's by now) and the size each had
    /// before it was last sized (`Core::size_placeholders`).
    placeholders: Vec<(Key, NodeId, Option<taffy::Size<taffy::Dimension>>)>,
    /// Commit sequence in which each live `<Each>` placeholder was created,
    /// for O(1) checks when sizing or replacing placeholders.
    placeholder_born: rustc_hash::FxHashMap<NodeId, u64>,
    /// The placeholders whose rows JS is asked to render next
    /// ([`crate::element::JsEvent::Rows`]).
    asked_rows: Vec<NodeId>,
    /// The placeholders of Rust `each` rows, with what makes their rows
    /// (`ElKind::RowPlaceholder`), and those asked for, made in the next
    /// round of a commit.
    rust_rows: rustc_hash::FxHashMap<NodeId, Rc<dyn Fn()>>,
    rust_asked: Vec<Rc<dyn Fn()>>,
    /// Placeholders were sized again in this round: laid out again
    /// before culling looks at them.
    placeholders_resized: bool,
    /// Attachments resized to their text's new width in this round
    /// ([`Core::fit_attachments`]): their texts are built and laid out
    /// again in another round.
    attachments_resized: bool,
    /// The text blocks whose attachments were fitted to their width in
    /// this commit: once each, as a text sized by its content takes
    /// another width from attachments sized by its width.
    attachments_fitted: Vec<Key>,
    /// The `@container` views, with the content width their descendants'
    /// `@md:` classes were last resolved at (`Core::sync_containers`).
    containers: Vec<classes::Container>,
    /// Detached nodes with `Node::left_container` set, so apps without
    /// containers skip the container check on insert and detach.
    left_containers: usize,
    /// The scroll views such lists asked to scroll in this commit.
    outer_asked: Vec<Key>,
    retracted_list_scroll: bool,
    /// The scroll views pinned to an edge (`edge_pin.rs`).
    edge_pinned: Vec<Key>,
    /// The views whose lists' sticky cells changed in this commit.
    sticky_views: Vec<Key>,
    /// Views with `position: sticky` ([`Core::update_sticky_views`]).
    sticky_nodes: Vec<Key>,
    /// The scroll views their ranges were last sent to.
    sticky_scrollers: Vec<Key>,
    /// What makes the views' bars when the app draws them with the
    /// built-in one ([`Core::set_builtin_scrollbars`]).
    builtin_scrollbars: Option<(crate::element::ScrollbarSource, crate::element::AnyValue)>,
    /// Scroll views and lists whose built-in bar may come or go
    /// ([`Core::sync_scrollbars`]).
    scrollbars_pending: Vec<Key>,
    /// The multiline inputs scroll watches follow, sorted
    /// ([`Core::sync_watched_inputs`]).
    watched_inputs: Vec<NodeId>,
    /// The measure watches as the round looking at them sees them, kept
    /// for the next round (`watch.rs`).
    measure_seen: Vec<watch::SeenMeasure>,
    /// The measure watches whose handlers ran in the last round that
    /// looked at them (`watch.rs`).
    measure_ran: Vec<u32>,
    /// How many times each measure watch's handler ran in this commit, by
    /// watch: a watch that runs again in every round moves what it
    /// measures itself (`watch.rs`).
    measure_runs: Vec<(u32, u32)>,
    /// Canvases fitting a view box into their box
    /// ([`crate::canvas::ViewPaint::Fit`]) to send once this round's
    /// layout gave them their size ([`Core::send_fitted`]).
    fitted_pending: Vec<Key>,
    /// Font-sized canvases ([`Prop::CanvasFontSize`]) whose resolved font
    /// size or enclosing text multiplier may have changed since the last
    /// commit round ([`Core::sync_font_sized_canvases`]).
    font_sized_pending: Vec<Key>,
    /// Live canvases with [`Rare::canvas_font_size`] set.
    font_sized_readers: usize,
    /// Scroll views and lists that show a built-in bar.
    decorated: Vec<Key>,
    /// Sticky views came, went or moved: their ranges are worked out
    /// again.
    sticky_changed: bool,
    /// Views whose frame follows an element's ([`Core::place_followers`]).
    followers: Vec<Key>,
    /// The shared elements released and keyed in this commit (`shared.rs`).
    shared: shared::SharedElements,
    /// Views naming other elements for assistive technologies
    /// ([`Core::sync_relations`]).
    relators: relations::Relators,
    /// What they follow, or frames around them, changed since they were
    /// placed.
    follow_changed: bool,
    /// The warning about `bottom` / `right` sticky insets was logged.
    sticky_warned: bool,
    /// The warning about animated insets of views that are not sticky, or
    /// on the axis their scroll view does not scroll, was logged.
    inset_warned: bool,
    /// The places a string was put in a view, outside a `Text`, already
    /// warned about (debug builds: [`Core::warn_text_outside_text`]).
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    text_outside_warned: rustc_hash::FxHashSet<Box<str>>,
    /// Compiled shaders by the hash of their source, with their errors
    /// (an app setting the same source again compiles it once).
    shaders: rustc_hash::FxHashMap<u64, Result<crate::shader::Shader, crate::shader::ShaderError>>,
    /// Confirmed refusals whose fills (or ancestors) are detached. Renderers
    /// report a revision once, so reinsertion must not rely on another report.
    detached_shader_refusals: Vec<(NodeId, u64)>,
    /// Web views whose URL `webview.hosts` does not grant, set while the
    /// app may add an origin at run time (`webview.runtimeOrigin`): their
    /// `allowOrigin` may come later in the same render, as may the
    /// `url_scheme` that serves a URL of the app's own scheme, so they are
    /// checked when their props go out ([`Self::settle_web_urls`]).
    web_unchecked: rustc_hash::FxHashSet<(Key, NodeId)>,
    /// Shader transitions this commit starts ([`MountItem::ShaderTransition`]),
    /// put first in its batch.
    transition_starts: Vec<MountItem>,
    /// The shader views whose layers read pictures (`sample_content`, ...).
    pictured: rustc_hash::FxHashSet<NodeId>,
    /// The parents views left this commit, while any shader reads
    /// pictures: what is above them changed though their mount items no
    /// longer lead there ([`Core::mark_shader_inputs`]).
    unlinked_from: Vec<NodeId>,
    /// Live screens, modals and header items (non-overlay layout roots).
    roots: Vec<Key>,
    /// Number of live `Kind::Modal` nodes; skips `sync_hidden_modals` when 0.
    modal_count: u32,
    /// A modal or an ancestor of one moved or toggled `display: none`.
    modals_dirty: bool,
    /// Attached input accessories by `nativeID`.
    accessories: rustc_hash::FxHashMap<Box<str>, NodeId>,
    /// Height of the native header bar of screens: normal and large title.
    header_heights: std::cell::Cell<(Points, Points)>,
    /// Measures `header_heights` the first time a layout reads them
    /// ([`Core::__set_header_heights_source`]); taken by that read.
    header_heights_source: std::cell::RefCell<Option<crate::HeaderHeightsSource>>,
    /// Natural sizes of the platform's controls.
    /// The surface's safe-area insets (stacks at the top extend their
    /// headers under the status bar).
    safe_area: EdgeInsets,
    /// Where root views' anchored overlays may go, in each root view's
    /// coordinates, for the roots whose platform shows them beyond the root
    /// view ([`Core::set_overlay_area`], [`Core::set_root_overlay_area`]),
    /// or the room of those whose platform places them itself
    /// ([`Core::set_root_overlay_room`]). A few at most: a linear search.
    overlay_bounds: Vec<(NodeId, overlay::OverlayRoom)>,
    /// The distance overlays without a `margin` of their own keep from the
    /// edges of their room ([`Core::set_snap_to_window_margin`]).
    snap_to_window_margin: Points,
    list_binds: Vec<ListBind>,
    /// The lists keeping items rendered ([`Core::sync_kept`]).
    kept_lists: Vec<Key>,
    /// The nodes of the last [`Core::set_kept`].
    selection_kept: Vec<NodeId>,
    /// [`Core::sync_kept`]'s buffer, reused.
    kept_scratch: Vec<Key>,
    /// The runtime's lists with overscan cells waiting to bind
    /// ([`Core::take_paced_list_binds`]), in the order they asked.
    paced_lists: Vec<NodeId>,
    /// [`Core::take_paced_list_binds`]'s buffer, reused.
    paced_scratch: Vec<(u32, u32)>,
    /// The events for JS, in order (the platform's and the core's events,
    /// Rust components' events, calls' results).
    events: Vec<crate::element::JsEvent>,
    /// Lists whose laid-out content size changed and need an
    /// `onContentSizeChange` check at the end of the commit (reused buffer).
    list_content_changed: Vec<NodeId>,
    /// Inputs whose text or composition changed without triggering a relayout
    /// and need an `onContentSizeChange` check in this commit (reused buffer).
    input_content_changed: Vec<NodeId>,
    /// Cell geometry by recycling slot, reused within one list update.
    cells_scratch: Vec<Option<lists::CellGeometry>>,
    /// The list cells whose content waits for the app's render functions
    /// this round (sorted; [`Core::cells_awaiting_renders`]): not measured.
    awaiting_renders: Vec<Key>,
    root: Key,
    viewport: Size<Points>,
    mount: Vec<MountItem>,
    /// The region reorder being applied, while its child vectors stay in
    /// their rebuilt order ([`ReorderBatch`]).
    reorder_batch: Option<ReorderBatch>,
    track_tree_order: bool,
    tree_order_changed: bool,
    /// Tree order only once a `zIndex` restacks a view
    /// ([`Core::set_tree_order_on_restack`]).
    tree_order_on_restack: bool,
    /// A view got a `zIndex` since tracking began: its native siblings'
    /// order may differ from the tree's from then on.
    z_restacked: bool,
    /// The tree changed: the shown overlays' places in the Tab order are
    /// found again ([`Core::order_overlays_for_tab`]).
    tab_places_stale: bool,
    /// A key listener or capture rule changed, or an overlay moved in:
    /// the shown overlays' `key_parent` overrides are found again
    /// ([`Core::sync_key_parents`]).
    key_ancestry_dirty: bool,
    /// Mount the states nodes show as parts of a control
    /// ([`MountItem::ProjectStates`]).
    mount_projected: bool,
    /// Batches handed out so far: tells this batch's mount indexes from
    /// earlier ones'.
    batches: u64,
    /// Component roots taking their kind in this round of renders
    /// ([`Core::retag`]).
    retags: Option<Box<Retags>>,
    /// Parents with detached children waiting to be compacted in one pass
    /// ([`Core::flush_detached_all`]).
    detached_parents: Vec<Key>,
    /// Imperative calls, run after everything else in the batch.
    commands: Vec<(NodeId, Command)>,
    /// Where the keyboard focus goes back to in this commit, and the popup
    /// it comes back from, unless a `focus()` moves it out of that popup
    /// ([`crate::element::ElementRef::focus_back`]); with the direction
    /// it moves on past it in the Tab order
    /// ([`crate::element::ElementRef::focus_past`]).
    focus_back: Option<(NodeId, Option<NodeId>, Option<bool>)>,
    /// The focus the popups that give it back to these nodes opened
    /// with, when a pointer opened them
    /// ([`crate::element::ElementRef::focus_back_origin`]): one per
    /// trigger, its latest opening.
    focus_origins: Vec<(NodeId, Option<(Key, NodeId)>)>,
    /// The app takes hot updates: its inputs report their selections
    /// (`hot_focus.rs`).
    hot_updates: bool,
    /// The input that had the focus as this turn's hot update started, until
    /// the one made in its place takes it (`hot_focus.rs`).
    hot_focus: Option<Box<hot_focus::HotFocus>>,
    /// The trigger a popup a pointer opened gave the focus back to, off
    /// macOS and iOS, until the focus is reported: the pointer's focus,
    /// however the popup closed (`focus_by_pointer`).
    pointer_focus_back: Option<NodeId>,
    /// Animates the layout changes of the next commit.
    layout_animation: Option<LayoutAnimation>,
    /// Nodes whose change animates the frames it moves in the next commit,
    /// or their own frame alone when true (`layout_scope.rs`).
    scoped_layout: Vec<(NodeId, crate::LayoutTransition, bool)>,
    /// Nodes that changed size while `scoped_layout` waits.
    resized: Vec<Key>,
    /// Nodes that lost a child while `scoped_layout` waits.
    restructured: Vec<Key>,
    /// The nodes whose padding or margin uses `env()` (`Node::env`).
    env_styled: rustc_hash::FxHashSet<NodeId>,
    /// The nodes whose corners follow their parent's (`Node::parent_corners`).
    parent_cornered: rustc_hash::FxHashSet<NodeId>,
    /// Scratch of [`Core::sync_env`].
    env_scratch: Vec<NodeId>,
    /// The keyboard's height changed since the last commit: what that
    /// commit moves (an `env()` term, or a style that reads the keyboard's
    /// height) moves with the keyboard.
    keyboard_moved: bool,
    /// The screens and modals with a `statusBar`, in the order they got
    /// it: few, so attaching and detaching only flag them for the commit.
    status_bar_nodes: Vec<Key>,
    /// The tree changed with `status_bar_nodes` in it: the commit checks
    /// which are in the tree.
    status_bars_moved: bool,
    /// The pages with a `supportedOrientations` (their
    /// [`crate::ModalConfig::PORTRAIT`] bits), in the order they got it.
    orientation_pages: Vec<(Key, u8)>,
    /// What [`Command::Orientations`] last said (0: the app's own).
    orientations_shown: u8,
    /// Nodes whose classes say `pointer-events-none`: without any, moving
    /// nodes skips what CSS's inherited `pointer-events` needs.
    pointer_none_classes: u32,
    /// The tops of the `pointer-events-*` regions that views joined or
    /// left, or whose classes changed, since the last round: worked out
    /// once each, before the round's mount items
    /// ([`Self::flush_pointer_events`]). Worked out on every move, a
    /// region's whole subtree was walked for each view inserted in it (an
    /// editor's highlighted rows: 1600 spans, 2500 views, 10 ms a commit).
    pointer_pending: Vec<Key>,
    /// Parents whose children's hit areas changed outside the frame walk.
    /// Lowest subtree height first, with the id to detect a reused slot.
    pending_overflow: BinaryHeap<Reverse<(u32, Key, NodeId)>>,
    /// The view with the keyboard focus, by key and id (keys are reused),
    /// as the platform reports it (`classes::focus_reported`).
    focus: Option<(Key, NodeId)>,
    /// The focus and the views around it, innermost first: the views in
    /// `focus-within` (`classes::update_focus_within`).
    focus_chain: Vec<(Key, NodeId)>,
    /// The chain before, reused.
    focus_scratch: Vec<(Key, NodeId)>,
    /// The focus was reported or a view of its chain moved since the
    /// chain was last worked out: the next commit round does it once,
    /// whatever order the reports came in.
    focus_moved: bool,
    /// A view reported losing the focus and none took it since: the chain
    /// waits for the next display frame before it lets go, so a move
    /// that comes as a blur then a focus in two messages, with a commit
    /// between them, is one change of `focus-within`, not a leave and a
    /// new enter.
    blur_held: bool,
    /// A view was disabled, or the focus or a view around it moved, since
    /// the last commit round: the focus may be on a disabled input
    /// (`focus::blur_disabled_input`).
    disabled_focus: bool,
    /// The view the core blurred as it left the window, until it takes the
    /// focus again (`classes::blur_detached_focus`).
    blur_told: Option<NodeId>,
    /// The chain changed since the focus watches last looked
    /// (`ElementRef::on_focus_in`).
    focus_within_changed: bool,
    /// What the user last gave the surface input with, as the platform
    /// reports it (`classes::set_input_modality`); `None` before any.
    modality: Option<crate::platform::InputModality>,
    /// The focus shows (`focus-visible:`), decided when it was reported
    /// (`classes::focus_shows`) and again when a key is typed.
    focus_visible: bool,
    /// The keyboard moved the focus, on a platform whose tooltips follow
    /// it (`classes::focus_shows_hints`), decided when it was reported
    /// and kept until it moves again, whatever is typed meanwhile: only
    /// such a focus shows the hint of the anchor it comes to
    /// (`overlay::focus_hints`).
    focus_by_keyboard: bool,
    /// A pointer moved the focus where it is (a press, a popup a press
    /// used giving it back), decided when it was reported and kept until
    /// it moves again: the keymap's `Keymap::pointer_focus`.
    focus_by_pointer: bool,
    /// The keymap the app mounted last, while one of its bindings asks
    /// how the focus came ([`crate::keymap::Keymap::takes_over_pointer_focus`]),
    /// and the `focus_by_pointer` it was mounted with: mounted again as
    /// that changes.
    pointer_keymap: Option<(Arc<crate::keymap::Keymap>, bool)>,
    /// A shown modal closed; focus reports restore context until the next
    /// user action, rather than requesting another hint.
    restoring_modal_focus: bool,
    /// Modals made in this commit: each gives the keyboard focus to its
    /// first control as it opens (`focus_opened_modals`).
    modals_opened: Vec<(Key, NodeId)>,
    /// Modals that opened with no control in them yet, with the focus
    /// then and the commits left to wait: content a TSX app passes a
    /// component (its JSX children) comes in a later commit than the
    /// modal the component made, as a sheet's panel content does (#6398).
    modals_awaiting_content: Vec<AwaitingModal>,
    /// The control an opening dialog gave the focus to, until the focus
    /// is reported there or the user acts: that focus shows no hint, as
    /// a desktop dialog's first control shows no tooltip when it opens,
    /// so the first Escape closes the dialog (`classes::focus_reported`).
    modal_focus_given: Option<NodeId>,
    /// The view in the `FOCUS_VISIBLE` state, by key and id
    /// (`classes::update_focus_visible`).
    focus_visible_on: Option<(Key, NodeId)>,
    /// `focus_visible` changed with the focus staying where it is: the
    /// next commit round moves the state.
    focus_visible_moved: bool,
    /// The parts projected focused (`project_focused`: a tree's or a
    /// list's cursor), by key and id: they show `focus-visible:` while the
    /// focus does, restyled when it starts or stops showing
    /// (`classes::styled_states`).
    projected_focus: Vec<(Key, NodeId)>,
    /// Short completed presses whose `PRESSED` state is held until a
    /// deadline so same-turn tap-to-click gestures still render `:active`.
    pressed_impulses: Vec<(Key, NodeId, crate::time::Instant)>,
    /// The views a pointer passed on into an element is over
    /// (`ElementRef::hover_at`), by element, innermost first.
    passed_hovers: rustc_hash::FxHashMap<NodeId, Vec<NodeId>>,
    /// Nodes whose `position: fixed` changed: made overlays (or views again)
    /// as the commit starts ([`Core::sync_fixed`]).
    fixed_changed: Vec<(Key, NodeId)>,
    /// The advance of each font's `0` (CSS's `ch`), by family, size,
    /// weight, italic and OpenType features.
    zero_advances: rustc_hash::FxHashMap<ZeroAdvanceKey, f32>,
    /// Font files registered while the WOFF decoder loads
    /// ([`crate::text::woff`]), in order, each with the answer of the
    /// `register_font` that waits for it: registered once it is there.
    waiting_fonts: Vec<WaitingFont>,
    /// Nodes with lengths in `ch` styled since the last commit, perhaps
    /// before the views around them (and their fonts) were in place
    /// ([`Core::sync_ch`]).
    ch_styled: Vec<(Key, NodeId)>,
    /// Nodes reading font-relative lengths, so ordinary inserts do no extra walk.
    ch_readers: usize,
    /// Nodes whose inherited text color changed since they were styled
    /// with it (`currentColor`; [`Core::sync_colors`]).
    color_changed: Vec<(Key, NodeId)>,
    /// The user's preferred text size (1.0 is the default).
    font_scale: f32,
    /// The user's preferred text weight offset (-200..=200; 0 is the default).
    font_weight_offset: i16,
    /// How much larger than the platform's points the surface is drawn
    /// ([`Core::set_ui_scale`]; 1.0 is the default).
    ui_scale: f32,
    /// The animated lengths bound at the UI scale.
    ui_scaled: ui_scale::UiScaleState,
    /// The font text is drawn with unless it sets its own: the tokens'
    /// `font-sans` (`None`: the system's), as a page's is Tailwind's
    /// `--font-sans`.
    default_font: Option<crate::style::FontFamily>,
    /// What the root takes: the default text style.
    base_inherited: Rc<Inherited>,
    /// The last view setting something of what its children inherit that a
    /// node was put under, what it took then, and what it passes on: the
    /// nodes put under it next share it (a list's rows, added or moved one
    /// by one), as a browser shares the style of siblings styled alike, so
    /// they compare by pointer ([`Core::take_from`]).
    shared_passes: Option<(Key, Rc<Inherited>, Rc<Inherited>)>,
    /// The nodes [`Core::inherit`] has yet to pass a change on to, kept
    /// between calls for its capacity.
    inheriting: Vec<(Key, Rc<Inherited>)>,
    queue: Vec<Key>,
    /// Texts changed in this flush whose boxes may resize, with the width
    /// each was last measured in (`Core::remeasure_changed_texts`).
    remeasure: Vec<(LayoutId, Option<Option<f32>>)>,
    /// Parents whose children moved, each once: their children's positions
    /// are looked at before the next flush (`classes.rs` `flush_positions`),
    /// once however many joined or left.
    position_parents: Vec<Key>,
    /// Settled sibling counts per positional parent for O(1) tail-append updates.
    positional_parents: rustc_hash::FxHashMap<Key, classes::PositionalParent>,
    /// Children whose `space-*` margin may have changed since the last
    /// [`Core::flush_positions`]: `(key, id, was_spaced_before_insert)`.
    spacing_moved: Vec<(Key, NodeId, bool)>,
    /// Views whose `onContextMenu` yields to one around them
    /// ([`Prop::ContextMenuFallback`]).
    context_menu_fallbacks: rustc_hash::FxHashSet<NodeId>,
    needs_layout: bool,
    /// Parsed classes and the theme.
    tailwind: Tailwind,
    /// Resolved class styles shared by the nodes whose classes resolve alike
    /// (the same `ClassList` under the same inputs it reads,
    /// `classes::ResolvedKey`).
    resolved_styles:
        rustc_hash::FxHashMap<classes::ResolvedKey, std::rc::Rc<classes::ResolvedClassStyle>>,
    /// Set while a binding's new style is applied (`Patch::Style`): its
    /// values change with every write (a position each frame), so they are
    /// resolved without entering [`Self::resolved_styles`] or the lowered
    /// style cache, which they would only churn.
    restyling_bound: bool,
    /// Tests resolve every class style afresh, to compare with the cache.
    #[cfg(test)]
    resolve_uncached: bool,
    /// What class variants read from the environment (`dark` as shown:
    /// [`Core::set_appearance`]).
    class_env: ClassEnvironment,
    window_class_readers: std::collections::BTreeSet<Key>,
    /// The appearance the app asked for.
    appearance: crate::platform::Appearance,
    /// The platform reports dark appearance.
    system_dark: bool,
    /// [`Core::set_max_nodes`].
    max_nodes: usize,
    /// Raw text runs may go without nodes ([`Core::runs`]).
    fold_runs: bool,
    /// What the app may reach ([`Core::set_access`]).
    access: Arc<crate::access::Access>,
    /// What media sources starting with `//` resolve against
    /// ([`Core::set_base_url`]).
    base_url: Option<Arc<str>>,
    /// The roots local media files are read under
    /// ([`Core::set_media_files`]).
    media_files: Arc<crate::access::MediaFiles>,
    /// What the check answered for the network images canvases draw, by
    /// source: a canvas checks its images on every draw. Only answers that
    /// depend on nothing but the grant and the base, which clear it when
    /// they change; local files are resolved on every draw.
    canvas_images: rustc_hash::FxHashMap<Arc<str>, Option<Arc<str>>>,
    /// Denials already logged (each once).
    denied: rustc_hash::FxHashSet<String>,
    /// The windows' attribute records, by root node (the main window's is
    /// the root's): what was sent the platform and what was set since.
    windows: rustc_hash::FxHashMap<NodeId, crate::desktop::window::WindowRecord>,
    /// Live non-root nodes with `parent == NO_KEY` (detached or never linked).
    unparented_nodes: usize,
    /// Monotonic counter incremented when a commit leaves newly unparented nodes.
    unparented_seq: u64,
    /// Nodes that entered `parent == NO_KEY` since the last commit settlement.
    newly_unparented: Vec<(Key, NodeId)>,
    /// The windows of the app's own, by the app's id: their root nodes,
    /// and whether their placement is kept.
    window_ids: rustc_hash::FxHashMap<String, (NodeId, bool)>,
    /// Explicit quit mode set by the app (`nsh.json` `application.quitMode`,
    /// `Application.setQuitMode`, [`Core::set_quit_mode`]); `None` until
    /// the app chooses one.
    quit_mode: Option<crate::desktop::QuitMode>,
    /// Fallback quit mode when the app has not set one:
    /// [`crate::desktop::QuitMode::Explicit`] in a bare core,
    /// [`crate::desktop::QuitMode::Platform`] in an engine host.
    default_quit_mode: crate::desktop::QuitMode,
    /// nsh.json's `"window"` launch defaults ([`Core::set_main_window`]):
    /// the first app window inherits them, since the host has no visible
    /// window of its own.
    main_window_options: Option<crate::desktop::MainWindowOptions>,
    /// The launch defaults were given to the first window that opened this
    /// run: a later window after every window closed is not the first.
    launch_defaults_applied: bool,
    /// The open window that has the launch defaults: one replacing it under
    /// the same id within a commit gets them too. `None` once it closed.
    launch_window: Option<NodeId>,
    /// Content size override for the first `WindowKind::Normal` app window
    /// opened this run ([`Core::__set_first_window_size`]): set by
    /// `nsh test --target` when `open(entry, { width, height })` gave both
    /// sides, overriding `<Window defaultSize>` and `nsh.json`'s
    /// `window.defaultSize` unless the window restores kept bounds.
    first_window_size: Option<Size<Points>>,
    /// The main window's placement is kept (nsh.json `window.restoreBounds`,
    /// [`Core::set_main_window`]).
    keep_main_placement: bool,
    /// The main window has been on screen, or it opens shown: its reports
    /// are where the user left it ([`Core::keep_window_placement`]).
    main_shown: bool,
    /// Serves the app's clipboard calls in place of the platform
    /// ([`Core::set_clipboard`]).
    clipboard: Option<Arc<dyn crate::clipboard::ClipboardBackend>>,
    /// Answers the app's picks in place of the platform's picker
    /// ([`Core::set_picker`]).
    picker: Option<Arc<dyn crate::picker::PickerBackend>>,
    /// Opens and applies the app's windows of its own in place of the
    /// platform ([`Core::set_window_backend`]).
    window_backend: Option<Arc<dyn crate::desktop::WindowBackend>>,
    /// Plays the app's sound in place of the platform ([`Core::set_audio`]).
    audio: Option<Arc<dyn crate::audio::AudioBackend>>,
    /// The app's login item ([`Core::set_login_item`]); without one the app
    /// has none.
    login_item: Option<crate::desktop::LoginItems>,
    /// Rust components and what they rendered.
    components: components::Components,
    /// Overlay nodes, those shown in the order they were shown (the last
    /// on top).
    overlays: Vec<Key>,
    /// What the shown overlays listen to.
    overlay_state: overlay::Overlays,
    /// Drag sources, drop destinations and the drag going on (`drag.rs`).
    drag: drag::DragState,
    /// The files of the videos given a `blob:` URL or a `data:` URI.
    #[cfg(not(target_arch = "wasm32"))]
    videos: video_source::Videos,
    /// The `AudioPlayer`s given a `blob:` URL or a `data:` URI.
    #[cfg(not(target_arch = "wasm32"))]
    audio_players: audio_source::Players,
    /// Where both write their files, made at the first write.
    #[cfg(not(target_arch = "wasm32"))]
    temp_session: Option<std::sync::Arc<temp_media::Session>>,
}

impl<M: TextEngine + 'static> Core<M> {
    /// Creates a core whose root view (id [`ROOT_ID`]) fills `viewport`.
    pub fn new(text_engine: M, viewport: Size<Points>) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        temp_media::sweep_at_start();
        let mut core = Self::with_engine(text_engine, viewport);
        core.geometry_engine = Some(core.text_engine.clone());
        // Components that run once measure text with it.
        let engine = core.text_engine.clone();
        core.components
            .runtime
            .set_measure(Rc::new(move |font, text| {
                crate::canvas::line_metrics(&*engine, font, text)
            }));
        core
    }
}
