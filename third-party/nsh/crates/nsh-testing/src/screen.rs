//! A model of the native views a headless app builds, from its mount
//! batches: their tree, what they show, which events they report, what
//! inputs hold and where scroll views are. It answers the selectors of the
//! steps ([`Selector`]) as a user's eyes would: the top screen of a stack
//! and the top modal first.

// What only the headless driver uses (it does not run in WebAssembly).
#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use nsh_core::{
    AccessibilityRole, AccessibilityState, AlertDialogRequest, Bounds, Command, EdgeInsets,
    EventKind, EventMask, GestureValues, InputConfig, KeyCapture, ModalConfig, ModalPresentation,
    MountBatch, MountItem, NodeId, PanActivation, Point, PointerEvents, Points, SheetDetent, Size,
    StickyCell, ViewKind,
    element::{ClipboardItem, PropEnum},
    input::{HitArea, hit_area},
    keymap::Keystroke,
};

use crate::selector::{Matcher, Selector, TextMatch};

/// The surface's root view: every app view hangs below it.
const ROOT: NodeId = 1;

/// The UTF-16 offset of byte `at` of `text`.
fn utf16_at(text: &str, at: usize) -> u32 {
    text[..at].encode_utf16().count() as u32
}

/// Where `want` reads in `text`, as the UTF-16 offset of each match.
fn char_starts(text: &str, want: &TextMatch) -> Vec<u32> {
    let ranges: Vec<usize> = match want {
        TextMatch::Exact(want) if want.is_empty() => Vec::new(),
        TextMatch::Exact(want) => text
            .match_indices(want.as_str())
            .map(|(at, _)| at)
            .collect(),
        TextMatch::Regex(re) => re
            .find_iter(text)
            .filter(|m| !m.is_empty())
            .map(|m| m.start())
            .collect(),
    };
    ranges.into_iter().map(|at| utf16_at(text, at)).collect()
}

/// The ids the model gives the views it makes itself (a canvas's nodes,
/// [`nsh_core::canvas::CanvasNode`]; a system bar's titles), counting down
/// from the top of the id space, where the core and JS never reach.
const FIRST_CANVAS_NODE: NodeId = NodeId::MAX;

/// Whether view `v` shows a text `want` matches: its own, or an input's
/// (what it holds, or while empty its placeholder). An input whose text
/// color is transparent shows none of what it holds: a component's
/// invisible keyboard input (a `RichEditor`'s, an `OtpInput`'s) holds the
/// keyboard's recent text while the component draws its content itself.
fn shows_text(v: &View, want: &TextMatch) -> bool {
    v.text.as_deref().is_some_and(|t| want.matches(t))
        || v.span.as_ref().is_some_and(|s| want.matches(&s.text))
        || v.input.as_ref().is_some_and(|i| {
            (!i.config.style.color.is_transparent() && want.matches(&i.text))
                || (i.text.is_empty() && want.matches(&i.config.placeholder))
        })
}

/// A dialog presented as an iOS sheet with detents: what the platform
/// shows of it.
#[derive(Debug, Clone, PartialEq)]
struct SheetState {
    /// `detents`.
    detents: Vec<SheetDetent>,
    /// The detent it rests at; `None` for the smallest.
    resting: Option<SheetDetent>,
    /// The app's `detent` it was last given, which moves it when it
    /// changes.
    app: Option<SheetDetent>,
    /// `grabber`.
    grabber: bool,
}

impl SheetState {
    /// What a sheet that was `old` shows once given `config`, as iOS
    /// applies it: it opens at `detent`, else `defaultDetent`, else the
    /// smallest; later the app's `detent` moves it when it changes, and a
    /// detent no longer among `detents` leaves it at the smallest. `None`
    /// for a dialog that is no sheet or has no detents.
    fn configured(old: Option<Self>, config: &ModalConfig) -> Option<Self> {
        if config.presentation == ModalPresentation::FullScreen || config.detents.is_empty() {
            return None;
        }
        let resting = match &old {
            None => config.detent.or(config.default_detent),
            Some(old) if old.app != config.detent && config.detent.is_some() => config.detent,
            Some(old) => old.resting,
        };
        Some(Self {
            resting: resting.filter(|d| config.detents.contains(d)),
            detents: config.detents.clone(),
            app: config.detent,
            grabber: config.grabber,
        })
    }

    /// The detent it rests at, on a screen `screen` tall.
    fn resting(&self, screen: Points) -> Option<SheetDetent> {
        self.resting.or_else(|| {
            let height = |d: &SheetDetent| match *d {
                SheetDetent::Medium => screen.0 * 0.5,
                SheetDetent::Large => screen.0,
                SheetDetent::Height(height) => height.0.min(screen.0),
                SheetDetent::Fraction(fraction) => screen.0 * fraction.0.clamp(0.0, 1.0),
            };
            self.detents
                .iter()
                .copied()
                .min_by(|a, b| height(a).total_cmp(&height(b)))
        })
    }
}

/// What a back does ([`Screen::back_target`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Back {
    /// The stack pops this screen.
    Pop(NodeId),
    /// This screen prevents going back: it is asked.
    Ask(NodeId),
    /// The modal asks to close, and closes when the user may close it.
    Close {
        modal: NodeId,
        close_on_escape: bool,
    },
    /// Nothing to go back from.
    Nothing,
}

/// Who hears a right click on macOS, Windows and Linux
/// ([`Screen::right_click_target`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RightClick {
    /// The view listening to `onContextMenu` nearest the one clicked.
    Listener(NodeId),
    /// The root of the window clicked in, outside the overlays watching
    /// presses shown there: the click only closes them
    /// ([`nsh_core::input::ContextMenuTarget::Dismiss`]).
    Dismiss(NodeId),
}

/// The native views as the mount items built them: their tree, what they
/// show (text, test id, accessibility label), the events they report,
/// inputs' text, scroll views' offsets, the screens and modals a back
/// took away, the dialogs shown, the clipboard, and the commands sent
/// (focus, scrolling, ...).
#[derive(Debug, Default)]
pub struct Screen {
    nodes: HashMap<NodeId, View>,
    /// Children of each view, bottom to top.
    children: HashMap<NodeId, Vec<NodeId>>,
    commands: Vec<(NodeId, Command)>,
    /// The input that has the focus.
    focused: Option<NodeId>,
    /// The view that takes presses Tab gave the keyboard focus to (macOS,
    /// the web).
    key_focus: Option<NodeId>,
    /// Inputs configured to take the focus when they mount (`autoFocus`)
    /// that are not in a window yet, in the order they were configured.
    auto_focus: Vec<NodeId>,
    /// Scroll views the core's items moved (`ScrollBy`, `ScrollTo`, a
    /// content's new end), whose offset the engine is told
    /// ([`Screen::take_scrolled`]), as a platform reports it.
    scrolled: Vec<NodeId>,
    /// Screens a back popped natively, until the app removes them.
    popped: HashSet<NodeId>,
    /// Modals a back closed natively, until the app removes them.
    closed: HashSet<NodeId>,
    /// Modals presented since the last call (`onShow`).
    presented: Vec<NodeId>,
    /// The modals in the tree, the last one presented on top
    /// ([`Screen::modals_among`]).
    modal_order: Vec<NodeId>,
    /// The modals that left the tree with a view around them: presented
    /// again when it comes back.
    gone_modals: Vec<NodeId>,
    /// The dialogs shown, in order, and how many were answered.
    dialogs: Vec<AlertDialogRequest>,
    answered: usize,
    /// The dialogs the app closed itself (`DialogCloser::close`), by id.
    closed_dialogs: HashSet<u32>,
    /// The item on the clipboard: its text, and the HTML written with it
    /// (`Clipboard.write`).
    clipboard: Option<ClipboardItem>,
    /// Clipboard reads to answer: the request, and whether it asks only if
    /// the clipboard holds text.
    clipboard_reads: Vec<(u32, bool)>,
    /// The `Image.getSize` / `Image.prefetch` requests to answer.
    image_infos: Vec<u32>,
    /// The source each image view is loading, until a test fails it
    /// ([`Screen::fail_images`]): headless runs load none.
    loading_images: HashMap<NodeId, Arc<str>>,
    /// The picks asked (`Picker.pickImages`), in order, and how many were
    /// answered.
    picks: Vec<(u32, nsh_core::picker::Pick)>,
    picks_answered: usize,
    /// The URLs the app had the system open (`openUrl`), in order.
    opened_urls: Vec<String>,
    /// The `openUrl` requests to answer, with their URLs.
    url_opens: Vec<(u32, String)>,
    /// The screen colors asked for (`pick_screen_color`), to answer.
    screen_colors: Vec<u32>,
    /// The requests on local paths that reached the platform
    /// (`FileDialog`, `open_path`, ...), in order.
    file_requests: Vec<nsh_core::file_dialog::FileRequest>,
    /// Those to answer.
    file_answers: Vec<(u32, nsh_core::file_dialog::FileRequest)>,
    /// What the app asked that only a real platform answers, since the
    /// last call.
    unsupported: Vec<&'static str>,
    /// The window the app asked for a back in (`Command::Back`, what no
    /// listener took), by its root.
    back_asked: Option<NodeId>,
    /// A JS responder holds the touches and keeps native drags from
    /// starting (`SetJsResponder`'s `block`).
    js_block: bool,
    /// The JS responder's grants since a drag looked (`SetJsResponder`'s
    /// `block`, in order).
    js_grants: Vec<bool>,
    /// The app's keyboard shortcuts (`nsh/keymap`, the root's `Keymap`).
    keymap: Option<Arc<nsh_core::keymap::Keymap>>,
    /// The views under the mouse that care (`input::hoverable`), innermost
    /// first.
    hovered: Vec<NodeId>,
    /// Views a removal took out of the hover or the keyboard focus, with
    /// their states since, for the engine ([`Screen::take_restated`]).
    restated: Vec<(NodeId, u16)>,
    /// The context menu the app showed (`Menu.popup`), until it is chosen
    /// from or closed.
    menu: Option<Arc<[nsh_core::desktop::MenuItem]>>,
    /// The edit menu an input opened (`Command::OpenEditMenu`) and what it
    /// offers, until it is chosen from or closed.
    edit_menu: Option<(NodeId, Vec<nsh_core::EditAction>)>,
    /// The application menu the app set (`Menu.setApplicationMenu`), whose
    /// shortcuts the keyboard chooses.
    app_menu: Option<Arc<[nsh_core::desktop::MenuItem]>>,
    /// The window's size, when the driver knows it: what lies outside it
    /// (and no scroll view brings in) is not on screen.
    viewport: Option<Size<Points>>,
    /// The nodes each canvas's drawing has, as views of the model.
    canvas_nodes: HashMap<NodeId, Vec<NodeId>>,
    /// The app's windows of its own, in the order they opened: each one's
    /// root (a modal the platform shows in a window of its own,
    /// `DesktopCommand::OpenWindow`) and the app's id for it.
    windows: Vec<(NodeId, String)>,
    /// Those not on screen (minimized, hidden, closed by a policy of
    /// theirs), as the driver keeps them: their views are not found.
    hidden_windows: HashSet<NodeId>,
    /// The main window is not on screen (hidden at launch, hidden,
    /// minimized): its views are not found, those of the windows of the
    /// app's own are.
    main_hidden: bool,
    /// The id the next view the model makes gets (a canvas node, a system
    /// bar's title).
    next_canvas_node: NodeId,
    /// The bar the platform draws over its stacks' screens (iOS, Android),
    /// whose header items the model places as it does; `None` where NSH
    /// lays a page's header out itself.
    system_bar: Option<SystemBar>,
    /// Whether the platform uses a native navigation bar for `NavPage`
    /// (`Some(true)` on iOS/Android: mounts `left`/`right`/`title` and ignores
    /// `header_view`; `Some(false)` on desktop/web/TUI: mounts `header_view`
    /// and ignores `left`/`right`/`title`; `None`: platform unspecified).
    native_header: Option<bool>,
    /// The header items of each screen, from its options.
    headers: HashMap<NodeId, ScreenHeader>,
    /// Under a system bar: the text the bar shows as each screen's title
    /// (its `title`, without a title item), a view of the model's own.
    system_titles: HashMap<NodeId, NodeId>,
    /// Without a system bar: the `header` item of each screen, from its
    /// options. The platforms show that item alone, so its leading,
    /// trailing and title items are not on screen ([`Screen::unplaced`]).
    drawn_headers: HashMap<NodeId, Option<NodeId>>,
    /// The content size of each window of the app's own, by root: its views
    /// are found within it, as the window clips them.
    window_sizes: std::collections::HashMap<NodeId, Size<Points>>,
}

/// The header bar iOS and Android draw over a stack's screens: they place
/// the header items the core sized in it ([`Screen::set_system_bar`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct SystemBar {
    /// The bar's height, and with a large title's row below it (the
    /// engine's `header_heights`).
    pub(crate) heights: (Points, Points),
    /// Android's toolbar, which starts the title after the leading items;
    /// else iOS's navigation bar, which centers it.
    pub(crate) toolbar: bool,
}

/// The header items of a screen, and what places them under a system bar.
#[derive(Debug, Clone, Copy)]
struct ScreenHeader {
    left: Option<NodeId>,
    right: Option<NodeId>,
    title: Option<NodeId>,
    header_view: Option<NodeId>,
    header_visible: bool,
    /// The header's height, the system UI above the bar included (none
    /// when the header is hidden).
    height: Points,
    large_title: bool,
    back_visible: bool,
    /// How many trailing system buttons (`ios.headerRightItems`) stand at
    /// the bar's end.
    right_items: usize,
    /// How many leading system buttons (`ios.headerLeftItems`) stand at
    /// the bar's start.
    left_items: usize,
}

#[derive(Debug, Default)]
struct View {
    kind: Option<ViewKind>,
    parent: Option<NodeId>,
    events: EventMask,
    test_id: Option<Arc<str>>,
    label: Option<Arc<str>>,
    text: Option<String>,
    frame: Bounds<Points>,
    input: Option<Input>,
    scroll: Option<Scroll>,
    /// A screen that asks before going back (`preventBack`).
    prevent_back: bool,
    /// A modal the user's back closes natively (`ModalConfig::close_on_escape`).
    close_on_escape: bool,
    /// A dialog presented as a sheet with detents, as iOS shows it.
    sheet: Option<SheetState>,
    /// Its `role`.
    role: AccessibilityRole,
    /// It takes no presses (`disabled`, its accessibility state).
    disabled: bool,
    /// `focusable`: `Some(true)` makes it a stop of Tab, `Some(false)` keeps
    /// a pressable out ([`nsh_core::ViewProps::focus_stop`]).
    focusable: Option<bool>,
    /// A shown overlay's place in the Tab order
    /// ([`nsh_core::ViewProps::tab_after`]).
    tab_after: Option<NodeId>,
    /// The keys it captures for itself and what it holds (`capture_keys`):
    /// a press one of them matches is the platform's, so it types nothing
    /// and runs no default.
    key_capture: KeyCapture,
    /// The logical parent of a portaled view for keyboard ancestry
    /// (`ViewProps::key_parent`): its `parent` is the native host the core
    /// inserted it into, which need not be its keyboard ancestor.
    key_parent: Option<NodeId>,
    /// It is selected (`selected`, its accessibility state; a canvas node's
    /// `selected`).
    selected: bool,
    /// Its `accessibilityState`.
    accessibility_state: AccessibilityState,
    /// Hidden from assistive technologies (`accessibilityElementsHidden` / `aria-hidden`).
    accessibility_hidden: bool,
    /// A composite input's document text, distinct from its keyboard sink.
    value_text: Option<Arc<str>>,
    /// Its `accessibilityLevel`.
    level: Option<u32>,
    /// Its `accessibilityDescription`.
    description: Option<Arc<str>>,
    /// The orientation it reports to assistive technologies (a tab list's),
    /// ARIA's `aria-orientation`.
    orientation: Option<nsh_core::geometry::Axis>,
    /// The view its `accessibilityActiveDescendant` names.
    active_descendant: Option<NodeId>,
    /// The live views its `accessibilityControls` names, in declaration order.
    controls: Vec<NodeId>,
    /// The view its `accessibilityDescribedBy` names.
    described_by: Option<NodeId>,
    /// How long a press must last to be a long one (`delayLongPress`), in
    /// milliseconds.
    long_press_delay: Option<f32>,
    /// A selectable view (a `View` with `selectable`): its texts share
    /// one selection.
    selectable_view: bool,
    /// A text that continues the text before it (`continuesText`: a
    /// soft-wrapped line's later parts): a copy joins them with nothing
    /// between.
    continues_text: bool,
    /// Horizontal auto margins expanding a text view's selection hit box
    /// (`ViewProps::selection_margins`).
    selection_margins: (Points, Points),
    /// Every line a selectable view shows (`ViewProps::selection_document`).
    selection_document: Option<nsh_core::selection::SelectionDocument>,
    /// The line of it a text shows (`ViewProps::document_line`).
    document_line: Option<u32>,
    /// The interaction states it tracks (`TrackStates`: pressed, hovered).
    tracked: u16,
    /// The interaction states it is in (of those it tracks).
    states: u16,
    /// The values its drags, pinches and rotations drive natively.
    gestures: GestureValues,
    /// When a drag on it activates its JS responder (`panActivation`).
    pan_activation: Option<PanActivation>,
    /// Neither it nor what it holds shows (`visibility: hidden`).
    hidden: bool,
    /// It clips what it holds to its bounds (`overflow: hidden`).
    clips: bool,
    /// The radii of its corners (top left, top right, bottom right,
    /// bottom left).
    corners: [Points; 4],
    /// `clipPath`: outside it, neither it nor what it holds is hit.
    clip_path: Option<nsh_core::ClipPath>,
    /// Its `transform` and `transformOrigin`: where it is drawn, and so
    /// where a pointer finds it, unlike its frame.
    transform: nsh_core::Transform,
    transform_origin: nsh_core::TransformOrigin,
    /// The entries of its `transform` native animations drive now (by
    /// position), as a platform's view holds them.
    animated_transform: [Option<f32>; nsh_core::MAX_TRANSFORMS],
    /// Its own `opacity`, `None` until its style arrives (fully opaque).
    opacity: Option<f32>,
    /// Its `backgroundColor`, `0xRRGGBBAA`; transparent is `0`.
    background: u32,
    /// Its border widths (top, right, bottom, left).
    border_widths: [Points; 4],
    /// Its border colors, `0xRRGGBBAA` (top, right, bottom, left).
    border_colors: [u32; 4],
    effects: Option<Arc<nsh_core::Effects>>,
    /// A span of a text that takes presses (a nested `<Text onPress>`):
    /// not a view of its own, its parent is the text view showing it, or
    /// the span around it.
    span: Option<Span>,
    /// The spans of a text view's text that take presses.
    spans: Vec<NodeId>,
    /// The text a text view shows, styles included, so a step can read a
    /// span's style.
    attributed: Option<Arc<nsh_core::AttributedText>>,
    /// Where a text view's layout goes inside it (inside padding and
    /// border).
    text_content: Bounds<Points>,
    /// Which touches it and its subtree receive (`pointerEvents`).
    pointer_events: PointerEvents,
    /// How far around its bounds it takes touches (`hitSlop`).
    hit_slop: EdgeInsets,
    /// Its children are read in screen order along this axis (a list in
    /// its parent's viewport, `ViewProps::screen_order`).
    screen_order: Option<nsh_core::geometry::Axis>,
    /// An overlay the platform shows beyond its root view
    /// (`ViewProps::beyond_root`): its window's bounds do not hide it.
    beyond_root: bool,
    /// A node of a canvas's drawing, not a view of its own.
    canvas_node: bool,
    /// The registered native component the view hosts (`native()`).
    native: Option<NativeComponent>,
    /// The commands the view's native component received since it mounted
    /// (`app.nativeCommands`).
    #[cfg(any(test, feature = "js"))]
    native_commands: Vec<NativeCommand>,
}

/// A registered native component a view hosts, as the app last set it
/// ([`Screen::native_component`]).
#[derive(Debug, Clone, PartialEq)]
pub struct NativeComponent {
    /// The name it was registered by (`com.example.map`).
    pub name: Arc<str>,
    /// Its props, by name.
    pub props: BTreeMap<Arc<str>, nsh_core::JsonValue>,
}

/// A command a registered native component was sent (`ref.command`), for
/// `app.nativeCommands`.
#[cfg(any(test, feature = "js"))]
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NativeCommand {
    pub(crate) name: Arc<str>,
    pub(crate) args: nsh_core::JsonValue,
}

/// A view's style as the app set it ([`Screen::view_style`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewStyle {
    /// Its `backgroundColor`, `0xRRGGBBAA`; `None` when transparent.
    pub background_color: Option<u32>,
    /// Its own `opacity`.
    pub opacity: f32,
    /// The opacity it shows with: its own times every view's around it.
    pub effective_opacity: f32,
    /// The radii of its corners: top left, top right, bottom right,
    /// bottom left.
    pub corner_radii: [Points; 4],
    /// Its border widths: top, right, bottom, left.
    pub border_widths: [Points; 4],
    /// Its border colors, `0xRRGGBBAA`: top, right, bottom, left.
    pub border_colors: [u32; 4],
}

/// Where layout placed the view [`Screen::layout`] names, in the root's
/// points (transforms aside, as [`LayoutNode`]).
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ViewLayout {
    /// Its bounds.
    pub bounds: Bounds<Points>,
    /// It or a view around it is hidden (`visibility: hidden`).
    pub hidden: bool,
    /// A view around it that clips (`overflow: hidden`, a scroll view's
    /// viewport) cuts part or all of it.
    pub clipped: bool,
}

/// A view as assistive technologies read it ([`Screen::accessibility`]).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct AccessibilityNode {
    /// Its `role`, `None` for a view without one.
    pub role: Option<AccessibilityRole>,
    /// Its `accessibilityLabel`.
    pub label: Option<String>,
    /// Its accessible name, the one `role:<role>[<name>]` matches: its
    /// `accessibilityLabel`, else the texts inside it joined by spaces;
    /// empty for the root and for a view with neither.
    pub name: String,
    /// It takes no presses.
    pub disabled: bool,
    /// It is selected.
    pub selected: bool,
    /// Its `accessibilityState.checked`.
    pub checked: Option<nsh_core::Checked>,
    /// Its `accessibilityState.expanded`.
    pub expanded: Option<bool>,
    /// Its `accessibilityState.pressed`, for a toggle button; `None` when
    /// it is unset.
    pub pressed: Option<nsh_core::Checked>,
    /// The kind of current item in its set (`accessibilityState.current`).
    pub current: Option<nsh_core::AccessibilityCurrent>,
    /// Its `accessibilityState.busy`: it is loading.
    pub busy: bool,
    /// Its `accessibilityValue.text`.
    pub value: Option<String>,
    /// It is a multi-line text field (an input's `multiline`); `false` for
    /// other views.
    pub multiline: bool,
    /// Its `accessibilityLevel`.
    pub level: Option<u32>,
    /// Its `accessibilityDescription`.
    pub description: Option<String>,
    /// The views inside it that have a role or a label, in tree order.
    pub children: Vec<AccessibilityNode>,
}

/// A link of a text view's text ([`nsh_core::TextLink`]): a span that takes
/// presses, or one a hint watches (the pointer only).
#[derive(Debug, Clone)]
struct Span {
    /// The text view showing it.
    view: NodeId,
    /// Its characters.
    text: String,
    /// Where they are in the view's text (UTF-16 units).
    start: u32,
    end: u32,
}

/// Where the views around a view let it show, in the root's points.
#[derive(Debug, Clone, Copy)]
enum Clip {
    /// Anywhere: no view around it clips, or a scroll view brings any part
    /// of its content in.
    All,
    /// Inside these bounds.
    Within(Bounds<Points>),
}

impl Clip {
    fn shows(self, bounds: &Bounds<Points>) -> bool {
        match self {
            Clip::All => true,
            Clip::Within(clip) => clip.intersects(bounds),
        }
    }

    fn within(self, bounds: Bounds<Points>) -> Clip {
        match self {
            Clip::All => Clip::Within(bounds),
            Clip::Within(clip) => Clip::Within(clip.intersect(&bounds)),
        }
    }
}

/// A view on screen as layout placed it ([`Screen::layout_nodes`]): for
/// checks of the layout itself (what overflows, overlaps or is cut). Its
/// boxes are in the root's points and leave transforms aside: a scaled,
/// rotated or translated view is reported at the box layout gave it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct LayoutNode {
    /// The view.
    pub id: NodeId,
    /// Its kind.
    pub kind: ViewKind,
    /// Its `testID`.
    pub test_id: Option<Arc<str>>,
    /// The view it is in ([`ROOT_ID`](nsh_core::ROOT_ID) for one at the
    /// top).
    pub parent: NodeId,
    /// Its bounds in the root's points: moved by the views around it and
    /// the offsets of the scroll views around it; a modal's from the
    /// window's origin.
    pub bounds: Bounds<Points>,
    /// It or a view around it is hidden (`visibility: hidden`).
    pub hidden: bool,
    /// It clips what it holds (`overflow: hidden`).
    pub clips: bool,
    /// The radii of its corners, which a view that clips clips to: top
    /// left, top right, bottom right, bottom left.
    pub corners: [Points; 4],
    /// Its scrolling, for a scroll view.
    pub scroll: Option<LayoutScroll>,
    /// Its text, for a text view.
    pub text: Option<LayoutText>,
}

impl Default for LayoutNode {
    fn default() -> Self {
        LayoutNode {
            id: NodeId::default(),
            kind: ViewKind::View,
            test_id: None,
            parent: NodeId::default(),
            bounds: Bounds::default(),
            hidden: false,
            clips: false,
            corners: [Points::ZERO; 4],
            scroll: None,
            text: None,
        }
    }
}

/// How a scroll view of [`LayoutNode::scroll`] scrolls.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct LayoutScroll {
    /// It scrolls horizontally (else vertically).
    pub horizontal: bool,
    /// The size of its content, once known.
    pub content_size: Option<Size<Points>>,
}

/// The text of a text view of [`LayoutNode::text`], as laid out.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct LayoutText {
    /// The text with its runs' fonts, line limit and ellipsis: measured
    /// with the engine that laid it out, it gives the width it needs.
    pub text: Arc<nsh_core::AttributedText>,
    /// The box it was laid out in (inside the view's padding and border),
    /// in the root's points as [`LayoutNode::bounds`]: its width is the
    /// width the text was given.
    pub content: Bounds<Points>,
}

/// Which views a selector matched, for a step that acts on one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    /// The view.
    One(NodeId),
    /// None matched.
    None,
    /// Several did: how many.
    Many(usize),
    /// The match takes no presses (it, or the view between it and the one
    /// that would hear them, is disabled), or no scrolling (a scroll view
    /// the user cannot scroll).
    Disabled,
}

/// What an input holds, as its platform view keeps it.
#[derive(Debug, Default)]
pub(crate) struct Input {
    pub(crate) text: String,
    /// The edits reported so far ([`nsh_core::EventPayload::Text`]).
    pub(crate) count: u32,
    pub(crate) config: Box<InputConfig>,
    /// What an input method composes in it (`app.compose`), at the end of
    /// its text: marked, not in `text` until it commits.
    pub(crate) composition: Option<String>,
    /// The app set its value while it composed: committing the
    /// composition (`commitComposition`) leaves that value, which replaces
    /// what was composed, as on the platforms that hold such a value for
    /// the composition's end.
    pub(crate) valued_while_composing: bool,
    /// Where its text goes in the view (inside padding and border); the
    /// whole view until the core says.
    pub(crate) content: Option<Bounds<Points>>,
    /// Whether it was configured: only its first configuration asks for
    /// the focus.
    configured: bool,
    /// What is selected in its text, as a byte range (empty: a caret),
    /// from Select All, `selectTextOnFocus` or the app's `setSelection`:
    /// the next edit replaces it. `None`: the caret is at the end.
    pub(crate) selection: Option<std::ops::Range<usize>>,
}

impl Input {
    /// Selects its whole text.
    pub(crate) fn select_all(&mut self) {
        self.selection = Some(0..self.text.len());
    }

    /// Selects UTF-16 offsets `start..end` of its text, as the platforms'
    /// fields take `setSelection` (reversed ends are put in order, past the
    /// end clamps to it).
    pub(crate) fn select_utf16(&mut self, start: u32, end: u32) {
        let (start, end) = (start.min(end), start.max(end));
        let byte = |at: u32| {
            let mut units = 0u32;
            for (i, c) in self.text.char_indices() {
                if units >= at {
                    return i;
                }
                units += c.len_utf16() as u32;
            }
            self.text.len()
        };
        self.selection = Some(byte(start)..byte(end));
    }

    /// The range the next edit replaces: the selection, or the caret at
    /// the end.
    pub(crate) fn edit_range(&self) -> std::ops::Range<usize> {
        self.selection
            .clone()
            .filter(|r| r.end <= self.text.len())
            .unwrap_or(self.text.len()..self.text.len())
    }

    /// Replaces `range` of its text with `with`, leaving the caret after it.
    pub(crate) fn replace(&mut self, range: std::ops::Range<usize>, with: &str) {
        self.text.replace_range(range.clone(), with);
        let caret = range.start + with.len();
        self.selection = (caret < self.text.len()).then_some(caret..caret);
    }

    /// The caret (or the selection's end) in UTF-16 units.
    pub(crate) fn caret_utf16(&self) -> usize {
        self.text[..self.edit_range().end].encode_utf16().count()
    }
}

/// Where a scroll view is, as its platform view keeps it.
#[derive(Debug, Default)]
pub(crate) struct Scroll {
    /// The content offset.
    pub(crate) x: Points,
    pub(crate) y: Points,
    /// The scrolls the core asked for (`ScrollBy`, `ScrollTo`) applied.
    pub(crate) applied: u32,
    pub(crate) horizontal: bool,
    content: Option<Size<Points>>,
    /// The user cannot scroll it (`scrollable={false}`).
    pub(crate) locked: bool,
    /// How it scrolls (where a pull refreshes).
    pub(crate) behavior: nsh_core::ScrollBehavior,
    /// Its sticky cells (`MountItem::StickyCells`).
    pub(crate) sticky: Vec<StickyCell>,
}

impl Scroll {
    /// The shift of sticky `cell` at the current offset, as the platforms pin it.
    fn sticky_shift(&self, cell: NodeId) -> Option<Point<Points>> {
        let c = self.sticky.iter().find(|c| c.cell == cell)?;
        let origin = nsh_core::geometry::point(self.x, self.y);
        Some(c.shift(origin, self.horizontal, Points::ZERO))
    }
}

impl Screen {
    /// The view around a trackpad pinch that listens to it, and whether the
    /// listener keeps a native pinch binding from handling the gesture too.
    pub(crate) fn pinch_listener(&self, id: NodeId) -> Option<(NodeId, bool)> {
        let window = self.window_of(id);
        nsh_core::input::wheel_listener(
            self.window_chain(id),
            |&id| self.hears(id, EventKind::Pinch) && !self.disabled_from(id, Some(window)),
            |&id| self.native_pinches(id),
        )
    }

    /// The innermost native pinch binding around the pointer.
    pub(crate) fn pinch_transform(&self, id: NodeId) -> Option<NodeId> {
        self.window_chain(id)
            .into_iter()
            .find(|&id| self.native_pinches(id))
    }

    fn native_pinches(&self, id: NodeId) -> bool {
        self.nodes
            .get(&id)
            .is_some_and(|view| nsh_core::input::transforms(&view.gestures, view.events).0)
    }

    /// Applies `batch`.
    pub fn apply(&mut self, batch: &MountBatch) {
        for item in &batch.items {
            self.apply_item(item);
        }
        self.place_headers();
        self.auto_focus();
    }

    /// Gives the focus to the inputs that asked for it when they mounted
    /// (`autoFocus`) once they are in a window, as the platforms do after
    /// the batch that made them: whatever had it before, a `focus()` of
    /// the same batch included; the last one configured keeps it. One not
    /// in a window yet waits for it.
    fn auto_focus(&mut self) {
        let mut pending = std::mem::take(&mut self.auto_focus);
        pending.retain(|&id| {
            if self.input(id).is_none() {
                return false;
            }
            if !self.in_window(id) {
                return true;
            }
            // An input inside a disabled view takes no focus, as a
            // disabled fieldset's controls.
            if !self.in_disabled_view(id) {
                self.focused = Some(id);
            }
            false
        });
        self.auto_focus = pending;
    }

    /// Whether view `id` is in a window: the main window's root or the
    /// root of one of the app's own is around it, with nothing on the way
    /// a back closed natively ([`Screen::in_tree`], windows included).
    fn in_window(&self, mut id: NodeId) -> bool {
        loop {
            if id == ROOT || self.is_window(id) {
                return true;
            }
            if self.closed.contains(&id) {
                return false;
            }
            match self.nodes.get(&id).and_then(|v| v.parent) {
                Some(parent) => id = parent,
                None => return false,
            }
        }
    }

    fn apply_item(&mut self, item: &MountItem) {
        match item {
            MountItem::Create { id, kind } => {
                let view = View {
                    kind: Some(*kind),
                    input: (*kind == ViewKind::Input).then(Input::default),
                    scroll: (*kind == ViewKind::Scroll).then(Scroll::default),
                    ..View::default()
                };
                self.nodes.insert(*id, view);
            }
            MountItem::Insert {
                parent,
                child,
                before,
            } => {
                self.detach(*child);
                let siblings = self.children.entry(*parent).or_default();
                let at = before
                    .and_then(|b| siblings.iter().position(|s| *s == b))
                    .unwrap_or(siblings.len());
                siblings.insert(at, *child);
                self.nodes.entry(*child).or_default().parent = Some(*parent);
                if self.kind(*child) == Some(ViewKind::Modal) {
                    self.presented.push(*child);
                }
                self.present_modals(*child);
            }
            MountItem::Remove { id } => {
                self.taken_out(*id);
                self.detach(*id);
                self.popped.remove(id);
                self.closed.remove(id);
                self.forget_window(*id);
            }
            MountItem::Delete { id } => {
                self.taken_out(*id);
                self.drop_spans(*id);
                self.canvas(*id, &[]);
                self.system_title(*id, None);
                self.detach(*id);
                self.nodes.remove(id);
                self.children.remove(id);
                self.headers.remove(id);
                self.popped.remove(id);
                self.closed.remove(id);
                self.forget_window(*id);
                self.loading_images.remove(id);
            }
            MountItem::Image { id, source, .. } => match source {
                Some(source) => {
                    self.loading_images.insert(*id, source.uri.clone());
                }
                None => {
                    self.loading_images.remove(id);
                }
            },
            MountItem::ScreenConfig { id, config } => {
                self.nodes.entry(*id).or_default().prevent_back = config.prevent_back;
                // The bar shows the `title` itself where no title item
                // stands in for it (`headerTitle`), and none while hidden.
                let system_title = self.system_title(
                    *id,
                    config
                        .title
                        .as_deref()
                        .filter(|_| config.header_visible && config.title_view.is_none()),
                );
                self.headers.insert(
                    *id,
                    ScreenHeader {
                        left: config.left,
                        right: config.right,
                        title: config.title_view.or(system_title),
                        header_view: config.header_view,
                        header_visible: config.header_visible,
                        height: config.header_height,
                        large_title: config.large_title,
                        back_visible: config.back_visible,
                        right_items: config.right_items.len(),
                        left_items: config.left_items.len(),
                    },
                );
                if self.system_bar.is_none() && self.native_header != Some(true) {
                    self.drawn_headers.insert(*id, config.header_view);
                }
            }
            MountItem::ModalConfig { id, config } => {
                let view = self.nodes.entry(*id).or_default();
                view.close_on_escape = config.close_on_escape;
                view.sheet = SheetState::configured(view.sheet.take(), config);
            }
            MountItem::Frame { id, frame } => {
                self.nodes.entry(*id).or_default().frame = *frame;
                self.pull_back(*id);
            }
            MountItem::ViewStyle { id, style } => {
                let view = self.nodes.entry(*id).or_default();
                view.hidden = style.hidden;
                view.clips = style.overflow_hidden;
                let c = style.corner_radius;
                view.corners = [c.top_left, c.top_right, c.bottom_right, c.bottom_left]
                    .map(|r| r.unwrap_or(style.border_radius));
                view.clip_path = style.clip_path().cloned();
                view.transform = style.transform;
                view.transform_origin = style.transform_origin;
                view.opacity = Some(style.opacity);
                view.background = style.background_color.0;
                view.border_widths = style.borders.widths.to_array();
                view.border_colors = style.borders.colors.map(|c| c.0);
                view.effects = style.effects.clone();
            }
            MountItem::ScrollBehavior { id, behavior } => {
                if let Some(scroll) = self.scroll_mut(*id) {
                    scroll.locked = !behavior.enabled;
                    scroll.behavior = (**behavior).clone();
                }
            }
            MountItem::Events { id, events } => self.nodes.entry(*id).or_default().events = *events,
            MountItem::ViewProps { id, props } => {
                let view = self.nodes.entry(*id).or_default();
                view.test_id = props.test_id.clone();
                view.label = props.accessibility.label.clone();
                view.role = props.accessibility.role;
                view.disabled = props.accessibility.state.disabled;
                view.focusable = props.focusable;
                view.tab_after = props.tab_after;
                view.key_capture = props.key_capture.clone();
                view.key_parent = props.key_parent;
                view.selected = props.accessibility.state.selected;
                view.accessibility_state = props.accessibility.state;
                view.accessibility_hidden = props.accessibility.hidden;
                view.value_text = props
                    .accessibility
                    .value
                    .as_ref()
                    .and_then(|v| v.text.clone());
                view.level = props.accessibility.level;
                view.description = props.accessibility.description.clone();
                view.orientation = props.accessibility.orientation;
                view.active_descendant = props.accessibility.active_descendant;
                view.controls.clone_from(&props.accessibility.controls);
                view.described_by = props.accessibility.described_by;
                view.long_press_delay = props.long_press_delay;
                view.selectable_view = props.selectable_view;
                view.continues_text = props.continues_text;
                view.selection_margins = props.selection_margins;
                view.selection_document
                    .clone_from(&props.selection_document);
                view.document_line = props.document_line;
                view.pan_activation = props.pan_activation;
                view.pointer_events = props.pointer_events;
                view.hit_slop = props.hit_slop;
                view.screen_order = props.screen_order;
                view.beyond_root = props.beyond_root;
            }
            MountItem::Keymap(keymap) => self.keymap = Some(keymap.clone()),
            MountItem::TrackStates { id, states } => {
                self.nodes.entry(*id).or_default().tracked = *states;
            }
            MountItem::Gestures { id, values } => {
                self.nodes.entry(*id).or_default().gestures = *values;
            }
            MountItem::Canvas { id, drawing } => self.canvas(*id, &drawing.nodes),
            MountItem::Component { id, name } => {
                self.nodes.entry(*id).or_default().native = Some(NativeComponent {
                    name: name.clone(),
                    props: BTreeMap::new(),
                });
            }
            MountItem::ComponentProps { id, props } => {
                if let Some(native) = self.nodes.entry(*id).or_default().native.as_mut() {
                    for (name, value) in props {
                        match value {
                            Some(value) => native.props.insert(name.clone(), value.clone()),
                            None => native.props.remove(name),
                        };
                    }
                }
            }
            MountItem::AccessibilityLabel { id, label } => {
                self.nodes.entry(*id).or_default().label = label.clone();
            }
            MountItem::Text {
                id, text, content, ..
            } => {
                {
                    let view = self.nodes.entry(*id).or_default();
                    // What the user sees: hidden runs are not.
                    view.text = Some(text.visible_text().into_owned());
                    view.attributed = Some(Arc::clone(text));
                    view.text_content = *content;
                }
                self.set_spans(*id, text);
            }
            MountItem::Input { id, config } => {
                if let Some(input) = self.input_mut(*id) {
                    input.config = config.clone();
                    let first = !std::mem::replace(&mut input.configured, true);
                    if first && config.auto_focus {
                        self.auto_focus.push(*id);
                    }
                }
            }
            MountItem::InputContent { id, content } => {
                if let Some(input) = self.input_mut(*id) {
                    input.content = Some(*content);
                }
            }
            MountItem::InputValue { id, text, count } => {
                // A value based on fewer edits than the user made is stale.
                if let Some(input) = self.input_mut(*id)
                    && *count >= input.count
                {
                    // A new value puts the caret at its end.
                    if input.text != *text {
                        input.selection = None;
                    }
                    input.text = text.clone();
                    input.valued_while_composing |= input.composition.is_some();
                }
            }
            MountItem::ScrollConfig { id, horizontal, .. } => {
                if let Some(scroll) = self.scroll_mut(*id) {
                    scroll.horizontal = *horizontal;
                }
            }
            MountItem::ScrollContent { id, size } => {
                if let Some(scroll) = self.scroll_mut(*id) {
                    scroll.content = Some(*size);
                }
                self.pull_back(*id);
            }
            MountItem::StickyCells { id, cells } => {
                if let Some(scroll) = self.scroll_mut(*id) {
                    scroll.sticky.clone_from(cells);
                }
            }
            MountItem::ScrollBy { id, dx, dy } => {
                // Not clamped: the core knows its content. Reported, as
                // the platforms report the offset it moves a view to: the
                // core's offset (`ref.measure()`, a list's window) takes in
                // the scrolls that keep rows in place as rows above them
                // change size.
                if let Some(scroll) = self.scroll_mut(*id) {
                    scroll.applied = scroll.applied.wrapping_add(1);
                    if scroll.horizontal {
                        scroll.x += *dx;
                    } else {
                        scroll.y += *dy;
                    }
                    self.moved(*id);
                }
            }
            MountItem::Command { id, command } => {
                self.command(*id, command);
                self.commands.push((*id, command.clone()));
                #[cfg(any(test, feature = "js"))]
                if let Command::Native { name, args } = command
                    && self.in_window(*id)
                    && let Some(view) = self.nodes.get_mut(id)
                    && view.native.is_some()
                {
                    view.native_commands.push(NativeCommand {
                        name: name.clone(),
                        args: args.clone(),
                    });
                }
            }
            _ => {}
        }
    }

    /// The nodes of canvas `id`'s drawing become its children in the
    /// model, in place of those it had.
    fn canvas(&mut self, id: NodeId, nodes: &[nsh_core::canvas::CanvasNode]) {
        for old in self.canvas_nodes.remove(&id).unwrap_or_default() {
            self.detach(old);
            self.nodes.remove(&old);
        }
        if nodes.is_empty() {
            return;
        }
        let mut ids = Vec::with_capacity(nodes.len());
        for node in nodes {
            if self.next_canvas_node == 0 {
                self.next_canvas_node = FIRST_CANVAS_NODE;
            }
            let child = self.next_canvas_node;
            self.next_canvas_node -= 1;
            self.nodes.insert(
                child,
                View {
                    parent: Some(id),
                    test_id: node.test_id.clone(),
                    label: Some(node.label.clone()),
                    // What it names is drawn: it shows as text does.
                    text: Some(node.label.to_string()),
                    frame: node.bounds,
                    role: node.role,
                    selected: node.selected,
                    canvas_node: true,
                    ..View::default()
                },
            );
            ids.push(child);
        }
        self.children
            .entry(id)
            .or_default()
            .extend(ids.iter().copied());
        self.canvas_nodes.insert(id, ids);
    }

    /// The text a system bar shows as screen `id`'s title: `title` under a
    /// system bar (iOS, Android), as a view of the model's own the bar
    /// places ([`Screen::place_header`]); none without a bar (or with it
    /// hidden) or a title. iOS's navigation bar marks its title a header;
    /// Android's toolbar shows it as plain text.
    fn system_title(&mut self, id: NodeId, title: Option<&str>) -> Option<NodeId> {
        let (Some(bar), Some(title)) = (self.system_bar, title) else {
            if let Some(old) = self.system_titles.remove(&id) {
                self.detach(old);
                self.nodes.remove(&old);
            }
            return None;
        };
        let node = match self.system_titles.get(&id) {
            Some(node) => *node,
            None => {
                if self.next_canvas_node == 0 {
                    self.next_canvas_node = FIRST_CANVAS_NODE;
                }
                let node = self.next_canvas_node;
                self.next_canvas_node -= 1;
                // First among the screen's views: the bar comes before the
                // content in reading order, and under it.
                self.children.entry(id).or_default().insert(0, node);
                self.system_titles.insert(id, node);
                node
            }
        };
        let view = self.nodes.entry(node).or_default();
        view.kind = Some(ViewKind::Text);
        view.parent = Some(id);
        view.text = Some(title.to_owned());
        view.role = if bar.toolbar {
            AccessibilityRole::None
        } else {
            AccessibilityRole::Header
        };
        Some(node)
    }

    /// What a platform view does with `command`, as far as the model
    /// keeps it.
    fn command(&mut self, id: NodeId, command: &Command) {
        match command {
            Command::Dialog(dialog) => self.dialogs.push((**dialog).clone()),
            Command::CloseDialog(dialog) => {
                self.closed_dialogs.insert(*dialog);
            }
            Command::SetClipboard(text) => self.set_clipboard(Some(text.clone())),
            Command::SetClipboardItem(item) => self.clipboard = Some(item.clone()),
            // An image replaces the text.
            Command::SetClipboardImage(_) => {
                self.clipboard = None;
            }
            Command::ReadClipboard { id, has_only } => self.clipboard_reads.push((*id, *has_only)),
            Command::ReadClipboardImage { .. } => {
                self.unsupported.push("reading an image from the clipboard");
            }
            Command::ReadClipboardFiles { .. } => {
                self.unsupported.push("reading files from the clipboard");
            }
            // Headless runs load no images: the size is answered as a
            // failed load (a `TextView` asks for its images' sizes).
            Command::ImageInfo { id, .. } => self.image_infos.push(*id),
            Command::PickImages { id, request } => self
                .picks
                .push((*id, nsh_core::picker::Pick::Images(*request))),
            Command::PickFiles { id, request } => self
                .picks
                .push((*id, nsh_core::picker::Pick::Files(request.clone()))),
            // Recorded, never opened: a test's machine opens nothing.
            Command::OpenUrl { id, url } => {
                self.opened_urls.push(url.clone());
                self.url_opens.push((*id, url.clone()));
            }
            Command::PickScreenColor { id } => self.screen_colors.push(*id),
            // Recorded, never carried out: a test's machine opens, shows
            // and trashes nothing.
            Command::FileRequest { id, request } => {
                self.file_requests.push((**request).clone());
                self.file_answers.push((*id, (**request).clone()));
            }
            Command::Back => self.back_asked = Some(id),
            Command::Desktop(desktop) => match &**desktop {
                nsh_core::desktop::DesktopCommand::PopupMenu { items, .. } => {
                    self.menu = Some(items.clone());
                }
                nsh_core::desktop::DesktopCommand::ClosePopupMenu => self.menu = None,
                nsh_core::desktop::DesktopCommand::SetMenu(items) => {
                    self.app_menu = items.clone();
                }
                nsh_core::desktop::DesktopCommand::OpenWindow(open)
                    if !self.windows.iter().any(|(root, _)| *root == id) =>
                {
                    self.windows.push((id, open.options.id.clone()));
                }
                _ => {}
            },
            Command::OpenEditMenu { actions, .. } => self.edit_menu = Some((id, actions.clone())),
            Command::CloseEditMenu
                if self.edit_menu.as_ref().is_some_and(|(open, _)| *open == id) =>
            {
                self.edit_menu = None;
            }
            Command::SetJsResponder { block } => {
                self.js_block = *block;
                self.js_grants.push(*block);
            }
            Command::ClearJsResponder => self.js_block = false,
            Command::Focus | Command::FocusInPlace
                if self.input(id).is_some() && !self.in_disabled_view(id) =>
            {
                self.focused = Some(id)
            }
            Command::Blur if id == ROOT || self.focused == Some(id) => self.focused = None,
            Command::ScrollTo { x, y, .. } => {
                let end = self.scroll_end(id);
                if let Some(scroll) = self.scroll_mut(id) {
                    if scroll.horizontal {
                        scroll.x = x.clamp(Points::ZERO, end);
                    } else {
                        scroll.y = y.clamp(Points::ZERO, end);
                    }
                    scroll.applied = scroll.applied.wrapping_add(1);
                    self.moved(id);
                }
            }
            Command::ScrollToEnd { .. } => {
                let end = self.scroll_end(id);
                if let Some(scroll) = self.scroll_mut(id) {
                    if scroll.horizontal {
                        scroll.x = end;
                    } else {
                        scroll.y = end;
                    }
                    scroll.applied = scroll.applied.wrapping_add(1);
                    self.moved(id);
                }
            }
            _ => {}
        }
    }

    /// The spans of text view `id` that take presses become those of
    /// `text`: each a view in the model, inside the text view (or the span
    /// around it), as a platform finds the one under a finger.
    fn set_spans(&mut self, id: NodeId, text: &nsh_core::AttributedText) {
        self.drop_spans(id);
        let mut links = text.links.clone();
        // Outer spans first, so each finds the one around it made.
        links.sort_by_key(|l| (l.start, std::cmp::Reverse(l.end)));
        let mut spans = Vec::with_capacity(links.len());
        for (i, link) in links.iter().enumerate() {
            let parent = links[..i]
                .iter()
                .rev()
                .find(|l| l.start <= link.start && link.end <= l.end)
                .map_or(id, |l| l.node);
            self.nodes.insert(
                link.node,
                View {
                    parent: Some(parent),
                    events: link.events,
                    focusable: Some(link.focus_stop),
                    span: Some(Span {
                        view: id,
                        text: text.text_without_attachments(link.start..link.end),
                        start: link.start,
                        end: link.end,
                    }),
                    ..View::default()
                },
            );
            self.children.entry(parent).or_default().push(link.node);
            spans.push(link.node);
        }
        if let Some(view) = self.nodes.get_mut(&id) {
            view.spans = spans;
        }
    }

    /// Text view `id`'s spans are gone.
    fn drop_spans(&mut self, id: NodeId) {
        let Some(spans) = self
            .nodes
            .get_mut(&id)
            .map(|v| std::mem::take(&mut v.spans))
        else {
            return;
        };
        for span in spans {
            self.nodes.remove(&span);
            self.children.remove(&span);
        }
        let nodes = &self.nodes;
        if let Some(children) = self.children.get_mut(&id) {
            children.retain(|c| nodes.contains_key(c));
        }
    }

    /// The text view showing span `id`, and where in its text the span is
    /// (UTF-16 units); `None` for a view.
    pub(crate) fn span(&self, id: NodeId) -> Option<(NodeId, u32, u32)> {
        let span = self.nodes.get(&id)?.span.as_ref()?;
        Some((span.view, span.start, span.end))
    }

    /// The style of the span `selector` names, from its first character,
    /// inherited from the spans around it. `id:<testID>` names a nested
    /// text's span. `text:<text>` names where the text reads it. The parts
    /// before the last name the views to look in. An error when none or
    /// several match, when the matched span is empty, or when the last part
    /// is not a span name.
    pub fn span_style(&self, selector: &str) -> Result<nsh_core::ResolvedTextStyle, String> {
        let selector = Selector::parse(selector)?;
        let scope = selector.scope().map(|s| self.resolve(&s));
        let last = selector.parts.last().expect("a selector has a part");
        let texts: Vec<(NodeId, &nsh_core::AttributedText)> = self
            .by_layer()
            .into_iter()
            .filter(|&id| {
                scope
                    .as_ref()
                    .is_none_or(|scope| scope.iter().any(|s| *s == id || self.is_inside(id, *s)))
            })
            .filter_map(|id| {
                self.nodes
                    .get(&id)
                    .and_then(|v| v.attributed.as_deref())
                    .map(|text| (id, text))
            })
            .collect();
        let test_id_hits = |want: &str| -> Vec<(NodeId, Option<u32>)> {
            texts
                .iter()
                .flat_map(|&(id, text)| {
                    text.test_ids
                        .iter()
                        .filter(move |t| &*t.test_id == want)
                        .map(move |t| (id, (t.start < t.end).then_some(t.start)))
                })
                .collect()
        };
        // Hidden characters (`visibility: "hidden"`) are not seen.
        let text_hits = |want: &TextMatch| -> Vec<(NodeId, Option<u32>)> {
            texts
                .iter()
                .flat_map(|&(id, text)| {
                    char_starts(&text.text, want)
                        .into_iter()
                        .filter(move |&at| !text.hidden_at(at))
                        .map(move |start| (id, Some(start)))
                })
                .collect()
        };
        let mut hits = match &last.matcher {
            Matcher::TestId(want) => test_id_hits(want),
            Matcher::Text(want) => text_hits(want),
            // Match `testID` across every scoped text view before falling back to text,
            // mirroring `Screen::resolve`.
            Matcher::Any(want) => {
                let ids = test_id_hits(want);
                if ids.is_empty() {
                    text_hits(&TextMatch::Exact(want.trim().to_owned()))
                } else {
                    ids
                }
            }
            Matcher::Label(_) | Matcher::Role { .. } | Matcher::View(_) => {
                return Err(format!(
                    "`{selector}`: a span is named by `id:<testID>` or `text:<text>`"
                ));
            }
        };
        if let Some(n) = last.nth {
            hits = hits.get(n).copied().into_iter().collect();
        }
        let (id, start) = match hits.as_slice() {
            [(id, Some(start))] => (*id, *start),
            [(_, None)] => return Err(format!("span `{selector}` has no characters")),
            [] => return Err(crate::failure::not_found("span", selector)),
            many => {
                return Err(format!(
                    "`{selector}` matches {} spans; add `nth=<n>` or name the text views to look in",
                    many.len()
                ));
            }
        };
        self.nodes
            .get(&id)
            .and_then(|v| v.attributed.as_ref())
            .and_then(|text| text.span_at(start))
            .map(|span| span.style)
            .ok_or_else(|| crate::failure::not_found("span", selector))
    }

    /// The style of the view `selector` names: its `backgroundColor` (when
    /// not transparent), its own `opacity`, the opacity it shows with
    /// (its own times every view's around it), the radii of its corners and
    /// its border widths and colors. The values are those the
    /// app set last, an animation's end value while it runs. `None` when no
    /// view matches; an error when several do.
    pub fn view_style(&self, selector: &str) -> Result<Option<ViewStyle>, String> {
        Ok(self
            .view_style_with_shadows(selector)?
            .map(|(style, _)| style))
    }

    /// The same style as [`Screen::view_style`], together with its resolved
    /// shadow layers in paint declaration order. An unshadowed view has an empty slice.
    pub(crate) fn view_style_with_shadows(
        &self,
        selector: &str,
    ) -> Result<Option<(ViewStyle, &[nsh_core::BoxShadow])>, String> {
        let parsed = Selector::parse(selector)?;
        let id = match self.resolve(&parsed)[..] {
            [id] => id,
            [] => return Ok(None),
            ref all => return Err(format!("`{selector}` matches {} views", all.len())),
        };
        let view = self.nodes.get(&id);
        let opacity = view.and_then(|v| v.opacity).unwrap_or(1.0);
        let mut effective = opacity;
        let mut parent = view.and_then(|v| v.parent);
        while let Some(p) = parent {
            let Some(v) = self.nodes.get(&p) else { break };
            effective *= v.opacity.unwrap_or(1.0);
            parent = v.parent;
        }
        let style = ViewStyle {
            background_color: view.map(|v| v.background).filter(|c| c & 0xff != 0),
            opacity,
            effective_opacity: effective,
            corner_radii: view.map_or([Points::ZERO; 4], |v| v.corners),
            border_widths: view.map_or([Points::ZERO; 4], |v| v.border_widths),
            border_colors: view.map_or([0; 4], |v| v.border_colors),
        };
        let shadows = view
            .and_then(|v| v.effects.as_ref())
            .map_or(&[][..], |effects| effects.box_shadows.as_slice());
        Ok(Some((style, shadows)))
    }

    /// The registered native component the view `selector` names hosts:
    /// its name and the props the app set last. `None` when no view
    /// matches; an error when several do, or the view hosts none.
    pub fn native_component(&self, selector: &str) -> Result<Option<NativeComponent>, String> {
        let Some(id) = self.native_view(selector)? else {
            return Ok(None);
        };
        Ok(self.nodes.get(&id).and_then(|v| v.native.clone()))
    }

    /// The commands the registered native component the view `selector`
    /// names was sent (`ref.command`) since it mounted, in order. `None`
    /// when no view matches; an error when several do or the view hosts
    /// none.
    #[cfg(any(test, feature = "js"))]
    pub(crate) fn native_commands(
        &self,
        selector: &str,
    ) -> Result<Option<Vec<NativeCommand>>, String> {
        let Some(id) = self.native_view(selector)? else {
            return Ok(None);
        };
        Ok(self.nodes.get(&id).map(|v| v.native_commands.clone()))
    }

    /// The view `selector` names, which hosts a native component.
    pub(crate) fn native_view(&self, selector: &str) -> Result<Option<NodeId>, String> {
        let parsed = Selector::parse(selector)?;
        let id = match self.resolve(&parsed)[..] {
            [id] => id,
            [] => return Ok(None),
            ref all => return Err(format!("`{selector}` matches {} views", all.len())),
        };
        if self.nodes.get(&id).is_some_and(|v| v.native.is_some()) {
            Ok(Some(id))
        } else {
            Err(format!(
                "`{selector}` is not a native component: name the view of a `native()` element"
            ))
        }
    }

    /// Where layout placed the view `selector` names: its bounds in the
    /// root's points, whether it is hidden, and whether a view around it
    /// clips part of it. `None` when no view on screen matches; an error
    /// when several do.
    pub fn layout(&self, selector: &str) -> Result<Option<ViewLayout>, String> {
        let parsed = Selector::parse(selector)?;
        let id = match self.resolve(&parsed)[..] {
            [id] => id,
            [] => return Ok(None),
            ref all => return Err(format!("`{selector}` matches {} views", all.len())),
        };
        let nodes = self.layout_nodes();
        let by_id: HashMap<NodeId, &LayoutNode> = nodes.iter().map(|n| (n.id, n)).collect();
        let Some(node) = by_id.get(&id) else {
            return Ok(None);
        };
        let mut clipped = false;
        let mut parent = node.parent;
        while let Some(p) = by_id.get(&parent) {
            if (p.clips || p.scroll.is_some()) && p.bounds.intersect(&node.bounds) != node.bounds {
                clipped = true;
                break;
            }
            parent = p.parent;
        }
        Ok(Some(ViewLayout {
            bounds: node.bounds,
            hidden: node.hidden,
            clipped,
        }))
    }

    /// The accessibility tree: the views on screen with a role or a label,
    /// each holding those inside it, in tree order. With a selector, the
    /// node of the view it names (whatever its role) and those inside it,
    /// `None` when no view on screen matches; without, the top nodes under
    /// a root without role. An error when several views match.
    pub fn accessibility(
        &self,
        selector: Option<&str>,
    ) -> Result<Option<AccessibilityNode>, String> {
        let nodes = self.layout_nodes();
        let target = match selector {
            Some(selector) => {
                let parsed = Selector::parse(selector)?;
                let visible: Vec<NodeId> = self
                    .resolve(&parsed)
                    .into_iter()
                    .filter(|&id| {
                        nodes.iter().any(|n| n.id == id) && !self.is_accessibility_hidden(id)
                    })
                    .collect();
                match visible[..] {
                    [id] => Some(id),
                    [] => return Ok(None),
                    ref all => return Err(format!("`{selector}` matches {} views", all.len())),
                }
            }
            None => None,
        };
        let mut children: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
        for n in &nodes {
            children.entry(n.parent).or_default().push(n.id);
        }
        Ok(Some(
            self.accessibility_node(target.unwrap_or(ROOT), &children),
        ))
    }

    fn is_accessibility_hidden(&self, mut id: NodeId) -> bool {
        while let Some(v) = self.nodes.get(&id) {
            if v.accessibility_hidden {
                return true;
            }
            let Some(parent) = v.parent else {
                break;
            };
            id = parent;
        }
        false
    }

    fn accessibility_node(
        &self,
        id: NodeId,
        children: &HashMap<NodeId, Vec<NodeId>>,
    ) -> AccessibilityNode {
        let mut node = match self.nodes.get(&id).filter(|_| id != ROOT) {
            Some(v) => AccessibilityNode {
                role: Some(v.role).filter(|r| *r != AccessibilityRole::None),
                label: v.label.as_deref().map(str::to_owned),
                name: self.name(id),
                disabled: v.disabled,
                selected: v.selected,
                checked: v.accessibility_state.checked,
                expanded: v.accessibility_state.expanded,
                pressed: v.accessibility_state.pressed,
                current: v.accessibility_state.current,
                busy: v.accessibility_state.busy,
                value: v.value_text.as_deref().map(str::to_owned),
                multiline: v.input.as_ref().is_some_and(|i| i.config.multiline),
                level: v.level,
                description: v.description.as_deref().map(str::to_owned),
                children: Vec::new(),
            },
            None => AccessibilityNode::default(),
        };
        let mut stack: Vec<NodeId> = children.get(&id).cloned().unwrap_or_default();
        stack.reverse();
        while let Some(c) = stack.pop() {
            let Some(v) = self.nodes.get(&c) else {
                continue;
            };
            if v.accessibility_hidden {
                continue;
            }
            if v.role != AccessibilityRole::None || v.label.is_some() {
                node.children.push(self.accessibility_node(c, children));
            } else if let Some(inner) = children.get(&c) {
                stack.extend(inner.iter().rev());
            }
        }
        node
    }

    /// View `id` leaves the tree with what it holds: none of it is under
    /// the mouse or has the focus any more, and it hears no leave or blur
    /// for that, as a removed DOM element does not. A removed view may live
    /// on (a JS cycle keeps it until a collection) while its component is
    /// gone, whose handlers must not run.
    fn taken_out(&mut self, id: NodeId) {
        let (gone, shown): (Vec<_>, Vec<_>) = std::mem::take(&mut self.modal_order)
            .into_iter()
            .partition(|&m| self.within(m, id));
        self.modal_order = shown;
        self.gone_modals.extend(gone);
        self.gone_modals.retain(|m| *m != id);
        let mut hovered = std::mem::take(&mut self.hovered);
        hovered.retain(|&v| {
            let inside = self.within(v, id);
            if inside {
                self.clear_state(v, nsh_core::tailwind::state::HOVERED);
            }
            !inside
        });
        self.hovered = hovered;
        if self.focused.is_some_and(|v| self.within(v, id)) {
            self.focused = None;
        }
        if let Some(key) = self.key_focus.filter(|&v| self.within(v, id)) {
            self.key_focus = None;
            self.clear_state(key, nsh_core::tailwind::state::FOCUSED);
        }
        #[cfg(any(test, feature = "js"))]
        if self.children.contains_key(&id) {
            let mut stack = vec![id];
            while let Some(node) = stack.pop() {
                if let Some(view) = self.nodes.get_mut(&node) {
                    view.native_commands.clear();
                }
                if let Some(children) = self.children.get(&node) {
                    stack.extend(children.iter().copied());
                }
            }
        } else if let Some(view) = self.nodes.get_mut(&id) {
            view.native_commands.clear();
        }
    }

    fn clear_state(&mut self, id: NodeId, bit: u16) {
        if let Some(states) = self.set_state(id, bit, false) {
            self.restated.push((id, states));
        }
    }

    /// The views a removal took out of the hover or the keyboard focus
    /// since the last call, still alive, with their states now.
    pub(crate) fn take_restated(&mut self) -> Vec<(NodeId, u16)> {
        let mut restated = std::mem::take(&mut self.restated);
        restated.retain(|(id, _)| self.nodes.contains_key(id));
        restated
    }

    /// View `id` was inserted: a modal, or the modals that had left with it,
    /// go over the ones already presented, as on the platforms. A modal that
    /// only moved in the tree keeps its place.
    fn present_modals(&mut self, id: NodeId) {
        if self.kind(id) == Some(ViewKind::Modal) && !self.modal_order.contains(&id) {
            self.modal_order.push(id);
        }
        if !self.gone_modals.is_empty() {
            let (back, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.gone_modals)
                .into_iter()
                .partition(|&m| self.within(m, id));
            self.gone_modals = gone;
            self.modal_order.extend(back);
        }
    }

    /// The modals among `views`, the last one presented (the top one) last,
    /// wherever they are in the tree. Not the windows of the app's own:
    /// they are side by side with the main one, not over it.
    fn modals_among(&self, views: &[NodeId]) -> Vec<NodeId> {
        self.modal_order
            .iter()
            .copied()
            .filter(|id| !self.is_window(*id) && views.contains(id))
            .collect()
    }

    fn detach(&mut self, id: NodeId) {
        if let Some(parent) = self.nodes.get_mut(&id).and_then(|v| v.parent.take())
            && let Some(siblings) = self.children.get_mut(&parent)
        {
            siblings.retain(|s| *s != id);
        }
    }

    /// The views on screen, in tree order: below the root, of a stack
    /// only its top screen (the others are covered), without what a back
    /// took away.
    fn attached(&self) -> Vec<NodeId> {
        let mut out = Vec::new();
        // A view, and whether it is in a window of the app's own.
        let mut stack = vec![(ROOT, false)];
        while let Some((id, own)) = stack.pop() {
            if self.closed.contains(&id) || self.hidden_windows.contains(&id) {
                continue;
            }
            let own = own || self.is_window(id);
            if id != ROOT && self.on_screen(own) {
                out.push(id);
            }
            if self.kind(id) == Some(ViewKind::Stack) {
                stack.extend(self.screens(id).last().map(|s| (*s, own)));
            } else if let Some(children) = self.children.get(&id) {
                stack.extend(children.iter().rev().map(|c| (*c, own)));
            }
        }
        out
    }

    /// Whether a view of a window of the app's own (`own`), or else of the
    /// main window, is on screen as far as its window goes.
    fn on_screen(&self, own: bool) -> bool {
        own || !self.main_hidden
    }

    /// The views of [`Screen::attached`] (below the root, of a stack only
    /// its top screen, spans of text aside), in tree order, as layout
    /// placed them. Each one's [`LayoutNode::parent`] is the root or a view
    /// before it in the list.
    pub fn layout_nodes(&self) -> Vec<LayoutNode> {
        let mut out = Vec::new();
        // A view, the view it is in, the origin of that view's content in
        // the root's points, whether a view around it is hidden, and whether
        // it is in a window of the app's own.
        let mut stack = vec![(ROOT, ROOT, Point::default(), false, false)];
        while let Some((id, parent, origin, hidden, own)) = stack.pop() {
            if self.closed.contains(&id) || self.hidden_windows.contains(&id) {
                continue;
            }
            let own = own || self.is_window(id);
            let root = View::default();
            let view = match self.nodes.get(&id) {
                Some(view) if view.span.is_some() => continue,
                Some(view) => view,
                None if id == ROOT => &root,
                None => continue,
            };
            // A view the core never created is not on screen, nor is what
            // it holds: leaving out the whole subtree keeps every node's
            // parent in the list.
            if id != ROOT && view.kind.is_none() {
                continue;
            }
            let hidden = hidden || view.hidden || self.unplaced(id);
            let origin = if view.kind == Some(ViewKind::Modal) {
                Point::default()
            } else {
                origin
            };
            let bounds = Bounds::new(
                origin + view.frame.origin + self.sticky_shift_of(id),
                view.frame.size,
            );
            let mut content = bounds.origin;
            if let Some(scroll) = &view.scroll {
                content -= Point::new(scroll.x, scroll.y);
            }
            let listed = view.kind.filter(|_| id != ROOT && self.on_screen(own));
            if let Some(kind) = listed {
                out.push(LayoutNode {
                    id,
                    kind,
                    test_id: view.test_id.clone(),
                    parent,
                    bounds,
                    hidden,
                    clips: view.clips,
                    corners: view.corners,
                    scroll: view.scroll.as_ref().map(|s| LayoutScroll {
                        horizontal: s.horizontal,
                        content_size: s.content,
                    }),
                    text: view.attributed.as_ref().map(|text| LayoutText {
                        text: Arc::clone(text),
                        content: Bounds::new(
                            bounds.origin + view.text_content.origin,
                            view.text_content.size,
                        ),
                    }),
                });
            }
            let children: Vec<NodeId> = if self.kind(id) == Some(ViewKind::Stack) {
                self.screens(id).last().copied().into_iter().collect()
            } else {
                self.children.get(&id).cloned().unwrap_or_default()
            };
            // What a view left out holds (a hidden main window's views
            // hold the windows of the app's own) is in the view around it
            // that is listed.
            let parent = if listed.is_some() { id } else { parent };
            stack.extend(
                children
                    .into_iter()
                    .rev()
                    .map(|c| (c, parent, content, hidden, own)),
            );
        }
        out
    }

    /// The views of [`Screen::attached`] a user sees, in tree order: those
    /// with an area that no view around them hides (`visibility: hidden`)
    /// or clips away (`overflow: hidden`, a scroll view the user cannot
    /// scroll, the window), transforms aside. A scroll view the user can
    /// scroll shows all of its content: it scrolls into view. The views a
    /// platform places show where it puts them: modals over the window,
    /// screens in their stack, header items, input accessories and
    /// overlays shown beyond their window anywhere.
    fn shown(&self) -> Vec<NodeId> {
        let mut out = Vec::new();
        let window = self.viewport.map_or(Clip::All, |size| {
            Clip::Within(Bounds::new(Point::default(), size))
        });
        // A view, the origin of its parent's content and its clip in the
        // root's points, whether a view around it is hidden, whether its
        // parent shows, and whether it is in a window of the app's own.
        let mut stack = vec![(ROOT, Point::default(), window, false, true, false)];
        while let Some((id, origin, clip, hidden, parent_shown, own)) = stack.pop() {
            if self.closed.contains(&id) || self.hidden_windows.contains(&id) {
                continue;
            }
            let own = own || self.is_window(id);
            // The root is the platform's: no batch creates it.
            let root = View::default();
            let view = match self.nodes.get(&id) {
                Some(view) => view,
                None if id == ROOT => &root,
                None => continue,
            };
            let hidden = hidden || view.hidden || self.unplaced(id);
            // A modal is presented over the window, wherever it is in the
            // tree; a window of the app's own is a window of its own, as
            // large as the main one (its root fills it).
            let (origin, clip) = if view.kind == Some(ViewKind::Modal) {
                // A window of the app's own, or a dialog in one: the
                // window it shows in decides the clip, not the host surface.
                let window_id = self.window_of(id);
                let clip = self.window_sizes.get(&window_id).map_or(window, |size| {
                    Clip::Within(Bounds::new(Point::default(), *size))
                });
                (Point::default(), clip)
            } else if view.beyond_root {
                // Shown in a popup window of its own past its window's
                // edges (a desktop's menu or tooltip): wherever the core
                // placed it, as the agent reaches it there.
                (origin, Clip::All)
            } else {
                (origin, clip)
            };
            let bounds = Bounds::new(
                origin + view.frame.origin + self.sticky_shift_of(id),
                view.frame.size,
            );
            let placed = matches!(
                view.kind,
                Some(
                    ViewKind::Screen
                        | ViewKind::Modal
                        | ViewKind::HeaderItem
                        | ViewKind::InputAccessory
                )
            );
            let shows = if view.span.is_some() {
                // Where its text view is.
                parent_shown
            } else {
                !hidden && (placed || (!bounds.is_empty() && clip.shows(&bounds)))
            };
            if id != ROOT && shows && self.on_screen(own) {
                out.push(id);
            }
            let mut inner = if matches!(
                view.kind,
                Some(ViewKind::HeaderItem | ViewKind::InputAccessory)
            ) {
                Clip::All
            } else {
                clip
            };
            let mut content = bounds.origin;
            if let Some(scroll) = &view.scroll {
                content -= Point::new(scroll.x, scroll.y);
                inner = if scroll.locked {
                    inner.within(bounds)
                } else if inner.shows(&bounds) {
                    // Any of its content scrolls into view, nothing before
                    // its start along its axis: lists park the cells they do
                    // not use there. Across it nothing is clipped (the
                    // headless text engine puts inline views on one line).
                    let far = Points(f32::MAX / 4.0);
                    let start = if scroll.horizontal {
                        Point::new(content.x, -far)
                    } else {
                        Point::new(-far, content.y)
                    };
                    Clip::Within(Bounds::new(
                        start,
                        Size::new(Points(f32::MAX), Points(f32::MAX)),
                    ))
                } else {
                    Clip::Within(Bounds::default())
                };
            } else if view.clips && id != ROOT {
                inner = inner.within(bounds);
            }
            stack.extend(
                self.reading_children(id)
                    .into_iter()
                    .rev()
                    .map(|child| (child, content, inner, hidden, shows || id == ROOT, own)),
            );
        }
        out
    }

    /// `id`'s children in reading order: a stack's top screen; a scroll
    /// view's content, and a list's cells in its parent's viewport, in the
    /// order they are on screen, as macOS, iOS and Android order Tab and
    /// screen readers (a list's recycled cells are in the order they were
    /// made).
    fn reading_children(&self, id: NodeId) -> Vec<NodeId> {
        let mut children: Vec<NodeId> = if self.kind(id) == Some(ViewKind::Stack) {
            self.screens(id).last().copied().into_iter().collect()
        } else {
            self.children.get(&id).cloned().unwrap_or_default()
        };
        if self.kind(id) == Some(ViewKind::Screen)
            && let (Some(native_header), Some(header)) = (self.native_header, self.headers.get(&id))
        {
            // Exclude header slots the platform never mounts so they cannot
            // shadow or duplicate the header controls actually on screen:
            // native-bar platforms (iOS, Android) ignore `header` (and hide
            // bar slots when `headerVisible` is false); drawn-header platforms
            // ignore `left`/`right`/`title`.
            children.retain(|&child| {
                if native_header {
                    if Some(child) == header.header_view {
                        return false;
                    }
                    if !header.header_visible
                        && (Some(child) == header.left
                            || Some(child) == header.right
                            || Some(child) == header.title)
                    {
                        return false;
                    }
                    true
                } else {
                    Some(child) != header.left
                        && Some(child) != header.right
                        && Some(child) != header.title
                }
            });
        }
        let horizontal = self.nodes.get(&id).and_then(|view| {
            view.scroll.as_ref().map(|s| s.horizontal).or(view
                .screen_order
                .map(|a| a == nsh_core::geometry::Axis::Horizontal))
        });
        if let Some(horizontal) = horizontal
            && children.len() > 1
        {
            let start = |child: &NodeId| {
                let frame = self.nodes.get(child).map(|v| v.frame).unwrap_or_default();
                let (main, cross) = if horizontal {
                    (frame.origin.x, frame.origin.y)
                } else {
                    (frame.origin.y, frame.origin.x)
                };
                (main.0, cross.0)
            };
            children.sort_by(|a, b| {
                let (a, b) = (start(a), start(b));
                a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
            });
        }
        children
    }

    /// A screen for the app that replaces this one's (a reload), in the
    /// same window: its viewport and system bar, none of its views.
    #[cfg(feature = "agent")]
    pub(crate) fn restarted(&self) -> Screen {
        Screen {
            viewport: self.viewport,
            system_bar: self.system_bar,
            native_header: self.native_header,
            ..Screen::default()
        }
    }

    /// The window is `size` (what lies outside it is not on screen).
    pub(crate) fn set_viewport(&mut self, size: Size<Points>) {
        self.viewport = Some(size);
    }

    /// Whether this platform draws a native navigation bar for `NavPage`
    /// (`true`: iOS/Android; `false`: desktop/web/TUI).
    pub(crate) fn set_native_header(&mut self, native_header: bool) {
        self.native_header = Some(native_header);
    }

    /// The platform draws `bar` over its stacks' screens and places their
    /// header items in it (iOS, Android).
    pub(crate) fn set_system_bar(&mut self, bar: SystemBar) {
        self.system_bar = Some(bar);
        self.native_header = Some(true);
    }

    /// Places the header items of the screens under a system bar, as the
    /// platform does: the core lays each one out on its own, at the origin,
    /// and leaves where it goes in the bar to the platform.
    fn place_headers(&mut self) {
        let Some(bar) = self.system_bar else {
            return;
        };
        let screens: Vec<NodeId> = self.headers.keys().copied().collect();
        for screen in screens {
            self.place_header(bar, screen);
        }
    }

    /// Places the header items of `screen` in `bar`, side by side in the
    /// middle of its row: the leading one at its start (after the back
    /// button on Android, instead of it on iOS, as the core budgets the
    /// title's room), the trailing one at its end, the title centered on
    /// iOS between them, and on Android right after the leading ones. The
    /// bar's own title ([`Screen::system_title`]) takes the room the title
    /// has: the model measures no text, and the bar fits it there.
    fn place_header(&mut self, bar: SystemBar, screen: NodeId) {
        /// iOS's bar: its inset at either end and after an item, its back
        /// button (inset included) and one of its buttons (the core's
        /// `title_room`).
        const INSET: f32 = 16.0;
        const BACK: f32 = 56.0;
        const BUTTON: f32 = 48.0;
        /// Android's toolbar: where its content starts without and with the
        /// up arrow, and the margin after its trailing item.
        const START: f32 = 16.0;
        const START_AFTER_UP: f32 = 72.0;
        const END: f32 = 12.0;
        let Some(header) = self.headers.get(&screen).copied() else {
            return;
        };
        let Some(view) = self.nodes.get(&screen) else {
            return;
        };
        let width = view.frame.size.width.0;
        // Android's toolbar has no row for a large title: the core gives
        // the header none there.
        let large_title = header.large_title && !bar.toolbar;
        // Not its stack's first screen: the bar leads with a back button.
        let back = header.back_visible
            && view
                .parent
                .is_some_and(|stack| self.screens(stack).first() != Some(&screen));
        let size = |id: Option<NodeId>| {
            let id = id?;
            Some((id, self.nodes.get(&id)?.frame.size))
        };
        let system_title = self
            .system_titles
            .get(&screen)
            .copied()
            .filter(|t| header.title == Some(*t));
        let (left, right) = (size(header.left), size(header.right));
        let title = if system_title.is_some() {
            None
        } else {
            size(header.title)
        };
        let mut places = Vec::with_capacity(3);
        // The bar's own title: where it starts, and its room's width.
        let room = if bar.toolbar {
            let mut leading = if back { START_AFTER_UP } else { START };
            if let Some((id, size)) = left {
                places.push((id, leading, size));
                leading += size.width.0;
            }
            if let Some((id, size)) = title {
                places.push((id, leading, size));
            }
            let trailing = match right {
                Some((id, size)) => {
                    let x = width - END - size.width.0;
                    places.push((id, x, size));
                    x
                }
                None => width - END,
            };
            (leading, trailing - leading)
        } else {
            let leading = match left {
                Some((id, size)) => {
                    places.push((id, INSET, size));
                    INSET + size.width.0 + INSET
                }
                None => {
                    let start = if back { INSET + BACK } else { INSET };
                    start + header.left_items as f32 * BUTTON
                }
            };
            let trailing = match right {
                Some((id, size)) => {
                    let x = width - INSET - size.width.0;
                    places.push((id, x, size));
                    x - INSET
                }
                None => width - INSET - header.right_items as f32 * BUTTON,
            };
            if let Some((id, size)) = title {
                let w = size.width.0;
                let x = ((width - w) / 2.0).min(trailing - w).max(leading);
                places.push((id, x, size));
            }
            if large_title {
                // A large title has the row under the bar's, inset at both
                // ends.
                (INSET, width - 2.0 * INSET)
            } else {
                (leading, trailing - leading)
            }
        };
        // The bar's row: the top of the header, below the system UI (a
        // large title's row is under it). A hidden header has no height:
        // its row is above the screen.
        let row = if large_title {
            bar.heights.1
        } else {
            bar.heights.0
        };
        let top = header.height.0 - row.0;
        for (id, x, size) in places {
            if let Some(item) = self.nodes.get_mut(&id) {
                let y = top + (bar.heights.0.0 - size.height.0) / 2.0;
                item.frame.origin = Point::new(Points(x), Points(y));
            }
        }
        if let Some(id) = system_title
            && let Some(item) = self.nodes.get_mut(&id)
        {
            let (x, w) = room;
            let (y, h) = if large_title {
                (top + bar.heights.0.0, bar.heights.1.0 - bar.heights.0.0)
            } else {
                (top, bar.heights.0.0)
            };
            item.frame = Bounds::new(
                Point::new(Points(x), Points(y)),
                Size::new(Points(w.max(0.0)), Points(h)),
            );
        }
    }

    /// A window of the app's own is `size` points: its views are clipped to
    /// that, not to the main window's viewport.
    pub(crate) fn set_window_size(&mut self, root: NodeId, size: Size<Points>) {
        self.window_sizes.insert(root, size);
    }

    /// The size `set_window_size` gave window `root`, if any.
    #[cfg(feature = "agent")]
    pub(crate) fn window_size(&self, root: NodeId) -> Option<Size<Points>> {
        self.window_sizes.get(&root).copied()
    }

    /// The screens stack `id` shows, bottom to top (without those a back
    /// popped).
    fn screens(&self, id: NodeId) -> Vec<NodeId> {
        self.children
            .get(&id)
            .map(|c| {
                c.iter()
                    .copied()
                    .filter(|s| !self.popped.contains(s))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether view `id` is on a stack's page that does not show: one a
    /// newer page covers, or one a back popped.
    pub(crate) fn on_covered_page(&self, id: NodeId) -> bool {
        let mut at = id;
        while let Some(parent) = self.nodes.get(&at).and_then(|v| v.parent) {
            if self.kind(parent) == Some(ViewKind::Stack)
                && self.screens(parent).last() != Some(&at)
            {
                return true;
            }
            at = parent;
        }
        false
    }

    /// Whether view `id` is inside the newest modal over its window, or
    /// no modal is over it: where the desktops and the web keep the
    /// keyboard's reach ([`Self::focus_scope`]).
    pub(crate) fn in_focus_scope(&self, id: NodeId) -> bool {
        self.focus_scope(self.window_of(id))
            .is_none_or(|scope| self.within(id, scope))
    }

    /// What going back does now, as a platform's back does it: in the
    /// newest modal (else the whole screen) the innermost stack that can go
    /// back and is laid out with a size (`shown_in_layout`) pops its top
    /// screen, or asks it when it prevents going back;
    /// without one, the newest modal asks to close.
    pub(crate) fn back_target(&self) -> Back {
        self.back_target_among(&self.attached())
    }

    /// [`Screen::back_target`] in one window, by its root.
    pub(crate) fn back_target_in(&self, window: NodeId) -> Back {
        let mut attached = self.attached();
        attached.retain(|id| self.window_of(*id) == window);
        self.back_target_among(&attached)
    }

    fn back_target_among(&self, attached: &[NodeId]) -> Back {
        let modal = self.modals_among(attached).last().copied();
        let can_go_back = |stack: NodeId| {
            let screens = self.screens(stack);
            screens.len() >= 2
                || screens
                    .last()
                    .is_some_and(|s| self.nodes.get(s).is_some_and(|v| v.prevent_back))
        };
        let stacks: Vec<NodeId> = attached
            .iter()
            .copied()
            .filter(|id| {
                self.kind(*id) == Some(ViewKind::Stack)
                    && modal.is_none_or(|m| self.is_inside(*id, m))
                    && can_go_back(*id)
                    && self.chain_shown(*id)
            })
            .collect();
        let innermost = stacks
            .iter()
            .copied()
            .find(|s| !stacks.iter().any(|o| o != s && self.is_inside(*o, *s)));
        if let Some(stack) = innermost
            && let Some(&top) = self.screens(stack).last()
        {
            return if self.nodes.get(&top).is_some_and(|v| v.prevent_back) {
                Back::Ask(top)
            } else {
                Back::Pop(top)
            };
        }
        match modal {
            Some(modal) => Back::Close {
                modal,
                close_on_escape: self.nodes.get(&modal).is_some_and(|v| v.close_on_escape),
            },
            None => Back::Nothing,
        }
    }

    /// Whether `id` and its ancestors up to its window's root (or the app
    /// root, for a view outside the windows) have a frame. A Rust app root's
    /// component host above the window has no box of its own: it says
    /// nothing of what shows.
    fn chain_shown(&self, id: NodeId) -> bool {
        let mut at = id;
        loop {
            if at == ROOT {
                return true;
            }
            let Some(node) = self.nodes.get(&at) else {
                return true;
            };
            if node.frame.is_empty() {
                return false;
            }
            if self.is_window(at) {
                return true;
            }
            match node.parent {
                Some(parent) => at = parent,
                None => return true,
            }
        }
    }

    /// How many backs the screen holds, as the web counts its history
    /// entries: a presented modal each, and each shown stack's screens over
    /// its bottom one.
    pub(crate) fn back_depth(&self) -> usize {
        self.attached()
            .into_iter()
            .map(|id| match self.kind(id) {
                Some(ViewKind::Modal) if !self.is_window(id) => 1,
                Some(ViewKind::Stack) if self.chain_shown(id) => {
                    self.screens(id).len().saturating_sub(1)
                }
                _ => 0,
            })
            .sum()
    }

    /// A back popped `screen` natively: it is gone until the app removes it.
    pub(crate) fn pop(&mut self, screen: NodeId) {
        self.popped.insert(screen);
    }

    /// A back closed `modal` natively.
    pub(crate) fn close(&mut self, modal: NodeId) {
        self.closed.insert(modal);
    }

    /// The modals presented since the last call (not the windows of the
    /// app's own: the platform shows those in windows of their own).
    pub(crate) fn take_presented(&mut self) -> Vec<NodeId> {
        let mut presented = std::mem::take(&mut self.presented);
        presented.retain(|id| !self.is_window(*id));
        presented
    }

    /// The modals presented since the last [`Screen::take_presented`],
    /// which it leaves for that call.
    pub(crate) fn presenting(&self) -> Vec<NodeId> {
        let mut presented = self.presented.clone();
        presented.retain(|id| !self.is_window(*id));
        presented
    }

    /// Whether view `id` is still in the tree: attached up to the root,
    /// with nothing on the way a back closed natively.
    pub(crate) fn in_tree(&self, mut id: NodeId) -> bool {
        loop {
            if id == ROOT {
                return true;
            }
            if self.closed.contains(&id) {
                return false;
            }
            match self.nodes.get(&id).and_then(|v| v.parent) {
                Some(parent) => id = parent,
                None => return false,
            }
        }
    }

    /// Whether `id` is the root of a window of the app's own.
    pub(crate) fn is_window(&self, id: NodeId) -> bool {
        self.windows.iter().any(|(root, _)| *root == id)
    }

    /// The root of the window view `id` is in: a window of the app's own,
    /// else the main window's root.
    pub(crate) fn window_of(&self, mut id: NodeId) -> NodeId {
        loop {
            if self.is_window(id) {
                return id;
            }
            match self.nodes.get(&id).and_then(|v| v.parent) {
                Some(parent) => id = parent,
                None => return ROOT,
            }
        }
    }

    /// Whether view `id` is in an overlay the platform shows beyond its root
    /// view (`ViewProps::beyond_root`: a desktop's popup window), which its
    /// window's bounds do not hide.
    #[cfg_attr(not(feature = "agent"), allow(dead_code))]
    pub(crate) fn beyond_root(&self, mut id: NodeId) -> bool {
        loop {
            let Some(view) = self.nodes.get(&id) else {
                return false;
            };
            if view.beyond_root {
                return true;
            }
            match view.parent {
                Some(parent) => id = parent,
                None => return false,
            }
        }
    }

    /// Where the window that view `id` is in lies, in the root's points: the
    /// edges an edge pan starts at. `None` before the window has a size.
    pub(crate) fn window_area(&self, id: NodeId) -> Option<Bounds<Points>> {
        let window = self.window_of(id);
        let size = self.window_sizes.get(&window).copied().or(self.viewport)?;
        let origin = match window {
            ROOT => Point::default(),
            own => self
                .bounds_in_root(own)
                .map_or(Point::default(), |b| b.origin),
        };
        Some(Bounds::new(origin, size))
    }

    /// The ids of the app's open windows, in opening order.
    #[cfg(feature = "agent")]
    pub(crate) fn window_ids(&self) -> Vec<String> {
        self.windows.iter().map(|(_, id)| id.clone()).collect()
    }

    /// The root of the window the app calls `id`, while it is open.
    pub(crate) fn window_root(&self, id: &str) -> Option<NodeId> {
        self.windows
            .iter()
            .find(|(_, own)| own == id)
            .map(|(root, _)| *root)
    }

    /// Window `root` (the main window's root, or a window of the app's
    /// own's) is on screen (`!hidden`) or not (minimized, hidden, closed by
    /// a policy until the app removes it).
    pub(crate) fn set_window_hidden(&mut self, root: NodeId, hidden: bool) {
        if root == ROOT {
            self.main_hidden = hidden;
        } else if hidden {
            self.hidden_windows.insert(root);
        } else {
            self.hidden_windows.remove(&root);
        }
    }

    /// Node `id` left the tree: when it was a window's root, the window
    /// closed.
    fn forget_window(&mut self, id: NodeId) {
        self.windows.retain(|(root, _)| *root != id);
        self.hidden_windows.remove(&id);
        self.window_sizes.remove(&id);
    }

    /// The window the app asked for a back in since the last call.
    pub(crate) fn take_back_asked(&mut self) -> Option<NodeId> {
        std::mem::take(&mut self.back_asked)
    }

    /// The dialogs shown so far, in order (`AlertDialog.show`, action sheets).
    pub fn dialogs(&self) -> &[AlertDialogRequest] {
        &self.dialogs
    }

    /// Whether the app closed the dialog with this id itself
    /// (`DialogCloser::close`): it is no longer up, and no step answers it.
    pub fn dialog_closed(&self, id: u32) -> bool {
        self.closed_dialogs.contains(&id)
    }

    /// Where the oldest dialog neither answered nor closed is.
    fn pending_dialog_at(&self) -> Option<usize> {
        (self.answered..self.dialogs.len())
            .find(|&at| !self.closed_dialogs.contains(&self.dialogs[at].id))
    }

    /// The oldest dialog neither answered nor closed yet.
    pub(crate) fn pending_dialog(&self) -> Option<&AlertDialogRequest> {
        self.pending_dialog_at().map(|at| &self.dialogs[at])
    }

    /// The oldest dialog was answered.
    pub(crate) fn answered(&mut self) {
        self.answered = self
            .pending_dialog_at()
            .map_or(self.dialogs.len(), |at| at + 1);
    }

    /// The picks the app asked for so far, in order (`Picker.pickImages`,
    /// `Picker.pickFiles`).
    pub fn picks(&self) -> Vec<nsh_core::picker::Pick> {
        self.picks
            .iter()
            .map(|(_, request)| request.clone())
            .collect()
    }

    /// The oldest pick not answered yet: its request's id and what it
    /// asks.
    pub(crate) fn pending_pick(&self) -> Option<(u32, nsh_core::picker::Pick)> {
        self.picks.get(self.picks_answered).cloned()
    }

    /// The oldest pick was answered.
    pub(crate) fn picked(&mut self) {
        self.picks_answered = (self.picks_answered + 1).min(self.picks.len());
    }

    /// The clipboard's text.
    pub fn clipboard(&self) -> Option<&str> {
        self.clipboard.as_ref().map(|item| item.text.as_str())
    }

    /// The item on the clipboard, every format the app put there
    /// (`Clipboard.write`); text alone is an item without HTML.
    pub fn clipboard_item(&self) -> Option<&ClipboardItem> {
        self.clipboard.as_ref()
    }

    pub(crate) fn set_clipboard(&mut self, text: Option<String>) {
        self.clipboard = text.map(|text| {
            let mut item = ClipboardItem::default();
            item.text = text;
            item
        });
    }

    /// The clipboard reads asked since the last call.
    pub(crate) fn take_clipboard_reads(&mut self) -> Vec<(u32, bool)> {
        std::mem::take(&mut self.clipboard_reads)
    }

    /// What the app asked that only a real platform answers, since the
    /// last call.
    pub(crate) fn take_image_infos(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.image_infos)
    }

    /// Ends the loads of the images whose source `fails` picks, as failed:
    /// the views and their sources, in no particular order. A view's next
    /// source loads again.
    pub(crate) fn fail_images(&mut self, fails: impl Fn(&str) -> bool) -> Vec<(NodeId, Arc<str>)> {
        let mut failed = Vec::new();
        self.loading_images.retain(|id, uri| {
            let fail = fails(uri);
            if fail {
                failed.push((*id, uri.clone()));
            }
            !fail
        });
        failed
    }

    /// The URLs the app had the system open (`openUrl`, a `TextView`'s
    /// links), in order: what reached the platform, past the URL check,
    /// the `openUrl` capability and the embedding app's URL handler.
    pub fn opened_urls(&self) -> &[String] {
        &self.opened_urls
    }

    /// The requests on local paths that reached the platform, in order
    /// (`FileDialog`, `open_path`, `reveal_path`,
    /// `move_to_trash`; only once the environment has
    /// [`nsh_core::platform::Environment::file_requests`]).
    pub fn file_requests(&self) -> &[nsh_core::file_dialog::FileRequest] {
        &self.file_requests
    }

    /// The requests on local paths to answer since the last call.
    pub(crate) fn take_file_answers(&mut self) -> Vec<(u32, nsh_core::file_dialog::FileRequest)> {
        std::mem::take(&mut self.file_answers)
    }

    /// The screen color requests to answer since the last call.
    pub(crate) fn take_screen_colors(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.screen_colors)
    }

    /// The `openUrl` requests to answer since the last call.
    pub(crate) fn take_url_opens(&mut self) -> Vec<(u32, String)> {
        std::mem::take(&mut self.url_opens)
    }

    pub(crate) fn take_unsupported(&mut self) -> Vec<&'static str> {
        std::mem::take(&mut self.unsupported)
    }

    /// The views on screen in the order a user's eyes find them: the
    /// topmost modal's first (the last presented), then the rest.
    fn by_layer(&self) -> Vec<NodeId> {
        let attached = self.shown();
        let Some(&top) = self.modals_among(&attached).last() else {
            return attached;
        };
        let (mut first, rest): (Vec<NodeId>, Vec<NodeId>) =
            attached.into_iter().partition(|id| self.within(*id, top));
        first.extend(rest);
        first
    }

    /// The view `selector` matches inside `target` (a text in the button
    /// a press goes to); `None` when the match is `target` itself.
    pub(crate) fn match_inside(&self, selector: &Selector, target: NodeId) -> Option<NodeId> {
        self.resolve(selector)
            .into_iter()
            .find(|id| self.is_inside(*id, target))
    }

    /// Where in `target` a press of what `selector` names lands: the
    /// center of the view it matches inside `target`, as a finger taps the
    /// text it reads. `None` when the match is `target` itself.
    pub(crate) fn press_point(&self, selector: &Selector, target: NodeId) -> Option<Point<Points>> {
        let inner = self.bounds_in_root(self.match_inside(selector, target)?)?;
        let outer = self.bounds_in_root(target)?;
        Some(nsh_core::geometry::point(
            inner.origin.x - outer.origin.x + inner.size.width / 2.0,
            inner.origin.y - outer.origin.y + inner.size.height / 2.0,
        ))
    }

    pub(crate) fn is_inside(&self, mut id: NodeId, ancestor: NodeId) -> bool {
        while let Some(parent) = self.nodes.get(&id).and_then(|v| v.parent) {
            if parent == ancestor {
                return true;
            }
            id = parent;
        }
        false
    }

    fn kind(&self, id: NodeId) -> Option<ViewKind> {
        self.nodes.get(&id)?.kind
    }

    /// Whether `id` is a header item no platform shows: without a system
    /// bar (the desktops, the web) a screen shows its `header` item alone,
    /// and hides its `headerLeft`, `headerRight` and `headerTitle` (as
    /// nsh-platform-linux's, -macos's and -windows's screens do), which iOS and Android
    /// place in their bar. With a native bar it is the other way round: the
    /// `header` item is never placed, nor are the bar's items while the
    /// header is hidden (as [`Screen::reading_children`] leaves them out), so
    /// they take no press either.
    fn unplaced(&self, id: NodeId) -> bool {
        if self.kind(id) != Some(ViewKind::HeaderItem) {
            return false;
        }
        let screen = self.nodes.get(&id).and_then(|v| v.parent);
        if self.native_header == Some(true) {
            return screen
                .and_then(|screen| self.headers.get(&screen))
                .is_some_and(|header| {
                    Some(id) == header.header_view
                        || (!header.header_visible
                            && [header.left, header.right, header.title].contains(&Some(id)))
                });
        }
        self.system_bar.is_none()
            && screen
                .and_then(|screen| self.drawn_headers.get(&screen))
                .is_some_and(|header| *header != Some(id))
    }

    /// The texts on screen, in tree order (a scroll view's content in
    /// screen order).
    pub fn texts(&self) -> Vec<&str> {
        self.shown()
            .into_iter()
            .filter_map(|id| self.nodes.get(&id)?.text.as_deref())
            .collect()
    }

    /// Whether a view on screen shows the text `text` (spaces around it
    /// aside).
    pub fn shows(&self, text: &str) -> bool {
        self.texts().iter().any(|t| t.trim() == text)
    }

    /// Whether a view on screen matches `selector` (the module
    /// `selector`'s: `id:<testID>`, `label:<label>`, `text:<text>`,
    /// `role:<role>[<name>]`, `view:<id>`, a bare string; ` >> ` looks
    /// inside, `nth=<n>` picks); an error for a selector that does not
    /// parse.
    pub fn matches(&self, selector: &str) -> Result<bool, String> {
        self.count(selector).map(|n| n > 0)
    }

    /// How many views on screen match `selector` ([`Screen::matches`]).
    pub fn count(&self, selector: &str) -> Result<usize, String> {
        Ok(self.resolve(&Selector::parse(selector)?).len())
    }

    /// The text each view on screen `selector` matches shows, one string
    /// per match in [`Screen::count`]'s order: the text [`Screen::texts`]
    /// lists of the view and of the views inside it, joined in that order
    /// with nothing between. Only what shows is in it, as in `texts()`: a
    /// view hidden (`visibility: hidden`), clipped away or of no size is
    /// left out, and so is a text's hidden run. A text's nested texts are
    /// in its characters, and each of its inline views stands where it is
    /// in it (`texts()` keeps the inline view's placeholder, U+FFFC, in the
    /// text and lists the inline view's text after it). Nothing is trimmed
    /// and no label read; an input's text is [`Screen::input_text`]'s, not
    /// part of it.
    pub fn match_texts(&self, selector: &str) -> Result<Vec<String>, String> {
        let selector = Selector::parse(selector)?;
        let shown: HashSet<NodeId> = self.shown().into_iter().collect();
        Ok(self
            .resolve(&selector)
            .into_iter()
            .map(|id| {
                let mut out = String::new();
                self.shown_text(id, &shown, &mut out);
                out
            })
            .collect())
    }

    /// Appends the text `id` and the views inside it show
    /// ([`Screen::match_texts`]) to `out`; `shown` is [`Screen::shown`].
    fn shown_text(&self, id: NodeId, shown: &HashSet<NodeId>, out: &mut String) {
        let Some(view) = self.nodes.get(&id) else {
            return;
        };
        if let Some(span) = &view.span {
            // Its characters are its text view's.
            if shown.contains(&id)
                && let Some(text) = self
                    .nodes
                    .get(&span.view)
                    .and_then(|v| v.attributed.as_deref())
            {
                self.shown_run(span.view, text, span.start..span.end, shown, out);
            }
            return;
        }
        // A text's spans are in its characters, and its first inline views
        // where its placeholders are.
        let mut inline = 0;
        if shown.contains(&id) {
            match view.attributed.as_deref() {
                Some(text) => inline = self.shown_run(id, text, 0..u32::MAX, shown, out),
                None => out.push_str(view.text.as_deref().unwrap_or_default()),
            }
        }
        // In the order `texts()` lists them (a stack's top screen, a
        // scroll view's content in screen order).
        for child in self
            .reading_children(id)
            .into_iter()
            .filter(|c| self.nodes.get(c).is_none_or(|v| v.span.is_none()))
            .skip(inline)
        {
            self.shown_text(child, shown, out);
        }
    }

    /// The views inside text view `id`, in tree order, without its spans:
    /// its inline views first, as the core inserts them.
    fn views_in(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.children
            .get(&id)
            .into_iter()
            .flatten()
            .copied()
            .filter(|c| self.nodes.get(c).is_none_or(|v| v.span.is_none()))
    }

    /// Appends the characters text view `id` shows of its `text` in UTF-16
    /// range `range`, as [`nsh_core::AttributedText::visible_text`] gives
    /// them (no hidden run, nor the empty attachments and glue that pad a
    /// span), with what its inline view shows in place of each
    /// attachment's placeholder (its views in order). Returns how many of
    /// its inline views it took.
    fn shown_run(
        &self,
        id: NodeId,
        text: &nsh_core::AttributedText,
        range: std::ops::Range<u32>,
        shown: &HashSet<NodeId>,
        out: &mut String,
    ) -> usize {
        let inline = |a: &nsh_core::TextAttachment| a.height > Points::ZERO;
        let mut nth = text
            .attachments
            .iter()
            .filter(|a| a.index < range.start && inline(a))
            .count();
        let mut at = 0;
        for c in text.text.chars() {
            let here = at;
            at += c.len_utf16() as u32;
            if here < range.start {
                continue;
            }
            if here >= range.end {
                break;
            }
            if c == nsh_core::ATTACHMENT_CHAR {
                match text.attachments.binary_search_by_key(&here, |a| a.index) {
                    Ok(i) if inline(&text.attachments[i]) => {
                        // It shows where the model places it, as `texts()`
                        // lists it.
                        if let Some(view) = self.views_in(id).nth(nth) {
                            self.shown_text(view, shown, out);
                        }
                        nth += 1;
                    }
                    // A span's padding.
                    Ok(_) => {}
                    // The character itself, in the app's text.
                    Err(_) if !text.hidden_at(here) => out.push(c),
                    Err(_) => {}
                }
            } else if !text.hidden_at(here) && !text.is_padding_glue(here, c) {
                out.push(c);
            }
        }
        nth
    }

    /// The commands sent so far, in order, with the view each went to
    /// (since the last [`Screen::clear_commands`]).
    pub fn commands(&self) -> &[(NodeId, Command)] {
        &self.commands
    }

    /// Whether the command `command` was sent (since the last
    /// [`Screen::clear_commands`]).
    pub fn sent(&self, command: &Command) -> bool {
        self.commands.iter().any(|(_, c)| c == command)
    }

    /// Forgets the commands sent so far: [`Screen::commands`] and
    /// [`Screen::sent`] see only those sent afterwards. What the commands
    /// did stays (the clipboard, the focus, scroll offsets). The record
    /// otherwise grows with every command, for as long as the test runs.
    pub fn clear_commands(&mut self) {
        // A new vector, not `clear`: the old one's capacity goes too.
        self.commands = Vec::new();
    }

    /// The view a press on `selector` goes to ([`Screen::matches`]'s
    /// selectors): the matching view, or its nearest ancestor that hears
    /// presses (a text inside a button). `None` when none matches, or it is
    /// disabled; an error for a selector that does not parse or matches
    /// views a press would reach apart.
    pub fn press_target(&self, selector: &str) -> Result<Option<NodeId>, String> {
        let parsed = Selector::parse(selector)?;
        match self.pressable(&parsed) {
            Pick::One(id) => Ok(Some(id)),
            Pick::None | Pick::Disabled => Ok(None),
            Pick::Many(n) => Err(format!("`{selector}` matches {n} views")),
        }
    }

    #[cfg(feature = "agent")]
    pub(crate) fn semantic_input_text(&self, id: NodeId) -> Option<&str> {
        self.nodes.get(&id)?.value_text.as_deref()
    }

    #[cfg(feature = "agent")]
    pub(crate) fn input_cover(&self, id: NodeId) -> Option<NodeId> {
        let at = self.visible_bounds_in_root(id)?.center();
        if !self.receives_pointer(id) {
            // Composite editors place the caret through their own hit layer.
            return self.covering(id, at);
        }
        let hit = self.hit_pointer_for(id, at);
        (hit != id && !self.is_inside(hit, id) && !self.is_inside(id, hit)).then_some(hit)
    }

    /// The text of the input `selector` names ([`Screen::matches`]'s
    /// selectors; `text:` matches an input's text or placeholder); an
    /// error when it names several.
    pub fn input_text(&self, selector: &str) -> Result<Option<&str>, String> {
        let parsed = Selector::parse(selector)?;
        match self.input_view(&parsed) {
            Pick::One(id) => Ok(self
                .nodes
                .get(&id)
                .and_then(|v| v.value_text.as_deref())
                .or_else(|| self.input(id).map(|input| input.text.as_str()))),
            Pick::Many(n) => Err(format!("`{selector}` matches {n} inputs")),
            Pick::None | Pick::Disabled => Ok(None),
        }
    }

    /// The text the input `selector` names holds in its native field, even
    /// when [`Screen::input_text`] reads an accessibility value in its
    /// place (a composed editor's sink); an error when it names several.
    pub fn input_field_text(&self, selector: &str) -> Result<Option<&str>, String> {
        let parsed = Selector::parse(selector)?;
        match self.input_view(&parsed) {
            Pick::One(id) => Ok(self.input(id).map(|input| input.text.as_str())),
            Pick::Many(n) => Err(format!("`{selector}` matches {n} inputs")),
            Pick::None | Pick::Disabled => Ok(None),
        }
    }

    /// The input `selector` names, as [`Screen::input_text`] finds it.
    #[cfg(feature = "agent")]
    pub(crate) fn input_id(&self, selector: &str) -> Result<Option<NodeId>, String> {
        let parsed = Selector::parse(selector)?;
        match self.input_view(&parsed) {
            Pick::One(id) => Ok(Some(id)),
            Pick::Many(n) => Err(format!("`{selector}` matches {n} inputs")),
            Pick::None | Pick::Disabled => Ok(None),
        }
    }

    /// Whether the view `selector` names takes input: neither it nor a view
    /// around it is disabled, and an input is editable; an error when none
    /// or several match.
    pub fn enabled(&self, selector: &str) -> Result<bool, String> {
        let parsed = Selector::parse(selector)?;
        match self.resolve(&parsed)[..] {
            [id] => {
                Ok(!self.disabled_from(id, None)
                    && self.input(id).is_none_or(|i| i.config.editable))
            }
            [] => Err(crate::failure::not_found("view", selector)),
            ref all => Err(format!("`{selector}` matches {} views", all.len())),
        }
    }

    /// Whether the view `selector` names is in a selectable view (it or a
    /// view around it is one: a `View` with `selectable`, a selectable
    /// `TextView`); an error when none or several match.
    pub fn in_selectable_view(&self, selector: &str) -> Result<bool, String> {
        let parsed = Selector::parse(selector)?;
        match self.resolve(&parsed)[..] {
            [mut id] => loop {
                let Some(view) = self.nodes.get(&id) else {
                    return Ok(false);
                };
                if view.selectable_view {
                    return Ok(true);
                }
                match view.parent {
                    Some(parent) => id = parent,
                    None => return Ok(false),
                }
            },
            [] => Err(crate::failure::not_found("view", selector)),
            ref all => Err(format!("`{selector}` matches {} views", all.len())),
        }
    }

    /// The selectable view a press on view `id` selects in: the outermost
    /// view around it (or itself) that is one, unless `id` is a text kept
    /// out (`selectable={false}`).
    pub(crate) fn selection_area(&self, id: NodeId) -> Option<NodeId> {
        let kept_out = self
            .nodes
            .get(&id)
            .and_then(|v| v.attributed.as_ref())
            .is_some_and(|t| t.selectable == Some(false));
        if kept_out {
            return None;
        }
        let mut found = None;
        let mut at = Some(id);
        while let Some(view) = at.and_then(|id| self.nodes.get(&id)) {
            if view.selectable_view {
                found = at;
            }
            at = view.parent;
        }
        found
    }

    /// True if view `id` is an `Input` or sits inside one.
    pub(crate) fn in_input(&self, id: NodeId) -> bool {
        let mut at = Some(id);
        while let Some(view) = at.and_then(|id| self.nodes.get(&id)) {
            if view.kind == Some(ViewKind::Input) {
                return true;
            }
            at = view.parent;
        }
        false
    }

    /// Whether the text view `id` continues the text before it
    /// (`continuesText`).
    pub(crate) fn continues_text(&self, id: NodeId) -> bool {
        self.nodes.get(&id).is_some_and(|v| v.continues_text)
    }

    /// Every line selectable view `area` shows, when it mounts only those
    /// in view (`ViewProps::selection_document`).
    pub(crate) fn selection_document(
        &self,
        area: NodeId,
    ) -> Option<nsh_core::selection::SelectionDocument> {
        self.nodes.get(&area)?.selection_document.clone()
    }

    /// The line of its area's document text view `id` shows.
    pub(crate) fn document_line(&self, id: NodeId) -> Option<u32> {
        self.nodes.get(&id)?.document_line
    }

    /// The texts of selectable view `area` that take part in its selection,
    /// in document order, as the backends list them
    /// (`selection::list_texts`): each text view, its text, its content box
    /// in `area`'s points and the list marker beside it. Hidden views and
    /// texts kept out (`selectable={false}`) are left out.
    pub(crate) fn area_texts(&self, area: NodeId) -> Vec<AreaText> {
        nsh_core::selection::list_texts(&AreaViews(self), &area)
            .into_iter()
            .map(|t| (t.view, t.text, t.frame, t.hit_frame, t.marker))
            .collect()
    }

    /// Whether the view `selector` names is selected (its accessibility
    /// state, or a canvas node's `selected`); an error when none or several
    /// match.
    pub fn selected(&self, selector: &str) -> Result<bool, String> {
        let parsed = Selector::parse(selector)?;
        match self.resolve(&parsed)[..] {
            [id] => Ok(self.nodes.get(&id).is_some_and(|v| v.selected)),
            [] => Err(crate::failure::not_found("view", selector)),
            ref all => Err(format!("`{selector}` matches {} views", all.len())),
        }
    }

    /// The accessibility state of the view `selector` names (its
    /// `accessibilityState`: a toggle button's `pressed`, a page's
    /// `current`, ...); an error when none or several match.
    pub fn accessibility_state(&self, selector: &str) -> Result<AccessibilityState, String> {
        let parsed = Selector::parse(selector)?;
        match self.resolve(&parsed)[..] {
            [id] => Ok(self
                .nodes
                .get(&id)
                .map(|v| v.accessibility_state)
                .unwrap_or_default()),
            [] => Err(crate::failure::not_found("view", selector)),
            ref all => Err(format!("`{selector}` matches {} views", all.len())),
        }
    }

    /// The level of the view `selector` names (its `accessibilityLevel`:
    /// a heading's, a tree item's depth); an error when none or several
    /// match.
    pub fn accessibility_level(&self, selector: &str) -> Result<Option<u32>, String> {
        let parsed = Selector::parse(selector)?;
        match self.resolve(&parsed)[..] {
            [id] => Ok(self.nodes.get(&id).and_then(|v| v.level)),
            [] => Err(crate::failure::not_found("view", selector)),
            ref all => Err(format!("`{selector}` matches {} views", all.len())),
        }
    }

    /// The description of the view `selector` names (its
    /// `accessibilityDescription`: a dialog's message), which screen
    /// readers read after its name; an error when none or several match.
    pub fn accessibility_description(&self, selector: &str) -> Result<Option<String>, String> {
        let parsed = Selector::parse(selector)?;
        match self.resolve(&parsed)[..] {
            [id] => Ok(self
                .nodes
                .get(&id)
                .and_then(|v| v.description.as_deref().map(str::to_owned))),
            [] => Err(crate::failure::not_found("view", selector)),
            ref all => Err(format!("`{selector}` matches {} views", all.len())),
        }
    }

    /// The orientation the view `selector` names reports to assistive
    /// technologies (a tab list's, ARIA's `aria-orientation`); `None` for a
    /// view without one. An error when none or several match.
    pub fn accessibility_orientation(
        &self,
        selector: &str,
    ) -> Result<Option<nsh_core::geometry::Axis>, String> {
        let id = self.id(selector)?;
        Ok(self.nodes.get(&id).and_then(|v| v.orientation))
    }

    /// The detent the dialog `selector` names rests at as an iOS sheet
    /// with `detents` (`presentation` `"pageSheet"` / `"formSheet"`): the
    /// app's `detent`, else `defaultDetent`, else the smallest, until the
    /// user moves it ([`crate::Headless::set_sheet_detent`]); `None` for a
    /// dialog that is no such sheet. An error when none or several match.
    pub fn sheet_detent(&self, selector: &str) -> Result<Option<SheetDetent>, String> {
        let id = self.id(selector)?;
        let screen = self.viewport.map_or(Points(0.0), |size| size.height);
        Ok(self
            .nodes
            .get(&id)
            .and_then(|v| v.sheet.as_ref())
            .and_then(|sheet| sheet.resting(screen)))
    }

    /// Whether the dialog `selector` names shows the system's grabber as an
    /// iOS sheet with `detents`. An error when none or several match.
    pub fn sheet_grabber(&self, selector: &str) -> Result<bool, String> {
        let id = self.id(selector)?;
        Ok(self
            .nodes
            .get(&id)
            .and_then(|v| v.sheet.as_ref())
            .is_some_and(|sheet| sheet.grabber))
    }

    /// The user moved the sheet `id` to `detent`, one of its `detents`.
    pub(crate) fn move_sheet(&mut self, id: NodeId, detent: SheetDetent) -> Result<(), String> {
        let sheet = self
            .nodes
            .get_mut(&id)
            .and_then(|v| v.sheet.as_mut())
            .ok_or("not a dialog presented as a sheet with detents")?;
        if !sheet.detents.contains(&detent) {
            return Err(format!(
                "{detent:?} is not one of the sheet's detents {:?}",
                sheet.detents
            ));
        }
        sheet.resting = Some(detent);
        Ok(())
    }

    /// The id of the one view `selector` names: what
    /// [`Screen::active_descendant`] and [`Screen::accessibility_controls`]
    /// give; an error when none or several match.
    pub fn id(&self, selector: &str) -> Result<NodeId, String> {
        let parsed = Selector::parse(selector)?;
        match self.resolve(&parsed)[..] {
            [id] => Ok(id),
            [] => Err(crate::failure::not_found("view", selector)),
            ref all => Err(format!("`{selector}` matches {} views", all.len())),
        }
    }

    /// The view the view `selector` names has as its active descendant
    /// (its `accessibilityActiveDescendant`: a combo box's highlighted
    /// option), by its id ([`Screen::id`]); an error when none or several
    /// match.
    pub fn active_descendant(&self, selector: &str) -> Result<Option<NodeId>, String> {
        let id = self.id(selector)?;
        Ok(self.nodes.get(&id).and_then(|v| v.active_descendant))
    }

    /// The first view whose content the view `selector` names controls (its
    /// `accessibilityControls`), by its id; see
    /// [`Screen::accessibility_control_targets`] for all controlled views.
    pub fn accessibility_controls(&self, selector: &str) -> Result<Option<NodeId>, String> {
        Ok(self
            .accessibility_control_targets(selector)?
            .first()
            .copied())
    }

    /// The live views whose contents the view `selector` names controls (its
    /// `accessibilityControls`), in declaration order by their ids.
    pub fn accessibility_control_targets(&self, selector: &str) -> Result<&[NodeId], String> {
        let id = self.id(selector)?;
        Ok(self
            .nodes
            .get(&id)
            .map_or(&[][..], |v| v.controls.as_slice()))
    }

    /// The view whose text describes the view `selector` names (its
    /// `accessibilityDescribedBy`: a field's error line), by its id
    /// ([`Screen::id`]); its text is the view's
    /// [`Screen::accessibility_description`]. An error when none or
    /// several match.
    pub fn accessibility_described_by(&self, selector: &str) -> Result<Option<NodeId>, String> {
        let id = self.id(selector)?;
        Ok(self.nodes.get(&id).and_then(|v| v.described_by))
    }

    /// The views on screen `selector` matches, in the order a user's eyes
    /// find them ([`Screen::by_layer`]): each part looks inside what the
    /// one before matched.
    pub(crate) fn resolve(&self, selector: &Selector) -> Vec<NodeId> {
        let layers = self.by_layer();
        let mut scope: Option<Vec<NodeId>> = None;
        for part in &selector.parts {
            let inside = |id: NodeId| {
                scope
                    .as_ref()
                    .is_none_or(|scope| scope.iter().any(|s| self.is_inside(id, *s)))
            };
            let matching = |test: &dyn Fn(NodeId, &View) -> bool| -> Vec<NodeId> {
                layers
                    .iter()
                    .copied()
                    .filter(|id| inside(*id) && self.nodes.get(id).is_some_and(|v| test(*id, v)))
                    .collect()
            };
            let is = |value: &Option<Arc<str>>, want: &str| value.as_deref() == Some(want);
            let mut found = match &part.matcher {
                Matcher::TestId(want) => matching(&|_, v| is(&v.test_id, want)),
                Matcher::Label(want) => {
                    matching(&|_, v| v.label.as_deref().is_some_and(|l| want.matches(l)))
                }
                Matcher::Text(want) => matching(&|_, v| shows_text(v, want)),
                Matcher::Role { role, name } => matching(&|id, v| {
                    v.role != AccessibilityRole::None
                        && v.role.js_name() == role
                        && !self.is_accessibility_hidden(id)
                        && name
                            .as_ref()
                            .is_none_or(|name| name.matches(&self.name(id)))
                }),
                Matcher::View(id) => layers
                    .iter()
                    .copied()
                    .filter(|v| v == id && inside(*v))
                    .collect(),
                Matcher::Any(want) => {
                    let exact = TextMatch::Exact(want.trim().to_owned());
                    let ids = matching(&|_, v| is(&v.test_id, want));
                    let ids = if ids.is_empty() {
                        matching(&|_, v| is(&v.label, want))
                    } else {
                        ids
                    };
                    if ids.is_empty() {
                        matching(&|_, v| shows_text(v, &exact))
                    } else {
                        ids
                    }
                }
            };
            if let Some(n) = part.nth {
                found = found.get(n).copied().into_iter().collect();
            }
            scope = Some(found);
        }
        scope.unwrap_or_default()
    }

    /// The one view the matches of `selector` lead to through `target`
    /// (several matches leading to one view are one).
    fn pick(&self, selector: &Selector, target: impl Fn(NodeId) -> Option<NodeId>) -> Pick {
        let mut targets: Vec<NodeId> = Vec::new();
        for id in self.resolve(selector) {
            if let Some(t) = target(id)
                && !targets.contains(&t)
            {
                targets.push(t);
            }
        }
        match targets[..] {
            [] => Pick::None,
            [one] => Pick::One(one),
            ref all => Pick::Many(all.len()),
        }
    }

    /// The center of canvas node `id` in the root, where it is drawn (the
    /// transforms of its canvas and the views around it applied); `None`
    /// for a view.
    pub(crate) fn canvas_node_center(&self, id: NodeId) -> Option<Point<Points>> {
        if !self.nodes.get(&id)?.canvas_node {
            return None;
        }
        self.drawn_center(id)
    }

    /// The canvas containing the one node `selector` names, and its
    /// center in that canvas's coordinates; `None` for ordinary views.
    pub(crate) fn canvas_node(&self, selector: &Selector) -> Option<(NodeId, Point<Points>)> {
        let [id] = self.resolve(selector)[..] else {
            return None;
        };
        let view = self.nodes.get(&id)?;
        view.canvas_node
            .then_some((view.parent?, view.frame.center()))
    }

    /// The view that takes a pointer at `at` (in the root) instead of
    /// `target`: one drawn over it there, neither in it nor around it.
    /// `None` when the pointer reaches `target` (or a view in it), only
    /// views around it (a target scrolled out of view or of no size, which
    /// a press still reaches as before), or, for a target no pointer can
    /// reach, a view that handles presses or touches itself.
    pub(crate) fn covering(&self, target: NodeId, at: Point<Points>) -> Option<NodeId> {
        let hit = self.hit_pointer_for(target, at);
        let reaches = hit == target || self.is_inside(hit, target) || self.is_inside(target, hit);
        if reaches {
            return None;
        }
        if self.receives_pointer(target) {
            return Some(hit);
        }
        // When the target takes no pointer, a view over it that hears
        // presses or touches itself (a data table's or an editor's input
        // layer) takes the press and places it as the app wants; only one
        // that hears neither swallows it.
        let mut id = hit;
        loop {
            if id == target || self.is_inside(target, id) {
                return Some(hit);
            }
            if self.hears(id, EventKind::Press) || self.hears(id, EventKind::Touch) {
                return None;
            }
            id = self.nodes.get(&id).and_then(|v| v.parent)?;
        }
    }

    /// `id` as a selector a test would write: its test id, else the first
    /// text in it, else `view:<id>`.
    pub(crate) fn selector_of(&self, id: NodeId) -> String {
        if let Some(test_id) = self.nodes.get(&id).and_then(|v| v.test_id.as_deref()) {
            return format!("`id:{test_id}`");
        }
        match self
            .down_to(id, |v| v.text.is_some())
            .and_then(|t| self.nodes.get(&t)?.text.as_deref())
        {
            Some(text) => format!("`{}`", text.trim()),
            None => format!("`view:{id}`"),
        }
    }

    /// Where a press on `target` at `at` (in its window's root) goes when
    /// `target` takes no pointer (it or a view around it has
    /// `pointerEvents: none`): the view around what a pointer there reaches
    /// that hears presses, and the point in it. `None` for a target that
    /// takes a pointer, or when the press would reach it all the same.
    pub(crate) fn routed_press(
        &self,
        target: NodeId,
        at: Point<Points>,
    ) -> Option<(NodeId, Point<Points>)> {
        if self.receives_pointer(target) {
            return None;
        }
        let hit = self.hit_pointer_for(target, at);
        let to = self.up_to(hit, |v| v.events.contains(EventKind::Press))?;
        if to == target {
            return None;
        }
        Some((to, self.local_point(to, at)?))
    }

    /// Whether a pointer can reach `id`: neither it nor a view around it
    /// has `pointerEvents: none` or is hidden, and no view around it takes
    /// touches only for itself (`box-only`).
    pub(crate) fn receives_pointer(&self, id: NodeId) -> bool {
        let mut at = Some(id);
        while let Some(current) = at {
            let Some(view) = self.nodes.get(&current) else {
                break;
            };
            if view.pointer_events == PointerEvents::None
                || view.hidden
                || self.unplaced(current)
                || (current != id && view.pointer_events == PointerEvents::BoxOnly)
            {
                return false;
            }
            at = view.parent;
        }
        true
    }

    /// The view a pointer at `at` reaches when the target is `target`: a
    /// target in an input accessory is hit in that accessory, not in the
    /// screen's content. An accessory is the platform's keyboard-attached
    /// bar, not a view at its place in the content.
    fn hit_pointer_for(&self, target: NodeId, at: Point<Points>) -> NodeId {
        let accessory = self
            .chain(target)
            .into_iter()
            .find(|&id| self.kind(id) == Some(ViewKind::InputAccessory));
        self.hit_pointer_in(at, self.window_of(target), accessory)
    }

    fn hit_pointer_in(
        &self,
        at: Point<Points>,
        window: NodeId,
        accessory: Option<NodeId>,
    ) -> NodeId {
        let order = self.attached();
        let attached: HashSet<NodeId> = order.iter().copied().collect();
        // The dialogs presented over this window first, the last one on
        // top: a dialog is over its window wherever its node is in the
        // tree, so the views around that node (a card that clips) take no
        // part in where it is hit.
        let dialogs = self
            .modals_among(&order)
            .into_iter()
            .rev()
            .filter(|id| self.window_of(*id) == window);
        // The root is the platform's, at the root's origin.
        let local = |id: NodeId| match self.nodes.contains_key(&id) {
            true => self.local_point(id, at),
            false => Some(at),
        };
        for dialog in dialogs {
            if let Some(hit) = local(dialog).and_then(|p| self.hit_in(dialog, p, &attached)) {
                return hit;
            }
        }
        if let Some(accessory) = accessory {
            return local(accessory)
                .and_then(|p| self.hit_in(accessory, p, &attached))
                .unwrap_or(accessory);
        }
        local(window)
            .and_then(|p| self.hit_in(window, p, &attached))
            .unwrap_or(window)
    }

    /// The view a pointer reaches in `id` (it or a view it holds), the
    /// pointer at `at` in `id`'s own box ([`Screen::local_point`]): each
    /// child takes it past its origin with its transform undone, as the
    /// platforms hit views where they are drawn, their hit slop included.
    fn hit_in(&self, id: NodeId, at: Point<Points>, attached: &HashSet<NodeId>) -> Option<NodeId> {
        let view = self.nodes.get(&id);
        let receives = view.map_or(PointerEvents::Auto, |v| v.pointer_events);
        if receives == PointerEvents::None || view.is_some_and(|v| v.hidden) || self.unplaced(id) {
            return None;
        }
        let window = id == ROOT || self.is_window(id);
        // Outside its clip path, neither it nor what it holds.
        if let Some(view) = view
            && let Some(clip) = &view.clip_path
            && !clip.contains(view.frame.size, at)
        {
            return None;
        }
        // Unclipped children can receive a pointer outside their parent's box.
        let area = view.map_or_else(HitArea::default, |v| {
            let clips = v.clips || v.scroll.is_some();
            hit_area(at, v.frame.size, v.hit_slop, None, clips, false)
        });
        if receives != PointerEvents::BoxOnly
            && (window || area.children)
            && let Some(children) = self.children.get(&id)
        {
            // Header items are in the bar the platform draws over a
            // screen's content (a large title's header included), wherever
            // they are among its children: they are on top.
            // A list's sticky cells draw over its other cells.
            let placed = |c: &NodeId| self.kind(*c) == Some(ViewKind::HeaderItem);
            let pinned = |c: &NodeId| !placed(c) && self.is_sticky(*c);
            let order = children
                .iter()
                .rev()
                .filter(|c| placed(c))
                .chain(children.iter().rev().filter(|c| pinned(c)))
                .chain(children.iter().rev().filter(|c| !placed(c) && !pinned(c)));
            for &child in order {
                // A span has its text's bounds here, not its characters':
                // the pointer reaches the text, or the last span would
                // cover its siblings.
                let node = self
                    .nodes
                    .get(&child)
                    .is_some_and(|v| v.canvas_node || v.span.is_some());
                // Windows are windows of their own; dialogs were tried
                // first. Input accessories are
                // keyboard-attached platform chrome, not content here.
                if node
                    || !attached.contains(&child)
                    || matches!(
                        self.kind(child),
                        Some(ViewKind::Modal | ViewKind::InputAccessory)
                    )
                {
                    continue;
                }
                // A child its transform flattens to a line takes nothing.
                if let Some(hit) = self
                    .child_point(child, at)
                    .and_then(|p| self.hit_in(child, p, attached))
                {
                    return Some(hit);
                }
            }
        }
        ((window || area.in_slop) && receives != PointerEvents::BoxNone).then_some(id)
    }

    /// The view a press on the selector's match goes to: it, or its nearest
    /// pressable ancestor (a text inside a button); [`Pick::Disabled`] when
    /// it or a view on the way is disabled.
    pub(crate) fn pressable(&self, selector: &Selector) -> Pick {
        let matches = self.resolve(selector);
        if let [id] = matches[..]
            && let Some(at) = self.canvas_node_center(id)
        {
            let Some(target) = self.up_to(self.hit_pointer_for(id, at), |v| {
                v.events.contains(EventKind::Press)
            }) else {
                return Pick::None;
            };
            return if self.disabled_from(target, None) {
                Pick::Disabled
            } else {
                Pick::One(target)
            };
        }
        if !matches.is_empty()
            && matches.iter().all(|id| {
                let target = self.up_to(*id, |v| v.events.contains(EventKind::Press));
                self.disabled_from(*id, target)
            })
        {
            return Pick::Disabled;
        }
        self.pick(selector, |id| {
            let pressable = |v: &View| v.events.contains(EventKind::Press);
            // A view in no pressable one that holds a combobox (a
            // `Select`'s root, which its `testID` names): its trigger, as
            // a `Button`'s `testID` names what the user presses.
            let id = match self.up_to(id, pressable) {
                Some(_) => id,
                None => self.down_to(id, |v| {
                    v.role == AccessibilityRole::Combobox && pressable(v)
                })?,
            };
            let target = self.up_to(id, pressable)?;
            (!self.disabled_from(id, Some(target))).then_some(target)
        })
    }

    /// Whether `id` or a view around it in its own window is disabled: a
    /// disabled view's subtree takes no focus, as a disabled fieldset's
    /// controls.
    pub(crate) fn in_disabled_view(&self, id: NodeId) -> bool {
        self.disabled_from(id, Some(self.window_of(id)))
    }

    /// Whether `id` cannot be seen for its style or one around it: it has no
    /// area (each view of a `display: none` subtree has an empty frame) or
    /// is in a `visibility: hidden` view, as the desktops decide it
    /// (`seen_by_keys` on macOS). Scrolled or clipped away it still can. A
    /// link in a text is where its text is.
    pub(crate) fn in_hidden_view(&self, id: NodeId) -> bool {
        let id = self.span(id).map_or(id, |(text, ..)| text);
        let Some(view) = self.nodes.get(&id) else {
            return false;
        };
        let size = view.frame.size;
        if size.width <= Points::ZERO || size.height <= Points::ZERO {
            return true;
        }
        let mut at = Some(id);
        while let Some(view) = at.and_then(|id| self.nodes.get(&id)) {
            if view.hidden {
                return true;
            }
            at = view.parent;
        }
        false
    }

    /// Whether `id` or a view around it, up to `until` (else the root), is
    /// disabled.
    fn disabled_from(&self, mut id: NodeId, until: Option<NodeId>) -> bool {
        loop {
            let Some(view) = self.nodes.get(&id) else {
                return false;
            };
            if view.disabled {
                return true;
            }
            if Some(id) == until {
                return false;
            }
            match view.parent {
                Some(parent) => id = parent,
                None => return false,
            }
        }
    }

    /// The input the selector names: the matching view, or the first input
    /// in it (a text field's frame).
    pub(crate) fn input_view(&self, selector: &Selector) -> Pick {
        self.pick(selector, |id| self.down_to(id, |v| v.input.is_some()))
    }

    /// The scroll view the selector names: the matching view, or the
    /// nearest scroll view around it (a row of a list), else the first in
    /// it; [`Pick::Disabled`] when the user cannot scroll it.
    pub(crate) fn scroll_view(&self, selector: &Selector) -> Pick {
        let is_scroll = |v: &View| v.scroll.is_some();
        match self.pick(selector, |id| {
            self.up_to(id, is_scroll)
                .or_else(|| self.down_to(id, is_scroll))
        }) {
            Pick::One(id) if self.scroll(id).is_some_and(|s| s.locked) => Pick::Disabled,
            pick => pick,
        }
    }

    /// The view the selector names, for a drag: the finger lands on it.
    pub(crate) fn view(&self, selector: &Selector) -> Pick {
        self.pick(selector, Some)
    }

    /// The view the selector names, for a long press: it, or its nearest
    /// ancestor that hears long presses or presses.
    pub(crate) fn long_pressable(&self, selector: &Selector) -> Pick {
        self.pick(selector, |id| {
            // A view watching touches hears a held finger too (a context
            // menu's trigger).
            let target = self.up_to(id, |v| {
                v.events.contains(EventKind::LongPress)
                    || v.events.contains(EventKind::Press)
                    || v.events.contains(EventKind::Touch)
            })?;
            (!self.disabled_from(id, Some(target))).then_some(target)
        })
    }

    /// How long a press on `id` must last to be a long one, in milliseconds.
    pub(crate) fn long_press_delay(&self, id: NodeId) -> Option<f32> {
        self.nodes.get(&id)?.long_press_delay
    }

    /// A view's accessible name: its label, else the texts in it.
    fn name(&self, id: NodeId) -> String {
        if let Some(label) = self.nodes.get(&id).and_then(|v| v.label.as_deref()) {
            return label.to_owned();
        }
        let mut texts = Vec::new();
        let mut stack = vec![id];
        while let Some(cur) = stack.pop() {
            if cur != id && self.nodes.get(&cur).is_some_and(|v| v.accessibility_hidden) {
                continue;
            }
            if let Some(text) = self.nodes.get(&cur).and_then(|v| v.text.as_deref())
                && !text.trim().is_empty()
            {
                texts.push(text.trim());
            }
            if let Some(children) = self.children.get(&cur) {
                stack.extend(children.iter().rev());
            }
        }
        texts.join(" ")
    }

    /// `id`, or its nearest ancestor, that `test` accepts.
    /// The scroll views around `id` (not it) up to the modal it is in,
    /// innermost first, with whether each scrolls horizontally.
    #[cfg(feature = "agent")]
    pub(crate) fn scroll_ancestors(&self, id: NodeId) -> Vec<(NodeId, bool)> {
        let mut out = Vec::new();
        let mut at = self.nodes.get(&id).and_then(|v| v.parent);
        while let Some(id) = at {
            let Some(view) = self.nodes.get(&id) else {
                break;
            };
            if let Some(scroll) = &view.scroll {
                out.push((id, scroll.horizontal));
            }
            // A modal shows over the window wherever it is in the tree:
            // the scroll views around it there do not move it.
            if view.kind == Some(ViewKind::Modal) {
                break;
            }
            at = view.parent;
        }
        out
    }

    /// The views inside scroll view `id` that take a finger's drag
    /// themselves: they hear touches (a responder, JS's or a component's,
    /// which may keep them from the scroll view) or pan natively. A finger
    /// that lands on one to scroll may move it instead, or the scroll view
    /// only until the app's answer comes, so a step's scrolling lands
    /// elsewhere. What one holds lands on it, and is not listed.
    #[cfg(feature = "agent")]
    pub(crate) fn drag_takers(&self, id: NodeId) -> Vec<NodeId> {
        let attached: HashSet<NodeId> = self.attached().into_iter().collect();
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = self.children.get(&id).cloned().unwrap_or_default();
        while let Some(id) = stack.pop() {
            let Some(view) = self.nodes.get(&id) else {
                continue;
            };
            let receives = view.pointer_events;
            if !attached.contains(&id)
                || view.canvas_node
                || view.hidden
                || self.unplaced(id)
                || receives == PointerEvents::None
            {
                continue;
            }
            let takes = view.events.contains(EventKind::Touch)
                || view.events.contains(EventKind::PanStart)
                || view.events.contains(EventKind::PanEnd)
                || view.gestures.pan_x.is_some()
                || view.gestures.pan_y.is_some();
            if takes && receives != PointerEvents::BoxNone {
                out.push(id);
                continue;
            }
            if receives != PointerEvents::BoxOnly
                && let Some(children) = self.children.get(&id)
            {
                stack.extend(children.iter().copied());
            }
        }
        out
    }

    fn up_to(&self, mut id: NodeId, test: impl Fn(&View) -> bool) -> Option<NodeId> {
        loop {
            let view = self.nodes.get(&id)?;
            if test(view) {
                return Some(id);
            }
            id = view.parent?;
        }
    }

    /// `id`, or the first view in it, in tree order, that `test` accepts.
    fn down_to(&self, id: NodeId, test: impl Fn(&View) -> bool) -> Option<NodeId> {
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            if self.nodes.get(&id).is_some_and(&test) {
                return Some(id);
            }
            if let Some(children) = self.children.get(&id) {
                stack.extend(children.iter().rev());
            }
        }
        None
    }

    /// The views around `id` (it included, the root too) that listen to
    /// touches, innermost first: the path a platform reports a finger with.
    pub(crate) fn touch_path(&self, mut id: NodeId) -> Vec<NodeId> {
        let mut path = Vec::new();
        loop {
            if self.hears(id, EventKind::Touch) {
                path.push(id);
            }
            match self.nodes.get(&id).and_then(|v| v.parent) {
                Some(parent) => id = parent,
                None => return path,
            }
        }
    }

    /// `id` and the views around it, innermost first: what a finger on it
    /// lands on.
    pub(crate) fn chain(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut at = Some(id);
        while let Some(id) = at {
            let Some(view) = self.nodes.get(&id) else {
                break;
            };
            out.push(id);
            at = view.parent;
        }
        out
    }

    /// What pointer input knows of view `id` ([`nsh_core::input::Link`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn link(&self, id: NodeId) -> Option<nsh_core::input::Link> {
        let view = self.nodes.get(&id)?;
        Some(nsh_core::input::Link::new(
            id,
            view.events,
            view.tracked,
            view.gestures,
            view.scroll.as_ref().map(|s| s.horizontal),
            view.pan_activation,
        ))
    }

    /// The press a finger on the views of `chain` starts: the innermost
    /// enabled one hearing presses, with its events and `delayLongPress`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn press_in_chain(
        &self,
        chain: &[NodeId],
    ) -> Option<nsh_core::input::Press<NodeId>> {
        nsh_core::input::pick_press(
            chain.iter().filter_map(|&id| {
                let view = self.nodes.get(&id)?;
                Some((id, id, view.events, view.long_press_delay, view.disabled))
            }),
            0,
        )
    }

    /// Whether a press on `target` leaves the text selected elsewhere
    /// selected ([`nsh_core::input::keeps_selection`]).
    pub(crate) fn keeps_selection(&self, target: NodeId) -> bool {
        nsh_core::input::keeps_selection(self.chain(target).into_iter().filter_map(|id| {
            let view = self.nodes.get(&id)?;
            Some((view.kind?, view.events, view.focusable))
        }))
    }

    /// Whether `id` is a sticky cell of the scroll view it is in: the
    /// platforms draw those over the other cells.
    fn is_sticky(&self, id: NodeId) -> bool {
        self.nodes
            .get(&id)
            .and_then(|v| v.parent)
            .and_then(|p| self.nodes.get(&p))
            .and_then(|p| p.scroll.as_ref())
            .is_some_and(|s| s.sticky.iter().any(|c| c.cell == id))
    }

    /// The sticky shifts `id` gets from the scroll views around it.
    fn sticky_shift_of(&self, id: NodeId) -> Point<Points> {
        let mut shift = Point::default();
        let mut at = self.nodes.get(&id).and_then(|v| v.parent);
        while let Some(parent) = at {
            let Some(p) = self.nodes.get(&parent) else {
                break;
            };
            if let Some(scroll) = &p.scroll
                && let Some(s) = scroll.sticky_shift(id)
            {
                shift += s;
            }
            if p.kind == Some(ViewKind::Modal) {
                break;
            }
            at = p.parent;
        }
        shift
    }

    /// View `id`'s bounds in the root's points: its frame moved by those
    /// of the views around it and the offsets of the scroll views around
    /// it (transforms aside).
    pub(crate) fn bounds_in_root(&self, id: NodeId) -> Option<Bounds<Points>> {
        if let Some((text, ..)) = self.span(id) {
            return self.bounds_in_root(text);
        }
        let view = self.nodes.get(&id)?;
        let mut origin = view.frame.origin + self.sticky_shift_of(id);
        // A modal (a window of the app's own too) is placed over its
        // window, wherever it is in the tree: what it holds is where it
        // is in it, in that window's points.
        let mut at = (view.kind != Some(ViewKind::Modal))
            .then_some(view.parent)
            .flatten();
        while let Some(parent) = at {
            let Some(p) = self.nodes.get(&parent) else {
                break;
            };
            origin += p.frame.origin + self.sticky_shift_of(parent);
            if let Some(scroll) = &p.scroll {
                origin -= nsh_core::Point::new(scroll.x, scroll.y);
            }
            if p.kind == Some(ViewKind::Modal) {
                break;
            }
            at = p.parent;
        }
        Some(Bounds::new(origin, view.frame.size))
    }

    /// Direct parent of `id` in the current screen tree, if attached to one.
    pub(crate) fn parent_of(&self, id: NodeId) -> Option<NodeId> {
        self.nodes.get(&id).and_then(|v| v.parent)
    }

    /// Whether `id` is currently attached to the live surface root (`ROOT`).
    pub(crate) fn is_attached(&self, id: NodeId) -> bool {
        let mut at = Some(id);
        while let Some(cur) = at {
            if cur == ROOT {
                return true;
            }
            at = self.nodes.get(&cur).and_then(|v| v.parent);
        }
        false
    }

    /// View `id`'s transform as the platforms draw it: its `transform`,
    /// the entries native animations drive at their value now, around its
    /// `transformOrigin`, as a row-vector matrix about its top left corner.
    /// `None` without one.
    fn transform(&self, id: NodeId) -> Option<nsh_core::Matrix> {
        let view = self.nodes.get(&id)?;
        let animated = view.animated_transform.iter().any(Option::is_some);
        let t = &view.transform;
        if t.ops().is_empty() || (!animated && t.is_identity()) {
            return None;
        }
        let m = t.matrix(|i| view.animated_transform.get(i).copied().flatten());
        let size = view.frame.size;
        let (offset, z) = view.transform_origin.offset(size);
        let (x, y, z) = (
            (offset.x + size.width / 2.0).0 as f64,
            (offset.y + size.height / 2.0).0 as f64,
            z.0 as f64,
        );
        // To the origin, transform, and back.
        Some(shift(-x, -y, -z).mul(&m).mul(&shift(x, y, z)))
    }

    /// A point `p` of the box of `child`'s parent (in its scrolled
    /// content) in `child`'s own box: past its origin, its transform
    /// undone. `None` when its transform flattens it to a line.
    fn child_point(&self, child: NodeId, p: Point<Points>) -> Option<Point<Points>> {
        let Some(view) = self.nodes.get(&child) else {
            return Some(p);
        };
        let mut local = p - view.frame.origin - self.sticky_shift_of(child);
        if view.kind != Some(ViewKind::Modal)
            && let Some(scroll) = view
                .parent
                .and_then(|parent| self.nodes.get(&parent))
                .and_then(|parent| parent.scroll.as_ref())
        {
            local += Point::new(scroll.x, scroll.y);
        }
        match self.transform(child) {
            Some(m) => unproject(&m, local),
            None => Some(local),
        }
    }

    /// Point `at` of the root in view `id`'s own box (its top left at 0,
    /// 0), as a platform hands a view a pointer: the origins of the views
    /// on the way, the offsets of the scroll views around it and their
    /// transforms undone ([`Screen::bounds_in_root`] with the transforms).
    /// `None` when a transform flattens one of them to a line.
    pub(crate) fn local_point(&self, id: NodeId, at: Point<Points>) -> Option<Point<Points>> {
        if let Some((text, ..)) = self.span(id) {
            return self.local_point(text, at);
        }
        let view = self.nodes.get(&id)?;
        // A modal is placed over its window, wherever it is in the tree.
        let outer = match view.parent.filter(|_| view.kind != Some(ViewKind::Modal)) {
            Some(parent) if self.nodes.contains_key(&parent) => self.local_point(parent, at)?,
            _ => at,
        };
        self.child_point(id, outer)
    }

    /// Point `p` of view `id`'s own box in the root's points, where it is
    /// drawn: [`Screen::local_point`] the other way.
    pub(crate) fn point_in_root(&self, id: NodeId, p: Point<Points>) -> Option<Point<Points>> {
        if let Some((text, ..)) = self.span(id) {
            return self.point_in_root(text, p);
        }
        let view = self.nodes.get(&id)?;
        let mut at = match self.transform(id) {
            Some(m) => project(&m, p)?,
            None => p,
        };
        at += view.frame.origin + self.sticky_shift_of(id);
        if view.kind == Some(ViewKind::Modal) {
            return Some(at);
        }
        let Some((parent, outer)) = view
            .parent
            .and_then(|parent| Some((parent, self.nodes.get(&parent)?)))
        else {
            return Some(at);
        };
        if let Some(scroll) = &outer.scroll {
            at -= Point::new(scroll.x, scroll.y);
        }
        self.point_in_root(parent, at)
    }

    /// The center of view `id` in the root's points, where it is drawn.
    pub(crate) fn drawn_center(&self, id: NodeId) -> Option<Point<Points>> {
        if let Some((text, ..)) = self.span(id) {
            return self.drawn_center(text);
        }
        let size = self.nodes.get(&id)?.frame.size;
        self.point_in_root(id, Bounds::new(Point::default(), size).center())
    }

    /// The box around where view `id` is drawn, in the root's points: its
    /// bounds ([`Screen::bounds_in_root`]) moved, scaled or turned by its
    /// transform and those of the views around it. `None` when a
    /// transform's perspective puts a corner at infinity.
    pub(crate) fn drawn_bounds_in_root(&self, id: NodeId) -> Option<Bounds<Points>> {
        if let Some((text, ..)) = self.span(id) {
            return self.drawn_bounds_in_root(text);
        }
        let size = self.nodes.get(&id)?.frame.size;
        let local = Bounds::new(Point::default(), size);
        let corners = [
            local.origin,
            local.top_right(),
            local.bottom_right(),
            local.bottom_left(),
        ]
        .map(|corner| self.point_in_root(id, corner));
        let mut corners = corners.into_iter();
        let first = corners.next()??;
        let (mut min, mut max) = (first, first);
        for corner in corners {
            let corner = corner?;
            min = min.min(&corner);
            max = max.max(&corner);
        }
        Some(Bounds::from_corners(min, max))
    }

    /// Where view `id` is drawn in the root's points
    /// ([`Screen::drawn_bounds_in_root`]), clipped to where the views
    /// around it that clip (a scroll view's viewport, `overflow: hidden`)
    /// are drawn: where a finger can land on it. `None` when nothing of it
    /// is visible (a view scrolled out of view).
    pub(crate) fn visible_bounds_in_root(&self, id: NodeId) -> Option<Bounds<Points>> {
        let mut visible = self.drawn_bounds_in_root(id)?;
        let mut at = self.nodes.get(&id).and_then(|v| v.parent);
        while let Some(parent) = at {
            let Some(p) = self.nodes.get(&parent) else {
                break;
            };
            if (p.scroll.is_some() || (p.clips && parent != ROOT))
                && let Some(box_) = self.drawn_bounds_in_root(parent)
            {
                visible = visible.intersect(&box_);
            }
            // A modal is its own placement ([`Screen::bounds_in_root`]):
            // what is above it holds where it is in the tree, not where it
            // shows.
            if p.kind == Some(ViewKind::Modal) {
                break;
            }
            at = p.parent;
        }
        (!visible.is_empty()).then_some(visible)
    }

    /// The views of `chain` (innermost first) that hovering matters to:
    /// their `hover:` styles or hover events (`input::hoverable`).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn hoverable(&self, chain: &[NodeId]) -> Vec<NodeId> {
        chain
            .iter()
            .copied()
            .filter(|id| {
                self.nodes
                    .get(id)
                    .is_some_and(|v| nsh_core::input::hoverable(v.tracked, v.events))
            })
            .collect()
    }

    /// The views under the mouse are now `views`: the ones it was over.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn set_hovered(&mut self, views: Vec<NodeId>) -> Vec<NodeId> {
        std::mem::replace(&mut self.hovered, views)
    }

    /// View `id`'s interaction states with `bit` set (or cleared), when it
    /// tracks it and they change.
    pub(crate) fn set_state(&mut self, id: NodeId, bit: u16, on: bool) -> Option<u16> {
        let view = self.nodes.get_mut(&id)?;
        let next = nsh_core::input::next_states(view.tracked, view.states, bit, on)?;
        view.states = next;
        Some(next)
    }

    /// The context menu the app shows (`Menu.popup`), if one is open.
    pub(crate) fn menu(&self) -> Option<&[nsh_core::desktop::MenuItem]> {
        self.menu.as_deref()
    }

    /// The application menu the app set, if it set one.
    pub(crate) fn app_menu(&self) -> Option<&[nsh_core::desktop::MenuItem]> {
        self.app_menu.as_deref()
    }

    /// The open context menu was chosen from or closed.
    pub(crate) fn menu_closed(&mut self) {
        self.menu = None;
    }

    /// The edit menu an input opened over a selection it draws: the input
    /// and what the menu offers, if one is open.
    pub(crate) fn edit_menu(&self) -> Option<(NodeId, &[nsh_core::EditAction])> {
        self.edit_menu
            .as_ref()
            .map(|(id, actions)| (*id, actions.as_slice()))
    }

    /// The open edit menu was chosen from or closed.
    pub(crate) fn edit_menu_closed(&mut self) {
        self.edit_menu = None;
    }

    /// `id`, or the nearest view around it listening to `onContextMenu`:
    /// what hears the context menu the keyboard asks for on `id`, and a
    /// right click on the web and in a terminal, whose hosts walk out to
    /// the first listener.
    pub(crate) fn context_menu_listener(&self, id: NodeId) -> Option<NodeId> {
        self.up_to(id, |v| v.events.contains(EventKind::ContextMenu))
    }

    /// Who hears a right click on `id` on macOS, Windows and Linux, picked
    /// as they pick it ([`nsh_core::input::context_menu_target`]) from `id`
    /// and the views around it up to the root of its window, where their
    /// native view trees end: the nearest view listening to
    /// `onContextMenu`, or, outside the overlays watching presses shown in
    /// that window, its root, which only closes them. A field's and
    /// selectable text's own menus are the platform's, which the screen
    /// does not model: those views count as any other here.
    pub(crate) fn right_click_target(&self, id: NodeId) -> Option<RightClick> {
        use nsh_core::input::{ContextMenuHop, ContextMenuTarget, context_menu_target};
        let window = self.window_of(id);
        let mut views = Vec::new();
        let mut at = Some(id);
        while let Some(id) = at {
            let Some(view) = self.nodes.get(&id) else {
                break;
            };
            views.push(id);
            at = if id == window { None } else { view.parent };
        }
        let hops: Vec<_> = views
            .iter()
            .map(|&id| ContextMenuHop {
                listens: self.hears(id, EventKind::ContextMenu),
                press_outside: self.hears(id, EventKind::PressOutside),
                ..Default::default()
            })
            .collect();
        match context_menu_target(&hops)? {
            ContextMenuTarget::Listener(i) => Some(RightClick::Listener(views[i])),
            ContextMenuTarget::Dismiss(i) => Some(RightClick::Dismiss(views[i])),
            // No hop above is a field or selectable.
            ContextMenuTarget::Field(_) | ContextMenuTarget::EditMenu(_) => None,
        }
    }

    /// The views that hear a mouse button released on `id`: it and every
    /// view around it listening to `onMouseUp`, inside out, as the
    /// platforms walk them.
    pub(crate) fn mouse_up_targets(&self, mut id: NodeId) -> Vec<NodeId> {
        let mut targets = Vec::new();
        while let Some(view) = self.nodes.get(&id) {
            if view.events.contains(EventKind::MouseUp) {
                targets.push(id);
            }
            let Some(parent) = view.parent else {
                break;
            };
            id = parent;
        }
        targets
    }

    /// Whether a desktop or web host shows its own native context menu on `id`
    /// (an input field or a selectable view) instead of emitting `onAuxClick`.
    pub(crate) fn native_context_menu_consumes(&self, id: NodeId) -> bool {
        self.up_to(id, |v| v.input.is_some() || v.selectable_view)
            .is_some()
    }

    /// The views that hear a non-primary mouse click on `id`: it and every
    /// enabled view around it listening to `onAuxClick`, inside out.
    pub(crate) fn aux_click_targets(&self, mut id: NodeId) -> Vec<NodeId> {
        let mut targets = Vec::new();
        while let Some(view) = self.nodes.get(&id) {
            if view.events.contains(EventKind::AuxClick) {
                targets.push(id);
            }
            let Some(parent) = view.parent else {
                break;
            };
            id = parent;
        }
        targets
    }

    /// The app's keyboard shortcuts (`nsh/keymap`).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn keymap(&self) -> Option<&nsh_core::keymap::Keymap> {
        self.keymap.as_deref()
    }

    /// Whether a JS responder keeps native drags from starting.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn js_block(&self) -> bool {
        self.js_block
    }

    /// A drag starts: the JS responder blocks nothing yet, as a platform's
    /// first finger down resets it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn reset_js_block(&mut self) {
        self.js_block = false;
        self.js_grants.clear();
    }

    /// The JS responder's grants since the last look (`block` each).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn take_js_grants(&mut self) -> Vec<bool> {
        std::mem::take(&mut self.js_grants)
    }

    /// Whether view `id` reports `event`.
    pub(crate) fn hears(&self, id: NodeId, event: EventKind) -> bool {
        self.nodes
            .get(&id)
            .is_some_and(|v| v.events.contains(event))
    }

    /// Whether the text input `id` lets the key of `stroke` go on to its
    /// ancestors' raw key listeners and capture rules: a function key, or
    /// Tab on a single-line input, outside a composition
    /// ([`nsh_core::keyboard::input_passes_key`]).
    pub(crate) fn input_passes_key(&self, id: NodeId, stroke: &Keystroke) -> bool {
        let Some(input) = self.nodes.get(&id).and_then(|v| v.input.as_ref()) else {
            return false;
        };
        nsh_core::keyboard::input_passes_key(
            Some(stroke),
            input.config.multiline,
            input.composition.is_some(),
        )
    }

    /// Whether `id` or an enabled view around it captures `stroke`
    /// (`capture_keys`), as the platform's capture policy reads it off the
    /// mounted props: the key is the platform's then, so it types nothing
    /// and runs no default. The walk stops at the root of the window `id`
    /// is in, as a window of the app's own is a window of its own on a
    /// platform: the views around that root capture nothing. A view that
    /// was unmounted, or is disabled, captures nothing.
    pub(crate) fn captures_key(&self, id: NodeId, stroke: &Keystroke) -> bool {
        let window = self.window_of(id);
        self.key_path_has(id, window, |id, view| {
            !self.disabled_from(id, Some(window)) && view.key_capture.captures_key(Some(stroke))
        })
    }

    /// Whether `id` or a view around it in its window listens to raw keys:
    /// the platforms report none where nothing does.
    pub(crate) fn hears_keys(&self, id: NodeId) -> bool {
        self.key_path_has(id, self.window_of(id), |_, view| {
            view.events.contains(EventKind::KeyDown) || view.events.contains(EventKind::KeyUp)
        })
    }

    /// Whether `has` holds for `id` or a view around it by keyboard
    /// ancestry, up to the root `window` of the window it is in.
    fn key_path_has(
        &self,
        id: NodeId,
        window: NodeId,
        has: impl Fn(NodeId, &View) -> bool,
    ) -> bool {
        let mut current = Some(id);
        while let Some(id) = current {
            let Some(view) = self.nodes.get(&id) else {
                return false;
            };
            if has(id, view) {
                return true;
            }
            if id == window {
                return false;
            }
            let parent = view.key_parent.or(view.parent);
            // A logical parent outside this window is not its ancestor, as
            // the platform keeps key routing inside one window.
            if let Some(parent) = parent
                && parent != window
                && self.window_of(parent) != window
            {
                return false;
            }
            current = parent;
        }
        false
    }

    /// Whether `id` can hold the keyboard focus now: it is a stop of Tab
    /// ([`Self::is_tab_stop`]) — on screen, a stop of its own, and enabled in
    /// its own window. A view disabled or hidden after it had the focus
    /// takes no input, as a platform's focused view that is no longer a
    /// stop; a disabled view of another window is not over it.
    pub(crate) fn accepts_key_focus(&self, id: NodeId) -> bool {
        self.shown().contains(&id) && self.is_tab_stop(id)
    }

    /// The entries of view `id`'s transform native animations drive now
    /// (`AnimValues::transform`), as a platform's view takes them.
    pub(crate) fn set_animated_transform(
        &mut self,
        id: NodeId,
        values: [Option<f32>; nsh_core::MAX_TRANSFORMS],
    ) {
        if let Some(view) = self.nodes.get_mut(&id) {
            view.animated_transform = values;
        }
    }

    /// Whether the screen holds view `id`.
    pub(crate) fn has_view(&self, id: NodeId) -> bool {
        self.nodes.contains_key(&id)
    }

    /// The view a pointer at `at` (in the root) reaches for a target `id`,
    /// as [`Self::hit_pointer_for`] has it: a dialog over its window first,
    /// then its input accessory or its window's content.
    pub(crate) fn hit_pointer_at(&self, at: Point<Points>, id: NodeId) -> NodeId {
        self.hit_pointer_for(id, at)
    }

    /// Whether view `id` hosts native content of its own (a web view, a
    /// native component, a video): it takes its keys itself, so no view's
    /// capture rule and no text handling applies to it.
    pub(crate) fn hosts_native(&self, id: NodeId) -> bool {
        self.nodes.get(&id).is_some_and(|v| {
            matches!(
                v.kind,
                Some(
                    ViewKind::WebView
                        | ViewKind::Native
                        | ViewKind::Video
                        | ViewKind::Input
                        | ViewKind::PluginSurface,
                )
            )
        })
    }

    pub(crate) fn input(&self, id: NodeId) -> Option<&Input> {
        self.nodes.get(&id)?.input.as_ref()
    }

    /// Input `id`'s caret at the end of its text, in the view, as
    /// [`nsh_core::ApproxTextEngine`] lays the text out: characters `0.55 ×`
    /// the font size wide, lines as tall as the style's `lineHeight` (or
    /// `1.2 ×` font size by default), wrapped at the content box's width when
    /// multiline; a single line is centered in the box and keeps the caret
    /// inside it. A multiline input taller in text than its box scrolls it to
    /// keep the caret's line in view, as the platforms' do while the user
    /// edits: the line at the bottom of the box.
    pub(crate) fn input_caret(&self, id: NodeId) -> Option<Bounds<Points>> {
        let view = self.nodes.get(&id)?;
        let input = view.input.as_ref()?;
        let content = input
            .content
            .unwrap_or_else(|| Bounds::new(Point::default(), view.frame.size));
        let font = input.config.style.font_size.0.max(1.0);
        let (advance, line) = (font * 0.55, input.config.style.approx_line_height().0);
        let (column, row) = if input.config.multiline {
            let per_line = ((content.size.width.0 / advance).floor() as usize).max(1);
            let mut row = 0;
            let mut column = 0;
            for (i, part) in input.text.split('\n').enumerate() {
                let chars = part.chars().count();
                if i > 0 {
                    row += 1;
                }
                row += chars / per_line;
                column = chars % per_line;
            }
            (column, row)
        } else {
            (input.text.chars().count(), 0)
        };
        let mut x = content.origin.x.0 + column as f32 * advance;
        let y = if input.config.multiline {
            let at = row as f32 * line;
            let scrolled = (at + line - content.size.height.0).max(0.0);
            content.origin.y.0 + at - scrolled
        } else {
            x = x.min(content.origin.x.0 + (content.size.width.0 - 1.0).max(0.0));
            content.origin.y.0 + (content.size.height.0 - line) / 2.0
        };
        Some(Bounds::new(
            nsh_core::geometry::point(Points(x), Points(y)),
            nsh_core::geometry::size(Points(1.0), Points(line)),
        ))
    }

    pub(crate) fn input_mut(&mut self, id: NodeId) -> Option<&mut Input> {
        self.nodes.get_mut(&id)?.input.as_mut()
    }

    /// The input that has the focus.
    pub(crate) fn focused(&self) -> Option<NodeId> {
        self.focused
    }

    pub(crate) fn set_focused(&mut self, id: Option<NodeId>) {
        self.focused = id;
    }

    /// The view (not an input) with the keyboard focus, while it is
    /// mounted: a pressable or a `focusable` view Tab moved it to.
    pub(crate) fn key_focus(&self) -> Option<NodeId> {
        self.key_focus.filter(|id| self.nodes.contains_key(id))
    }

    pub(crate) fn set_key_focus(&mut self, id: Option<NodeId>) {
        self.key_focus = id;
    }

    /// Tab's stops, in tree order (a scroll view's content in screen
    /// order), a shown overlay's content right after the view it follows
    /// where the app put it ([`nsh_core::input::tab_order`]: a popover's
    /// after its trigger): the
    /// inputs that edit and the views [`nsh_core::ViewProps::focus_stop`]
    /// takes (those that take presses unless `focusable={false}`, and
    /// `focusable={true}` ones whether or not they do), shown and enabled.
    pub(crate) fn tab_stops(&self) -> Vec<NodeId> {
        let shown: HashSet<NodeId> = self.shown().into_iter().collect();
        nsh_core::input::tab_order(
            ROOT,
            |&id| self.reading_children(id),
            |&id| id,
            |&id| self.nodes.get(&id).and_then(|v| v.tab_after),
        )
        .into_iter()
        .filter(|&id| {
            if !shown.contains(&id) {
                return false;
            }
            let Some(v) = self.nodes.get(&id) else {
                return false;
            };
            if let Some(input) = &v.input {
                return v.focusable.unwrap_or(input.config.editable)
                    && !self.disabled_from(id, None);
            }
            // A link in a text view is a stop after it, in text order
            // (`TextLink::focus_stop`).
            if v.span.is_some() {
                return v.focusable == Some(true) && !self.disabled_from(id, None);
            }
            // Disabled is the ancestors' too here (`disabled_from`).
            let props = nsh_core::ViewProps {
                focusable: v.focusable,
                ..Default::default()
            };
            props.focus_stop(v.events.contains(EventKind::Press)) && !self.disabled_from(id, None)
        })
        .collect()
    }

    /// The newest modal shown over `window` (the root of a window of the
    /// app's own, else the main window's): the desktops and the web keep
    /// Tab inside it, its views the only stops while it is shown.
    pub(crate) fn focus_scope(&self, window: NodeId) -> Option<NodeId> {
        self.modals_among(&self.shown())
            .into_iter()
            .rev()
            .find(|&id| self.window_of(id) == window)
    }

    /// The newest modal shown over any window (not a window's own root).
    pub(crate) fn newest_modal(&self) -> Option<NodeId> {
        self.modals_among(&self.shown()).last().copied()
    }

    /// Whether view `id` is `scope` or inside it.
    pub(crate) fn within(&self, id: NodeId, scope: NodeId) -> bool {
        id == scope || self.is_inside(id, scope)
    }

    /// Whether `id` is a stop of Tab now (and can hold the keyboard focus):
    /// shown, a [`nsh_core::ViewProps::focus_stop`] of its own, and enabled —
    /// in its own window, as a window of the app's own is a window of its
    /// own on a platform, so a disabled view of the main window is not
    /// over a view in another one.
    fn is_tab_stop(&self, id: NodeId) -> bool {
        let Some(v) = self.nodes.get(&id) else {
            return false;
        };
        let window = self.window_of(id);
        if self.disabled_from(id, Some(window)) {
            return false;
        }
        if let Some(input) = &v.input {
            return v.focusable.unwrap_or(input.config.editable);
        }
        // A link in a text view is a stop after it, in text order
        // (`TextLink::focus_stop`).
        if v.span.is_some() {
            return v.focusable == Some(true);
        }
        let props = nsh_core::ViewProps {
            focusable: v.focusable,
            ..Default::default()
        };
        props.focus_stop(v.events.contains(EventKind::Press))
    }

    /// The stop a press on `id` gives the focus to in a terminal: `id` or
    /// its nearest ancestor that Tab stops at (`tab_stops`), else the
    /// topmost stop over the press's point (a table's hit layer over its
    /// rows), as a terminal finds what is under the pointer.
    pub(crate) fn stop_around(&self, id: NodeId) -> Option<NodeId> {
        let stops = self.tab_stops();
        let mut at = Some(id);
        while let Some(id) = at {
            if stops.contains(&id) {
                return Some(id);
            }
            at = self.nodes.get(&id).and_then(|v| v.parent);
        }
        let point = self.bounds_in_root(id)?.center();
        // Topmost by how they are stacked, not by Tab's order (an
        // overlay's content is not last there).
        self.shown().into_iter().rev().find(|stop| {
            stops.contains(stop)
                && self
                    .bounds_in_root(*stop)
                    .is_some_and(|bounds| bounds.contains(&point))
        })
    }

    /// Whether `id` or a view it is in is `focusable={false}`: a press
    /// there leaves the focus where it is (a completion list, a toolbar).
    pub(crate) fn keeps_focus(&self, id: NodeId) -> bool {
        self.window_chain(id).iter().any(|id| {
            self.nodes
                .get(id)
                .is_some_and(|v| v.focusable == Some(false))
        })
    }

    /// The views `id` is in, innermost first, up to and including the root
    /// of its window (a window of the app's own is a window of its own on a
    /// platform, so nothing above its root takes part).
    fn window_chain(&self, id: NodeId) -> Vec<NodeId> {
        let window = self.window_of(id);
        let mut out = Vec::new();
        let mut current = Some(id);
        while let Some(id) = current {
            let Some(view) = self.nodes.get(&id) else {
                break;
            };
            out.push(id);
            if id == window {
                break;
            }
            current = view.parent;
        }
        out
    }

    /// The view around the one under the pointer that hears the wheel, and
    /// whether it takes it: the nearest enabled listener, and whether no
    /// scroll view is nearer than it nor is itself one
    /// ([`nsh_core::input::wheel_listener`], as the platforms share it). A
    /// view that takes it keeps the scroll views around it from scrolling;
    /// one that only observes (a scroll view, or a view around one) lets
    /// them scroll. A listener whose `panActivation` names one axis takes
    /// only wheels by `delta` along it, or with `control` held
    /// ([`nsh_core::input::wheel_along`]).
    pub(crate) fn wheel_listener(
        &self,
        id: NodeId,
        delta: Point<Points>,
        control: bool,
    ) -> Option<(NodeId, bool)> {
        let window = self.window_of(id);
        let (view, takes) = nsh_core::input::wheel_listener(
            self.window_chain(id),
            |&id| self.hears(id, EventKind::Wheel) && !self.disabled_from(id, Some(window)),
            |&id| self.kind(id) == Some(ViewKind::Scroll),
        )?;
        let activation = self.nodes.get(&view).and_then(|v| v.pan_activation);
        let horizontal = delta.x.0.abs() > delta.y.0.abs();
        let along = nsh_core::input::wheel_along(activation, horizontal, control);
        Some((view, takes && along))
    }

    /// The innermost view at `id` or around it that hosts native content of
    /// its own (a web view, a native component, a video), within its own
    /// window: input that reaches it is its own, not the views' around it.
    pub(crate) fn native_host(&self, id: NodeId) -> Option<NodeId> {
        let window = self.window_of(id);
        let mut current = Some(id);
        while let Some(id) = current {
            let view = self.nodes.get(&id)?;
            if matches!(
                view.kind,
                Some(
                    ViewKind::WebView
                        | ViewKind::Native
                        | ViewKind::Video
                        | ViewKind::PluginSurface
                )
            ) {
                return Some(id);
            }
            if id == window {
                return None;
            }
            current = view.parent;
        }
        None
    }

    /// The scroll views at `id` or around it that a wheel by `delta` moves,
    /// within `id`'s window, and how far each one: the innermost the core
    /// picks for a wheel ([`nsh_core::input::scroll_target`]) — scroll views
    /// along the wheel's axis first (a vertical wheel over a horizontal
    /// carousel scrolls the page around it), an inner one passing the wheel
    /// on at its edge, and a disabled (`.scrollable(false)`) one taking
    /// nothing — and, for a diagonal one, the one that takes its other axis
    /// ([`nsh_core::input::touchpad_target`]). The wheel is a touchpad's
    /// whole scroll.
    pub(crate) fn wheel_scrolls(
        &self,
        id: NodeId,
        delta: Point<Points>,
    ) -> Vec<(NodeId, Point<Points>)> {
        let views = self.window_chain(id);
        let axis = |&id: &NodeId| self.scroll(id).map(|scroll| scroll.horizontal);
        let takes = |&id: &NodeId, by: Point<Points>| self.scroll_can_move(id, by);
        let target = nsh_core::input::scroll_target(
            views.clone(),
            delta.x,
            delta.y,
            axis,
            |id| takes(id, delta),
            |&id| self.hears(id, EventKind::ScrollIntent),
        );
        let joins = |&id: &NodeId| {
            self.scroll(id)
                .is_some_and(|scroll| scroll.behavior.pans_freely())
        };
        let Some((view, mut cross)) =
            nsh_core::input::touchpad_target(views, target, delta, axis, takes, joins)
        else {
            return Vec::new();
        };
        let step = cross.step(delta, takes);
        std::iter::once((view, step.own))
            .chain(step.across)
            .collect()
    }

    /// Whether scroll view `id` can move by `delta` (positive moves the
    /// content up / left), as [`nsh_core::scroll::ScrollState::can_scroll`]
    /// has it: it is enabled, scrolls along that way and has room left
    /// there.
    fn scroll_can_move(&self, id: NodeId, delta: Point<Points>) -> bool {
        let Some(view) = self.nodes.get(&id) else {
            return false;
        };
        let Some(scroll) = &view.scroll else {
            return false;
        };
        if scroll.locked {
            return false;
        }
        let (dx, dy) = (delta.x.0, delta.y.0);
        let d = if scroll.horizontal {
            if dx != 0.0 { dx } else { dy }
        } else {
            dy
        };
        let end = self.scroll_end(id).0;
        if d == 0.0 || end <= 0.0 {
            return false;
        }
        let at = if scroll.horizontal {
            scroll.x.0
        } else {
            scroll.y.0
        };
        (d > 0.0 && at < end - 0.5) || (d < 0.0 && at > 0.5)
    }

    pub(crate) fn scroll(&self, id: NodeId) -> Option<&Scroll> {
        self.nodes.get(&id)?.scroll.as_ref()
    }

    pub(crate) fn scroll_mut(&mut self, id: NodeId) -> Option<&mut Scroll> {
        self.nodes.get_mut(&id)?.scroll.as_mut()
    }

    /// The scroll views around `id`, innermost first.
    pub(crate) fn scrolls_around(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut at = self.nodes.get(&id).and_then(|v| v.parent);
        while let Some(parent) = at {
            let Some(view) = self.nodes.get(&parent) else {
                break;
            };
            if view.scroll.is_some() {
                out.push(parent);
            }
            at = view.parent;
        }
        out
    }

    /// How far scroll view `id` goes along its axis: its content past its
    /// frame (unbounded while the content's size is not known).
    pub(crate) fn scroll_end(&self, id: NodeId) -> Points {
        let Some(view) = self.nodes.get(&id) else {
            return Points::ZERO;
        };
        let Some(scroll) = &view.scroll else {
            return Points::ZERO;
        };
        match scroll.content {
            Some(content) if scroll.horizontal => {
                (content.width - view.frame.size.width).max(Points::ZERO)
            }
            Some(content) => (content.height - view.frame.size.height).max(Points::ZERO),
            None => Points(f32::INFINITY),
        }
    }

    /// Scroll view `id`'s content or viewport changed: an offset past the
    /// new end comes back to it and is reported, as the platforms' scroll
    /// views do (UIKit adjusts the offset as the content size changes, the
    /// desktops clamp what they report), so the rows that remain show. A
    /// pull past the start is the finger's and stays.
    fn pull_back(&mut self, id: NodeId) {
        let end = self.scroll_end(id);
        let Some(scroll) = self.scroll_mut(id) else {
            return;
        };
        let at = if scroll.horizontal {
            &mut scroll.x
        } else {
            &mut scroll.y
        };
        if *at > end {
            *at = end;
            self.moved(id);
        }
    }

    /// Scroll view `id` moved by what the core sent (a scroll, or its
    /// content's new end): reported once after the batch, however many
    /// items of it moved the view.
    fn moved(&mut self, id: NodeId) {
        if !self.scrolled.contains(&id) {
            self.scrolled.push(id);
        }
    }

    /// The scroll views the core's items moved since the last call.
    pub(crate) fn take_scrolled(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.scrolled)
    }
}

/// A translation by `x`, `y`, `z` (row vectors, as [`nsh_core::Matrix`]).
fn shift(x: f64, y: f64, z: f64) -> nsh_core::Matrix {
    let mut m = nsh_core::Matrix::IDENTITY;
    (m.0[12], m.0[13], m.0[14]) = (x, y, z);
    m
}

/// Where row-vector transform `m` shows point `p` of a view's plane
/// (z = 0), perspective included; `None` when it is at infinity.
fn project(m: &nsh_core::Matrix, p: Point<Points>) -> Option<Point<Points>> {
    let m = &m.0;
    let (x, y) = (p.x.0 as f64, p.y.0 as f64);
    let w = x * m[3] + y * m[7] + m[15];
    if w.abs() < 1e-12 {
        return None;
    }
    Some(Point::new(
        Points(((x * m[0] + y * m[4] + m[12]) / w) as f32),
        Points(((x * m[1] + y * m[5] + m[13]) / w) as f32),
    ))
}

/// The point of a view's plane (z = 0) that row-vector transform `m`
/// shows at `p`, perspective included: what [`project`] inverts. `None`
/// when `m` flattens the view to a line.
fn unproject(m: &nsh_core::Matrix, p: Point<Points>) -> Option<Point<Points>> {
    let m = &m.0;
    // [x y 1] · H = [X Y W] maps the plane to the screen.
    let h = [
        [m[0], m[1], m[3]],
        [m[4], m[5], m[7]],
        [m[12], m[13], m[15]],
    ];
    let det = h[0][0] * (h[1][1] * h[2][2] - h[1][2] * h[2][1])
        - h[0][1] * (h[1][0] * h[2][2] - h[1][2] * h[2][0])
        + h[0][2] * (h[1][0] * h[2][1] - h[1][1] * h[2][0]);
    if det.abs() < 1e-12 {
        return None;
    }
    // The inverse: the adjugate over the determinant.
    let inv = [
        [
            (h[1][1] * h[2][2] - h[1][2] * h[2][1]) / det,
            (h[0][2] * h[2][1] - h[0][1] * h[2][2]) / det,
            (h[0][1] * h[1][2] - h[0][2] * h[1][1]) / det,
        ],
        [
            (h[1][2] * h[2][0] - h[1][0] * h[2][2]) / det,
            (h[0][0] * h[2][2] - h[0][2] * h[2][0]) / det,
            (h[0][2] * h[1][0] - h[0][0] * h[1][2]) / det,
        ],
        [
            (h[1][0] * h[2][1] - h[1][1] * h[2][0]) / det,
            (h[0][1] * h[2][0] - h[0][0] * h[2][1]) / det,
            (h[0][0] * h[1][1] - h[0][1] * h[1][0]) / det,
        ],
    ];
    let (x, y) = (p.x.0 as f64, p.y.0 as f64);
    let lx = x * inv[0][0] + y * inv[1][0] + inv[2][0];
    let ly = x * inv[0][1] + y * inv[1][1] + inv[2][1];
    let w = x * inv[0][2] + y * inv[1][2] + inv[2][2];
    if w.abs() < 1e-12 {
        return None;
    }
    Some(Point::new(Points((lx / w) as f32), Points((ly / w) as f32)))
}

/// A [`ViewLayout`] as the test protocol carries it.
#[cfg(any(feature = "agent", feature = "js"))]
pub(crate) fn protocol_layout(l: ViewLayout) -> nsh_dev::protocol::ViewLayout {
    let mut out = nsh_dev::protocol::ViewLayout::default();
    out.x = l.bounds.origin.x.0;
    out.y = l.bounds.origin.y.0;
    out.width = l.bounds.size.width.0;
    out.height = l.bounds.size.height.0;
    out.hidden = l.hidden;
    out.clipped = l.clipped;
    out
}

/// A [`ViewKind`] as `app.layoutTree` and the test protocol name it.
#[cfg(any(feature = "agent", feature = "js"))]
pub(crate) fn view_kind_name(kind: ViewKind) -> &'static str {
    match kind {
        ViewKind::View => "view",
        ViewKind::Text => "text",
        ViewKind::Image => "image",
        ViewKind::Scroll => "scroll",
        ViewKind::Input => "input",
        ViewKind::Stack => "stack",
        ViewKind::Screen => "screen",
        ViewKind::Modal => "modal",
        ViewKind::HeaderItem => "headerItem",
        ViewKind::InputAccessory => "inputAccessory",
        ViewKind::Canvas => "canvas",
        ViewKind::WebView => "webView",
        ViewKind::Native => "native",
        ViewKind::Video => "video",
        ViewKind::PluginSurface => "pluginSurface",
    }
}

/// Parses a [`ViewKind`] name from the test protocol.
#[cfg(feature = "js")]
fn view_kind_from_name(name: &str) -> Result<ViewKind, String> {
    match name {
        "view" => Ok(ViewKind::View),
        "text" => Ok(ViewKind::Text),
        "image" => Ok(ViewKind::Image),
        "scroll" => Ok(ViewKind::Scroll),
        "input" => Ok(ViewKind::Input),
        "stack" => Ok(ViewKind::Stack),
        "screen" => Ok(ViewKind::Screen),
        "modal" => Ok(ViewKind::Modal),
        "headerItem" => Ok(ViewKind::HeaderItem),
        "inputAccessory" => Ok(ViewKind::InputAccessory),
        "canvas" => Ok(ViewKind::Canvas),
        "webView" => Ok(ViewKind::WebView),
        "native" => Ok(ViewKind::Native),
        "video" => Ok(ViewKind::Video),
        "pluginSurface" => Ok(ViewKind::PluginSurface),
        other => Err(format!("unknown view kind {other:?}")),
    }
}

/// A [`LayoutNode`] as the test protocol carries it.
#[cfg(feature = "agent")]
pub(crate) fn protocol_layout_node(n: LayoutNode) -> nsh_dev::protocol::LayoutNode {
    let mut out = nsh_dev::protocol::LayoutNode::default();
    out.id = n.id;
    out.kind = view_kind_name(n.kind).to_owned();
    out.test_id = n.test_id.as_deref().map(str::to_owned);
    out.parent = n.parent;
    out.x = n.bounds.origin.x.0;
    out.y = n.bounds.origin.y.0;
    out.width = n.bounds.size.width.0;
    out.height = n.bounds.size.height.0;
    out.hidden = n.hidden;
    out.clips = n.clips;
    out.scroll = n.scroll.is_some();
    out
}

/// Restores a [`LayoutNode`] from the test protocol.
#[cfg(feature = "js")]
pub(crate) fn from_protocol_layout_node(
    n: nsh_dev::protocol::LayoutNode,
) -> Result<LayoutNode, String> {
    let kind = view_kind_from_name(&n.kind)?;
    Ok(LayoutNode {
        id: n.id,
        kind,
        test_id: n.test_id.map(Arc::from),
        parent: n.parent,
        bounds: Bounds::new(
            Point::new(Points(n.x), Points(n.y)),
            Size::new(Points(n.width), Points(n.height)),
        ),
        hidden: n.hidden,
        clips: n.clips,
        corners: [Points::ZERO; 4],
        scroll: n.scroll.then(LayoutScroll::default),
        text: None,
    })
}

/// An [`AccessibilityNode`] as the test protocol carries it.
#[cfg(any(feature = "agent", feature = "js"))]
pub(crate) fn protocol_accessibility(n: AccessibilityNode) -> nsh_dev::protocol::AccessibilityNode {
    let mut out = nsh_dev::protocol::AccessibilityNode::default();
    out.role = n.role.map(|r| r.js_name().to_owned());
    out.label = n.label;
    out.name = n.name;
    out.disabled = n.disabled;
    out.selected = n.selected;
    let name = |c: nsh_core::Checked| {
        match c {
            nsh_core::Checked::True => "true",
            nsh_core::Checked::False => "false",
            nsh_core::Checked::Mixed => "mixed",
        }
        .to_owned()
    };
    out.checked = n.checked.map(name);
    out.expanded = n.expanded;
    out.pressed = n.pressed.map(name);
    out.current = n.current.map(|current| {
        use nsh_core::AccessibilityCurrent;
        match current {
            AccessibilityCurrent::True => "true",
            AccessibilityCurrent::Page => "page",
            AccessibilityCurrent::Step => "step",
            AccessibilityCurrent::Location => "location",
            AccessibilityCurrent::Date => "date",
            AccessibilityCurrent::Time => "time",
        }
        .to_owned()
    });
    out.busy = n.busy;
    out.value = n.value;
    out.level = n.level;
    out.description = n.description;
    out.children = n.children.into_iter().map(protocol_accessibility).collect();
    out
}

/// One text of a selectable area: its view, text, content box in the
/// area's points and the list marker it carries, if any.
pub(crate) type AreaText = (
    NodeId,
    Arc<nsh_core::AttributedText>,
    Bounds<Points>,
    Bounds<Points>,
    Option<String>,
);

/// The screen's views as `selection::list_texts` walks them: frames from
/// where each view is in the root, so scroll offsets are in them already.
struct AreaViews<'a>(&'a Screen);

impl nsh_core::selection::TextTree for AreaViews<'_> {
    type View = NodeId;

    fn hidden(&self, id: &NodeId) -> bool {
        self.0.nodes.get(id).is_none_or(|v| v.hidden) || self.0.unplaced(*id)
    }

    fn text(&self, id: &NodeId) -> Option<(Arc<nsh_core::AttributedText>, Bounds<Points>)> {
        let view = self.0.nodes.get(id)?;
        self.0.bounds_in_root(*id)?;
        Some((Arc::clone(view.attributed.as_ref()?), view.text_content))
    }

    fn children(&self, id: &NodeId, out: &mut Vec<(NodeId, Bounds<Points>)>) {
        let Some(origin) = self.0.bounds_in_root(*id).map(|b| b.origin) else {
            return;
        };
        for &child in self.0.children.get(id).into_iter().flatten() {
            if let Some(b) = self.0.bounds_in_root(child) {
                out.push((child, Bounds::new(b.origin - origin, b.size)));
            }
        }
    }

    fn selection_margins(&self, id: &NodeId) -> (Points, Points) {
        self.0
            .nodes
            .get(id)
            .map_or((Points::ZERO, Points::ZERO), |v| v.selection_margins)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A target of `kind` in a `pointerEvents: none` container, with a
    /// pressable hit layer drawn over it.
    fn hit_layer_screen(kind: ViewKind) -> Screen {
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, kind),
            create(6, ViewKind::View),
            frame(2, 0.0, 0.0, 200.0, 200.0),
            frame(4, 20.0, 20.0, 100.0, 40.0),
            frame(6, 20.0, 20.0, 100.0, 40.0),
            insert(1, 2),
            insert(2, 4),
            insert(1, 6),
        ]));
        screen.nodes.get_mut(&2).unwrap().pointer_events = PointerEvents::None;
        screen
            .nodes
            .get_mut(&4)
            .unwrap()
            .events
            .set(EventKind::Press, true);
        screen
            .nodes
            .get_mut(&6)
            .unwrap()
            .events
            .set(EventKind::Press, true);
        screen
    }

    /// A canvas over a pressable pad, both inside a plain container.
    fn canvas_screen() -> Screen {
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, ViewKind::Canvas),
            create(6, ViewKind::View),
            frame(2, 0.0, 0.0, 200.0, 40.0),
            frame(4, 0.0, 0.0, 200.0, 40.0),
            frame(6, 0.0, 0.0, 200.0, 40.0),
            insert(1, 2),
            insert(2, 6),
            insert(2, 4),
        ]));
        screen.nodes.get_mut(&4).unwrap().pointer_events = PointerEvents::None;
        screen
            .nodes
            .get_mut(&6)
            .unwrap()
            .events
            .set(EventKind::Press, true);
        screen.canvas(
            4,
            &[nsh_core::canvas::CanvasNode::new(
                Bounds::new(Point::default(), Size::new(Points(100.0), Points(40.0))),
                AccessibilityRole::Text,
                "cell",
            )
            .test_id("cell")],
        );
        screen
    }

    #[test]
    fn a_pointer_receiving_target_is_covered_by_an_interactive_view() {
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, ViewKind::View),
            create(6, ViewKind::View),
            frame(2, 0.0, 0.0, 200.0, 200.0),
            frame(4, 20.0, 20.0, 100.0, 40.0),
            frame(6, 20.0, 20.0, 100.0, 40.0),
            insert(1, 2),
            insert(2, 4),
            insert(2, 6),
        ]));
        screen
            .nodes
            .get_mut(&4)
            .unwrap()
            .events
            .set(EventKind::Press, true);
        let at = Point::new(Points(70.0), Points(40.0));
        for kind in [EventKind::Press, EventKind::Touch] {
            let events = &mut screen.nodes.get_mut(&6).unwrap().events;
            events.set(EventKind::Press, false);
            events.set(EventKind::Touch, false);
            events.set(kind, true);
            assert_eq!(screen.covering(4, at), Some(6), "{kind:?}");
        }
    }

    #[test]
    fn an_input_accessory_does_not_cover_screen_content_at_its_tree_place() {
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, ViewKind::InputAccessory),
            create(6, ViewKind::View),
            frame(2, 0.0, 0.0, 100.0, 50.0),
            frame(4, 0.0, 0.0, 100.0, 50.0),
            frame(6, 0.0, 0.0, 100.0, 50.0),
            insert(1, 2),
            insert(1, 4),
            insert(4, 6),
        ]));
        for id in [2, 6] {
            screen
                .nodes
                .get_mut(&id)
                .unwrap()
                .events
                .set(EventKind::Press, true);
        }
        let at = Point::new(Points(20.0), Points(20.0));
        // The accessory is the platform's keyboard bar, not content at
        // (0, 0) in its parent: its button does not cover view 2 there.
        assert_eq!(screen.covering(2, at), None);
    }

    #[test]
    fn an_input_accessorys_content_is_hit_in_it_not_in_screen_content() {
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, ViewKind::InputAccessory),
            create(6, ViewKind::View),
            frame(2, 0.0, 0.0, 100.0, 50.0),
            frame(4, 0.0, 0.0, 100.0, 50.0),
            frame(6, 0.0, 0.0, 100.0, 50.0),
            insert(1, 2),
            insert(1, 4),
            insert(4, 6),
        ]));
        screen
            .nodes
            .get_mut(&6)
            .unwrap()
            .events
            .set(EventKind::Press, true);
        let at = Point::new(Points(20.0), Points(20.0));
        // Content at the accessory's tree place is not over its button.
        assert_eq!(screen.covering(6, at), None);
        // A later sibling inside the same accessory is.
        screen.apply(&batch(vec![
            create(8, ViewKind::View),
            frame(8, 0.0, 0.0, 100.0, 50.0),
            insert(4, 8),
        ]));
        assert_eq!(screen.covering(6, at), Some(8));
        // A dialog over the window is over the accessory too.
        screen.apply(&batch(vec![
            create(10, ViewKind::Modal),
            create(12, ViewKind::View),
            frame(10, 0.0, 0.0, 100.0, 50.0),
            frame(12, 0.0, 0.0, 100.0, 50.0),
            insert(1, 10),
            insert(10, 12),
        ]));
        assert_eq!(screen.covering(6, at), Some(12));
    }

    #[test]
    fn a_view_takes_a_pointer_in_its_hit_slop() {
        let mut screen = Screen::default();
        // 4 under 8, the child of 6: 8 is 4 points below 4, its slop 20.
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, ViewKind::View),
            create(6, ViewKind::View),
            create(8, ViewKind::View),
            frame(2, 0.0, 0.0, 200.0, 200.0),
            frame(4, 20.0, 20.0, 100.0, 20.0),
            frame(6, 20.0, 44.0, 100.0, 20.0),
            frame(8, 0.0, 0.0, 100.0, 20.0),
            insert(1, 2),
            insert(2, 4),
            insert(2, 6),
            insert(6, 8),
        ]));
        screen.nodes.get_mut(&8).unwrap().hit_slop = EdgeInsets::all(Points(20.0));
        let at = |x: f32, y: f32| Point::new(Points(x), Points(y));
        // Past the parent that holds it, over what is drawn before it.
        assert_eq!(screen.covering(4, at(70.0, 30.0)), Some(8));
        assert_eq!(screen.covering(8, at(70.0, 30.0)), None);
        // Above the slop.
        assert_eq!(screen.covering(4, at(70.0, 22.0)), None);
        // A parent that clips cuts the slop, as it cuts what it holds.
        screen.nodes.get_mut(&6).unwrap().clips = true;
        assert_eq!(screen.covering(4, at(70.0, 30.0)), None);
        // A view's own clip path cuts its slop too.
        let view = screen.nodes.get_mut(&6).unwrap();
        view.clips = false;
        view.hit_slop = EdgeInsets::all(Points(20.0));
        screen.nodes.get_mut(&8).unwrap().hit_slop = EdgeInsets::default();
        assert_eq!(screen.covering(4, at(70.0, 30.0)), Some(6));
        screen.nodes.get_mut(&6).unwrap().clip_path = Some(nsh_core::ClipInset::default().into());
        assert_eq!(screen.covering(4, at(70.0, 30.0)), None);
    }

    #[test]
    fn covering_ignores_views_inside_or_around_the_target() {
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, ViewKind::View),
            create(6, ViewKind::View),
            create(8, ViewKind::View),
            frame(2, 0.0, 0.0, 300.0, 200.0),
            frame(4, 20.0, 20.0, 100.0, 40.0),
            frame(6, 0.0, 0.0, 100.0, 40.0),
            frame(8, 140.0, 20.0, 100.0, 40.0),
            insert(1, 2),
            insert(2, 4),
            insert(4, 6),
            insert(2, 8),
        ]));
        for id in [4, 8] {
            screen
                .nodes
                .get_mut(&id)
                .unwrap()
                .events
                .set(EventKind::Press, true);
        }
        // At view 4's center the pointer reaches its child 6.
        assert_eq!(
            screen.covering(4, Point::new(Points(70.0), Points(40.0))),
            None
        );
        // View 8 takes no pointer of its own, so there it reaches their
        // parent 2.
        screen.nodes.get_mut(&8).unwrap().pointer_events = PointerEvents::BoxNone;
        assert_eq!(
            screen.covering(8, Point::new(Points(190.0), Points(40.0))),
            None
        );
    }

    /// Without a system bar a screen shows its `header` item alone: a
    /// `headerRight` the core laid out at the screen's origin neither shows
    /// nor covers the content under it, as on the desktops.
    #[test]
    fn a_screen_without_a_system_bar_shows_only_its_header_item() {
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::Screen),
            create(4, ViewKind::HeaderItem),
            create(6, ViewKind::HeaderItem),
            create(8, ViewKind::View),
            frame(2, 0.0, 0.0, 300.0, 200.0),
            frame(4, 0.0, 0.0, 300.0, 40.0),
            frame(6, 0.0, 50.0, 34.0, 34.0),
            frame(8, 0.0, 50.0, 100.0, 40.0),
            insert(1, 2),
            insert(2, 4),
            insert(2, 6),
            insert(2, 8),
        ]));
        for id in [6, 8] {
            screen
                .nodes
                .get_mut(&id)
                .unwrap()
                .events
                .set(EventKind::Press, true);
        }
        let at = Point::new(Points(17.0), Points(67.0));
        // Before the screen's options say which item is its `header`, the
        // items are where the core put them.
        assert_eq!(screen.covering(8, at), Some(6));
        screen.apply(&batch(vec![MountItem::ScreenConfig {
            id: 2,
            config: Box::new(nsh_core::ScreenConfig {
                header_view: Some(4),
                right: Some(6),
                ..Default::default()
            }),
        }]));
        assert_eq!(screen.covering(8, at), None);
        assert!(!screen.receives_pointer(6));
        let shown = screen.shown();
        assert!(shown.contains(&4) && shown.contains(&8), "{shown:?}");
        assert!(!shown.contains(&6), "{shown:?}");
    }

    #[test]
    fn a_hit_layer_routes_a_press_for_a_target_that_takes_no_pointer() {
        let screen = hit_layer_screen(ViewKind::View);
        let at = Point::new(Points(70.0), Points(40.0));
        assert!(!screen.receives_pointer(4));
        assert_eq!(
            screen.routed_press(4, at),
            Some((6, Point::new(Points(50.0), Points(20.0))))
        );
        assert_eq!(screen.covering(4, at), None);
    }

    #[test]
    #[cfg(feature = "agent")]
    fn input_cover_keeps_the_hit_layer_carve_out_for_a_target_that_takes_no_pointer() {
        let mut screen = hit_layer_screen(ViewKind::Input);
        assert!(!screen.receives_pointer(4));
        assert_eq!(screen.input_cover(4), None);
        screen
            .nodes
            .get_mut(&6)
            .unwrap()
            .events
            .set(EventKind::Press, false);
        assert_eq!(screen.input_cover(4), Some(6));
        screen
            .nodes
            .get_mut(&6)
            .unwrap()
            .events
            .set(EventKind::Touch, true);
        assert_eq!(screen.input_cover(4), None);
    }

    #[test]
    fn canvas_presses_skip_hidden_subtrees() {
        let mut screen = canvas_screen();
        screen.apply(&batch(vec![
            create(8, ViewKind::View),
            create(10, ViewKind::View),
            frame(8, 0.0, 0.0, 200.0, 40.0),
            frame(10, 0.0, 0.0, 200.0, 40.0),
            insert(2, 8),
            insert(8, 10),
            style(8, |s| s.hidden = true),
        ]));
        screen
            .nodes
            .get_mut(&10)
            .unwrap()
            .events
            .set(EventKind::Press, true);
        assert_eq!(
            screen.pressable(&Selector::parse("id:cell").unwrap()),
            Pick::One(6)
        );
    }

    #[test]
    fn canvas_presses_reach_visible_overflow_but_respect_clipping() {
        let mut screen = canvas_screen();
        screen.apply(&batch(vec![
            frame(2, 0.0, 0.0, 100.0, 40.0),
            frame(4, 100.0, 0.0, 100.0, 40.0),
            frame(6, 100.0, 0.0, 100.0, 40.0),
        ]));
        let selector = Selector::parse("id:cell").unwrap();
        assert_eq!(screen.count("id:cell"), Ok(1));
        assert_eq!(screen.pressable(&selector), Pick::One(6));
        screen.nodes.get_mut(&2).unwrap().clips = true;
        assert_eq!(screen.pressable(&selector), Pick::None);
        screen.nodes.get_mut(&2).unwrap().clips = false;
        screen.nodes.get_mut(&2).unwrap().pointer_events = PointerEvents::BoxOnly;
        assert_eq!(screen.pressable(&selector), Pick::None);
    }

    #[test]
    #[cfg(feature = "agent")]
    fn a_scroll_views_drag_takers_are_the_views_that_take_touches_or_pan() {
        let mut screen = Screen::default();
        let mut items = vec![create(2, ViewKind::Scroll), insert(1, 2)];
        for id in [4, 6, 8, 10, 12, 14, 16] {
            items.extend([create(id, ViewKind::View), insert(2, id)]);
        }
        // Inside the responder at 4, and inside the view at 12 that keeps
        // touches from what it holds.
        items.extend([
            create(18, ViewKind::View),
            insert(4, 18),
            create(20, ViewKind::View),
            insert(12, 20),
        ]);
        screen.apply(&batch(items));
        let events = |screen: &mut Screen, id: NodeId, kind: EventKind| {
            screen.nodes.get_mut(&id).unwrap().events.set(kind, true);
        };
        // A responder, a native pan, a button, a responder no touch
        // reaches, a responder only what it holds hears, and a drag that
        // moves a value.
        for (id, kind) in [
            (4, EventKind::Touch),
            (6, EventKind::PanStart),
            (8, EventKind::Press),
            (10, EventKind::Touch),
            (14, EventKind::Touch),
            (18, EventKind::Touch),
            (20, EventKind::Touch),
        ] {
            events(&mut screen, id, kind);
        }
        screen.nodes.get_mut(&10).unwrap().pointer_events = PointerEvents::None;
        screen.nodes.get_mut(&12).unwrap().pointer_events = PointerEvents::BoxOnly;
        screen.nodes.get_mut(&14).unwrap().pointer_events = PointerEvents::BoxNone;
        screen.nodes.get_mut(&16).unwrap().gestures.pan_y = Some(1);
        let mut takers = screen.drag_takers(2);
        takers.sort_unstable();
        assert_eq!(takers, [4, 6, 16]);
    }

    /// Two portaled views share a native overlay host: one points at a
    /// logical ancestor that captures, the other at an unrelated one.
    #[test]
    fn capture_follows_key_parent_not_the_native_insert_parent() {
        let mut screen = Screen::default();
        let props = |id, change: fn(&mut nsh_core::ViewProps)| {
            let mut props = nsh_core::ViewProps::default();
            change(&mut props);
            MountItem::ViewProps {
                id,
                props: Box::new(props),
            }
        };
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(3, ViewKind::View),
            create(4, ViewKind::View),
            create(5, ViewKind::View),
            create(7, ViewKind::View),
            insert(ROOT, 2),
            insert(ROOT, 5),
            insert(ROOT, 7),
            insert(5, 3),
            insert(5, 4),
            props(2, |props| props.key_capture = KeyCapture::All),
            props(3, |props| {
                props.key_parent = Some(2);
                props.focusable = Some(true);
            }),
            props(4, |props| {
                props.key_parent = Some(7);
                props.focusable = Some(true);
            }),
        ]));
        let stroke = Keystroke::parse_with("escape", false).expect("a stroke");
        assert!(
            screen.captures_key(3, &stroke),
            "the portal reaches its logical ancestor"
        );
        assert!(
            !screen.captures_key(4, &stroke),
            "the unrelated portal is not under that ancestor"
        );
    }

    #[test]
    fn pinned_sticky_cells_stay_visible_over_a_scrolled_inset_viewport() {
        let mut screen = Screen::default();
        let behavior = nsh_core::ScrollBehavior {
            content_inset: nsh_core::EdgeInsets {
                left: Points(10.0),
                top: Points(20.0),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pinned = StickyCell::default();
        pinned.cell = 4;
        pinned.pinned = true;
        let mut sticky = StickyCell::default();
        sticky.cell = 6;
        sticky.start = Points(100.0);
        sticky.end = Points(300.0);
        let cells = vec![pinned, sticky];
        screen.apply(&batch(vec![
            create(2, ViewKind::Scroll),
            create(4, ViewKind::View),
            create(5, ViewKind::View),
            create(6, ViewKind::View),
            frame(2, 0.0, 0.0, 200.0, 200.0),
            frame(4, 0.0, 0.0, 10.0, 200.0),
            frame(5, 2.0, 4.0, 6.0, 40.0),
            frame(6, 0.0, 100.0, 200.0, 40.0),
            insert(1, 2),
            insert(2, 4),
            insert(4, 5),
            insert(2, 6),
            MountItem::ScrollConfig {
                id: 2,
                horizontal: false,
                scrollbar_visible: false,
                replaced: true,
                scroll_value: None,
                pull_value: None,
                keyboard_dismiss: Default::default(),
                mirrored: false,
            },
            MountItem::ScrollBehavior {
                id: 2,
                behavior: Box::new(behavior),
            },
            MountItem::StickyCells { id: 2, cells },
        ]));
        let scroll = screen.scroll_mut(2).unwrap();
        scroll.x = Points(100.0);
        scroll.y = Points(300.0);
        // The bar stays over the viewport; an ordinary sticky cell still
        // lives in the content's leading inset across the scroll axis.
        assert_eq!(
            screen.bounds_in_root(4),
            Some(Bounds::new(
                nsh_core::geometry::point(Points::ZERO, Points::ZERO),
                nsh_core::geometry::size(Points(10.0), Points(200.0)),
            ))
        );
        assert_eq!(
            screen.visible_bounds_in_root(5),
            Some(Bounds::new(
                nsh_core::geometry::point(Points(2.0), Points(4.0)),
                nsh_core::geometry::size(Points(6.0), Points(40.0)),
            ))
        );
        assert_eq!(
            screen.bounds_in_root(6).unwrap().origin,
            nsh_core::geometry::point(Points(-100.0), Points::ZERO)
        );
    }

    fn batch(items: Vec<MountItem>) -> MountBatch {
        MountBatch { items }
    }

    fn create(id: NodeId, kind: ViewKind) -> MountItem {
        MountItem::Create { id, kind }
    }

    fn insert(parent: NodeId, child: NodeId) -> MountItem {
        MountItem::Insert {
            parent,
            child,
            before: None,
        }
    }

    fn frame(id: NodeId, x: f32, y: f32, width: f32, height: f32) -> MountItem {
        MountItem::Frame {
            id,
            frame: Bounds::new(
                Point::new(Points(x), Points(y)),
                Size::new(Points(width), Points(height)),
            ),
        }
    }

    fn style(id: NodeId, change: impl FnOnce(&mut nsh_core::ViewStyle)) -> MountItem {
        let mut style = nsh_core::ViewStyle::default();
        change(&mut style);
        MountItem::ViewStyle {
            id,
            style: Box::new(style),
        }
    }

    fn text(id: NodeId, value: &str) -> MountItem {
        MountItem::Text {
            id,
            text: Arc::new(nsh_core::AttributedText {
                text: value.into(),
                ..Default::default()
            }),
            layout: nsh_core::TextLayout(Arc::new(())),
            content: Bounds::default(),
        }
    }

    fn component(id: NodeId, name: &str) -> MountItem {
        MountItem::Component {
            id,
            name: Arc::from(name),
        }
    }

    fn native(id: NodeId, name: &str, args: nsh_core::JsonValue) -> MountItem {
        MountItem::Command {
            id,
            command: Command::Native {
                name: Arc::from(name),
                args,
            },
        }
    }

    #[test]
    fn native_commands_are_read_idempotently_and_dropped_on_removal() {
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::Native),
            frame(2, 0.0, 0.0, 10.0, 10.0),
            insert(1, 2),
            component(2, "acme.toggle"),
            native(2, "pulse", nsh_core::JsonValue::Null),
            native(2, "seek", nsh_core::JsonValue::from(3)),
            // A second native component keeps its own command log.
            create(3, ViewKind::Native),
            frame(3, 20.0, 0.0, 10.0, 10.0),
            insert(1, 3),
            component(3, "acme.toggle"),
            native(3, "reset", nsh_core::JsonValue::Null),
            // A view that hosts no native component keeps none, though the
            // core sends it commands too.
            create(4, ViewKind::View),
            frame(4, 40.0, 0.0, 10.0, 10.0),
            insert(1, 4),
            native(4, "pulse", nsh_core::JsonValue::Null),
        ]));
        let expected = [
            NativeCommand {
                name: Arc::from("pulse"),
                args: nsh_core::JsonValue::Null,
            },
            NativeCommand {
                name: Arc::from("seek"),
                args: nsh_core::JsonValue::from(3),
            },
        ];
        assert_eq!(screen.native_commands("view:2").unwrap().unwrap(), expected);
        assert_eq!(screen.native_commands("view:2").unwrap().unwrap(), expected);
        assert_eq!(
            screen.native_commands("view:3").unwrap().unwrap(),
            [NativeCommand {
                name: Arc::from("reset"),
                args: nsh_core::JsonValue::Null,
            }]
        );
        assert!(screen.native_commands("view:40").unwrap().is_none());
        assert_eq!(
            screen.native_commands("view:4").unwrap_err(),
            "`view:4` is not a native component: name the view of a `native()` element"
        );

        // Removing a parent subtree discards descendant commands, and
        // commands sent to a detached view are not recorded.
        screen.apply(&batch(vec![
            create(10, ViewKind::View),
            create(11, ViewKind::Native),
            frame(10, 0.0, 20.0, 20.0, 20.0),
            frame(11, 0.0, 0.0, 10.0, 10.0),
            insert(1, 10),
            insert(10, 11),
            component(11, "acme.toggle"),
            native(11, "pulse", nsh_core::JsonValue::Null),
        ]));
        assert_eq!(screen.native_commands("view:11").unwrap().unwrap().len(), 1);
        screen.apply(&batch(vec![
            MountItem::Remove { id: 10 },
            native(11, "stale", nsh_core::JsonValue::Null),
        ]));
        assert!(screen.native_commands("view:11").unwrap().is_none());
        // Even if re-inserted before Delete, no pre-removal or detached commands remain.
        screen.apply(&batch(vec![insert(1, 10)]));
        assert!(
            screen
                .native_commands("view:11")
                .unwrap()
                .unwrap()
                .is_empty()
        );

        // Deleting or recreating a view under a reused NodeId leaves no stale commands.
        screen.apply(&batch(vec![native(2, "pulse", nsh_core::JsonValue::Null)]));
        screen.apply(&batch(vec![MountItem::Delete { id: 2 }]));
        screen.apply(&batch(vec![
            create(2, ViewKind::Native),
            frame(2, 0.0, 0.0, 10.0, 10.0),
            insert(1, 2),
            component(2, "acme.toggle"),
        ]));
        assert!(
            screen
                .native_commands("view:2")
                .unwrap()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_multiline_input_taller_in_text_than_its_box_keeps_its_caret_in_view() {
        let mut screen = Screen::default();
        let mut config = nsh_core::InputConfig::default();
        config.style.font_size = Points(10.0);
        config.multiline = true;
        screen.apply(&batch(vec![
            create(2, ViewKind::Input),
            frame(2, 0.0, 0.0, 60.0, 40.0),
            MountItem::Input {
                id: 2,
                config: Box::new(config),
            },
            MountItem::InputContent {
                id: 2,
                content: Bounds::new(
                    Point::new(Points(4.0), Points(6.0)),
                    Size::new(Points(55.0), Points(28.0)),
                ),
            },
            insert(1, 2),
        ]));
        // Five lines of 12 in a box of 28: the last line at its bottom.
        screen.input_mut(2).unwrap().text = "a\nb\nc\nd\ne".into();
        let caret = screen.input_caret(2).unwrap();
        assert_eq!(
            (caret.origin.y.0, caret.size.height.0),
            (6.0 + 28.0 - 12.0, 12.0)
        );
        // One line: where it is.
        screen.input_mut(2).unwrap().text = "a".into();
        assert_eq!(screen.input_caret(2).unwrap().origin.y.0, 6.0);
    }

    #[test]
    fn text_matches_what_an_input_holds_only_while_it_draws_it() {
        let mut screen = Screen::default();
        // A field, and a component's invisible keyboard input (a
        // `RichEditor`'s) that holds the same recent typing.
        let mut sink = nsh_core::InputConfig::default();
        sink.style.color = nsh_core::Color(0);
        screen.apply(&batch(vec![
            create(2, ViewKind::Input),
            frame(2, 0.0, 0.0, 60.0, 20.0),
            MountItem::Input {
                id: 2,
                config: Box::default(),
            },
            insert(1, 2),
            create(3, ViewKind::Input),
            frame(3, 0.0, 30.0, 1.0, 16.0),
            MountItem::Input {
                id: 3,
                config: Box::new(sink),
            },
            insert(1, 3),
        ]));
        for id in [2, 3] {
            screen.input_mut(id).unwrap().text = "Last line".into();
        }
        assert_eq!(screen.count("text:Last line"), Ok(1));
        assert_eq!(screen.id("text:Last line"), Ok(2));
    }

    #[test]
    fn an_input_caret_follows_its_text_as_the_approximate_engine_lays_it_out() {
        let mut screen = Screen::default();
        let mut config = nsh_core::InputConfig::default();
        config.style.font_size = Points(10.0);
        config.multiline = true;
        screen.apply(&batch(vec![
            create(2, ViewKind::Input),
            frame(2, 0.0, 0.0, 60.0, 100.0),
            MountItem::Input {
                id: 2,
                config: Box::new(config),
            },
            MountItem::InputContent {
                id: 2,
                content: Bounds::new(
                    Point::new(Points(4.0), Points(6.0)),
                    Size::new(Points(55.0), Points(88.0)),
                ),
            },
            insert(1, 2),
        ]));
        let caret = |screen: &Screen| {
            let b = screen.input_caret(2).unwrap();
            (b.origin.x.0, b.origin.y.0, b.size.height.0)
        };
        assert_eq!(caret(&screen), (4.0, 6.0, 12.0));
        // Ten characters fit a line of 55 points (5.5 each): the twelfth is
        // the second of the next line.
        screen.input_mut(2).unwrap().text = "abcdefghijkl".into();
        assert_eq!(caret(&screen), (4.0 + 2.0 * 5.5, 18.0, 12.0));
        // A line break starts a line.
        screen.input_mut(2).unwrap().text = "ab\nc".into();
        assert_eq!(caret(&screen), (4.0 + 5.5, 18.0, 12.0));

        // Explicit `lineHeight` moves subsequent lines and sizes the caret to it.
        let mut spaced = nsh_core::InputConfig::default();
        spaced.style.font_size = Points(10.0);
        spaced.style.line_height = Points(24.0);
        spaced.multiline = true;
        screen.apply(&batch(vec![MountItem::Input {
            id: 2,
            config: Box::new(spaced),
        }]));
        assert_eq!(caret(&screen), (4.0 + 5.5, 6.0 + 24.0, 24.0));
    }

    #[test]
    fn an_offset_past_the_content_comes_back_to_its_end_and_is_reported() {
        let mut screen = Screen::default();
        let content = |height: f32| MountItem::ScrollContent {
            id: 2,
            size: Size::new(Points(390.0), Points(height)),
        };
        let by = |dy: f32| MountItem::ScrollBy {
            id: 2,
            dx: Points::ZERO,
            dy: Points(dy),
        };
        screen.apply(&batch(vec![
            create(2, ViewKind::Scroll),
            frame(2, 0.0, 0.0, 390.0, 800.0),
            content(56.0),
            insert(1, 2),
        ]));
        // Rows arrive above the one row: the core keeps it in place with a
        // scroll it sends before the new content size, and the view goes
        // as far as that size lets it. The scroll and the pull back move
        // it once: one report.
        screen.apply(&batch(vec![by(1176.0), content(1232.0)]));
        assert_eq!(screen.scroll(2).unwrap().y, Points(432.0));
        assert_eq!(screen.take_scrolled(), [2]);
        // The content shrinks to a row again: the offset follows, so the
        // row shows.
        screen.apply(&batch(vec![content(56.0)]));
        assert_eq!(screen.scroll(2).unwrap().y, Points::ZERO);
        assert_eq!(screen.take_scrolled(), [2]);
        // So does a viewport growing past the content's end, from where the
        // core's scroll put the view (reported, as any scroll of the core's).
        screen.apply(&batch(vec![by(432.0), content(1232.0)]));
        assert_eq!(screen.take_scrolled(), [2]);
        screen.apply(&batch(vec![frame(2, 0.0, 0.0, 390.0, 1000.0)]));
        assert_eq!(screen.scroll(2).unwrap().y, Points(232.0));
        assert_eq!(screen.take_scrolled(), [2]);
        // A pull past the start is the finger's: content changes leave it.
        screen.scroll_mut(2).unwrap().y = Points(-40.0);
        screen.apply(&batch(vec![content(2000.0)]));
        assert_eq!(screen.scroll(2).unwrap().y, Points(-40.0));
        assert!(screen.take_scrolled().is_empty());
    }

    #[test]
    fn layout_nodes_leave_out_what_is_in_a_view_never_created() {
        let mut screen = Screen::default();
        // 2 is inserted without being created: what it holds is not on
        // screen either, and no node names it as its parent.
        screen.apply(&batch(vec![
            create(4, ViewKind::View),
            create(6, ViewKind::View),
            frame(4, 0.0, 0.0, 100.0, 20.0),
            frame(6, 0.0, 0.0, 100.0, 20.0),
            insert(1, 2),
            insert(2, 4),
            insert(1, 6),
        ]));
        let nodes = screen.layout_nodes();
        let ids: Vec<NodeId> = nodes.iter().map(|n| n.id).collect();
        assert_eq!(ids, [6]);
        assert!(
            nodes
                .iter()
                .all(|n| n.parent == ROOT || ids.contains(&n.parent))
        );
    }

    #[test]
    fn layout_nodes_of_a_hidden_main_window_hold_its_app_windows_in_the_root() {
        let mut screen = Screen::default();
        // 2 is a view of the main window, 4 in it the root of a window of
        // the app's own, and 6 in that window.
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, ViewKind::Modal),
            create(6, ViewKind::View),
            frame(2, 0.0, 0.0, 100.0, 100.0),
            frame(4, 0.0, 0.0, 100.0, 20.0),
            frame(6, 0.0, 0.0, 100.0, 20.0),
            insert(1, 2),
            insert(2, 4),
            insert(4, 6),
        ]));
        screen.windows.push((4, "tools".into()));
        screen.set_window_hidden(ROOT, true);
        let nodes = screen.layout_nodes();
        let parents: Vec<_> = nodes.iter().map(|n| (n.id, n.parent)).collect();
        assert_eq!(parents, [(4, ROOT), (6, 4)]);
        screen.set_window_hidden(ROOT, false);
        let nodes = screen.layout_nodes();
        let parents: Vec<_> = nodes.iter().map(|n| (n.id, n.parent)).collect();
        assert_eq!(parents, [(2, ROOT), (4, 2), (6, 4)]);
    }

    #[test]
    fn layout_nodes_hold_only_the_top_screen_of_a_stack() {
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::Stack),
            create(4, ViewKind::Screen),
            create(6, ViewKind::Text),
            create(8, ViewKind::Screen),
            create(10, ViewKind::Text),
            frame(2, 0.0, 0.0, 100.0, 200.0),
            frame(4, 0.0, 0.0, 100.0, 200.0),
            frame(8, 0.0, 0.0, 100.0, 200.0),
            frame(6, 0.0, 0.0, 100.0, 20.0),
            frame(10, 0.0, 0.0, 100.0, 20.0),
            insert(1, 2),
            insert(2, 4),
            insert(4, 6),
            insert(2, 8),
            insert(8, 10),
        ]));
        let ids = |screen: &Screen| -> Vec<NodeId> {
            screen.layout_nodes().iter().map(|n| n.id).collect()
        };
        assert_eq!(ids(&screen), [2, 8, 10]);
        // Popped: the screen under it is the one laid out.
        screen.apply(&batch(vec![MountItem::Remove { id: 8 }]));
        assert_eq!(ids(&screen), [2, 4, 6]);
    }

    #[cfg(all(feature = "agent", feature = "js"))]
    #[test]
    fn protocol_layout_node_round_trips_every_view_kind() {
        let all_kinds = [
            ViewKind::View,
            ViewKind::Text,
            ViewKind::Image,
            ViewKind::Scroll,
            ViewKind::Input,
            ViewKind::Stack,
            ViewKind::Screen,
            ViewKind::Modal,
            ViewKind::HeaderItem,
            ViewKind::InputAccessory,
            ViewKind::Canvas,
            ViewKind::WebView,
            ViewKind::Native,
            ViewKind::Video,
        ];
        for (i, kind) in all_kinds.into_iter().enumerate() {
            let node = LayoutNode {
                id: i as NodeId + 2,
                kind,
                test_id: Some(Arc::from(format!("n-{i}"))),
                parent: ROOT,
                bounds: Bounds::new(
                    Point::new(Points(1.5), Points(-2.25)),
                    Size::new(Points(100.5), Points(40.25)),
                ),
                hidden: i % 2 == 0,
                clips: i % 3 == 0,
                scroll: (kind == ViewKind::Scroll).then(LayoutScroll::default),
                ..LayoutNode::default()
            };
            let wire = protocol_layout_node(node.clone());
            let back = from_protocol_layout_node(wire).unwrap();
            assert_eq!(back.id, node.id);
            assert_eq!(back.kind, node.kind);
            assert_eq!(back.test_id, node.test_id);
            assert_eq!(back.parent, node.parent);
            assert_eq!(back.bounds, node.bounds);
            assert_eq!(back.hidden, node.hidden);
            assert_eq!(back.clips, node.clips);
            assert_eq!(back.scroll.is_some(), node.scroll.is_some());
        }
        let mut unknown = nsh_dev::protocol::LayoutNode::default();
        unknown.kind = "mystery".into();
        assert!(from_protocol_layout_node(unknown).is_err());
    }

    fn input_config(id: NodeId, auto_focus: bool) -> MountItem {
        MountItem::Input {
            id,
            config: Box::new(nsh_core::InputConfig {
                auto_focus,
                ..Default::default()
            }),
        }
    }

    #[test]
    fn inputs_that_ask_for_the_focus_take_it_once_in_a_window() {
        let mut screen = Screen::default();
        // Several in one batch, around one that does not ask: the last
        // configured keeps it, over a `focus()` of the same batch.
        screen.apply(&batch(vec![
            create(2, ViewKind::Input),
            create(4, ViewKind::Input),
            create(6, ViewKind::Input),
            input_config(2, true),
            input_config(4, true),
            input_config(6, false),
            insert(1, 2),
            insert(1, 4),
            insert(1, 6),
            MountItem::Command {
                id: 6,
                command: Command::Focus,
            },
        ]));
        assert_eq!(screen.focused(), Some(4));
        // Configured again (a prop changed), it does not ask again.
        screen.apply(&batch(vec![MountItem::Command {
            id: 6,
            command: Command::Focus,
        }]));
        screen.apply(&batch(vec![input_config(4, true)]));
        assert_eq!(screen.focused(), Some(6));
        // One not in a window waits for it, and takes the focus from the
        // input that has it then.
        screen.apply(&batch(vec![
            create(8, ViewKind::View),
            create(10, ViewKind::Input),
            input_config(10, true),
            insert(8, 10),
        ]));
        assert_eq!(screen.focused(), Some(6));
        screen.apply(&batch(vec![insert(1, 8)]));
        assert_eq!(screen.focused(), Some(10));
        // Deleted before it was ever shown, it asks for nothing.
        screen.apply(&batch(vec![
            create(12, ViewKind::Input),
            input_config(12, true),
        ]));
        screen.apply(&batch(vec![MountItem::Delete { id: 12 }]));
        screen.apply(&batch(vec![create(12, ViewKind::Input), insert(1, 12)]));
        assert_eq!(screen.focused(), Some(10));
    }

    #[test]
    fn a_removed_subtree_leaves_the_hover_and_the_focus_without_a_word() {
        use nsh_core::tailwind::state::{FOCUSED, HOVERED};
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, ViewKind::View),
            create(6, ViewKind::Input),
            create(8, ViewKind::View),
            MountItem::TrackStates {
                id: 4,
                states: HOVERED,
            },
            insert(1, 2),
            insert(2, 4),
            insert(4, 6),
            insert(4, 8),
        ]));
        screen.set_hovered(vec![4, 2]);
        screen.set_state(4, HOVERED, true);
        screen.set_focused(Some(6));
        screen.set_key_focus(Some(8));
        screen.set_state(8, FOCUSED, true);
        // Removed, kept alive (a JS cycle holds it): it and what it holds
        // leave the hover and the focus, their states cleared.
        screen.apply(&batch(vec![MountItem::Remove { id: 4 }]));
        assert_eq!(screen.set_hovered(vec![2]), [2]);
        assert_eq!(screen.focused(), None);
        assert_eq!(screen.key_focus(), None);
        assert_eq!(screen.take_restated(), [(4, 0), (8, 0)]);
        assert!(!screen.in_tree(6));
        assert!(screen.in_tree(2));
        // Deleted: nothing left to report on.
        screen.apply(&batch(vec![MountItem::Delete { id: 2 }]));
        assert_eq!(screen.set_hovered(Vec::new()), Vec::<NodeId>::new());
        assert_eq!(screen.take_restated(), []);
    }

    #[test]
    fn only_the_top_screen_of_a_stack_and_the_top_modal_first_are_seen() {
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::Stack),
            create(4, ViewKind::Screen),
            create(6, ViewKind::Text),
            create(8, ViewKind::Screen),
            create(10, ViewKind::Text),
            create(12, ViewKind::Modal),
            create(14, ViewKind::Text),
            text(6, "Home"),
            text(10, "Details"),
            text(14, "Close"),
            frame(6, 0.0, 0.0, 100.0, 20.0),
            frame(10, 0.0, 0.0, 100.0, 20.0),
            frame(14, 0.0, 0.0, 100.0, 20.0),
            insert(1, 2),
            insert(2, 4),
            insert(4, 6),
            insert(2, 8),
            insert(8, 10),
        ]));
        assert_eq!(screen.texts(), ["Details"]);
        screen.apply(&batch(vec![
            text(10, "Close"),
            insert(1, 12),
            insert(12, 14),
        ]));
        assert_eq!(screen.texts(), ["Close", "Close"]);
        // The modal's text comes first, though the stack is before it.
        assert_eq!(
            screen.resolve(&Selector::parse("text:Close").unwrap()),
            [14, 10]
        );
        screen.apply(&batch(vec![MountItem::Remove { id: 8 }]));
        assert_eq!(screen.texts(), ["Home", "Close"]);
    }

    /// Two dialogs over the same place, 2 before 4 in the tree, whichever is
    /// presented first.
    fn two_dialogs(first: MountItem, second: MountItem) -> Screen {
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::Modal),
            create(4, ViewKind::Modal),
            create(6, ViewKind::Text),
            create(8, ViewKind::Text),
            text(6, "Close"),
            text(8, "Close"),
            frame(2, 0.0, 0.0, 100.0, 100.0),
            frame(4, 0.0, 0.0, 100.0, 100.0),
            frame(6, 0.0, 0.0, 100.0, 20.0),
            frame(8, 0.0, 0.0, 100.0, 20.0),
            insert(2, 6),
            insert(4, 8),
        ]));
        screen.apply(&batch(vec![first]));
        screen.apply(&batch(vec![second]));
        screen
    }

    fn insert_before(parent: NodeId, child: NodeId, before: NodeId) -> MountItem {
        MountItem::Insert {
            parent,
            child,
            before: Some(before),
        }
    }

    /// What presses, selectors, Tab and a back each take for the top dialog.
    fn assert_top_dialog(screen: &Screen, modal: NodeId, close: NodeId) {
        let at = Point::new(Points(10.0), Points(10.0));
        assert_eq!(screen.hit_pointer_in(at, ROOT, None), close);
        let found = screen.resolve(&Selector::parse("text:Close").unwrap());
        assert_eq!(found.first(), Some(&close));
        assert_eq!(screen.focus_scope(ROOT), Some(modal));
        assert_eq!(screen.newest_modal(), Some(modal));
        assert!(matches!(screen.back_target(), Back::Close { modal: m, .. } if m == modal));
    }

    #[test]
    fn the_last_dialog_presented_is_on_top_wherever_it_is_in_the_tree() {
        let screen = two_dialogs(insert(1, 2), insert(1, 4));
        assert_top_dialog(&screen, 4, 8);
        // Presented last, though it is written before the other one.
        let mut screen = two_dialogs(insert(1, 4), insert_before(1, 2, 4));
        assert_top_dialog(&screen, 2, 6);
        // It closes: the other one is on top.
        screen.apply(&batch(vec![MountItem::Remove { id: 2 }]));
        assert_top_dialog(&screen, 4, 8);
        // And opens again.
        screen.apply(&batch(vec![insert_before(1, 2, 4)]));
        assert_top_dialog(&screen, 2, 6);
    }

    #[test]
    fn a_dialog_moved_in_the_tree_keeps_its_place_over_the_others() {
        let mut screen = two_dialogs(insert(1, 2), insert(1, 4));
        screen.apply(&batch(vec![insert(1, 2)]));
        assert_top_dialog(&screen, 4, 8);
    }

    #[test]
    fn dialogs_leave_and_come_back_with_the_view_that_holds_them() {
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(10, ViewKind::View),
            frame(10, 0.0, 0.0, 100.0, 100.0),
            create(2, ViewKind::Modal),
            create(4, ViewKind::Modal),
            create(6, ViewKind::Text),
            create(8, ViewKind::Text),
            text(6, "Close"),
            text(8, "Close"),
            frame(2, 0.0, 0.0, 100.0, 100.0),
            frame(4, 0.0, 0.0, 100.0, 100.0),
            frame(6, 0.0, 0.0, 100.0, 20.0),
            frame(8, 0.0, 0.0, 100.0, 20.0),
            insert(2, 6),
            insert(4, 8),
            insert(1, 10),
            insert(10, 2),
            insert(1, 4),
        ]));
        assert_top_dialog(&screen, 4, 8);
        screen.apply(&batch(vec![MountItem::Remove { id: 10 }]));
        assert_top_dialog(&screen, 4, 8);
        screen.apply(&batch(vec![insert_before(1, 10, 4)]));
        assert_top_dialog(&screen, 2, 6);
    }

    #[test]
    fn hidden_collapsed_and_clipped_views_are_not_on_screen() {
        let mut screen = Screen::default();
        screen.set_viewport(Size::new(Points(400.0), Points(800.0)));
        let shown = |screen: &Screen| screen.texts().join(" ");
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, ViewKind::Text),
            create(6, ViewKind::Text),
            create(8, ViewKind::Text),
            create(10, ViewKind::View),
            create(12, ViewKind::Text),
            create(14, ViewKind::Scroll),
            create(16, ViewKind::Text),
            text(4, "shown"),
            text(6, "collapsed"),
            text(8, "outside"),
            text(12, "clipped"),
            text(16, "row"),
            frame(2, 0.0, 0.0, 400.0, 800.0),
            frame(4, 0.0, 0.0, 100.0, 20.0),
            // `display: none`: no area.
            frame(6, 0.0, 0.0, 0.0, 0.0),
            frame(8, 5000.0, 0.0, 100.0, 20.0),
            frame(10, 0.0, 100.0, 400.0, 0.0),
            frame(12, 0.0, 0.0, 100.0, 20.0),
            frame(14, 0.0, 200.0, 400.0, 100.0),
            frame(16, 0.0, 1000.0, 100.0, 20.0),
            insert(1, 2),
            insert(2, 4),
            insert(2, 6),
            insert(2, 8),
            insert(2, 10),
            insert(10, 12),
            insert(2, 14),
            insert(14, 16),
            // A cell a list parked before the start of its content.
            create(18, ViewKind::Text),
            text(18, "parked"),
            frame(18, 0.0, -1.0e6, 100.0, 20.0),
            insert(14, 18),
        ]));
        // Without `overflow: hidden` a view of no height shows what it
        // holds; a row far down a scroll view scrolls into view, nothing
        // before its start does.
        assert_eq!(shown(&screen), "shown clipped row");
        screen.apply(&batch(vec![style(10, |s| s.overflow_hidden = true)]));
        assert_eq!(shown(&screen), "shown row");
        // A scroll view the user cannot scroll clips as a box does.
        let locked = nsh_core::ScrollBehavior {
            enabled: false,
            ..Default::default()
        };
        screen.apply(&batch(vec![MountItem::ScrollBehavior {
            id: 14,
            behavior: Box::new(locked),
        }]));
        assert_eq!(shown(&screen), "shown");
        assert_eq!(
            screen.scroll_view(&Selector::parse("view:14").unwrap()),
            Pick::Disabled
        );
        screen.apply(&batch(vec![style(2, |s| s.hidden = true)]));
        assert_eq!(shown(&screen), "");
    }

    #[test]
    fn an_overlay_shown_beyond_its_window_is_on_screen_past_its_edges() {
        // A tooltip of a view at the window's top edge, which a desktop
        // shows above it in a popup window of its own (#5274).
        let mut screen = Screen::default();
        screen.set_viewport(Size::new(Points(300.0), Points(200.0)));
        let beyond = |id, beyond_root| {
            let mut props = nsh_core::ViewProps {
                test_id: Some("tip".into()),
                ..Default::default()
            };
            props.beyond_root = beyond_root;
            MountItem::ViewProps {
                id,
                props: Box::new(props),
            }
        };
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, ViewKind::Text),
            create(6, ViewKind::Scroll),
            create(8, ViewKind::Text),
            create(10, ViewKind::Text),
            text(4, "Copy the id"),
            text(8, "row"),
            text(10, "Inside"),
            frame(2, 3.0, -25.0, 90.0, 25.0),
            frame(4, 8.0, 4.0, 74.0, 17.0),
            // A locked scroll view in it still clips its content.
            frame(6, 0.0, 0.0, 90.0, 25.0),
            frame(8, 0.0, 40.0, 50.0, 17.0),
            frame(10, 0.0, 0.0, 50.0, 17.0),
            insert(1, 2),
            insert(2, 4),
            insert(2, 6),
            insert(6, 8),
            insert(1, 10),
            MountItem::ScrollBehavior {
                id: 6,
                behavior: Box::new(nsh_core::ScrollBehavior {
                    enabled: false,
                    ..Default::default()
                }),
            },
        ]));
        // Kept to its window, it is not on screen.
        assert_eq!(screen.texts(), ["Inside"]);
        assert_eq!(screen.layout("id:tip"), Ok(None));
        screen.apply(&batch(vec![beyond(2, true)]));
        assert_eq!(screen.texts(), ["Copy the id", "Inside"]);
        let layout = screen.layout("id:tip").unwrap().expect("on screen");
        assert_eq!(layout.bounds.origin.y, Points(-25.0));
        assert!(!layout.hidden);
        screen.apply(&batch(vec![beyond(2, false)]));
        assert_eq!(screen.texts(), ["Inside"]);
    }

    #[test]
    fn visible_bounds_stop_at_the_views_around_that_clip() {
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, ViewKind::Scroll),
            create(6, ViewKind::View),
            create(8, ViewKind::View),
            create(10, ViewKind::View),
            create(12, ViewKind::View),
            frame(2, 0.0, 0.0, 390.0, 844.0),
            frame(4, 0.0, 0.0, 390.0, 744.0),
            frame(6, 0.0, 724.0, 120.0, 60.0),
            frame(8, 0.0, 744.0, 390.0, 100.0),
            frame(10, 0.0, 700.0, 390.0, 80.0),
            frame(12, 0.0, 60.0, 120.0, 60.0),
            insert(1, 2),
            insert(2, 4),
            insert(2, 8),
            insert(2, 10),
            insert(4, 6),
            insert(10, 12),
        ]));
        let at = |screen: &Screen, id: NodeId| {
            screen
                .visible_bounds_in_root(id)
                .map(|b| (b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0))
        };
        // A button across the fold: of its frame 724..784 the top 20
        // points are visible, its center lying below the fold, on the bar
        // under the scroll view.
        assert_eq!(at(&screen, 6), Some((0.0, 724.0, 120.0, 20.0)));
        // Scrolled into view, all of it is visible; scrolled past, nothing
        // of it is.
        screen.scroll_mut(4).unwrap().y = Points(60.0);
        assert_eq!(at(&screen, 6), Some((0.0, 664.0, 120.0, 60.0)));
        screen.scroll_mut(4).unwrap().y = Points(800.0);
        assert_eq!(at(&screen, 6), None);
        screen.scroll_mut(4).unwrap().y = Points(0.0);
        // `overflow: hidden` clips as a scroll view's fold does: of the
        // view at 760..820 its box leaves 760..780.
        screen.apply(&batch(vec![style(10, |s| s.overflow_hidden = true)]));
        assert_eq!(at(&screen, 12), Some((0.0, 760.0, 120.0, 20.0)));
        screen.apply(&batch(vec![style(10, |s| s.overflow_hidden = false)]));
        assert_eq!(at(&screen, 12), Some((0.0, 760.0, 120.0, 60.0)));
    }

    #[test]
    fn spans_that_take_presses_are_found_by_their_characters() {
        let mut screen = Screen::default();
        let mut events = EventMask::default();
        events.set(EventKind::Press, true);
        let link = |start, end, node| nsh_core::TextLink {
            start,
            end,
            node,
            events,
            focus_stop: true,
        };
        let linked = |links: Vec<nsh_core::TextLink>| MountItem::Text {
            id: 4,
            text: Arc::new(nsh_core::AttributedText {
                text: "Agree to the Terms 🙂 and Privacy".into(),
                links,
                ..Default::default()
            }),
            layout: nsh_core::TextLayout(Arc::new(())),
            content: Bounds::default(),
        };
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, ViewKind::Text),
            frame(2, 0.0, 0.0, 400.0, 800.0),
            frame(4, 0.0, 0.0, 300.0, 40.0),
            insert(1, 2),
            insert(2, 4),
            // "Terms 🙂" (the emoji is two UTF-16 units), and "Privacy".
            linked(vec![link(13, 21, 100), link(26, 33, 102)]),
        ]));
        let pick = |screen: &Screen, s: &str| screen.pressable(&Selector::parse(s).unwrap());
        assert_eq!(pick(&screen, "Privacy"), Pick::One(102));
        assert_eq!(pick(&screen, "text:Terms 🙂"), Pick::One(100));
        assert_eq!(screen.span(102), Some((4, 26, 33)));
        // A span after it that only hears the pointer (its `hover:`
        // styles) covers no press on it.
        let mut hovers = EventMask::default();
        hovers.set(EventKind::MouseEnter, true);
        hovers.set(EventKind::MouseLeave, true);
        screen.apply(&batch(vec![linked(vec![
            link(13, 21, 100),
            nsh_core::TextLink {
                events: hovers,
                focus_stop: false,
                ..link(26, 33, 102)
            },
        ])]));
        assert_eq!(
            screen.covering(100, Point::new(Points(150.0), Points(20.0))),
            None
        );
        // They are not texts of their own.
        assert_eq!(screen.texts(), ["Agree to the Terms 🙂 and Privacy"]);
        screen.apply(&batch(vec![linked(Vec::new())]));
        assert_eq!(pick(&screen, "Privacy"), Pick::None);
        assert_eq!(screen.span(102), None);
    }

    #[test]
    fn link_spans_ignore_padding_spacers_glue_and_hidden_runs() {
        let mut screen = Screen::default();
        let mut events = EventMask::default();
        events.set(EventKind::Press, true);
        let style = nsh_core::ResolvedTextStyle::default();
        let mut text = nsh_core::AttributedText::default();
        text.push("Visit ", style);
        let link_start = text.len_utf16();
        text.push("bold and ", style);
        // Synthetic horizontal-padding spacers + word-joiner glue emitted by
        // `Core::collect_text` for an inline padded span (e.g. inline code pill).
        let spacer = nsh_core::Size::new(Points(5.0), Points(0.0));
        let mut hidden = style;
        hidden.hidden = true;
        text.push_attachment(spacer, style);
        text.push("\u{2060}code\u{2060}", style);
        text.push_attachment(spacer, style);
        text.push(" docs", style);
        text.push("secret", hidden);
        let link_end = text.len_utf16();
        text.push(" today.", style);
        text.links.push(nsh_core::TextLink {
            start: link_start,
            end: link_end,
            node: 100,
            events,
            focus_stop: true,
        });
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(4, ViewKind::Text),
            frame(2, 0.0, 0.0, 400.0, 800.0),
            frame(4, 0.0, 0.0, 300.0, 40.0),
            insert(1, 2),
            insert(2, 4),
            MountItem::Text {
                id: 4,
                text: Arc::new(text),
                layout: nsh_core::TextLayout(Arc::new(())),
                content: Bounds::default(),
            },
        ]));
        let pick = |s: &str| screen.pressable(&Selector::parse(s).unwrap());
        assert_eq!(pick("bold and code docs"), Pick::One(100));
        assert_eq!(screen.span(100), Some((4, link_start, link_end)));
        assert_eq!(screen.texts(), ["Visit bold and code docs today."]);
    }

    #[test]
    fn accessibility_control_targets_reports_every_target_in_order() {
        let mut screen = Screen::default();
        let mut props = nsh_core::ViewProps {
            test_id: Some("projects".into()),
            ..Default::default()
        };
        props.accessibility.controls = vec![4, 6];
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            frame(2, 0.0, 0.0, 100.0, 30.0),
            insert(1, 2),
            MountItem::ViewProps {
                id: 2,
                props: Box::new(props),
            },
        ]));
        assert_eq!(screen.accessibility_controls("id:projects"), Ok(Some(4)));
        assert_eq!(
            screen.accessibility_control_targets("id:projects"),
            Ok(&[4, 6][..])
        );
    }

    #[test]
    fn accessibility_tree_and_names_skip_accessibility_hidden_subtrees() {
        let mut screen = Screen::default();
        let props = |id, mut edit: Box<dyn FnMut(&mut nsh_core::ViewProps)>| {
            let mut p = nsh_core::ViewProps::default();
            edit(&mut p);
            MountItem::ViewProps {
                id,
                props: Box::new(p),
            }
        };
        let label_text = |id, value: &str| MountItem::Text {
            id,
            text: Arc::new(nsh_core::AttributedText {
                text: value.into(),
                ..Default::default()
            }),
            layout: nsh_core::TextLayout(Arc::new(())),
            content: Bounds::default(),
        };
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(3, ViewKind::View),
            create(4, ViewKind::View),
            create(5, ViewKind::Text),
            create(6, ViewKind::View),
            create(7, ViewKind::Text),
            frame(2, 0.0, 0.0, 400.0, 200.0),
            frame(3, 0.0, 0.0, 200.0, 40.0),
            frame(4, 0.0, 0.0, 100.0, 40.0),
            frame(5, 0.0, 0.0, 100.0, 40.0),
            frame(6, 0.0, 40.0, 200.0, 40.0),
            frame(7, 0.0, 0.0, 200.0, 40.0),
            insert(1, 2),
            insert(2, 3),
            insert(3, 4),
            insert(4, 5),
            insert(2, 6),
            insert(6, 7),
            props(
                3,
                Box::new(|p| {
                    p.test_id = Some("hidden-wrap".into());
                    p.accessibility.hidden = true;
                }),
            ),
            props(
                4,
                Box::new(|p| {
                    p.test_id = Some("hidden-btn".into());
                    p.accessibility.role = AccessibilityRole::Button;
                }),
            ),
            label_text(5, "Hidden"),
            props(
                6,
                Box::new(|p| {
                    p.test_id = Some("shown-btn".into());
                    p.accessibility.role = AccessibilityRole::Button;
                }),
            ),
            label_text(7, "Shown"),
        ]));

        let tree = screen.accessibility(None).unwrap().unwrap();
        assert_eq!(tree.children.len(), 1);
        assert_eq!(tree.children[0].name, "Shown");
        assert!(
            screen
                .accessibility(Some("id:hidden-btn"))
                .unwrap()
                .is_none()
        );
        assert!(
            screen
                .accessibility(Some("id:hidden-wrap"))
                .unwrap()
                .is_none()
        );

        // A visible button whose decorative child is accessibility_hidden omits the hidden text from its name.
        screen.apply(&batch(vec![
            create(8, ViewKind::Text),
            frame(8, 100.0, 0.0, 40.0, 40.0),
            insert(6, 8),
            props(8, Box::new(|p| p.accessibility.hidden = true)),
            label_text(8, "Decorative"),
        ]));
        let shown = screen.accessibility(Some("id:shown-btn")).unwrap().unwrap();
        assert_eq!(shown.name, "Shown");

        // One visible and one accessibility_hidden button with the same name must resolve
        // to the visible button instead of erroring as ambiguous.
        screen.apply(&batch(vec![label_text(5, "Shown")]));
        let by_role = screen
            .accessibility(Some("role:button[Shown]"))
            .unwrap()
            .unwrap();
        assert_eq!(by_role.name, "Shown");
    }

    #[test]
    fn a_name_joins_the_texts_in_a_view_without_the_empty_ones() {
        let text = |id, value: &str| MountItem::Text {
            id,
            text: Arc::new(nsh_core::AttributedText {
                text: value.into(),
                ..Default::default()
            }),
            layout: nsh_core::TextLayout(Arc::new(())),
            content: Bounds::default(),
        };
        let mut screen = Screen::default();
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(3, ViewKind::Text),
            create(4, ViewKind::Text),
            create(5, ViewKind::Text),
            frame(2, 0.0, 0.0, 200.0, 40.0),
            insert(1, 2),
            insert(2, 3),
            insert(2, 4),
            insert(2, 5),
            MountItem::ViewProps {
                id: 2,
                props: Box::new({
                    let mut p = nsh_core::ViewProps::default();
                    p.accessibility.role = AccessibilityRole::Button;
                    p
                }),
            },
            text(3, "Save"),
            text(4, "  "),
            text(5, "now"),
        ]));
        assert_eq!(screen.id("role:button[Save now]").unwrap(), 2);
    }

    #[test]
    fn role_selectors_skip_accessibility_hidden_subtrees() {
        let mut screen = Screen::default();
        let props = |id, mut edit: Box<dyn FnMut(&mut nsh_core::ViewProps)>| {
            let mut p = nsh_core::ViewProps::default();
            edit(&mut p);
            MountItem::ViewProps {
                id,
                props: Box::new(p),
            }
        };
        let label_text = |id, value: &str| MountItem::Text {
            id,
            text: Arc::new(nsh_core::AttributedText {
                text: value.into(),
                ..Default::default()
            }),
            layout: nsh_core::TextLayout(Arc::new(())),
            content: Bounds::default(),
        };
        let mut press_mask = EventMask::default();
        press_mask.set(EventKind::Press, true);
        let pressable_events = |id| MountItem::Events {
            id,
            events: press_mask,
        };
        screen.apply(&batch(vec![
            create(2, ViewKind::View),
            create(3, ViewKind::View),
            create(4, ViewKind::View),
            create(5, ViewKind::Text),
            create(6, ViewKind::View),
            create(7, ViewKind::Text),
            create(8, ViewKind::View),
            create(9, ViewKind::Text),
            frame(2, 0.0, 0.0, 400.0, 200.0),
            frame(3, 0.0, 0.0, 200.0, 40.0),
            frame(4, 0.0, 0.0, 100.0, 40.0),
            frame(5, 0.0, 0.0, 100.0, 40.0),
            frame(6, 0.0, 40.0, 200.0, 40.0),
            frame(7, 0.0, 0.0, 200.0, 40.0),
            frame(8, 0.0, 80.0, 200.0, 40.0),
            frame(9, 0.0, 0.0, 200.0, 40.0),
            insert(1, 2),
            insert(2, 3),
            insert(3, 4),
            insert(4, 5),
            insert(2, 6),
            insert(6, 7),
            insert(2, 8),
            insert(8, 9),
            props(
                3,
                Box::new(|p| {
                    p.test_id = Some("hidden-wrap".into());
                    p.accessibility.hidden = true;
                }),
            ),
            props(
                4,
                Box::new(|p| {
                    p.test_id = Some("hidden-btn".into());
                    p.accessibility.role = AccessibilityRole::Button;
                }),
            ),
            pressable_events(4),
            label_text(5, "Hidden"),
            props(
                6,
                Box::new(|p| {
                    p.test_id = Some("shown-btn".into());
                    p.accessibility.role = AccessibilityRole::Button;
                }),
            ),
            pressable_events(6),
            label_text(7, "Shown"),
            props(
                8,
                Box::new(|p| {
                    p.test_id = Some("self-hidden-btn".into());
                    p.accessibility.role = AccessibilityRole::Button;
                    p.accessibility.hidden = true;
                }),
            ),
            pressable_events(8),
            label_text(9, "SelfHidden"),
        ]));

        // `role:` selectors ignore both hidden descendants and directly hidden controls.
        assert_eq!(screen.count("role:button").unwrap(), 1);
        assert_eq!(screen.count("role:button[Hidden]").unwrap(), 0);
        assert_eq!(screen.count("role:button[SelfHidden]").unwrap(), 0);
        assert_eq!(screen.count("id:hidden-wrap >> role:button").unwrap(), 0);
        assert_eq!(screen.id("role:button[Shown]").unwrap(), 6);
        assert!(screen.id("role:button[Hidden]").is_err());
        assert_eq!(
            screen.pressable(&Selector::parse("role:button[Hidden]").unwrap()),
            Pick::None
        );

        // `text:`, `id:` and `layout()` keep seeing drawn views inside hidden subtrees.
        assert_eq!(screen.id("id:hidden-btn").unwrap(), 4);
        assert_eq!(screen.count("text:Hidden").unwrap(), 1);
        assert!(screen.layout("id:hidden-btn").unwrap().is_some());

        // A visible button sharing a name with a hidden one resolves unambiguously for press too.
        screen.apply(&batch(vec![label_text(5, "Shown")]));
        assert_eq!(screen.count("role:button[Shown]").unwrap(), 1);
        assert_eq!(
            screen.pressable(&Selector::parse("role:button[Shown]").unwrap()),
            Pick::One(6)
        );

        // Clearing `accessibility.hidden` makes the descendant match `role:` again.
        screen.apply(&batch(vec![
            label_text(5, "Hidden"),
            props(
                3,
                Box::new(|p| {
                    p.test_id = Some("hidden-wrap".into());
                    p.accessibility.hidden = false;
                }),
            ),
        ]));
        assert_eq!(screen.count("role:button").unwrap(), 2);
        assert_eq!(screen.id("role:button[Hidden]").unwrap(), 4);
        assert_eq!(
            screen.pressable(&Selector::parse("role:button[Hidden]").unwrap()),
            Pick::One(4)
        );
    }

    #[test]
    fn unmounted_nav_header_slots_are_excluded_for_the_platform() {
        let mut screen = Screen::default();
        screen.set_viewport(Size::new(Points(390.0), Points(844.0)));
        screen.set_native_header(true);
        // Stack (2) -> Screen (3) with both `header` (4 -> btn 5) and `headerRight` (6 -> btn 7),
        // both carrying `role:button[User menu: Ada]`, as an app sharing a page across iOS and
        // desktop may mount.
        let config = nsh_core::ScreenConfig {
            header_view: Some(4),
            right: Some(6),
            header_visible: true,
            ..Default::default()
        };
        let mut press = EventMask::default();
        press.set(EventKind::Press, true);
        let btn_props = |id: NodeId, test_id: &str| {
            let mut p = nsh_core::ViewProps {
                test_id: Some(test_id.into()),
                ..Default::default()
            };
            p.accessibility.role = AccessibilityRole::Button;
            p.accessibility.label = Some("User menu: Ada".into());
            MountItem::ViewProps {
                id,
                props: Box::new(p),
            }
        };
        screen.apply(&batch(vec![
            MountItem::Create {
                id: 2,
                kind: ViewKind::Stack,
            },
            MountItem::Create {
                id: 3,
                kind: ViewKind::Screen,
            },
            MountItem::Create {
                id: 4,
                kind: ViewKind::HeaderItem,
            },
            MountItem::Create {
                id: 5,
                kind: ViewKind::View,
            },
            MountItem::Create {
                id: 6,
                kind: ViewKind::HeaderItem,
            },
            MountItem::Create {
                id: 7,
                kind: ViewKind::View,
            },
            MountItem::Insert {
                parent: ROOT,
                child: 2,
                before: None,
            },
            MountItem::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            MountItem::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            MountItem::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            MountItem::Insert {
                parent: 3,
                child: 6,
                before: None,
            },
            MountItem::Insert {
                parent: 6,
                child: 7,
                before: None,
            },
            MountItem::Frame {
                id: 2,
                frame: Bounds::new(Point::default(), Size::new(Points(390.0), Points(844.0))),
            },
            MountItem::Frame {
                id: 3,
                frame: Bounds::new(Point::default(), Size::new(Points(390.0), Points(844.0))),
            },
            MountItem::Frame {
                id: 4,
                frame: Bounds::new(Point::default(), Size::new(Points(390.0), Points(56.0))),
            },
            MountItem::Frame {
                id: 5,
                frame: Bounds::new(Point::default(), Size::new(Points(44.0), Points(44.0))),
            },
            MountItem::Frame {
                id: 6,
                frame: Bounds::new(Point::default(), Size::new(Points(44.0), Points(44.0))),
            },
            MountItem::Frame {
                id: 7,
                frame: Bounds::new(Point::default(), Size::new(Points(44.0), Points(44.0))),
            },
            btn_props(5, "drawn-account"),
            MountItem::Events {
                id: 5,
                events: press,
            },
            btn_props(7, "native-account"),
            MountItem::Events {
                id: 7,
                events: press,
            },
            MountItem::ScreenConfig {
                id: 3,
                config: Box::new(config.clone()),
            },
        ]));

        // Native header platform (iOS/Android): `header` (5) is excluded; `headerRight` (7)
        // resolves unambiguously without duplicating the unmounted desktop header.
        assert_eq!(screen.count("role:button[User menu: Ada]").unwrap(), 1);
        assert_eq!(screen.id("role:button[User menu: Ada]").unwrap(), 7);
        assert_eq!(screen.count("id:drawn-account").unwrap(), 0);
        assert_eq!(screen.count("id:native-account").unwrap(), 1);

        // Hiding the native header hides `headerRight` too.
        let mut hidden = config.clone();
        hidden.header_visible = false;
        screen.apply(&batch(vec![MountItem::ScreenConfig {
            id: 3,
            config: Box::new(hidden),
        }]));
        assert_eq!(screen.count("role:button[User menu: Ada]").unwrap(), 0);

        // Drawn-header platform (desktop/web/TUI): `header` (5) shows and `headerRight` (7)
        // is excluded.
        screen.set_native_header(false);
        screen.apply(&batch(vec![MountItem::ScreenConfig {
            id: 3,
            config: Box::new(config),
        }]));
        assert_eq!(screen.count("role:button[User menu: Ada]").unwrap(), 1);
        assert_eq!(screen.id("role:button[User menu: Ada]").unwrap(), 5);
        assert_eq!(screen.count("id:drawn-account").unwrap(), 1);
        assert_eq!(screen.count("id:native-account").unwrap(), 0);
    }
}
