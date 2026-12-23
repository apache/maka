//! Lists of a component's own rows ([`list`]): virtualized and
//! recycled like `List`, the rows rendered in Rust. The core binds the
//! cells itself (no JS), within the commit that needs them. The layout
//! methods both kinds of list share are [`ListLayout`], how they scroll
//! [`super::Scrollable`].

use std::{
    borrow::Cow,
    hash::{Hash, Hasher},
    ops::RangeInclusive,
    rc::Rc,
    time::Duration,
};

use super::{
    Accessible, AnyElement, Interactive, IntoReactive, Position, Reactive,
    builder::{BoundListConfig, ElKind, ElNode, Element, IntoElement, IntoListener, ListConfig},
    events, when,
};
use crate::{
    CellSlot, Command, EventKind, EventPayload, ListContentStyle, ListViewport, PayloadValue, Prop,
    Tag, Viewability,
    geometry::{Percentage, Points, Size},
};

crate::static_reactive!(ListContentStyle: ListContentStyle);

/// How a list lays out its rows: [`super::ListElement`] (the app's rows)
/// and [`List`] (the component's).
pub trait ListLayout: Sized {
    #[doc(hidden)]
    fn config(&mut self) -> &mut ListConfig;

    #[doc(hidden)]
    fn bound_config(&mut self) -> &mut Vec<BoundListConfig>;

    /// Sets a field of the layout with `set`: once for a value, in a
    /// binding (a component that runs once) for a signal or a closure.
    #[doc(hidden)]
    fn layout<T: 'static>(
        mut self,
        value: impl IntoReactive<T>,
        set: impl Fn(&mut ListConfig, T) + 'static,
    ) -> Self {
        match value.into_reactive() {
            Reactive::Static(v) => set(self.config(), v),
            Reactive::Bound(f) => self.bound_config().push(Rc::new(move |c| set(c, f()))),
        }
        self
    }

    /// The size of rows not measured yet (default 50 points).
    fn estimated_item_size(self, size: impl IntoReactive<Points>) -> Self {
        self.layout(size, |c, size: Points| c.estimated = Some(size.0))
    }

    /// Rows side by side (vertical lists).
    fn columns(self, columns: impl IntoReactive<u32>) -> Self {
        self.layout(columns, |c, columns| c.columns = Some(columns.max(1)))
    }

    /// Scrolls horizontally.
    fn horizontal(mut self) -> Self {
        self.config().horizontal = Some(true);
        self
    }

    /// What the list scrolls in (TS: `viewport`): [`ListViewport::Parent`]
    /// lays it out at its full length and renders the rows near the
    /// viewport of the scroll view around it, which scrolls it with what
    /// else it holds (headers above the list, other lists); the default,
    /// [`ListViewport::Own`], is a scroll view of its own. Fixed when the
    /// list is made.
    fn viewport(mut self, viewport: ListViewport) -> Self {
        self.config().viewport = Some(viewport);
        self
    }

    /// Item 0 at the end (chats), starting scrolled to the end.
    fn inverted(mut self) -> Self {
        self.config().inverted = Some(true);
        self
    }

    /// Stays at the end of its content while it is within `threshold` of
    /// it, as the content grows or the viewport shrinks (a reply
    /// streaming into the last row, the keyboard showing); scrolled further
    /// up, what is visible stays where it is. `None` disables
    /// end-following (TS:
    /// `maintainVisibleContentPosition={{ autoscrollToBottomThreshold }}`).
    /// For lists that are not [`Self::inverted`], which keep their distance
    /// from the end anyway.
    fn follow_end(self, threshold: impl IntoReactive<Option<Points>>) -> Self {
        self.layout(threshold, |c, threshold: Option<Points>| {
            c.follow_end = threshold.map(|t| t.0.max(0.0));
        })
    }

    /// With [`Self::follow_end`]: an end that moves away by a large step at
    /// once (a card or chart appearing in the last row) is followed by an
    /// animated scroll whose target keeps up with the end, rather than a
    /// jump; small steps (text streaming in) follow at once either way
    /// (TS: `maintainVisibleContentPosition={{ animated: true }}`). Off by
    /// default.
    fn follow_end_animated(self, animated: impl IntoReactive<bool>) -> Self {
        self.layout(animated, |c, animated| {
            c.follow_end_animated = Some(animated)
        })
    }

    /// Where the list rests (TS: `alignment`): [`ListAlignment::Bottom`]
    /// opens at the end and stays there as the content grows, the rows in
    /// reading order (a chat, GPUI's `ListAlignment::Bottom`). Rows keep
    /// their places in the content, so what is appended moves no other row.
    /// With [`Self::follow_end`], it stays there from that far away.
    fn alignment(mut self, alignment: crate::ListAlignment) -> Self {
        self.config().alignment = Some(alignment);
        self
    }

    /// Whether the scroll indicator shows (default yes).
    fn scrollbar(self, shows: impl IntoReactive<bool>) -> Self {
        self.layout(shows, |c, shows| c.scrollbar_visible = Some(shows))
    }

    /// Padding and gaps of the rows, as one resolved content layout.
    fn content_style(self, style: impl IntoReactive<ListContentStyle>) -> Self {
        self.layout(style, |c, style| c.content = Some(style))
    }

    /// Padding around the rows.
    fn content_padding(self, padding: impl IntoReactive<Points>) -> Self {
        self.layout(padding, |c, padding: Points| {
            content(c).padding = crate::EdgeInsets::all(padding);
        })
    }

    /// Horizontal padding around the rows.
    fn content_padding_x(self, padding: impl IntoReactive<Points>) -> Self {
        self.layout(padding, |c, padding: Points| {
            let p = &mut content(c).padding;
            (p.left, p.right) = (padding, padding);
        })
    }

    /// Vertical padding around the rows.
    fn content_padding_y(self, padding: impl IntoReactive<Points>) -> Self {
        self.layout(padding, |c, padding: Points| {
            let p = &mut content(c).padding;
            (p.top, p.bottom) = (padding, padding);
        })
    }

    /// Padding above the rows.
    fn content_padding_top(self, padding: impl IntoReactive<Points>) -> Self {
        self.layout(padding, |c, padding: Points| {
            content(c).padding.top = padding
        })
    }

    /// Padding below the rows.
    fn content_padding_bottom(self, padding: impl IntoReactive<Points>) -> Self {
        self.layout(padding, |c, padding: Points| {
            content(c).padding.bottom = padding
        })
    }

    /// Space between rows (columns in horizontal lists).
    fn row_gap(self, gap: impl IntoReactive<Points>) -> Self {
        self.layout(gap, |c, gap: Points| content(c).row_gap = gap)
    }

    /// Space between columns ([`Self::columns`]).
    fn column_gap(self, gap: impl IntoReactive<Points>) -> Self {
        self.layout(gap, |c, gap: Points| content(c).column_gap = gap)
    }
}

/// The content style of a list's layout, made when first set.
fn content(config: &mut ListConfig) -> &mut ListContentStyle {
    config.content.get_or_insert_default()
}

/// Renders the row at a position.
pub(crate) type RowFn = Rc<dyn Fn(Position) -> AnyElement>;

/// Renders the separator between two rows.
pub(crate) type SeparatorFn = Rc<dyn Fn() -> AnyElement>;

/// The rows' identities, hashed, read in a binding.
pub(crate) type KeysFn = Rc<dyn Fn() -> Rc<[u64]>>;

/// One row's identity, hashed, read in place by index without cloning or
/// hashing every row up front ([`List::key_at`]).
pub(crate) type KeyAtFn = Rc<dyn Fn(usize) -> u64>;

/// How a component's own list identifies its rows.
#[derive(Clone)]
pub(crate) enum ListKeys {
    /// Every row's key hashed up front ([`List::keys`]).
    All(KeysFn),
    /// One row's key hashed on demand by index ([`List::key_at`]).
    At(KeyAtFn),
}

#[inline]
fn hash_key<K: Hash>(key: K) -> u64 {
    let mut h = rustc_hash::FxHasher::default();
    key.hash(&mut h);
    h.finish()
}

/// A list of the component's own rows, as a view makes it.
#[derive(Clone)]
pub(crate) struct VirtualListEl {
    pub(crate) config: ListConfig,
    /// How many rows: bound, a binding that updates the list in place.
    pub(crate) count: Reactive<u32>,
    pub(crate) row: RowFn,
    /// The rows' identities, for splices (rows keep their cells and sizes
    /// when rows are added or removed before them).
    pub(crate) keys: Option<ListKeys>,
    /// Between rows (after each row but the last; before it, inverted).
    pub(crate) separator: Option<SeparatorFn>,
    /// Where the list scrolls before the first frame.
    pub(crate) initial_scroll: Option<Command>,
    /// How long rows stay viewable before they are reported.
    pub(crate) min_view_time: Option<Duration>,
    /// The owner of the run that made the list (a component's view, a
    /// branch, an `each` row): its rows are made under it, so they see its
    /// context and go with it.
    pub(crate) scope: Option<super::Owner>,
}

/// A virtualized, recycling list of `count` rows rendered by `row`: only
/// the rows near the viewport exist. `row(at)` builds the row at `at`
/// (`at.index()`) from the component's data.
///
/// Each cell's content is made once: when the cell shows another row its
/// position changes, and only the bindings that read it run again
/// (`text(move || rows.with(|r| r[at.index()].name.clone()))`). `count`
/// can be a signal or a closure: the list grows and shrinks in place. Give
/// the rows' identities with [`List::keys`] when rows come and go
/// other than at the end.
///
/// The rows are made under the owner of the code that called
/// `list` (the component's view, or the run of a [`super::when`],
/// [`super::dynamic`] or [`super::each`] row it is in): they see what it
/// provides ([`super::use_context`]) and are disposed with it.
pub fn list<R: IntoElement>(
    count: impl IntoReactive<usize>,
    row: impl Fn(Position) -> R + 'static,
) -> List {
    let count = count.into_reactive().map(|n| n as u32);
    let mut node = ElNode::new(Tag::List);
    node.kind = ElKind::VirtualList(Box::new(VirtualListEl {
        config: ListConfig::default(),
        count,
        row: Rc::new(move |at| row(at).into_element()),
        keys: None,
        separator: None,
        initial_scroll: None,
        min_view_time: None,
        scope: Some(super::Owner::current_or_detached()).filter(|o| *o != super::Owner::detached()),
    }));
    List(node)
}

/// One of a list's own cells (header, footer, empty) holding `content`.
fn extra_cell(slot: CellSlot, key: &'static str, content: AnyElement) -> ElNode {
    let mut cell = ElNode::new(Tag::Cell);
    cell.key = Some(key.into());
    super::host::set(&mut cell, Prop::Slot(slot));
    cell.children.push(content.0);
    cell
}

/// A list of the component's own rows ([`list`]).
#[derive(Clone)]
pub struct List(ElNode);

impl List {
    fn list(&mut self) -> &mut VirtualListEl {
        match &mut self.0.kind {
            ElKind::VirtualList(list) => list,
            _ => unreachable!("a List is a virtual list"),
        }
    }

    /// Addresses a native parent-viewport list's rows by canonical source position.
    /// The projection and its captured source length are published together;
    /// the complete source may already contain a newer streaming prefix.
    pub fn source_rows(
        mut self,
        source: impl IntoReactive<Option<std::sync::Arc<crate::ListSourceRows>>>,
    ) -> Self {
        super::host::bind_prop(&mut self.0, source, Prop::ListSourceRows);
        self
    }

    /// One of the list's own cells (header, footer, empty), outside the
    /// recycling: made with the view, kept while the view has it.
    fn extra(mut self, slot: CellSlot, key: &'static str, content: AnyElement) -> Self {
        self.0
            .children
            .retain(|c| c.key.as_ref().is_none_or(|k| k.as_str() != key));
        self.0.children.push(extra_cell(slot, key, content));
        self
    }

    /// The rows' identities, in order (any hashable id per row), read in a
    /// binding:
    /// `.keys(move || rows.with(|r| r.iter().map(|r| r.id).collect::<Vec<_>>()))`.
    ///
    /// Replaces any earlier [`Self::keys`] or [`Self::key_at`]. For large
    /// lists, prefer [`Self::key_at`] to avoid cloning and hashing every row.
    pub fn keys<K: Hash, I: IntoIterator<Item = K>>(
        mut self,
        keys: impl Fn() -> I + 'static,
    ) -> Self {
        self.list().keys = Some(ListKeys::All(Rc::new(move || {
            keys().into_iter().map(hash_key).collect()
        })));
        self
    }

    /// The identity of row `index` (any hashable id), read in place without
    /// cloning or hashing every row up front:
    /// `.key_at(move |i| rows.with(|r| r[i].id))`.
    ///
    /// Prefer this over [`Self::keys`] for large lists: only the live rows
    /// and the rows around them are read when the list changes. Replaces any
    /// earlier [`Self::keys`] or [`Self::key_at`].
    pub fn key_at<K: Hash>(mut self, key: impl Fn(usize) -> K + 'static) -> Self {
        self.list().keys = Some(ListKeys::At(Rc::new(move |i| hash_key(key(i)))));
        self
    }

    /// Above the rows, scrolling with them (TS: `header`):
    /// part of this view, so its state and handlers are the
    /// component's, and it is never recycled.
    pub fn header(self, header: impl IntoElement) -> Self {
        self.extra(CellSlot::Header, "\0header", header.into_element())
    }

    /// Below the rows, scrolling with them (TS: `footer`).
    pub fn footer(self, footer: impl IntoElement) -> Self {
        self.extra(CellSlot::Footer, "\0footer", footer.into_element())
    }

    /// Shown instead of the rows while there are none (TS:
    /// `empty`).
    pub fn empty(mut self, empty: impl IntoElement) -> Self {
        let empty = empty.into_element();
        match self.list().count.clone() {
            Reactive::Static(0) => self.extra(CellSlot::Empty, "\0empty", empty),
            Reactive::Static(_) => self,
            // While the bound count is 0.
            Reactive::Bound(count) => {
                let cell = extra_cell(CellSlot::Empty, "\0empty", empty);
                let shown = when(move || count() == 0, move || AnyElement(cell.clone()));
                self.0.children.push(shown.into_element().0);
                self
            }
        }
    }

    /// Between rows (TS: `separator`): `separator()` renders
    /// one after each row but the last (before it in an inverted list), in
    /// the row's cell.
    pub fn separator<R: IntoElement>(mut self, separator: impl Fn() -> R + 'static) -> Self {
        self.list().separator = Some(Rc::new(move || separator().into_element()));
        self
    }

    /// These rows stick to the start while scrolled past, until the next one
    /// pushes them out (section headers; one column, not inverted; TS:
    /// `stickyHeaderIndices`).
    pub fn sticky_header_indices(mut self, indices: impl IntoIterator<Item = usize>) -> Self {
        let indices = indices.into_iter().map(|i| i as u32).collect();
        super::host::set(&mut self.0, Prop::StickyIndices(indices));
        self
    }

    /// The sticky rows stick this far from the start instead, as CSS
    /// `position: sticky`'s `top` (`.sticky_header_offset(px(56.0))` under a
    /// 56 pt translucent bar; the rows scroll under the space before them;
    /// TS: `stickyHeaderOffset`).
    pub fn sticky_header_offset(mut self, offset: Points) -> Self {
        super::host::set(&mut self.0, Prop::StickyOffset(offset));
        self
    }

    /// The sticky rows stick this animated value from the start instead,
    /// following it (below a header that moves, `header` the header's
    /// visible height; TS: `stickyHeaderOffset` set to an animated value).
    pub fn bind_sticky_header_offset(mut self, value: &impl super::Animated) -> Self {
        if let Some(node) = value.animated_node().live() {
            super::host::set(&mut self.0, Prop::StickyOffsetNode(Some(node.id())));
            self.0.attrs.rare_mut().bound.push(node);
        }
        self
    }

    /// Scrolls to row `index` before the first frame (TS:
    /// `initialScrollIndex`). Replaces any earlier initial scroll setting.
    pub fn initial_scroll_index(mut self, index: usize) -> Self {
        self.list().initial_scroll = Some(Command::ScrollToIndex {
            index: index as u32,
            animated: false,
            automatic: false,
            view_position: Percentage(0.0),
            view_offset: Points::ZERO,
        });
        self
    }

    /// Scrolls to the end before the first frame, and stays there while
    /// the rows in view are measured: a chat opening at its newest message,
    /// even one longer than the viewport (LegendList's
    /// `initialScrollAtEnd`). Content shorter than the viewport stays at
    /// the top, unlike [`crate::ListAlignment::Bottom`]. Replaces any earlier
    /// initial scroll setting; a later `initial_scroll_index` replaces this.
    pub fn initial_scroll_at_end(mut self) -> Self {
        self.list().initial_scroll = Some(Command::ScrollToEnd { animated: false });
        self
    }

    /// When rows count as viewable for
    /// [`Self::on_viewable_items_change`] (TS: `viewabilityConfig`'s
    /// thresholds; without one, any visible pixel counts).
    pub fn viewability(mut self, config: Viewability) -> Self {
        super::host::set(&mut self.0, Prop::Viewability(config));
        self
    }

    /// Rows are reported viewable once they stayed so this long (TS:
    /// `viewabilityConfig.minimumViewTime`).
    pub fn minimum_view_time(mut self, time: Duration) -> Self {
        self.list().min_view_time = Some(time).filter(|t| !t.is_zero());
        self
    }

    /// The viewable rows changed (TS: `onViewableItemsChange`).
    pub fn on_viewable_items_change<M>(
        self,
        listener: impl IntoListener<ViewableItems, M>,
    ) -> Self {
        self.on(
            EventKind::ViewableItemsChange,
            events::typed(listener.into_listener(), viewable),
        )
    }

    /// The list's laid-out content size changed (in points; TS:
    /// `onContentSizeChange`): reported at most once per commit without
    /// requiring a scroll, after visible rows finish measuring.
    pub fn on_content_size_change<M>(self, listener: impl IntoListener<Size<Points>, M>) -> Self {
        self.on(
            EventKind::ContentSizeChange,
            events::typed(listener.into_listener(), events::size),
        )
    }

    /// Scrolled close to the end (load more).
    pub fn on_load_more<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.on(
            EventKind::LoadMore,
            events::typed(listener.into_listener(), events::unit),
        )
    }

    /// How close to the end [`Self::on_load_more`] fires, in viewports
    /// (default 1; TS: `loadMoreThreshold`).
    pub fn load_more_threshold(mut self, viewports: f32) -> Self {
        super::host::set(&mut self.0, Prop::LoadMoreThreshold(viewports));
        self
    }

    /// Scrolled close to the start, once the user or a scroll command
    /// moved the list (load what comes before the first row: the newer
    /// messages of a chat opened at an old one; TS: `onLoadMoreAtStart`).
    /// Fires once per approach, and again while the list stays near the
    /// start when the rows change.
    pub fn on_load_more_at_start<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.on(
            EventKind::LoadMoreAtStart,
            events::typed(listener.into_listener(), events::unit),
        )
    }

    /// How close to the start [`Self::on_load_more_at_start`] fires, in
    /// viewports (default 1; TS: `loadMoreAtStartThreshold`).
    pub fn load_more_at_start_threshold(mut self, viewports: f32) -> Self {
        super::host::set(&mut self.0, Prop::LoadMoreAtStartThreshold(viewports));
        self
    }

    /// Rows came within a few rows past those the list renders, in the
    /// direction it scrolls (TS: `onPrefetch`): the items in `range` are
    /// next, so warm their images or parse their text now. Each row once as
    /// it enters the lookahead; one that leaves and comes back is reported
    /// again, and a change of the rows starts over.
    pub fn on_prefetch<M>(self, listener: impl IntoListener<RangeInclusive<usize>, M>) -> Self {
        self.on(
            EventKind::Prefetch,
            events::typed(listener.into_listener(), prefetched),
        )
    }

    /// This list as the rows of a component's `Items` prop named `name`
    /// ([`super::ComponentElement::items`]): the slot's node, laid out and
    /// styled by the component that places it.
    pub(crate) fn into_items(mut self, name: &'static str) -> ElNode {
        self.list().config = ListConfig::default();
        self.0.style = Default::default();
        self.0.key = Some(format!("slot:{name}").into());
        self.0.attrs.props.push(Prop::ComponentSlot(name.into()));
        self.0
    }
}

/// The rows a list shows ([`List::on_viewable_items_change`]), by
/// index, and the ones it showed at the report before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ViewableItems {
    /// The first and last viewable row (`None`: none is).
    pub viewable: Option<(usize, usize)>,
    /// The same at the report before.
    pub previous: Option<(usize, usize)>,
}

impl ViewableItems {
    fn range(rows: Option<(usize, usize)>) -> RangeInclusive<usize> {
        match rows {
            Some((first, last)) => first..=last,
            #[allow(clippy::reversed_empty_ranges)]
            None => 1..=0,
        }
    }

    /// The viewable rows (TS: `viewableItems`).
    pub fn indices(&self) -> RangeInclusive<usize> {
        Self::range(self.viewable)
    }

    /// The rows that became viewable (`true`) or stopped being viewable
    /// (`false`) since the report before (TS: `changed`).
    pub fn changed(&self) -> impl Iterator<Item = (usize, bool)> + '_ {
        let (now, before) = (self.indices(), Self::range(self.previous));
        let came = now
            .clone()
            .filter(move |i| !before.contains(i))
            .map(|i| (i, true));
        let (now, before) = (self.indices(), Self::range(self.previous));
        let went = before.filter(move |i| !now.contains(i)).map(|i| (i, false));
        came.chain(went)
    }
}

/// The payload of a viewability report: `first`, `last`, `previousFirst`,
/// `previousLast` (-1: none).
pub(crate) fn viewable_payload(
    now: Option<(u32, u32)>,
    before: Option<(u32, u32)>,
) -> EventPayload {
    let n = |v: Option<u32>| PayloadValue::Number(v.map_or(-1.0, f64::from));
    EventPayload::Map(vec![
        ("first", n(now.map(|r| r.0))),
        ("last", n(now.map(|r| r.1))),
        ("previousFirst", n(before.map(|r| r.0))),
        ("previousLast", n(before.map(|r| r.1))),
    ])
}

/// The range in a viewability payload under `first` / `last` (or the
/// `previous…` keys).
pub(crate) fn viewable_range(p: &EventPayload, first: &str, last: &str) -> Option<(u32, u32)> {
    let EventPayload::Map(entries) = p else {
        return None;
    };
    let get = |key: &str| {
        entries.iter().find_map(|(k, v)| match v {
            PayloadValue::Number(n) if *k == key && *n >= 0.0 => Some(*n as u32),
            _ => None,
        })
    };
    Some((get(first)?, get(last)?))
}

pub(crate) fn viewable(p: &EventPayload) -> Option<Cow<'_, ViewableItems>> {
    let range = |first, last| viewable_range(p, first, last).map(|(f, l)| (f as usize, l as usize));
    Some(Cow::Owned(ViewableItems {
        viewable: range("first", "last"),
        previous: range("previousFirst", "previousLast"),
    }))
}

/// The items of an `onPrefetch` payload.
fn prefetched(p: &EventPayload) -> Option<Cow<'_, RangeInclusive<usize>>> {
    viewable_range(p, "first", "last").map(|(f, l)| Cow::Owned(f as usize..=l as usize))
}

impl ListLayout for List {
    fn config(&mut self) -> &mut ListConfig {
        &mut self.list().config
    }

    fn bound_config(&mut self) -> &mut Vec<BoundListConfig> {
        &mut self.0.bound_list
    }
}

impl Element for List {
    fn node(&mut self) -> &mut ElNode {
        &mut self.0
    }
}

impl IntoElement for List {
    fn into_element(self) -> AnyElement {
        AnyElement(self.0)
    }
}

impl Accessible for List {}
impl Interactive for List {}
impl super::Scrollable for List {}

#[cfg(test)]
mod tests {
    use super::ViewableItems;

    #[test]
    fn viewable_rows_report_what_changed() {
        let report = ViewableItems {
            viewable: Some((3, 6)),
            previous: Some((1, 4)),
        };
        assert_eq!(report.indices(), 3..=6);
        let changed: Vec<_> = report.changed().collect();
        assert_eq!(changed, [(5, true), (6, true), (1, false), (2, false)]);
        let none = ViewableItems {
            viewable: None,
            previous: Some((0, 1)),
        };
        assert_eq!(none.indices().count(), 0);
        assert_eq!(none.changed().collect::<Vec<_>>(), [(0, false), (1, false)]);
    }
}
