//! `SplitView`: two or three columns side by side (a sidebar, an optional
//! content column and the detail), each one of the app's navigation stacks,
//! which show one at a time where the room is compact. Its look is the
//! app's; which columns show (`columnVisibility`) is the app's value too,
//! controlled as `Sheet`'s `open` is.
//!
//! # On iOS and Mac Catalyst
//!
//! The columns are a `UISplitViewController`'s, made by the backend for a
//! native component of NSH's own ([`SPLIT_VIEW_COMPONENT`]): its sidebar
//! floats over the content on iPadOS 26, comes in with a swipe from the
//! edge and shows with the system's button, and the system changes what
//! shows as the window turns or is resized. Each column is the
//! `UINavigationController` of the `NavStack` the app gives it, so its
//! pages keep the system header, swipe back and their state. Where the
//! window is horizontally compact the split collapses: its compact column
//! shows one navigation stack of the columns' pages in order (the sidebar's,
//! then the content's, then the detail's, as far as the visibility goes),
//! and the user goes back from a column's first page to the column before.
//!
//! The view this component renders there is the native component's, on top,
//! and before it one wrapper per column, in column order, which places the
//! column's slot (its `NavStack`). The backend finds each column's stack in
//! its wrapper (`crates/nsh-platform-ios/src/split.rs` walks them in that
//! order) and gives its navigation controller to the split; the wrappers
//! show nothing themselves. The core lays a stack's pages out at its size,
//! so each wrapper takes the size the split gives its column, which the
//! backend reports (`layout`).
//!
//! The component's props and events, as JSON:
//!
//! - `columns`: `"double"` or `"triple"` (with a content column).
//! - `columnVisibility`: the visibility to show
//!   ([`ColumnVisibility::name`]).
//! - `revision`: a number the component bumps to show `columnVisibility`
//!   again after the user changed what shows and the app kept its value.
//! - `sidebarWidth`: `null` when unset, or `{ min?, ideal?, max? }` in points
//!   (normalized: positive finite numbers, `min <= max`, `ideal` clamped).
//! - `contentWidth`: `null` when unset, or `{ min?, ideal?, max? }` in points
//!   (same normalization).
//! - event `columnVisibilityChange`: the user or the system changed what
//!   shows (a name, never `"automatic"`).
//! - event `compactColumnChange`: in the collapsed split the user went back
//!   from a column's first page to column `n` (0 the sidebar), which is the
//!   one that shows now ([`ColumnVisibility::of_compact_column`]).
//! - event `layout`: `{ sidebar, content?, detail }`, each `{ width,
//!   height }`: the size of each column's stack.
//! # Elsewhere
//!
//! The columns are a dock area's (`dock/`, the code `DockArea` runs, in this
//! component's view so the slots it places are its own): the sidebar is the
//! left dock and the content and the detail split the center, at fixed
//! widths to start ([`SIDEBAR_WIDTH`], [`CONTENT_WIDTH`]) that the user
//! resizes, as a desktop's split view: a handle at the sidebar's edge and
//! between the columns, for a pointer or a screen reader; nothing draws tabs. Where the window is horizontally compact
//! (`horizontal_size_class()`, below 600 points of its width, as UIKit
//! collapses a split by its size class) the area takes its compact
//! presentation: the center shows one column at a time, the first the
//! visibility shows, and every column stays placed, so a column's stack
//! keeps its pages and its state across both presentations. Deciding by the
//! size class on every platform lets the app read it for what a selection
//! does (`horizontalSizeClass()`).

use nsh_core::{
    JsonValue,
    element::{
        JsHost, JsIn, JsKind, JsOwned, JsValue, NativeEvent, PropError, Renderer, Style,
        StyleRefinement, TsTypes, native,
    },
    geometry::{Bounds, Size},
    platform::{Os, SPLIT_VIEW_COMPONENT},
    prelude::*,
};

use crate::dock::{
    AreaBounds, AreaCx, DockAreaEvent, DockAreaLayout, DockAreaProps, DockLayout, DockNode,
    DockPanel, DockPanelOptions, DockPlacement, DockRegion, PANEL_MIN_SIZE, SizeBounds, area_view,
};
/// The sidebar's width outside iOS (a compact desktop sidebar column).
pub(crate) const SIDEBAR_WIDTH: Points = px(200.0);

/// The content column's width outside iOS (iPadOS's default for a split
/// view's supplementary column).
pub(crate) const CONTENT_WIDTH: Points = px(320.0);

/// The dock area's panel keys of the columns.
const SIDEBAR: &str = "sidebar";
const CONTENT: &str = "content";
const DETAIL: &str = "detail";

/// Which columns of a [`SplitView`] show (SwiftUI's
/// `NavigationSplitViewVisibility`). Where the room is compact one column
/// shows: the first of those this value shows, `automatic` the sidebar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum ColumnVisibility {
    /// The platform decides: on iPadOS by the window's size and
    /// orientation, keeping what the user shows; elsewhere every column.
    #[default]
    Automatic,
    /// Every column.
    All,
    /// The content and the detail, without the sidebar (with two columns,
    /// the same as `all`).
    DoubleColumn,
    /// The detail alone.
    DetailOnly,
}

impl ColumnVisibility {
    /// Its name in TypeScript and to the native split view.
    pub fn name(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::All => "all",
            Self::DoubleColumn => "doubleColumn",
            Self::DetailOnly => "detailOnly",
        }
    }

    /// The visibility named `name` ([`Self::name`]).
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "automatic" => Self::Automatic,
            "all" => Self::All,
            "doubleColumn" => Self::DoubleColumn,
            "detailOnly" => Self::DetailOnly,
            _ => return None,
        })
    }

    /// Whether the sidebar shows beside the others where there is room
    /// (outside iOS `automatic` shows every column).
    pub(crate) fn shows_sidebar(self, triple: bool) -> bool {
        match self {
            Self::Automatic | Self::All => true,
            Self::DoubleColumn => !triple,
            Self::DetailOnly => false,
        }
    }

    /// Whether the content column shows beside the detail where there is
    /// room.
    pub(crate) fn shows_content(self) -> bool {
        self != Self::DetailOnly
    }

    /// The column that shows where the room is compact (0 the sidebar, 1
    /// the content with three columns, the last the detail): the first this
    /// value shows, the sidebar for `automatic`.
    pub(crate) fn compact_column(self, triple: bool) -> usize {
        match self {
            Self::Automatic | Self::All => 0,
            Self::DoubleColumn => usize::from(triple),
            Self::DetailOnly => 1 + usize::from(triple),
        }
    }

    /// The visibility whose compact column is `column` (the one the user
    /// went back to).
    pub(crate) fn of_compact_column(column: usize, triple: bool) -> Self {
        match (column, triple) {
            (0, _) => Self::All,
            (1, true) => Self::DoubleColumn,
            _ => Self::DetailOnly,
        }
    }
}

/// Width constraints for a [`SplitView`] column (`sidebarWidth` /
/// `contentWidth`), in points (TS: `number | { min?: number; ideal?: number;
/// max?: number }`, aligned with SwiftUI's `navigationSplitViewColumnWidth`).
///
/// Out-of-range values are normalized consistently across platforms:
/// - Non-positive (`<= 0`) or non-finite (`NaN`, `±Infinity`) bounds are
///   ignored as unset.
/// - When `min > max`, `min` shrinks to `max` (`max` wins, matching
///   [`crate::ResizablePanel`]).
/// - When `ideal` falls outside `[min, max]`, it is clamped into `[min, max]`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct SplitColumnWidth {
    /// Minimum column width, in points.
    pub min: Option<Points>,
    /// Preferred (initial) column width, in points.
    pub ideal: Option<Points>,
    /// Maximum column width, in points.
    pub max: Option<Points>,
}

impl SplitColumnWidth {
    /// Unconstrained column width (keeps the platform's default).
    pub const fn new() -> Self {
        Self {
            min: None,
            ideal: None,
            max: None,
        }
    }

    /// Sets the minimum width, in points.
    pub const fn min(mut self, width: Points) -> Self {
        self.min = Some(width);
        self
    }

    /// Sets the preferred (initial) width, in points.
    pub const fn ideal(mut self, width: Points) -> Self {
        self.ideal = Some(width);
        self
    }

    /// Sets the maximum width, in points.
    pub const fn max(mut self, width: Points) -> Self {
        self.max = Some(width);
        self
    }

    /// Whether none of `min`, `ideal`, or `max` is set.
    const fn is_empty(self) -> bool {
        self.min.is_none() && self.ideal.is_none() && self.max.is_none()
    }

    /// Normalizes out-of-range fields: drops non-positive or non-finite
    /// values, shrinks `min` to `max` when `min > max`, and clamps `ideal`
    /// into `[min, max]`.
    fn normalized(self) -> Self {
        let valid = |w: Option<Points>| w.filter(|p| p.is_finite() && *p > Points::ZERO);
        let max = valid(self.max);
        let min = valid(self.min).map(|m| match max {
            Some(cap) => m.min(cap),
            None => m,
        });
        let ideal = valid(self.ideal).map(|v| clamp_width(v, min, max));
        Self { min, ideal, max }
    }

    /// Resolves this width for desktop/dock platforms against `default_ideal`:
    /// returns `(initial_width, bounds)`.
    fn resolve_desktop(self, default_ideal: Points) -> (Points, SizeBounds) {
        let n = self.normalized();
        let initial = clamp_width(n.ideal.unwrap_or(default_ideal), n.min, n.max);
        let min = match n.min {
            Some(floor) => floor,
            None => PANEL_MIN_SIZE.min(initial),
        };
        let min = match n.max {
            Some(cap) => min.min(cap),
            None => min,
        };
        (initial, SizeBounds { min, max: n.max })
    }

    /// Serializes the normalized width for the iOS native split view prop
    /// (`null` when unset, else `{ min?, ideal?, max? }`).
    fn to_native_json(self) -> JsonValue {
        let n = self.normalized();
        if n.is_empty() {
            return JsonValue::Null;
        }
        let mut map = serde_json::Map::new();
        if let Some(min) = n.min {
            map.insert("min".into(), JsonValue::from(min.0));
        }
        if let Some(ideal) = n.ideal {
            map.insert("ideal".into(), JsonValue::from(ideal.0));
        }
        if let Some(max) = n.max {
            map.insert("max".into(), JsonValue::from(max.0));
        }
        JsonValue::Object(map)
    }

    /// Decodes the iOS native split view prop written by `to_native_json`
    /// (`null` or `{ min?, ideal?, max? }`) into a normalized width, so the
    /// platform applies the same rules as every other one.
    #[doc(hidden)]
    pub fn from_native_json(value: Option<&JsonValue>) -> Self {
        let Some(obj) = value.and_then(JsonValue::as_object) else {
            return Self::default();
        };
        let field = |key: &str| {
            obj.get(key)
                .and_then(JsonValue::as_f64)
                .map(|n| px(n as f32))
        };
        Self {
            min: field("min"),
            ideal: field("ideal"),
            max: field("max"),
        }
        .normalized()
    }
}

fn clamp_width(value: Points, min: Option<Points>, max: Option<Points>) -> Points {
    let value = match min {
        Some(floor) => value.max(floor),
        None => value,
    };
    match max {
        Some(cap) => value.min(cap),
        None => value,
    }
}

impl From<Points> for SplitColumnWidth {
    fn from(ideal: Points) -> Self {
        Self::new().ideal(ideal)
    }
}

impl From<Option<SplitColumnWidth>> for SplitColumnWidth {
    fn from(width: Option<SplitColumnWidth>) -> Self {
        width.unwrap_or_default()
    }
}

impl JsValue for SplitColumnWidth {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("SplitColumnWidth", |_| {
            "/** Width of a `SplitView` column, in points: a preferred (`ideal`) width or `{ min?, ideal?, max? }` bounds. */\n\
             export type SplitColumnWidth = number | { min?: number; ideal?: number; max?: number };\n"
                .to_owned()
        })
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.is_nullish() {
            return Ok(Self::default());
        }
        if let Some(n) = value.as_number() {
            return Ok(Self::from(px(n as f32)));
        }
        let wanted = "a number or `{ min?, ideal?, max? }`";
        if value.kind() != JsKind::Object || value.array_len()?.is_some() {
            return Err(value.expected(wanted));
        }
        let field = |key: &str| -> Result<Option<Points>, PropError> {
            let entry = value.field(key)?;
            let entry = entry.get();
            if entry.is_nullish() {
                return Ok(None);
            }
            match entry.as_number() {
                Some(n) => Ok(Some(px(n as f32))),
                None => Err(entry.expected(wanted)),
            }
        };
        Ok(Self {
            min: field("min")?,
            ideal: field("ideal")?,
            max: field("max")?,
        })
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        if self.min.is_none()
            && self.max.is_none()
            && let Some(ideal) = self.ideal
        {
            return (ideal.0 as f64).to_js(host);
        }
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        if let Some(min) = self.min {
            host.set_field(object, "min", (min.0 as f64).to_js(host)?.into_raw())?;
        }
        if let Some(ideal) = self.ideal {
            host.set_field(object, "ideal", (ideal.0 as f64).to_js(host)?.into_raw())?;
        }
        if let Some(max) = self.max {
            host.set_field(object, "max", (max.0 as f64).to_js(host)?.into_raw())?;
        }
        Ok(owned)
    }
}

/// The props of [`SplitView`].
#[derive(Debug, Clone, Copy, PartialEq, Props)]
pub struct SplitViewProps {
    /// Which columns show (controlled): the app owns the value and changes
    /// it in `onColumnVisibilityChange`. Without it the view keeps its
    /// own, starting from `automatic`.
    pub column_visibility: Prop<Option<ColumnVisibility>>,
    /// Preferred width and optional min/max bounds for the sidebar column, in
    /// points (a number sets `ideal`; ignored in compact presentation).
    #[prop(default)]
    pub sidebar_width: Prop<SplitColumnWidth>,
    /// Preferred width and optional min/max bounds for the content column, in
    /// points (a number sets `ideal`; ignored in two-column or compact
    /// presentation).
    #[prop(default)]
    pub content_width: Prop<SplitColumnWidth>,
    /// The first column: a `NavStack` of the app's sections or lists.
    pub sidebar: Prop<Option<Slot>>,
    /// The middle column of three, between the sidebar and the detail: a
    /// `NavStack`. Without it the view has two columns.
    pub content: Prop<Option<Slot>>,
    /// The last column, what the others select: a `NavStack`.
    pub detail: Prop<Option<Slot>>,
}

/// The events of a [`SplitView`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum SplitViewEvent {
    /// The user or the system changed which columns show (iPadOS's
    /// sidebar button, a swipe from the edge, a turn of the window, going
    /// back from a column's first page where the room is compact): set
    /// `columnVisibility` to follow it. A controlled view shows its
    /// `columnVisibility` again when the app keeps another value (but
    /// `automatic`, which keeps what the user shows).
    #[args(column_visibility)]
    ColumnVisibilityChange(ColumnVisibility),
}

/// Two or three columns side by side (a sidebar, an optional content
/// column, the detail), each a `NavStack` of the app's, with no look of
/// their own: on iOS and Mac Catalyst a `UISplitViewController` whose
/// columns are those stacks (its sidebar floats on iPadOS 26, comes in with
/// a swipe from the edge and the system's button, and follows the window as
/// it turns or is resized), elsewhere columns the user resizes. Where the
/// window is horizontally compact (a phone, a narrow window: its horizontal
/// size class, `horizontalSizeClass()`) one column shows: on iOS one
/// navigation stack of the columns' pages, which goes back from a column's
/// first page to the column before; elsewhere the column alone, the app
/// showing the way back. Which columns show is
/// `columnVisibility`, controlled, with `onColumnVisibilityChange`.
#[component]
pub fn SplitView(props: SplitViewProps, cx: Scope<SplitViewEvent>) -> impl IntoElement {
    let visibility = Visibility::new(props.column_visibility);
    let triple = computed(move || props.content.with(Option::is_some));
    // Its own size: what the columns fit in on iOS until the split says.
    let size = signal(Size::<Points>::default());
    let root = view()
        .relative()
        .flex_row()
        .overflow_hidden()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .on_layout(move |frame: &Bounds<Points>| size.set(frame.size));
    if os() == Os::Ios {
        return root
            .children(native_columns(props, cx, visibility, triple, size))
            .into_element();
    }
    root.child(dock_columns(props, visibility, triple).flex_1())
        .into_element()
}

// --- Which columns show -----------------------------------------------------

/// The visibility the view shows: the app's when it controls it, else its
/// own; and what makes the platform show it again.
#[derive(Clone, Copy)]
struct Visibility {
    controlled: Prop<Option<ColumnVisibility>>,
    own: Signal<ColumnVisibility>,
    /// Bumped to show the visibility again after the user changed what
    /// shows and the app kept its value.
    revision: Signal<u32>,
    /// The view's own owner, under which a change waits for the app's
    /// answer.
    owner: Owner,
}

impl Visibility {
    fn new(controlled: Prop<Option<ColumnVisibility>>) -> Self {
        Self {
            controlled,
            own: signal(ColumnVisibility::Automatic),
            revision: signal(0),
            owner: Owner::current(),
        }
    }

    /// The visibility to show (tracked).
    fn get(self) -> ColumnVisibility {
        self.controlled.get().unwrap_or_else(|| self.own.get())
    }

    fn get_untracked(self) -> ColumnVisibility {
        untracked(|| self.get())
    }

    /// The platform shows `next`, a change of the user's or the system's:
    /// reported, then kept when the view keeps its own; a controlled view
    /// shows the app's value again once the app has answered, unless the
    /// app took `next` or keeps `automatic` (the system's and the user's
    /// choice).
    fn changed(self, next: ColumnVisibility, report: impl FnOnce()) {
        let before = self.get_untracked();
        report();
        if before == ColumnVisibility::Automatic {
            return;
        }
        if self.controlled.get_untracked().is_none() {
            self.own.set(next);
            return;
        }
        let (controlled, revision) = (self.controlled, self.revision);
        self.owner.run(|| {
            after_answer(move || {
                let kept = controlled.get_untracked();
                if kept.is_some_and(|kept| kept != next && kept != ColumnVisibility::Automatic) {
                    revision.update(|r| *r = r.wrapping_add(1));
                }
            })
        });
    }
}

// --- iOS: UISplitViewController ---------------------------------------------

/// The columns on iOS: a wrapper per column placing its slot at the size
/// the split gives the column, under the native split view.
fn native_columns(
    props: SplitViewProps,
    cx: Scope<SplitViewEvent>,
    visibility: Visibility,
    triple: Memo<bool>,
    size: Signal<Size<Points>>,
) -> Vec<AnyElement> {
    // The size of each column's stack, as the split last reported it.
    let sizes = signal([None::<Size<Points>>; 3]);
    let wrapper = move |column: usize, slot: Prop<Option<Slot>>| {
        let shown = move || sizes.with(|s| s[column]).unwrap_or_else(|| size.get());
        view()
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .w(move || shown().width)
            .h(move || shown().height)
            // The split shows the column: this only lays its stack out,
            // filling it (a grid of one cell, as a dock panel's place). It
            // takes no touches itself, and not `None`: the column's views
            // would inherit that where the split shows them, outside it.
            .opacity(0.0)
            .pointer_events(PointerEvents::BoxNone)
            .grid()
            .grid_cols(1)
            .grid_rows(1)
            .child(slot.place(|slot| slot))
    };
    vec![
        wrapper(0, props.sidebar).into_element(),
        when(move || triple.get(), move || wrapper(1, props.content)).into_element(),
        wrapper(2, props.detail).into_element(),
        native(SPLIT_VIEW_COMPONENT)
            .absolute()
            .inset_0()
            .prop("columns", move || {
                JsonValue::from(if triple.get() { "triple" } else { "double" })
            })
            .prop("columnVisibility", move || {
                JsonValue::from(visibility.get().name())
            })
            .prop("revision", move || {
                JsonValue::from(visibility.revision.get())
            })
            .prop("sidebarWidth", move || {
                props.sidebar_width.get().to_native_json()
            })
            .prop("contentWidth", move || {
                props.content_width.get().to_native_json()
            })
            .on_native_event(move |event: &NativeEvent| {
                let next = match &*event.name {
                    "columnVisibilityChange" => {
                        event.data.as_str().and_then(ColumnVisibility::from_name)
                    }
                    // Back from a column's first page in the collapsed
                    // split: the column the user went back to shows.
                    "compactColumnChange" => event.data.as_u64().map(|column| {
                        ColumnVisibility::of_compact_column(column as usize, triple.get_untracked())
                    }),
                    "layout" => {
                        sizes.set(column_sizes(&event.data));
                        None
                    }
                    _ => None,
                };
                if let Some(next) = next.filter(|&next| next != ColumnVisibility::Automatic) {
                    visibility.changed(next, || {
                        cx.emit(SplitViewEvent::ColumnVisibilityChange(next))
                    });
                }
            })
            .into_element(),
    ]
}

/// The columns' sizes in a `layout` event: `{ sidebar, content, detail }`,
/// each `{ width, height }` in points.
fn column_sizes(data: &JsonValue) -> [Option<Size<Points>>; 3] {
    let of = |key: &str| {
        let column = data.get(key)?;
        let width = column.get("width")?.as_f64()? as f32;
        let height = column.get("height")?.as_f64()? as f32;
        (width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0)
            .then(|| Size::new(px(width), px(height)))
    };
    [of(SIDEBAR), of(CONTENT), of(DETAIL)]
}

// --- Elsewhere: the dock area ----------------------------------------------

/// The columns outside iOS: a dock area of resizable widths whose layout
/// follows the visibility, in this view (the slots it places are this
/// component's).
fn dock_columns(props: SplitViewProps, visibility: Visibility, triple: Memo<bool>) -> View {
    // As UIKit collapses a split: by the window's horizontal size class
    // (below 600 points of its width here), which the app reads too.
    let compact = computed(|| horizontal_size_class() == SizeClass::Compact);
    // The layouts' ids are made once for each number of columns, so a
    // change of what shows keeps every group of the area.
    let layouts = computed(move || Layouts::new(triple.get()));
    let sidebar_spec = computed(move || props.sidebar_width.get().resolve_desktop(SIDEBAR_WIDTH));
    let content_spec = computed(move || props.content_width.get().resolve_desktop(CONTENT_WIDTH));
    let bounds = computed(move || AreaBounds {
        left: sidebar_spec.get().1,
        center_panel: Some((CONTENT, content_spec.get().1)),
    });
    // The widths the user dragged the columns to, laid over the layout
    // the visibility and size class give, so a resize outlives the drag
    // and a change of what shows. Each kept width records the configured
    // ideal it belonged to, so changing `ideal` reactively takes effect.
    let resized = signal(Resized::default());
    let layout = computed(move || {
        let (sidebar_initial, sidebar_bounds) = sidebar_spec.get();
        let (content_initial, content_bounds) = content_spec.get();
        let sidebar_ideal = props.sidebar_width.get().normalized().ideal;
        let content_ideal = props.content_width.get().normalized().ideal;
        let mut layout = layouts.with(|l| {
            l.layout(
                triple.get(),
                visibility.get(),
                compact.get(),
                sidebar_initial,
                content_initial,
            )
        });
        resized.with(|r| {
            r.apply(
                &mut layout,
                sidebar_ideal,
                sidebar_bounds,
                content_ideal,
                content_bounds,
            )
        });
        layout
    });
    let panels = computed(move || {
        let content_shown = compact.get() || visibility.get().shows_content();
        vec![DockPanelOptions {
            visible: Some(content_shown),
            ..DockPanelOptions::new(CONTENT)
        }]
    });
    let render = Renderer::new(move |panel: &DockPanel| match panel.id.as_str() {
        SIDEBAR => props.sidebar.place(|slot| slot),
        CONTENT => props.content.place(|slot| slot),
        _ => props.detail.place(|slot| slot),
    });
    let area = DockAreaProps {
        layout: Prop::bind(move || Some(layout.get())),
        compact: Prop::bind(move || Some(compact.get())),
        locked: Prop::new(true),
        panels: Prop::from(panels),
        render_panel: Prop::new(Some(render)),
        // A column is not a tab: no tab bar shows.
        tab_bar_style: Prop::new(Style::from(StyleRefinement::default().hidden())),
        ..DockAreaProps::default()
    };
    // The user resizes the columns by their handles (`resizable` on);
    // nothing else changes the area's layout: no tabs, no drawers.
    let a = AreaCx::with_bounds(
        area,
        move |event| {
            if let DockAreaEvent::LayoutChange(next) = event {
                let mut r = resized.get_untracked();
                let sidebar_ideal = props.sidebar_width.get_untracked().normalized().ideal;
                let content_ideal = props.content_width.get_untracked().normalized().ideal;
                if r.take(&next, sidebar_ideal, content_ideal) {
                    resized.set(r);
                }
            }
        },
        true,
        Some(bounds),
    );
    area_view(a)
}

/// The dock area's two layouts for two or three columns, their ids made
/// once: the full one (the sidebar the left dock, the content and the
/// detail splitting the center) and the compact one (one tab group of
/// every column, the center showing one at a time).
#[derive(Clone, Debug, PartialEq)]
struct Layouts {
    regular: DockAreaLayout,
    compact: DockAreaLayout,
}

impl Layouts {
    fn new(triple: bool) -> Self {
        let center = match triple {
            true => DockLayout::h_split()
                .child(DockLayout::tabs().panel(CONTENT), Some(CONTENT_WIDTH))
                .child(DockLayout::tabs().panel(DETAIL), None),
            false => DockLayout::h_split().child(DockLayout::tabs().panel(DETAIL), None),
        };
        let mut sidebar = DockRegion::new(DockLayout::tabs().panel(SIDEBAR));
        sidebar.size = Some(SIDEBAR_WIDTH);
        sidebar.collapsible = Some(false);
        let regular = DockAreaLayout::new(center)
            .with_dock(DockPlacement::Left, sidebar)
            .normalized();
        let mut columns = DockLayout::tabs().panel(SIDEBAR);
        if triple {
            columns = columns.panel(CONTENT);
        }
        let compact = DockAreaLayout::new(DockLayout::h_split().child(columns.panel(DETAIL), None))
            .normalized();
        Self { regular, compact }
    }

    /// The layout showing `visibility`, compact or not, with configured
    /// initial column widths applied in regular presentation.
    fn layout(
        &self,
        triple: bool,
        visibility: ColumnVisibility,
        compact: bool,
        sidebar_width: Points,
        content_width: Points,
    ) -> DockAreaLayout {
        if compact {
            let mut layout = self.compact.clone();
            show_tab(&mut layout.center, visibility.compact_column(triple));
            return layout;
        }
        let mut layout = self.regular.clone();
        if let Some(sidebar) = layout.left.as_mut() {
            sidebar.open = Some(visibility.shows_sidebar(triple));
            sidebar.size = Some(sidebar_width);
        }
        if triple
            && let DockNode::Split { sizes, .. } = &mut layout.center
            && let Some(first) = sizes.first_mut()
        {
            *first = Some(content_width);
        }
        layout
    }
}

/// The column widths the user resized to: the sidebar's (the left dock)
/// and the center split's slots (the content's in three columns), each paired
/// with the configured `ideal` active at the time of the drag.
#[derive(Clone, Debug, Default, PartialEq)]
struct Resized {
    sidebar: Option<(Option<Points>, Points)>,
    center: Option<(Option<Points>, Vec<Option<Points>>)>,
}

impl Resized {
    /// Takes the sizes of a layout the area reports; only the full layout
    /// (the sidebar docked) has them. Whether anything changed.
    fn take(
        &mut self,
        layout: &DockAreaLayout,
        sidebar_ideal: Option<Points>,
        content_ideal: Option<Points>,
    ) -> bool {
        let Some(left) = layout.left.as_ref() else {
            return false;
        };
        let mut next = self.clone();
        if let Some(size) = left.size {
            next.sidebar = Some((sidebar_ideal, size));
        }
        if let DockNode::Split { sizes, .. } = &layout.center
            && sizes.iter().any(Option::is_some)
        {
            next.center = Some((content_ideal, sizes.clone()));
        }
        let changed = next != *self;
        *self = next;
        changed
    }

    /// Lays the kept sizes over `layout` (the full one; the compact one has
    /// no sizes to keep), clamping them to the current bounds and dropping
    /// overrides whose `ideal` has since changed.
    fn apply(
        &self,
        layout: &mut DockAreaLayout,
        sidebar_ideal: Option<Points>,
        sidebar_bounds: SizeBounds,
        content_ideal: Option<Points>,
        content_bounds: SizeBounds,
    ) {
        let Some(left) = layout.left.as_mut() else {
            return;
        };
        if let Some((for_ideal, size)) = self.sidebar
            && for_ideal == sidebar_ideal
        {
            left.size = Some(clamp_width(
                size,
                Some(sidebar_bounds.min),
                sidebar_bounds.max,
            ));
        }
        if let Some((for_ideal, kept)) = &self.center
            && *for_ideal == content_ideal
            && let DockNode::Split {
                sizes, children, ..
            } = &mut layout.center
            && kept.len() == children.len()
        {
            let mut clamped = kept.clone();
            if let Some(Some(first)) = clamped.first_mut() {
                *first = clamp_width(*first, Some(content_bounds.min), content_bounds.max);
            }
            *sizes = clamped;
        }
    }
}

/// Shows tab `index` of the first tab group in `node`.
fn show_tab(node: &mut DockNode, index: usize) -> bool {
    match node {
        DockNode::Tabs {
            panels,
            active_index,
            ..
        } => {
            *active_index = index.min(panels.len().saturating_sub(1));
            true
        }
        DockNode::Split { children, .. } => children.iter_mut().any(|child| show_tab(child, index)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The panels each region of `layout` shows, in order: `(center, left
    /// dock and whether it is open)`.
    fn shown(layout: &DockAreaLayout) -> (Vec<(String, bool)>, Option<bool>) {
        fn walk(node: &DockNode, out: &mut Vec<(String, bool)>) {
            match node {
                DockNode::Tabs {
                    panels,
                    active_index,
                    ..
                } => out.extend(
                    panels
                        .iter()
                        .enumerate()
                        .map(|(i, p)| (p.to_string(), i == *active_index)),
                ),
                DockNode::Split { children, .. } => children.iter().for_each(|c| walk(c, out)),
            }
        }
        let mut center = Vec::new();
        walk(&layout.center, &mut center);
        (center, layout.left.as_ref().and_then(|left| left.open))
    }

    #[test]
    fn names_round_trip_and_match_the_typescript_union() {
        for visibility in [
            ColumnVisibility::Automatic,
            ColumnVisibility::All,
            ColumnVisibility::DoubleColumn,
            ColumnVisibility::DetailOnly,
        ] {
            assert_eq!(
                ColumnVisibility::from_name(visibility.name()),
                Some(visibility)
            );
            assert_eq!(PropEnum::js_name(&visibility), visibility.name());
        }
        assert_eq!(ColumnVisibility::from_name("sidebar"), None);
        assert_eq!(ColumnVisibility::default(), ColumnVisibility::Automatic);
    }

    #[test]
    fn the_compact_column_is_the_first_one_shown() {
        use ColumnVisibility::*;
        // Three columns: sidebar, content, detail.
        assert_eq!(Automatic.compact_column(true), 0);
        assert_eq!(All.compact_column(true), 0);
        assert_eq!(DoubleColumn.compact_column(true), 1);
        assert_eq!(DetailOnly.compact_column(true), 2);
        // Two: sidebar, detail; `doubleColumn` is `all`.
        assert_eq!(DoubleColumn.compact_column(false), 0);
        assert_eq!(DetailOnly.compact_column(false), 1);
        // Going back to a column shows the visibility whose column it is.
        for triple in [false, true] {
            for column in 0..2 + usize::from(triple) {
                assert_eq!(
                    ColumnVisibility::of_compact_column(column, triple).compact_column(triple),
                    column
                );
            }
        }
    }

    #[test]
    fn the_full_layout_docks_the_sidebar_and_splits_the_rest() {
        use ColumnVisibility::*;
        let layouts = Layouts::new(true);
        for (visibility, open) in [
            (Automatic, true),
            (All, true),
            (DoubleColumn, false),
            (DetailOnly, false),
        ] {
            let layout = layouts.layout(true, visibility, false, SIDEBAR_WIDTH, CONTENT_WIDTH);
            let (center, sidebar) = shown(&layout);
            assert_eq!(
                center,
                [("content".into(), true), ("detail".into(), true)],
                "{visibility:?}"
            );
            assert_eq!(sidebar, Some(open), "{visibility:?}");
            let left = layout.left.as_ref().expect("the sidebar's dock");
            assert_eq!(left.size, Some(SIDEBAR_WIDTH));
            assert_eq!(left.collapsible, Some(false));
        }
        // Two columns: `doubleColumn` keeps the sidebar.
        let layouts = Layouts::new(false);
        let (center, sidebar) =
            shown(&layouts.layout(false, DoubleColumn, false, SIDEBAR_WIDTH, CONTENT_WIDTH));
        assert_eq!(center, [("detail".into(), true)]);
        assert_eq!(sidebar, Some(true));
        assert_eq!(
            shown(&layouts.layout(false, DetailOnly, false, SIDEBAR_WIDTH, CONTENT_WIDTH)).1,
            Some(false)
        );
    }

    #[test]
    fn the_compact_layout_shows_one_column() {
        use ColumnVisibility::*;
        let layouts = Layouts::new(true);
        for (visibility, column) in [
            (Automatic, "sidebar"),
            (All, "sidebar"),
            (DoubleColumn, "content"),
            (DetailOnly, "detail"),
        ] {
            let layout = layouts.layout(true, visibility, true, SIDEBAR_WIDTH, CONTENT_WIDTH);
            let (center, sidebar) = shown(&layout);
            assert_eq!(sidebar, None, "no dock at compact width");
            let active: Vec<_> = center.iter().filter(|(_, a)| *a).map(|(p, _)| p).collect();
            assert_eq!(active, [column], "{visibility:?}");
            assert_eq!(center.len(), 3, "every column stays placed");
        }
        let layouts = Layouts::new(false);
        let (center, _) =
            shown(&layouts.layout(false, DetailOnly, true, SIDEBAR_WIDTH, CONTENT_WIDTH));
        assert_eq!(center, [("sidebar".into(), false), ("detail".into(), true)]);
    }

    #[test]
    fn a_change_of_what_shows_keeps_the_layouts_ids() {
        let layouts = Layouts::new(true);
        let ids = |layout: &DockAreaLayout| {
            fn walk(node: &DockNode, out: &mut Vec<Option<u64>>) {
                out.push(node.id().map(|id| id.as_u64()));
                if let DockNode::Split { children, .. } = node {
                    children.iter().for_each(|c| walk(c, out));
                }
            }
            let mut out = Vec::new();
            walk(&layout.center, &mut out);
            if let Some(left) = &layout.left {
                walk(&left.layout, &mut out);
            }
            out
        };
        let all = layouts.layout(
            true,
            ColumnVisibility::All,
            false,
            SIDEBAR_WIDTH,
            CONTENT_WIDTH,
        );
        let detail = layouts.layout(
            true,
            ColumnVisibility::DetailOnly,
            false,
            SIDEBAR_WIDTH,
            CONTENT_WIDTH,
        );
        assert!(ids(&all).iter().all(Option::is_some));
        assert_eq!(ids(&all), ids(&detail));
        let compact = layouts.layout(
            true,
            ColumnVisibility::All,
            true,
            SIDEBAR_WIDTH,
            CONTENT_WIDTH,
        );
        assert_eq!(
            ids(&compact),
            ids(&layouts.layout(
                true,
                ColumnVisibility::DetailOnly,
                true,
                SIDEBAR_WIDTH,
                CONTENT_WIDTH,
            ))
        );
    }

    #[test]
    fn column_sizes_read_the_layout_event() {
        let sizes = column_sizes(&serde_json::json!({
            "sidebar": { "width": 320, "height": 800 },
            "detail": { "width": 704.5, "height": 800 },
            "content": { "width": 0, "height": 800 },
        }));
        assert_eq!(sizes[0], Some(Size::new(px(320.0), px(800.0))));
        assert_eq!(
            sizes[1], None,
            "a column not laid out keeps the view's size"
        );
        assert_eq!(sizes[2], Some(Size::new(px(704.5), px(800.0))));
    }

    #[test]
    fn column_width_normalizes_out_of_range_and_non_finite_values() {
        // Unset keeps defaults untouched.
        assert!(SplitColumnWidth::default().is_empty());
        assert_eq!(
            SplitColumnWidth::default().to_native_json(),
            JsonValue::Null
        );
        assert_eq!(
            SplitColumnWidth::default().resolve_desktop(SIDEBAR_WIDTH),
            (
                SIDEBAR_WIDTH,
                SizeBounds {
                    min: PANEL_MIN_SIZE,
                    max: None,
                }
            )
        );

        // Non-positive and non-finite values are treated as unset.
        let invalid = SplitColumnWidth {
            min: Some(px(-10.0)),
            ideal: Some(px(f32::NAN)),
            max: Some(px(f32::INFINITY)),
        };
        assert_eq!(invalid.normalized(), SplitColumnWidth::default());
        assert_eq!(invalid.to_native_json(), JsonValue::Null);

        let zero = SplitColumnWidth::new()
            .min(px(0.0))
            .ideal(px(0.0))
            .max(px(-5.0));
        assert_eq!(zero.normalized(), SplitColumnWidth::default());

        // `min > max`: `max` wins (`min` shrinks to `max`), and `ideal` clamps into `[max, max]`.
        let inverted = SplitColumnWidth::new()
            .min(px(300.0))
            .ideal(px(250.0))
            .max(px(180.0));
        assert_eq!(
            inverted.normalized(),
            SplitColumnWidth::new()
                .min(px(180.0))
                .ideal(px(180.0))
                .max(px(180.0))
        );
        assert_eq!(
            inverted.resolve_desktop(SIDEBAR_WIDTH),
            (
                px(180.0),
                SizeBounds {
                    min: px(180.0),
                    max: Some(px(180.0)),
                }
            )
        );

        // `ideal` outside `[min, max]` clamps into range.
        assert_eq!(
            SplitColumnWidth::new()
                .min(px(180.0))
                .ideal(px(120.0))
                .max(px(300.0))
                .normalized()
                .ideal,
            Some(px(180.0))
        );
        assert_eq!(
            SplitColumnWidth::new()
                .min(px(180.0))
                .ideal(px(420.0))
                .max(px(300.0))
                .normalized()
                .ideal,
            Some(px(300.0))
        );

        // Narrow rail below `PANEL_MIN_SIZE`: `ideal` alone lowers the floor to match,
        // and explicit `min` is honored directly.
        assert_eq!(
            SplitColumnWidth::from(px(72.0)).resolve_desktop(SIDEBAR_WIDTH),
            (
                px(72.0),
                SizeBounds {
                    min: px(72.0),
                    max: None,
                }
            )
        );
        assert_eq!(
            SplitColumnWidth::new()
                .min(px(64.0))
                .ideal(px(80.0))
                .max(px(160.0))
                .resolve_desktop(SIDEBAR_WIDTH),
            (
                px(80.0),
                SizeBounds {
                    min: px(64.0),
                    max: Some(px(160.0)),
                }
            )
        );

        // Only `min` above default lifts the initial desktop width; only `max` below default caps it.
        assert_eq!(
            SplitColumnWidth::new()
                .min(px(260.0))
                .resolve_desktop(SIDEBAR_WIDTH)
                .0,
            px(260.0)
        );
        assert_eq!(
            SplitColumnWidth::new()
                .max(px(160.0))
                .resolve_desktop(SIDEBAR_WIDTH)
                .0,
            px(160.0)
        );
    }

    #[test]
    fn column_width_native_json_round_trips_and_normalizes() {
        assert_eq!(
            SplitColumnWidth::from_native_json(None),
            SplitColumnWidth::default()
        );
        assert_eq!(
            SplitColumnWidth::from_native_json(Some(&JsonValue::Null)),
            SplitColumnWidth::default()
        );
        let width = SplitColumnWidth::new()
            .min(px(180.0))
            .ideal(px(240.0))
            .max(px(360.0));
        assert_eq!(
            SplitColumnWidth::from_native_json(Some(&width.to_native_json())),
            width
        );
        // Inverted min > max shrinks min to max and clamps ideal into [max, max].
        let inverted = serde_json::json!({ "min": 320.0, "ideal": 260.0, "max": 200.0 });
        assert_eq!(
            SplitColumnWidth::from_native_json(Some(&inverted)),
            SplitColumnWidth::new()
                .min(px(200.0))
                .ideal(px(200.0))
                .max(px(200.0))
        );
    }

    #[test]
    fn column_width_declares_typescript_union_type() {
        let mut types = TsTypes::default();
        assert_eq!(SplitColumnWidth::ts_type(&mut types), "SplitColumnWidth");
        let declared = format!("{types:?}");
        assert!(
            declared.contains(
                "export type SplitColumnWidth = number | { min?: number; ideal?: number; max?: number };"
            ),
            "{declared}"
        );
    }
}
