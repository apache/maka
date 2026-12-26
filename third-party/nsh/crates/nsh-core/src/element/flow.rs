//! Elements that change: [`dynamic`], [`when`] and [`each`] (TS:
//! `{() => …}`, `<If>`, `<Each>`).
//!
//! Each is a region of its parent's children and a binding: when what it
//! reads changes, its elements are made again (a [`when`]'s only when its
//! condition flips; an [`each`]'s only for the rows that came, keeping the
//! others) and the core reconciles the region's nodes alone.

use std::{
    cell::{Cell, RefCell},
    hash::Hash,
    rc::Rc,
};

use rustc_hash::FxHashMap;

use super::{
    AnyElement, ElNode, IntoElement, IntoReactive, Owner, Reactive, ReadSignal, SharedString,
    Signal, SignalEquals, builder::ElKind, cleanup, computed, create_root, signal, signal_with,
    untracked,
};
use crate::Tag;

/// What a region shows, and how it changes.
#[derive(Clone)]
pub(crate) enum Region {
    /// Made again whenever what it read changes.
    Dynamic(Rc<dyn Fn() -> Vec<AnyElement>>),
    /// One branch or the other, made again when the condition flips.
    If {
        when: Reactive<bool>,
        then: Rc<dyn Fn() -> Vec<AnyElement>>,
        otherwise: Option<Rc<dyn Fn() -> Vec<AnyElement>>>,
    },
    /// A row per item, by key.
    Each(Rc<dyn EachRows>),
    /// A view, or its fallback once something under it failed.
    Catch {
        view: Rc<dyn Fn() -> Vec<AnyElement>>,
        fallback: Rc<dyn Fn(super::ComponentError, Reset) -> Vec<AnyElement>>,
    },
}

/// A materialized row replacing its placeholder in place (`Patch::Placeholders`).
pub(crate) struct PlaceholderReplacement {
    /// The row's index in [`Rows`], used as an O(1) hint into the region's
    /// children when preceding rows each produced one element.
    pub(crate) hint: usize,
    /// Key of the placeholder element being replaced.
    pub(crate) placeholder: SharedString,
    /// Owner of the materialized row (skipped if disposed before apply).
    pub(crate) owner: Owner,
    /// Elements produced by the row, already keyed by row id and position.
    pub(crate) elements: Vec<ElNode>,
}

/// Callback that queues in-place placeholder replacements for an [`each`]
/// region without re-reading its items list.
pub(crate) type ReplacePlaceholders = Rc<dyn Fn(Vec<PlaceholderReplacement>)>;

/// What gets a region's elements for each run of it, with the branch they
/// are of for a [`when`] (`Some(true)`: `then`'s) and a [`catch_error`]
/// (`Some(true)`: the view's, `Some(false)`: the fallback's): a run of the
/// other branch than the one shown is a flip, which the core reconciles as
/// one (`Core::reconcile_region`). `None` for the other regions.
pub(crate) type Show = Rc<dyn Fn(Vec<RegionElement>, Option<bool>)>;

/// An element of a region's new run.
pub(crate) enum RegionElement {
    /// Made in this run, with the owner its bindings belong to: the run's,
    /// or its row's. (Boxed: a run of an [`each`] is mostly rows kept, and
    /// the list of them is made on every update.)
    Made { owner: Owner, element: Box<ElNode> },
    /// The element of this key stays as it is: of a row of an [`each`] that
    /// was there before, with the row's owner (its placeholder's, the
    /// region's, while the row is not made yet).
    Kept { owner: Owner, key: SharedString },
}

impl RegionElement {
    fn made(owner: Owner, element: AnyElement) -> Self {
        Self::Made {
            owner,
            element: Box::new(element.0),
        }
    }

    /// Whether it can still be applied: the run that made it was not
    /// replaced, nor its row disposed, before the core applied it (a
    /// listener that flips a branch there and back queues both runs; what
    /// the first made, its props too, went with it). A row kept by a run
    /// and gone in a later one before the core applied either is no longer
    /// there to keep: the run that made it did not apply it either.
    pub(crate) fn applies(&self) -> bool {
        match self {
            Self::Made { owner, .. } | Self::Kept { owner, .. } => owner.is_live(),
        }
    }
}

/// An owner of its own for a run of a region, under its binding: what the
/// run makes (signals, the listeners and bindings of its elements, tasks)
/// is its and goes when the region runs again or goes, while the binding
/// stays, as an [`each`]'s rows are theirs. A node of a replaced run keeps
/// its handlers until the core reconciles the region, in the commit; an
/// event already queued for it then finds its listener's owner gone.
fn run_owner() -> Owner {
    let (owner, ()) = create_root(|| ());
    cleanup(move || owner.dispose());
    owner
}

impl Region {
    /// Makes the region a binding under the current owner: `show` gets its
    /// elements now and each time they change.
    /// `replace`: when `Some`, an [`each`]'s rows past its first [`EAGER_ROWS`]
    /// wait as placeholders until the core asks for them (it culls scroll
    /// views' content), and materialized rows are sent through `replace` in
    /// place without re-reading `items`.
    pub(crate) fn bind(&self, show: Show, replace: Option<ReplacePlaceholders>) {
        match self {
            Region::Dynamic(f) => {
                let f = f.clone();
                super::reactive::render_effect(move || {
                    let owner = run_owner();
                    // `scope` keeps the binding tracking what `f` reads.
                    let elements = owner
                        .scope(|| f())
                        .into_iter()
                        .map(|element| RegionElement::made(owner, element))
                        .collect();
                    show(elements, None);
                });
            }
            Region::If {
                when,
                then,
                otherwise,
            } => {
                // The branch is made again only when the condition flips.
                let when = when.clone();
                let condition = computed(move || when.get());
                let (then, otherwise) = (then.clone(), otherwise.clone());
                super::reactive::render_effect(move || {
                    let holds = condition.get();
                    let branch = if holds {
                        Some(&then)
                    } else {
                        otherwise.as_ref()
                    };
                    let owner = run_owner();
                    let elements =
                        untracked(|| owner.scope(|| branch.map(|f| f()).unwrap_or_default()))
                            .into_iter()
                            .map(|element| RegionElement::made(owner, element))
                            .collect();
                    show(elements, Some(holds));
                });
            }
            Region::Each(rows) => rows.clone().bind(show, replace),
            Region::Catch { view, fallback } => {
                let (view, fallback) = (view.clone(), fallback.clone());
                let failed = signal_with(None::<super::ComponentError>, SignalEquals::Never);
                super::reactive::render_effect(move || {
                    let error = failed.get();
                    let shows_view = error.is_none();
                    // The view is under the boundary, the fallback is not
                    // (what fails in it goes to the boundary above).
                    let boundary = shows_view.then(|| super::reactive::register_boundary(failed));
                    let owner = run_owner();
                    let elements = untracked(|| {
                        owner.scope(|| {
                            if let Some(boundary) = boundary {
                                super::reactive::provide_context(boundary);
                            }
                            match error {
                                Some(error) => fallback(error, Reset(failed)),
                                None => view(),
                            }
                        })
                    })
                    .into_iter()
                    .map(|element| RegionElement::made(owner, element))
                    .collect();
                    // Going from the view to the fallback or back is a
                    // flip, as a `when`'s; a run on the side shown (a reset
                    // while the view shows) is not.
                    show(elements, Some(shows_view));
                });
            }
        }
    }
}

/// What can be a region's elements: one element, none (`()`), an
/// `Option`, a `Vec` or an array of them.
pub trait IntoElements {
    /// As elements.
    fn into_elements(self) -> Vec<AnyElement>;
}

impl<T: IntoElement> IntoElements for T {
    fn into_elements(self) -> Vec<AnyElement> {
        vec![self.into_element()]
    }
}

impl<T: IntoElement> IntoElements for Option<T> {
    fn into_elements(self) -> Vec<AnyElement> {
        self.map(IntoElement::into_element).into_iter().collect()
    }
}

impl<T: IntoElement> IntoElements for Vec<T> {
    fn into_elements(self) -> Vec<AnyElement> {
        self.into_iter().map(IntoElement::into_element).collect()
    }
}

impl<T: IntoElement, const N: usize> IntoElements for [T; N] {
    fn into_elements(self) -> Vec<AnyElement> {
        self.into_iter().map(IntoElement::into_element).collect()
    }
}

impl IntoElements for () {
    fn into_elements(self) -> Vec<AnyElement> {
        Vec::new()
    }
}

fn region(region: Region) -> AnyElement {
    let mut node = super::ElNode::new(Tag::View);
    node.kind = ElKind::Region(region);
    AnyElement(node)
}

/// Elements made again whenever what `f` reads changes (TS: a child that is
/// a function, `{() => …}`). Prefer [`when`] for a choice and [`each`] for a
/// list: they keep what did not change.
pub fn dynamic<E: IntoElements>(f: impl Fn() -> E + 'static) -> AnyElement {
    region(Region::Dynamic(Rc::new(move || f().into_elements())))
}

/// `view`'s elements, or `fallback`'s once something under them failed (a
/// panic in a binding, a listener, an effect or a component's view, TS:
/// `<ErrorBoundary>`): the failed part goes, and the fallback shows the
/// error; its [`Reset`] makes the view again. What fails in the fallback
/// goes to the boundary above.
///
/// Going from the view to the fallback, or back on a reset, is matched as
/// a [`when`]'s flip: a view with a shared element key
/// ([`super::View::shared_element`], [`super::View::shared_bounds`]), on
/// either side, is made anew, so the two move as one shared element, and
/// a view without one takes over the node of the same kind in its place
/// on the other side, keeping its state. A reset while the view shows
/// makes it again on the same side, which is no flip: its views are
/// matched in place by kind, as a [`dynamic`]'s runs are, so a view with
/// a shared element key is not made anew for it.
pub fn catch_error<E: IntoElements, F: IntoElements>(
    view: impl Fn() -> E + 'static,
    fallback: impl Fn(super::ComponentError, Reset) -> F + 'static,
) -> AnyElement {
    region(Region::Catch {
        view: Rc::new(move || view().into_elements()),
        fallback: Rc::new(move |error, reset| fallback(error, reset).into_elements()),
    })
}

/// `view`'s elements, with `fallback`'s in their place while a resource
/// made under them has its first load running (TS: `<Loading
/// fallback={…}>`), the counterpart of [`catch_error`] for loads. The view
/// is made at once, hidden, so its loads start; it shows once they all
/// ended (a value or an error) and stays shown: a load again (a refetch, a
/// new source) keeps the content, the resource's `state` tells it apart.
/// With no load under it, the view shows at once. The view sits in a
/// plain `view()` that takes the place's layout.
pub fn loading<E: IntoElements, F: IntoElements>(
    view: impl Fn() -> E + 'static,
    fallback: impl Fn() -> F + 'static,
) -> AnyElement {
    use super::{Styled, builder::ParentElement};
    let pending = signal(0u32);
    let revealed = signal(false);
    let seen = super::stored(false);
    super::reactive::render_effect(move || {
        let n = pending.get();
        untracked(|| {
            if n > 0 {
                seen.replace(true);
            } else if seen.replace(false) {
                revealed.set(true);
            }
        });
    });
    let waiting = computed(move || pending.get() > 0 && !revealed.get());
    let scope = super::resource::LoadingScope { pending };
    let content = dynamic(move || {
        untracked(|| {
            super::provide_context(scope);
            view().into_elements()
        })
    });
    let mut body = super::view().child(content);
    body.style().bind_value(waiting, |s, waiting: bool| {
        s.value(
            crate::StyleKey::Display,
            crate::PropertyValue::Display(if waiting {
                taffy::Display::None
            } else {
                taffy::Display::Flex
            }),
        );
    });
    super::view()
        .child(body)
        .child(when(waiting, move || fallback().into_elements()))
        .into_element()
}

/// What tries a [`catch_error`]'s view again (TS: the fallback's `reset`).
#[derive(Clone, Copy)]
pub struct Reset(Signal<Option<super::ComponentError>>);

impl Reset {
    /// Makes the view again, in place of the fallback.
    pub fn reset(&self) {
        self.0.set(None);
    }
}

/// `then`'s elements while a condition holds, else `otherwise`'s (TS: `<If
/// when={…} else={…}>`), made by [`when`], which says what a flip keeps.
pub struct If {
    when: Reactive<bool>,
    then: Rc<dyn Fn() -> Vec<AnyElement>>,
    otherwise: Option<Rc<dyn Fn() -> Vec<AnyElement>>>,
}

impl If {
    /// `otherwise` while the condition does not hold (TS: `else={…}`).
    pub fn otherwise<E: IntoElements>(mut self, otherwise: impl Fn() -> E + 'static) -> Self {
        self.otherwise = Some(Rc::new(move || otherwise().into_elements()));
        self
    }
}

/// `then`'s elements while `condition` (a value, a signal or a closure)
/// holds (TS: `<If when={…}>`); [`If::otherwise`] adds what shows while it
/// does not (TS: `else={…}`). A branch's elements are made when the
/// condition flips to it, and what they hold (listeners, bindings, the
/// signals and effects made with them) goes when it flips away.
///
/// Their nodes are matched with the other branch's as the runs of a
/// [`dynamic`] are: an element takes over the node of the same kind (tag,
/// and key) in its place, changing it in place, so the view keeps its state
/// (a scroll position, the text being typed). A view with a shared element
/// key ([`super::View::shared_element`], [`super::View::shared_bounds`]),
/// in either branch, is left out of the matching: the old one leaves and
/// the new one is made anew, taking no other view's node, so the two move
/// as one shared element, as TSX's branches, always made anew, do; the
/// views without one match past it. A view with a shared element key is
/// made anew at any depth, also inside a view without one that both
/// branches keep, so the keyed view's own state (a scroll position, the
/// text being typed) is not kept. This holds while some view shows with a
/// shared element key or one leaves in the same update; with none, a new
/// view with a shared element key has nothing to move from and is matched
/// as a view without one. A component in a branch is always made anew.
///
/// GPUI has no counterpart: its views render again on every change, so a
/// branch there is decided in each render, with `FluentBuilder::when` /
/// `when_else` (NSH's [`super::FluentBuilder`] is that, decided once). NSH's
/// components run once (`docs/dev/reactive-components.md`), so what comes
/// and goes is a region bound to its condition: this one, named after TSX's
/// `<If when>`, its other branch `otherwise` as `else` is a keyword.
pub fn when<E: IntoElements>(
    condition: impl IntoReactive<bool>,
    then: impl Fn() -> E + 'static,
) -> If {
    If {
        when: condition.into_reactive(),
        then: Rc::new(move || then().into_elements()),
        otherwise: None,
    }
}

impl IntoElement for If {
    fn into_element(self) -> AnyElement {
        region(Region::If {
            when: self.when,
            then: self.then,
            otherwise: self.otherwise,
        })
    }
}

/// A row per item of a list, identified by key (TS: `<Each of={…}
/// key="id">{(item, index) => …}</Each>`), made by [`each`].
pub struct Each;

/// A row per item of `items` (a value, a signal or a closure), each made by
/// `row(item, index)` and known by `key(item)` (TS: `<Each of={…}
/// key="id">{(item, index) => …}</Each>`). A row is made when its key comes
/// and goes with it; one that stays keeps its nodes and bindings, and gets
/// its item and index as signals that follow it.
pub fn each<T, K, E>(
    items: impl IntoReactive<Vec<T>>,
    key: impl Fn(&T) -> K + 'static,
    row: impl Fn(ReadSignal<T>, ReadSignal<usize>) -> E + 'static,
) -> AnyElement
where
    T: Clone + PartialEq + 'static,
    K: Hash + Eq + Clone + 'static,
    E: IntoElements,
{
    region(Region::Each(Rc::new(Rows {
        items: items.into_reactive(),
        key: Box::new(key),
        row: Rc::new(move |item, index| row(item, index).into_elements()),
        state: RefCell::new(RowsState {
            rows: Vec::new(),
            pending: FxHashMap::default(),
        }),
        lazy: Cell::new(false),
        asked: Rc::default(),
        asks: Cell::new(None),
        owner: Cell::new(None),
        distinct: Cell::new(true),
        next: Cell::new(0),
    })))
}

/// The rows of an [`Each`], with their type erased.
pub(crate) trait EachRows {
    /// Binds the rows (see [`Region::bind`]).
    fn bind(self: Rc<Self>, show: Show, replace: Option<ReplacePlaceholders>);
}

/// How many rows an [`each`] makes as it is made wherever they are, when its
/// rows are lazy: a short one is never lazy, and a long one's first rows
/// need no request (as TSX's `<Each>`).
const EAGER_ROWS: usize = 32;

/// What makes a row's elements from its item and index.
type RowFn<T> = Rc<dyn Fn(ReadSignal<T>, ReadSignal<usize>) -> Vec<AnyElement>>;

struct RowsState<T: 'static, K> {
    /// The live rows, in order.
    rows: Vec<Row<T, K>>,
    /// Index of every `Live::Pending` row by its `row.id` -> index in `rows`,
    /// so placeholder materialization resolves each requested row in O(1).
    pending: FxHashMap<u64, usize>,
}

impl<T: 'static, K> Default for RowsState<T, K> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            pending: FxHashMap::default(),
        }
    }
}

struct Rows<T: 'static, K> {
    items: Reactive<Vec<T>>,
    key: Box<dyn Fn(&T) -> K>,
    row: RowFn<T>,
    /// The live rows and pending-placeholder index.
    state: RefCell<RowsState<T, K>>,
    /// New rows past the first [`EAGER_ROWS`] start as placeholders.
    lazy: Cell<bool>,
    /// The ids of the placeholder rows the core asked for, materialized by the
    /// dedicated `asks` effect without re-reading `items`.
    asked: Rc<RefCell<Vec<u64>>>,
    asks: Cell<Option<Signal<u32>>>,
    /// The region's owner: placeholders' bindings are its.
    owner: Cell<Option<Owner>>,
    /// Whether the rows' keys are known to differ from each other: a row
    /// whose key comes in its place again is then the row of that key,
    /// found without a map of them all ([`Rows::update`]).
    distinct: Cell<bool>,
    /// The id of the next row made (its elements' keys).
    next: Cell<u64>,
}

struct Row<T: 'static, K> {
    key: K,
    /// Its id (its elements' keys).
    id: u64,
    /// Its item, index and owner, once it is made: a row only a
    /// placeholder stands for has no owner or signals yet.
    live: Live<T>,
    /// The keys of the elements it made.
    elements: Box<[SharedString]>,
}

enum Live<T: 'static> {
    Made {
        item: Signal<T>,
        index: Signal<usize>,
        owner: Owner,
    },
    Pending(T),
    /// Transient state while `Rows::materialize_asked` runs the row closure
    /// without holding the `RefCell` borrow on `Rows::state`; records any
    /// re-entrant item/index updates that arrive while making.
    Making {
        updated: Option<T>,
        index: Option<usize>,
    },
}

impl<T: PartialEq + 'static, K> Row<T, K> {
    fn follow_item(&mut self, value: T) {
        match &mut self.live {
            Live::Made { item, .. } => follow(*item, value),
            Live::Pending(item) => *item = value,
            Live::Making { updated, .. } => *updated = Some(value),
        }
    }

    fn follow_index(&mut self, value: usize) {
        match &mut self.live {
            Live::Made { index, .. } => follow(*index, value),
            Live::Pending(_) => {}
            Live::Making { index, .. } => *index = Some(value),
        }
    }

    fn dispose(&self) {
        if let Live::Made { owner, .. } = &self.live {
            owner.dispose();
        }
    }
}

/// The owner of a row made.
fn owner_of<T>(live: &Live<T>) -> Owner {
    match live {
        Live::Made { owner, .. } => *owner,
        Live::Pending(_) | Live::Making { .. } => unreachable!("a row made has an owner"),
    }
}

/// How many rows made in one update are looked for among the others, each
/// key compared with every other, to know the keys still differ; past it
/// the next update finds out with its map.
const MADE_COMPARED: usize = 8;

/// The key of a row's `i`th element: unique to the row, whatever its key.
fn element_key(id: u64, i: usize) -> SharedString {
    format!("\u{1}{id}.{i}").into()
}

/// Keeps a row's elements, of the keys `elements` and its owner `owner`,
/// where they are, in `out`. Out of line, as [`show_row`]: [`Rows::update`]
/// is made for every item and key type.
#[inline(never)]
fn keep_row(out: &mut Vec<RegionElement>, owner: Owner, elements: &[SharedString]) {
    out.extend(elements.iter().map(|key| RegionElement::Kept {
        owner,
        key: key.clone(),
    }));
}

/// Adds the elements a new row `id`, of `owner`, made to `out`; their keys.
#[inline(never)]
fn show_row(
    out: &mut Vec<RegionElement>,
    id: u64,
    owner: Owner,
    elements: Vec<AnyElement>,
) -> Box<[SharedString]> {
    elements
        .into_iter()
        .enumerate()
        .map(|(i, mut element)| {
            let key = element_key(id, i);
            element.0.key = Some(key.clone());
            out.push(RegionElement::made(owner, element));
            key
        })
        .collect()
}

/// A placeholder for row `id`, made once the core asks for it: a view sized
/// like the rows made beside it (`ElKind::RowPlaceholder`), of a key of its
/// own so that the row's elements replace it. No region per row: the
/// [`each`] makes the row in its next update.
#[inline(never)]
fn placeholder_row(
    out: &mut Vec<RegionElement>,
    id: u64,
    owner: Owner,
    asked: &Rc<RefCell<Vec<u64>>>,
    asks: Option<Signal<u32>>,
) -> Box<[SharedString]> {
    let asked = asked.clone();
    let ask: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(asks) = asks
            && asks.is_live()
        {
            asked.borrow_mut().push(id);
            asks.update(|n| *n = n.wrapping_add(1));
        }
    });
    let key: SharedString = format!("\u{1}{id}p").into();
    let mut node = ElNode::new(Tag::View);
    node.key = Some(key.clone());
    node.kind = ElKind::RowPlaceholder(ask);
    out.push(RegionElement::Made {
        owner,
        element: Box::new(node),
    });
    Box::new([key])
}

/// Writes `value` to `signal` unless it holds an equal one, which a write
/// would only compare and drop: a row that stays is mostly as it was.
fn follow<V: PartialEq + 'static>(signal: Signal<V>, value: V) {
    if !signal.with_untracked(|held| *held == value) {
        signal.set(value);
    }
}

impl<T: Clone + PartialEq + 'static, K: Hash + Eq + Clone + 'static> EachRows for Rows<T, K> {
    fn bind(self: Rc<Self>, show: Show, replace: Option<ReplacePlaceholders>) {
        let lazy = replace.is_some();
        self.lazy.set(lazy);
        let asks = lazy.then(|| signal(0u32));
        self.asks.set(asks);
        self.owner.set(Some(Owner::current()));
        // The rows go with the region's owner.
        let rows = self.clone();
        cleanup(move || {
            let state = rows.state.take();
            for row in state.rows {
                row.dispose();
            }
        });
        let items_rows = self.clone();
        super::reactive::render_effect(move || {
            let items = items_rows.items.get();
            let out = untracked(|| items_rows.update(items));
            show(out, None);
        });
        if let (Some(asks), Some(replace)) = (asks, replace) {
            let ask_rows = self;
            super::reactive::render_effect(move || {
                asks.get();
                let out = untracked(|| ask_rows.materialize_asked());
                if !out.is_empty() {
                    replace(out);
                }
            });
        }
    }
}

impl<T: Clone + PartialEq + 'static, K: Hash + Eq + Clone + 'static> Rows<T, K> {
    /// Materializes only the placeholder rows the core asked for, in O(1) per
    /// row, without re-reading `self.items` or rebuilding the full row list.
    fn materialize_asked(&self) -> Vec<PlaceholderReplacement> {
        let asked = std::mem::take(&mut *self.asked.borrow_mut());
        if asked.is_empty() {
            return Vec::new();
        }
        let mut replacements = Vec::with_capacity(asked.len());
        for id in asked {
            let taken = {
                let mut state = self.state.borrow_mut();
                state.pending.remove(&id).and_then(|row_idx| {
                    let row = state.rows.get_mut(row_idx)?;
                    if row.id != id {
                        return None;
                    }
                    let Live::Pending(item) = std::mem::replace(
                        &mut row.live,
                        Live::Making {
                            updated: None,
                            index: None,
                        },
                    ) else {
                        return None;
                    };
                    Some((row_idx, item))
                })
            };
            let Some((row_idx, item)) = taken else {
                continue;
            };
            let (live, elements) = self.make(item, row_idx);
            let (item_sig, index_sig, owner) = match live {
                Live::Made { item, index, owner } => (item, index, owner),
                Live::Pending(_) | Live::Making { .. } => unreachable!("a row made has an owner"),
            };
            let reentrant = {
                let mut state = self.state.borrow_mut();
                let at = if state.rows.get(row_idx).is_some_and(|r| r.id == id) {
                    Some(row_idx)
                } else {
                    state.rows.iter().position(|r| r.id == id)
                };
                let Some(at) = at else {
                    drop(state);
                    owner.dispose();
                    continue;
                };
                let row = &mut state.rows[at];
                if !matches!(row.live, Live::Making { .. }) {
                    drop(state);
                    owner.dispose();
                    continue;
                }
                let Live::Making { updated, index } = std::mem::replace(&mut row.live, live) else {
                    unreachable!();
                };
                let mut el_nodes = Vec::with_capacity(elements.len());
                let keys: Box<[SharedString]> = elements
                    .into_iter()
                    .enumerate()
                    .map(|(i, mut element)| {
                        let key = element_key(id, i);
                        element.0.key = Some(key.clone());
                        el_nodes.push(element.0);
                        key
                    })
                    .collect();
                let old_keys = std::mem::replace(&mut row.elements, keys);
                if let Some(placeholder) = old_keys.into_vec().into_iter().next() {
                    replacements.push(PlaceholderReplacement {
                        hint: at,
                        placeholder,
                        owner,
                        elements: el_nodes,
                    });
                }
                (updated, index)
            };
            if let Some(value) = reentrant.0 {
                follow(item_sig, value);
            }
            if let Some(index) = reentrant.1 {
                follow(index_sig, index);
            }
        }
        replacements
    }

    /// The rows of `items`: the rows of keys that stay are kept (their item
    /// and index updated), new ones made, the others disposed.
    ///
    /// A list mostly changes at one place (a row's item, a row added at the
    /// end), so the rows are first passed in order, each kept while the key
    /// in its place is its own: no map, and nothing written for a row whose
    /// item is equal. Only from the first place whose key is another are
    /// the rows left looked up by key.
    fn update(&self, items: Vec<T>) -> Vec<RegionElement> {
        // The placeholder rows the core asked for, made below.
        let mut asked: Vec<u64> = std::mem::take(&mut *self.asked.borrow_mut());
        asked.sort_unstable();
        let prev = self.state.take();
        let mut pending = prev.pending;
        pending.clear();
        let mut old = prev.rows.into_iter();
        let mut rows = Vec::with_capacity(items.len());
        let mut out = Vec::with_capacity(items.len());
        let mut items = items.into_iter().enumerate();
        // The first item that is not the row in its place, with its key.
        let mut first = None;
        // With a key twice among the rows, a map of them all decides which
        // row of that key stays, as it always did.
        let mut by_key = !self.distinct.get();
        if !by_key {
            for (index, item) in items.by_ref() {
                let key = (self.key)(&item);
                if old.as_slice().first().is_none_or(|row| row.key != key) {
                    first = Some((index, item, key));
                    by_key = true;
                    break;
                }
                let Some(row) = old.next() else { break };
                // (Its index is its place already.)
                let mut row = row;
                row.follow_item(item);
                let row = self.keep(row, index, &asked, &mut out);
                if matches!(row.live, Live::Pending(_)) {
                    pending.insert(row.id, rows.len());
                }
                rows.push(row);
            }
        }
        // Where the rows made are, as many as are compared with the others.
        let mut made = Vec::new();
        if by_key {
            let mut left: FxHashMap<K, Row<T, K>> =
                FxHashMap::with_capacity_and_hasher(old.len(), Default::default());
            for row in old.by_ref() {
                left.insert(row.key.clone(), row);
            }
            let rest = items.map(|(index, item)| {
                let key = (self.key)(&item);
                (index, item, key)
            });
            for (index, item, key) in first.into_iter().chain(rest) {
                // A key twice: the second is a row of its own.
                match left.remove(&key) {
                    Some(mut row) => {
                        row.follow_item(item);
                        row.follow_index(index);
                        let row = self.keep(row, index, &asked, &mut out);
                        if matches!(row.live, Live::Pending(_)) {
                            pending.insert(row.id, rows.len());
                        }
                        rows.push(row);
                    }
                    None => {
                        let id = self.next.get();
                        self.next.set(id + 1);
                        let (live, elements) = if self.lazy.get() && index >= EAGER_ROWS {
                            let elements = placeholder_row(
                                &mut out,
                                id,
                                self.placeholder_owner(),
                                &self.asked,
                                self.asks.get(),
                            );
                            pending.insert(id, rows.len());
                            (Live::Pending(item), elements)
                        } else {
                            let (live, elements) = self.make(item, index);
                            let owner = owner_of(&live);
                            (live, show_row(&mut out, id, owner, elements))
                        };
                        if made.len() <= MADE_COMPARED {
                            made.push(rows.len());
                        }
                        rows.push(Row {
                            key,
                            id,
                            live,
                            elements,
                        });
                    }
                }
            }
            for row in left.into_values() {
                row.dispose();
            }
        }
        // The items ended before the rows did.
        for row in old {
            row.dispose();
        }
        // The rows kept have keys that differ (they were in their places, or
        // came out of the map); a row made may have the key of any other.
        self.distinct.set(
            made.len() <= MADE_COMPARED
                && made.iter().all(|&at| {
                    let key = &rows[at].key;
                    rows.iter()
                        .enumerate()
                        .all(|(other, row)| other == at || row.key != *key)
                }),
        );
        self.state.replace(RowsState { rows, pending });
        out
    }

    /// The owner of the placeholders: the region's.
    fn placeholder_owner(&self) -> Owner {
        self.owner.get().unwrap_or_else(Owner::current)
    }

    /// Makes a row of `item` at `index`: its owner, signals and elements.
    fn make(&self, item: T, index: usize) -> (Live<T>, Vec<AnyElement>) {
        let (owner, (item, index, elements)) = create_root(|| {
            let item = signal(item);
            let index = signal(index);
            let elements = (self.row)(item.read_only(), index.read_only());
            (item, index, elements)
        });
        (Live::Made { item, index, owner }, elements)
    }

    /// Keeps `row`, now at `index`, in `out`; made now if the core asked
    /// for it.
    fn keep(
        &self,
        mut row: Row<T, K>,
        index: usize,
        asked: &[u64],
        out: &mut Vec<RegionElement>,
    ) -> Row<T, K> {
        match row.live {
            Live::Pending(item) if asked.binary_search(&row.id).is_ok() => {
                let (live, elements) = self.make(item, index);
                row.elements = show_row(out, row.id, owner_of(&live), elements);
                row.live = live;
            }
            live => {
                let owner = match &live {
                    Live::Made { owner, .. } => *owner,
                    // Its placeholder stands for it.
                    Live::Pending(_) | Live::Making { .. } => self.placeholder_owner(),
                };
                row.live = live;
                keep_row(out, owner, &row.elements);
            }
        }
        row
    }
}
