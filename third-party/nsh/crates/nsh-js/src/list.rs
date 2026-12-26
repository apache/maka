//! The virtualized, recycling list: `<List>` (the `list` of `nsh:rt`) and
//! the rows of Rust components that lay out the app's items (`ListView`).
//!
//! Only rows near the viewport exist: the core decides which and asks for
//! cells (`Host::bind_list`, answered here without JS), and reuses them: a
//! recycled cell gets a new index, its item accessor follows. Positions,
//! columns, sticky headers and viewability are native.

use std::{
    cell::RefCell,
    ffi::{CStr, c_int},
    ptr,
    rc::Rc,
};

use nsh_core::{
    Command, EventKind, NodeId, Op, Prop, Tag,
    geometry::{Percentage, Points},
    list_diff::ListDiff,
    selection::ListItemKey,
};
use rquickjs::qjs;
use rustc_hash::FxHashMap;

use crate::{
    dom,
    reactive::{self, arg},
};

type JsValue = qjs::JSValue;
type JsContext = qjs::JSContext;

const UNDEFINED: JsValue = qjs::JS_UNDEFINED;

/// The host props a list forwards as they are (`viewport` first: the
/// mode decides how the core takes the others).
const FORWARDED: &[&str] = &[
    "viewport",
    "style",
    "testID",
    "horizontal",
    "scrollbar",
    "refreshing",
    "onRefresh",
    "pullValue",
    "refreshIndicator",
    "onLoadMore",
    "onLoadMoreAtStart",
    "onPrefetch",
    "onScrollEnd",
    "scrollValue",
    "keyboardDismissMode",
    "numColumns",
    "inverted",
    "alignment",
    "maintainVisibleContentPosition",
    "stickyHeaderIndices",
    "stickyHeaderOffset",
    "contentStyle",
    "contentClass",
    "viewabilityConfig",
    "pagingEnabled",
    "snapToInterval",
    "snapToOffsets",
    "snapToAlignment",
    "decelerationRate",
    "scrollable",
    "bounces",
    "scrollsToTop",
    "smoothWheel",
    "wheelMomentum",
    "wheelLineHeight",
    "contentInset",
    "scrollbarInset",
    "fadingEdgeLength",
    "contentOffset",
    "keyboardShouldPersistTaps",
    "scrollEventThrottle",
    "disableIntervalMomentum",
    "onScroll",
    "onContentSizeChange",
    "onScrollDragStart",
    "onScrollDragEnd",
    "onMomentumStart",
    "onMomentumEnd",
];

/// The props the list itself uses: every other prop the app passes (the
/// test id, accessibility, classes, touch and layout events, ...) goes to
/// the scroll view as it would on a `<Scroll>`, as React Native's
/// `FlatList` passes the rest to its `ScrollView`.
const OWN: &[&str] = &[
    "each",
    "children",
    "ref",
    "keyExtractor",
    "estimatedItemSize",
    "loadMoreThreshold",
    "loadMoreAtStartThreshold",
    "initialScrollIndex",
    "initialScrollAtEnd",
    "onViewableItemsChange",
    "header",
    "footer",
    "empty",
    "separator",
];

/// What the app passes a Rust component's rows (`listItemsProps` of the
/// JS glue): the data and the rows; the component lays them out.
pub(crate) const ITEMS_PROPS: &[&str] = &[
    "each",
    "children",
    "keyExtractor",
    "estimatedItemSize",
    "stickyHeaderIndices",
    "initialScrollIndex",
    "initialScrollAtEnd",
    "onViewableItemsChange",
    "viewabilityConfig",
    "refreshing",
    "onRefresh",
    "onLoadMore",
    "loadMoreThreshold",
    "onLoadMoreAtStart",
    "loadMoreAtStartThreshold",
    "header",
    "footer",
    "empty",
];

struct Cell {
    node: JsValue,
    /// The index signal.
    index: JsValue,
    owner: u32,
}

struct ListData {
    props: JsValue,
    node: JsValue,
    /// The items memo (`props.each`), which the cells' items read.
    items: JsValue,
    /// Length and array kind already validated for the current committed `each`
    /// snapshot, so the next update never re-reads `old.length` or inspects a
    /// revoked non-array source proxy.
    last_len: i64,
    last_is_array: bool,
    /// How the items changed, for the core.
    diffs: Vec<Rc<ListDiff>>,
    /// The owner the list was made under: cells are made as its roots.
    owner: u32,
    /// Cells by slot.
    cells: Vec<Option<Cell>>,
    /// Owners of the header and footer cells.
    extras: Vec<u32>,
    /// The owner of the empty cell while it shows: disposed with the list
    /// (its root is not owned by the list's owner).
    empty: Option<u32>,
    /// The viewable range reported last, and the latest.
    reported: (i64, i64),
    latest: (i64, i64),
    /// A pending `minimumViewTime` timer's id.
    timer: Option<f64>,
}

macro_rules! list_atoms {
    ($($field:ident => $name:literal),* $(,)?) => {
        #[derive(Clone, Copy)]
        struct ListAtoms {
            $($field: qjs::JSAtom,)*
        }

        impl ListAtoms {
            fn new(cx: *mut JsContext) -> Self {
                // SAFETY: interns static ASCII property names; freed in `Lists::free_all`.
                unsafe {
                    ListAtoms {
                        $($field: qjs::JS_NewAtomLen(
                            cx,
                            $name.as_ptr().cast(),
                            $name.len() as _,
                        ),)*
                    }
                }
            }

            fn free(self, cx: *mut JsContext) {
                // SAFETY: frees atoms owned by `Lists`.
                unsafe {
                    $(if self.$field != qjs::JS_ATOM_NULL {
                        qjs::JS_FreeAtom(cx, self.$field);
                    })*
                }
            }
        }
    };
}

list_atoms! {
    length => "length",
    at => "at",
    splice_from => "spliceFrom",
    header => "header",
    footer => "footer",
    empty => "empty",
    on_viewable_items_change => "onViewableItemsChange",
    initial_scroll_index => "initialScrollIndex",
    initial_scroll_at_end => "initialScrollAtEnd",
    ref_ => "ref",
    each => "each",
    key_extractor => "keyExtractor",
    children => "children",
    separator => "separator",
    inverted => "inverted",
    first => "first",
    last => "last",
    viewability_config => "viewabilityConfig",
    minimum_view_time => "minimumViewTime",
    key => "key",
    id => "id",
}

/// Shared slice of pre-interned forwarded property names and their JS atoms.
type ForwardedAtoms = Rc<[(&'static str, qjs::JSAtom)]>;

/// The lists' part of a context's state: each list by its node id.
#[derive(Default)]
pub(crate) struct Lists {
    map: RefCell<FxHashMap<NodeId, Box<ListData>>>,
    /// Pre-interned atoms for fixed property names read by `list.rs` (owned).
    atoms: std::cell::Cell<Option<ListAtoms>>,
    /// Pre-interned atoms for [`FORWARDED`] plus the three threshold props
    /// read on every [`forward_run`] (owned).
    forwarded_atoms: RefCell<Option<ForwardedAtoms>>,
}

impl Lists {
    /// Frees the values and atoms the lists hold (the state is unregistered).
    pub(crate) fn free_all(&mut self, raw: *mut JsContext) {
        for (_, data) in self.map.borrow_mut().drain() {
            free_data(raw, *data);
        }
        if let Some(atoms) = self.atoms.take() {
            atoms.free(raw);
        }
        if let Some(forwarded) = self.forwarded_atoms.borrow_mut().take() {
            for &(_, atom) in forwarded.iter() {
                if atom != qjs::JS_ATOM_NULL {
                    // SAFETY: atoms owned by `Lists`.
                    unsafe { qjs::JS_FreeAtom(raw, atom) };
                }
            }
        }
    }
}

fn free_data(cx: *mut JsContext, data: ListData) {
    // SAFETY: values the list owned.
    unsafe {
        qjs::JS_FreeValue(cx, data.props);
        qjs::JS_FreeValue(cx, data.node);
        qjs::JS_FreeValue(cx, data.items);
        for cell in data.cells.into_iter().flatten() {
            qjs::JS_FreeValue(cx, cell.node);
            qjs::JS_FreeValue(cx, cell.index);
        }
    }
}

fn lists<'a>(cx: *mut JsContext) -> &'a Lists {
    // SAFETY: a projection of the state's field, by shared reference.
    unsafe { &(*crate::state::state(cx)).lists }
}

fn list_atoms(cx: *mut JsContext) -> ListAtoms {
    let l = lists(cx);
    if let Some(atoms) = l.atoms.get() {
        return atoms;
    }
    let atoms = ListAtoms::new(cx);
    l.atoms.set(Some(atoms));
    atoms
}

fn forwarded_atoms(cx: *mut JsContext) -> Rc<[(&'static str, qjs::JSAtom)]> {
    let l = lists(cx);
    if let Some(atoms) = l.forwarded_atoms.borrow().as_ref() {
        return Rc::clone(atoms);
    }
    let atoms: Rc<[(&'static str, qjs::JSAtom)]> = FORWARDED
        .iter()
        .copied()
        .chain([
            "estimatedItemSize",
            "loadMoreThreshold",
            "loadMoreAtStartThreshold",
        ])
        .map(|name| {
            // SAFETY: interns a static ASCII property name; freed in `Lists::free_all`.
            let atom = unsafe { qjs::JS_NewAtomLen(cx, name.as_ptr().cast(), name.len() as _) };
            (name, atom)
        })
        .collect();
    *l.forwarded_atoms.borrow_mut() = Some(Rc::clone(&atoms));
    atoms
}

fn get_atom(cx: *mut JsContext, obj: JsValue, atom: qjs::JSAtom) -> JsValue {
    // SAFETY: a property read of a live value.
    unsafe {
        if !qjs::JS_IsObject(obj) {
            return UNDEFINED;
        }
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        qjs::JS_GetProperty(cx, obj, atom)
    }
}

fn has_atom(cx: *mut JsContext, obj: JsValue, atom: qjs::JSAtom) -> bool {
    has_prop_atom(cx, obj, atom).unwrap_or(false)
}

fn has_prop_atom(cx: *mut JsContext, obj: JsValue, atom: qjs::JSAtom) -> Result<bool, JsValue> {
    // SAFETY: as `get_atom`.
    unsafe {
        if !qjs::JS_IsObject(obj) {
            return Ok(false);
        }
        if atom == qjs::JS_ATOM_NULL {
            return Err(qjs::JS_EXCEPTION);
        }
        let r = qjs::JS_HasProperty(cx, obj, atom);
        if r < 0 {
            Err(qjs::JS_EXCEPTION)
        } else {
            Ok(r == 1)
        }
    }
}

fn length(cx: *mut JsContext, array: JsValue) -> i64 {
    let mut len: i64 = 0;
    // SAFETY: reads a live value's length (0 for non-arrays).
    unsafe {
        if !qjs::JS_IsArray(array) || qjs::JS_GetLength(cx, array, &mut len) != 0 {
            return 0;
        }
    }
    len
}

/// Maximum changed middle span (on either side) for extracting every JS key
/// into a full [`ListDiff::new_partial`]. Larger bulk sorts/replacements emit
/// a structural splice instead of calling `keyExtractor` millions of times.
const FULL_KEY_DIFF_LIMIT: i64 = 4096;

/// Maximum row count accepted for a `ReadonlyListSource`.
/// `nsh-core` allocates dense per-row geometry (`Vec<f32>` + Fenwick `Vec<f64>`,
/// ~12 bytes/row), so capping at 2^22 (~4.19M rows, ~50 MiB) keeps constant-sized
/// snapshot objects from triggering multi-GiB native allocations.
const MAX_SOURCE_LENGTH: u32 = 1 << 22;

/// Like ECMAScript `Array.isArray(value)`, walking QuickJS's internal proxy
/// target chain without consulting app-mutable globals (propagating
/// revoked-proxy `TypeError`s).
fn is_js_array(cx: *mut JsContext, value: JsValue) -> Result<bool, JsValue> {
    // SAFETY: QuickJS inline tag checks and proxy-target inspection.
    unsafe {
        if qjs::JS_IsArray(value) {
            return Ok(true);
        }
        if !qjs::JS_IsProxy(value) {
            return Ok(false);
        }
        let mut cur = Guard(cx, qjs::JS_DupValue(cx, value));
        loop {
            if qjs::JS_IsArray(cur.1) {
                return Ok(true);
            }
            if !qjs::JS_IsProxy(cur.1) {
                return Ok(false);
            }
            let target = Guard(cx, qjs::JS_GetProxyTarget(cx, cur.1));
            if qjs::JS_IsException(target.1) {
                return Err(target.1);
            }
            cur = target;
        }
    }
}

/// Immutable indexed sources expose their length without reading any rows.
fn source_length(cx: *mut JsContext, source: JsValue) -> Result<i64, JsValue> {
    // SAFETY: inline tag check on a live value.
    if unsafe { qjs::JS_IsException(source) } {
        return Err(source);
    }
    let is_array = is_js_array(cx, source)?;
    source_length_with_kind(cx, source, is_array)
}

fn source_length_with_kind(
    cx: *mut JsContext,
    source: JsValue,
    is_array: bool,
) -> Result<i64, JsValue> {
    // SAFETY: reads and conversions of values owned by the caller or guards.
    unsafe {
        if is_array {
            if qjs::JS_IsArray(source) {
                let mut len: i64 = 0;
                if qjs::JS_GetLength(cx, source, &mut len) != 0 {
                    return Err(qjs::JS_EXCEPTION);
                }
                return Ok(len);
            }
            let value = Guard(cx, get_atom(cx, source, list_atoms(cx).length));
            if qjs::JS_IsException(value.1) {
                return Err(value.1);
            }
            let mut count = 0.0;
            if !qjs::JS_IsNumber(value.1)
                || qjs::JS_ToFloat64(cx, &mut count, value.1) != 0
                || !count.is_finite()
                || count < 0.0
                || count > f64::from(u32::MAX)
                || count.fract() != 0.0
            {
                return Err(qjs::JS_ThrowRangeError(
                    cx,
                    c"List array length must be an integer between 0 and 4294967295".as_ptr(),
                ));
            }
            return Ok(count as i64);
        }
        if !qjs::JS_IsObject(source) {
            return Ok(0);
        }
        let atoms = list_atoms(cx);
        let at = Guard(cx, get_atom(cx, source, atoms.at));
        if qjs::JS_IsException(at.1) {
            return Err(at.1);
        }
        if !qjs::JS_IsFunction(cx, at.1) {
            return Err(qjs::JS_ThrowTypeError(
                cx,
                c"List source requires an at(index) method".as_ptr(),
            ));
        }
        let value = Guard(cx, get_atom(cx, source, atoms.length));
        if qjs::JS_IsException(value.1) {
            return Err(value.1);
        }
        let mut count = 0.0;
        if !qjs::JS_IsNumber(value.1)
            || qjs::JS_ToFloat64(cx, &mut count, value.1) != 0
            || !count.is_finite()
            || count < 0.0
            || count > f64::from(MAX_SOURCE_LENGTH)
            || count.fract() != 0.0
        {
            return Err(qjs::JS_ThrowRangeError(
                cx,
                c"List source length must be an integer between 0 and 4194304".as_ptr(),
            ));
        }
        Ok(count as i64)
    }
}

/// Validates and returns an optional `spliceFrom` method on a non-array source.
fn source_splice_fn(
    cx: *mut JsContext,
    source: JsValue,
    is_array: bool,
) -> Result<Option<Guard>, JsValue> {
    // SAFETY: reads and type checks on a live object owned by the caller.
    unsafe {
        if is_array || !qjs::JS_IsObject(source) {
            return Ok(None);
        }
        let diff = Guard(cx, get_atom(cx, source, list_atoms(cx).splice_from));
        if qjs::JS_IsException(diff.1) {
            return Err(diff.1);
        }
        if qjs::JS_IsUndefined(diff.1) {
            return Ok(None);
        }
        if !qjs::JS_IsFunction(cx, diff.1) {
            return Err(qjs::JS_ThrowTypeError(
                cx,
                c"List source spliceFrom must be a function".as_ptr(),
            ));
        }
        Ok(Some(diff))
    }
}

/// Reads only the row requested by a cell, key lookup, or viewability report.
fn source_item(cx: *mut JsContext, source: JsValue, index: i64) -> JsValue {
    // SAFETY: reads one row, calling the snapshot method with its own receiver.
    unsafe {
        match is_js_array(cx, source) {
            Ok(true) => return qjs::JS_GetPropertyInt64(cx, source, index),
            Ok(false) => {}
            Err(error) => return error,
        }
        let at = Guard(cx, get_atom(cx, source, list_atoms(cx).at));
        if qjs::JS_IsException(at.1) {
            return at.1;
        }
        let mut args = [qjs::JS_NewFloat64(index as f64)];
        qjs::JS_Call(cx, at.1, source, 1, args.as_mut_ptr())
    }
}

/// Computes the structural splice between two snapshots for a `ReadonlyListSource`
/// without scanning rows. Uses `spliceFrom(old)` when provided; falls back to
/// full replacement `(0, old_len, next_len)` when omitted or returning `undefined`.
fn indexed_splice(
    cx: *mut JsContext,
    old: JsValue,
    next: JsValue,
    splice_fn: Option<JsValue>,
    old_len: i64,
    next_len: i64,
) -> Result<(i64, i64, i64), JsValue> {
    // SAFETY: calls `spliceFrom` with `next` as receiver and validates the 3-tuple
    // without tracking reads from either the callback or the returned tuple.
    reactive::untracked_with(cx, || unsafe {
        if let Some(diff_fn) = splice_fn {
            let mut args = [old];
            let result = Guard(cx, qjs::JS_Call(cx, diff_fn, next, 1, args.as_mut_ptr()));
            if qjs::JS_IsException(result.1) {
                return Err(result.1);
            }
            if !qjs::JS_IsUndefined(result.1) {
                let number = |index: u32| -> Result<Option<i64>, JsValue> {
                    let value = Guard(cx, qjs::JS_GetPropertyUint32(cx, result.1, index));
                    if qjs::JS_IsException(value.1) {
                        return Err(value.1);
                    }
                    let mut raw = 0.0;
                    let valid = qjs::JS_IsNumber(value.1)
                        && qjs::JS_ToFloat64(cx, &mut raw, value.1) == 0
                        && raw.is_finite()
                        && (0.0..=f64::from(u32::MAX)).contains(&raw)
                        && raw.fract() == 0.0;
                    Ok(valid.then_some(raw as i64))
                };
                if is_js_array(cx, result.1)? {
                    let len_val = Guard(cx, get_atom(cx, result.1, list_atoms(cx).length));
                    if qjs::JS_IsException(len_val.1) {
                        return Err(len_val.1);
                    }
                    let mut result_len = 0.0;
                    let len_is_three = qjs::JS_IsNumber(len_val.1)
                        && qjs::JS_ToFloat64(cx, &mut result_len, len_val.1) == 0
                        && result_len == 3.0;
                    if len_is_three
                        && let (Some(at), Some(removed), Some(inserted)) =
                            (number(0)?, number(1)?, number(2)?)
                        && at + removed <= old_len
                        && old_len - removed + inserted == next_len
                    {
                        return Ok((at, removed, inserted));
                    }
                }
                return Err(qjs::JS_ThrowRangeError(
                    cx,
                    c"Invalid indexed list splice".as_ptr(),
                ));
            }
        }
        Ok((0, old_len, next_len))
    })
}

fn native(
    cx: *mut JsContext,
    f: unsafe extern "C" fn(
        *mut JsContext,
        JsValue,
        c_int,
        *mut JsValue,
        c_int,
        *mut JsValue,
    ) -> JsValue,
    length: c_int,
    data: &mut [JsValue],
) -> JsValue {
    // SAFETY: the function keeps dups of `data`.
    unsafe {
        qjs::JS_NewCFunctionData(
            cx,
            Some(f),
            length,
            0,
            data.len() as c_int,
            data.as_mut_ptr(),
        )
    }
}

/// `list(props)`: a virtualized list of `props.each`, rendering a row with
/// `props.children(item, index)` per cell.
pub(crate) unsafe extern "C" fn list(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    match render(cx, arg(argc, argv, 0)) {
        Ok(node) => reactive::finish_value(cx, node),
        Err(e) => e,
    }
}

/// Renders a list for `props` (borrowed); the list's node (owned).
pub(crate) fn render(cx: *mut JsContext, props: JsValue) -> Result<JsValue, JsValue> {
    let node = dom::create_element(cx, Tag::List)?;
    let id = dom::node_id(cx, node).expect("a node");
    // SAFETY: dups the list owns.
    let data = Box::new(ListData {
        props: unsafe { qjs::JS_DupValue(cx, props) },
        node: unsafe { qjs::JS_DupValue(cx, node) },
        items: UNDEFINED,
        last_len: 0,
        last_is_array: false,
        diffs: Vec::new(),
        owner: reactive::current_owner(cx),
        cells: Vec::new(),
        extras: Vec::new(),
        empty: None,
        reported: (-1, -1),
        latest: (-1, -1),
        timer: None,
    });
    lists(cx).map.borrow_mut().insert(id, data);
    let list_id = qjs::JS_NewFloat64(id as f64);
    // Gone with its owner: register before user getters (such as the initial
    // `each` / `length` read) can dispose the enclosing root.
    let cleanup = native(cx, dispose, 0, &mut [list_id]);
    let mut cleanup_args = [cleanup];
    // SAFETY: registers the cleanup on the current owner.
    unsafe {
        let r = reactive::on_cleanup(cx, UNDEFINED, 1, cleanup_args.as_mut_ptr());
        qjs::JS_FreeValue(cx, r);
        qjs::JS_FreeValue(cx, cleanup);
    }
    let fail = |e: JsValue| {
        // SAFETY: ours.
        unsafe { qjs::JS_FreeValue(cx, node) };
        e
    };
    // The items: cells move with theirs, and the core learns how they
    // changed (by identity: the common start and end stay), so
    // measurements follow their items.
    let func = native(cx, items_run, 1, &mut [list_id, props]);
    let items = reactive::memo(cx, func, false);
    match lists(cx).map.borrow_mut().get_mut(&id) {
        Some(d) => d.items = items,
        // SAFETY: ours (the list was disposed while reading `each`).
        None => {
            unsafe { qjs::JS_FreeValue(cx, items) };
            return Ok(node);
        }
    }
    let func = native(cx, splice_run, 0, &mut [node, items, list_id]);
    let r = reactive::render_effect(cx, func);
    // SAFETY: the effect keeps its own value.
    unsafe { qjs::JS_FreeValue(cx, r) };
    if !lists(cx).map.borrow().contains_key(&id) {
        return Ok(node);
    }
    // The forwarded props, the estimated size, the end threshold and the
    // host props passed on.
    let rest = Guard(cx, rest_names(cx, props).map_err(fail)?);
    if !lists(cx).map.borrow().contains_key(&id) {
        return Ok(node);
    }
    // SAFETY: a new array of the previous values.
    let prev = Guard(cx, unsafe { qjs::JS_NewArray(cx) });
    let func = native(cx, forward_run, 0, &mut [node, props, prev.1, rest.1]);
    drop(prev);
    drop(rest);
    let r = reactive::render_effect(cx, func);
    unsafe { qjs::JS_FreeValue(cx, r) };
    if !lists(cx).map.borrow().contains_key(&id) {
        return Ok(node);
    }
    // Header and footer cells (always rendered), and the empty one.
    let atoms = list_atoms(cx);
    for (role, key, atom) in [
        ("header", "header", atoms.header),
        ("footer", "footer", atoms.footer),
    ] {
        let present = has_atom(cx, props, atom);
        if !lists(cx).map.borrow().contains_key(&id) {
            return Ok(node);
        }
        if present {
            let Some(owner) = extra_cell(cx, id, role, key).map_err(fail)? else {
                return Ok(node);
            };
            if let Some(d) = lists(cx).map.borrow_mut().get_mut(&id) {
                d.extras.push(owner);
            } else {
                reactive::dispose_owner(cx, owner);
                return Ok(node);
            }
        }
    }
    let has_empty = has_atom(cx, props, atoms.empty);
    // Resolve `d.items` *after* `has_atom` so a proxy trap disposing the list
    // cannot invalidate the borrowed handle before `native` duplicates it.
    let Some(items) = lists(cx).map.borrow().get(&id).map(|d| d.items) else {
        return Ok(node);
    };
    if has_empty {
        // SAFETY: a placeholder for the empty cell's state (owner, node).
        let state = unsafe { qjs::JS_NewArray(cx) };
        let func = native(cx, empty_run, 0, &mut [node, props, state, items]);
        unsafe { qjs::JS_FreeValue(cx, state) };
        let r = reactive::render_effect(cx, func);
        unsafe { qjs::JS_FreeValue(cx, r) };
        if !lists(cx).map.borrow().contains_key(&id) {
            return Ok(node);
        }
    }
    let has_viewable = has_atom(cx, props, atoms.on_viewable_items_change);
    if !lists(cx).map.borrow().contains_key(&id) {
        return Ok(node);
    }
    if has_viewable {
        let mut data = [qjs::JS_NewFloat64(id as f64)];
        let on = native(cx, on_viewable, 1, &mut data);
        let r = dom::set_handler(cx, id, EventKind::ViewableItemsChange, on);
        unsafe { qjs::JS_FreeValue(cx, on) };
        r.map_err(fail)?;
    }
    let initial = get_atom(cx, props, atoms.initial_scroll_index);
    let at_end = get_atom(cx, props, atoms.initial_scroll_at_end);
    // SAFETY: these live values are read and released before queuing the op.
    let initial_command = unsafe {
        let command = if qjs::JS_ToBool(cx, at_end) > 0 {
            Some(Command::ScrollToEnd { animated: false })
        } else if qjs::JS_IsNumber(initial) {
            let mut index = 0f64;
            qjs::JS_ToFloat64(cx, &mut index, initial);
            Some(Command::ScrollToIndex {
                index: index.max(0.0) as u32,
                animated: false,
                automatic: false,
                view_position: Percentage(0.0),
                view_offset: Points::ZERO,
            })
        } else {
            None
        };
        qjs::JS_FreeValue(cx, initial);
        qjs::JS_FreeValue(cx, at_end);
        command
    };
    if !lists(cx).map.borrow().contains_key(&id) {
        return Ok(node);
    }
    if let Some(command) = initial_command {
        dom::push_op(cx, Op::Command { id, command }).map_err(fail)?;
    }
    let ref_ = get_atom(cx, props, atoms.ref_);
    // SAFETY: a live value, called untracked with the node.
    unsafe {
        if qjs::JS_IsFunction(cx, ref_) {
            let mut args = [node];
            let r = reactive::untracked_with(cx, || {
                qjs::JS_Call(cx, ref_, UNDEFINED, 1, args.as_mut_ptr())
            });
            qjs::JS_FreeValue(cx, ref_);
            if qjs::JS_IsException(r) {
                return Err(fail(r));
            }
            qjs::JS_FreeValue(cx, r);
        } else {
            qjs::JS_FreeValue(cx, ref_);
        }
    }
    Ok(node)
}

unsafe extern "C" fn dispose(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    let mut id = 0f64;
    // SAFETY: one data value, the list's id.
    unsafe { qjs::JS_ToFloat64(cx, &mut id, *data) };
    let Some(data) = lists(cx).map.borrow_mut().remove(&(id as NodeId)) else {
        return UNDEFINED;
    };
    for cell in data.cells.iter().flatten() {
        reactive::dispose_owner(cx, cell.owner);
    }
    for &owner in data.extras.iter().chain(&data.empty) {
        reactive::dispose_owner(cx, owner);
    }
    free_data(cx, *data);
    UNDEFINED
}

fn set(cx: *mut JsContext, node: JsValue, name: &str, value: JsValue) -> Result<(), JsValue> {
    let r = dom::set_prop_value(cx, node, name, value);
    // SAFETY: ours.
    unsafe { qjs::JS_FreeValue(cx, value) };
    r
}

/// A run of the items memo: the items, once the cells moved with theirs
/// (as the core moves them, and Rust lists' `move_rows`): otherwise each
/// shows the item now at its old index until it is bound again.
unsafe extern "C" fn items_run(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: two data values; values got are guarded or returned.
    unsafe {
        let atoms = list_atoms(cx);
        let (list, props) = (*data, *data.add(1));
        let old = arg(argc, argv, 0);
        let next = get_atom(cx, props, atoms.each);
        if qjs::JS_IsException(next) {
            return next;
        }
        if qjs::JS_IsStrictEqual(cx, old, next) {
            return next;
        }
        let next = Guard(cx, next);
        let next_is_array = match is_js_array(cx, next.1) {
            Ok(is_array) => is_array,
            Err(error) => return error,
        };
        let next_len = match source_length_with_kind(cx, next.1, next_is_array) {
            Ok(len) => len,
            Err(error) => return error,
        };
        let splice_fn = match source_splice_fn(cx, next.1, next_is_array) {
            Ok(diff) => diff,
            Err(error) => return error,
        };
        let mut id = 0f64;
        qjs::JS_ToFloat64(cx, &mut id, list);
        let list_id = id as NodeId;
        let (old_len, old_is_array) = lists(cx)
            .map
            .borrow()
            .get(&list_id)
            .map_or((0, false), |d| (d.last_len, d.last_is_array));
        let computed_diff = if old_len > 0 {
            let both_arrays = old_is_array && next_is_array;
            let (diff, changed) = if both_arrays {
                let max = old_len.min(next_len);
                // With a `keyExtractor`, rows are the same when their keys
                // are: apps that rebuild their rows (new objects, same keys)
                // keep the rows' measurements and the reader's place.
                let key_of = Guard(cx, get_atom(cx, props, atoms.key_extractor));
                if qjs::JS_IsException(key_of.1) {
                    return key_of.1;
                }
                let keyed = qjs::JS_IsFunction(cx, key_of.1);
                let key = |item: JsValue, i: i64| {
                    let mut args = [qjs::JS_DupValue(cx, item), qjs::JS_NewFloat64(i as f64)];
                    let k = qjs::JS_Call(cx, key_of.1, UNDEFINED, 2, args.as_mut_ptr());
                    qjs::JS_FreeValue(cx, args[0]);
                    k
                };
                let same = |i: i64, j: i64| -> Result<bool, JsValue> {
                    let a = qjs::JS_GetPropertyInt64(cx, old, i);
                    if qjs::JS_IsException(a) {
                        return Err(a);
                    }
                    let b = qjs::JS_GetPropertyInt64(cx, next.1, j);
                    if qjs::JS_IsException(b) {
                        qjs::JS_FreeValue(cx, a);
                        return Err(b);
                    }
                    let mut s = qjs::JS_IsStrictEqual(cx, a, b);
                    if !s && keyed {
                        let (ka, kb) = (key(a, i), key(b, j));
                        s = !qjs::JS_IsException(ka)
                            && !qjs::JS_IsException(kb)
                            && qjs::JS_IsStrictEqual(cx, ka, kb);
                        for k in [ka, kb] {
                            if qjs::JS_IsException(k) {
                                qjs::JS_FreeValue(cx, qjs::JS_GetException(cx));
                            } else {
                                qjs::JS_FreeValue(cx, k);
                            }
                        }
                    }
                    qjs::JS_FreeValue(cx, a);
                    qjs::JS_FreeValue(cx, b);
                    Ok(s)
                };
                let mut start = 0;
                while start < max {
                    match same(start, start) {
                        Ok(true) => start += 1,
                        Ok(false) => break,
                        Err(error) => return error,
                    }
                }
                let mut end = 0;
                while end < max - start {
                    match same(old_len - 1 - end, next_len - 1 - end) {
                        Ok(true) => end += 1,
                        Ok(false) => break,
                        Err(error) => return error,
                    }
                }
                let removed = old_len - start - end;
                let inserted = next_len - start - end;
                let splice = || {
                    ListDiff::splice(
                        old_len as u32,
                        start as u32,
                        removed as u32,
                        inserted as u32,
                    )
                };
                // Rows on both sides of the change are matched by key when the
                // changed middle is bounded: the rows that stay keep their cells
                // and measurements wherever they go (one moved to the top, the
                // rows it passed, a window of rows that slides), and the
                // viewport its rows. Huge bulk sorts/replacements fall back to
                // a structural splice to avoid millions of JS key extractions.
                let diff = if removed > 0
                    && inserted > 0
                    && removed <= FULL_KEY_DIFF_LIMIT
                    && inserted <= FULL_KEY_DIFF_LIMIT
                {
                    // The keys stay alive until they are compared: an object's
                    // is its address, which a freed key's memory could reuse.
                    let (mut atoms, mut held) = (Vec::new(), Vec::new());
                    let mut keys = |array: JsValue,
                                    from: i64,
                                    to: i64|
                     -> Result<Vec<Option<ItemKey>>, JsValue> {
                        let mut out = Vec::with_capacity((to - from) as usize);
                        for i in from..to {
                            let item = qjs::JS_GetPropertyInt64(cx, array, i);
                            if qjs::JS_IsException(item) {
                                return Err(item);
                            }
                            let k = if keyed {
                                key(item, i)
                            } else {
                                qjs::JS_DupValue(cx, item)
                            };
                            qjs::JS_FreeValue(cx, item);
                            let token = item_key(cx, k);
                            if qjs::JS_IsException(k) {
                                qjs::JS_FreeValue(cx, qjs::JS_GetException(cx));
                            } else {
                                held.push(k);
                            }
                            if let Some(ItemKey::Atom(atom)) = token {
                                atoms.push(atom);
                            }
                            out.push(token);
                        }
                        Ok(out)
                    };
                    let partial = match keys(old, start, old_len - end) {
                        Ok(old_keys) => match keys(next.1, start, next_len - end) {
                            Ok(next_keys) => Ok(ListDiff::new_partial(&old_keys, &next_keys)
                                .map(|d| d.widened(start as u32, end as u32))),
                            Err(error) => Err(error),
                        },
                        Err(error) => Err(error),
                    };
                    for atom in atoms {
                        qjs::JS_FreeAtom(cx, atom);
                    }
                    for k in held {
                        qjs::JS_FreeValue(cx, k);
                    }
                    match partial {
                        Ok(diff) => diff.unwrap_or_else(splice),
                        Err(error) => return error,
                    }
                } else {
                    splice()
                };
                (diff, removed != 0 || inserted != 0)
            } else {
                match indexed_splice(
                    cx,
                    old,
                    next.1,
                    splice_fn.as_ref().map(|g| g.1),
                    old_len,
                    next_len,
                ) {
                    Ok((at, removed, inserted)) => (
                        ListDiff::splice(
                            old_len as u32,
                            at as u32,
                            removed as u32,
                            inserted as u32,
                        ),
                        removed != 0 || inserted != 0,
                    ),
                    Err(error) => return error,
                }
            };
            changed.then(|| Rc::new(diff))
        } else {
            None
        };
        let indices: Vec<(usize, JsValue)> = match lists(cx).map.borrow_mut().get_mut(&list_id) {
            Some(d) => {
                d.last_len = next_len;
                d.last_is_array = next_is_array;
                if let Some(diff) = &computed_diff {
                    d.diffs.push(Rc::clone(diff));
                    d.cells
                        .iter()
                        .enumerate()
                        .filter_map(|(slot, c)| {
                            c.as_ref().map(|c| (slot, qjs::JS_DupValue(cx, c.index)))
                        })
                        .collect()
                } else {
                    Vec::new()
                }
            }
            None => Vec::new(),
        };
        if let Some(diff) = computed_diff {
            // Where each cell's row is now, via `ListDiff::new_indices_of`
            // without forcing `diff.runs()` / `longest_increasing`.
            let olds: Vec<Option<u32>> = indices
                .iter()
                .map(|&(_, index)| {
                    reactive::peek_number(cx, index)
                        .filter(|&i| i >= 0.0)
                        .map(|i| i as u32)
                })
                .collect();
            let news = new_indices_of(&diff, &olds);
            let mut taken: Vec<u32> = news.iter().copied().flatten().collect();
            taken.sort_unstable();
            // A removed row's cell keeps its index until it is bound, and
            // reads the row now there, unless a cell moved there with that
            // row: then it lets its content go, as the core expects
            // (`ListState::adopt_orphans`), or the row would live in two
            // cells.
            let mut gone = Vec::new();
            for (((slot, index), old), new) in indices.into_iter().zip(olds).zip(news) {
                match (old, new) {
                    (Some(old), Some(new)) if new != old => {
                        reactive::set_signal(cx, index, qjs::JS_NewFloat64(new as f64));
                    }
                    (Some(old), None)
                        if i64::from(old) < old_len.min(next_len)
                            && taken.binary_search(&old).is_ok() =>
                    {
                        gone.push(slot);
                    }
                    _ => {}
                }
                qjs::JS_FreeValue(cx, index);
            }
            for slot in gone {
                let taken = lists(cx).map.borrow_mut().get_mut(&list_id).and_then(|d| {
                    let cell = d.cells.get_mut(slot)?.take()?;
                    Some((cell, qjs::JS_DupValue(cx, d.node)))
                });
                let Some((cell, list_node)) = taken else {
                    continue;
                };
                reactive::dispose_owner(cx, cell.owner);
                let removed = dom::remove_node(cx, list_node, cell.node);
                qjs::JS_FreeValue(cx, list_node);
                qjs::JS_FreeValue(cx, cell.node);
                qjs::JS_FreeValue(cx, cell.index);
                if let Err(error) = removed {
                    return error;
                }
            }
        }
        next.into_raw()
    }
}

/// The new index of each of `olds` (old row indices) under `diff`, `None`
/// for a row removed or no row: delegates to [`ListDiff::new_indices_of`] so
/// `diff.runs()` (and its O(N log N) patience sort) is never forced.
fn new_indices_of(diff: &ListDiff, olds: &[Option<u32>]) -> Vec<Option<u32>> {
    let valid: Vec<u32> = olds.iter().copied().flatten().collect();
    if valid.is_empty() {
        return vec![None; olds.len()];
    }
    let resolved = diff.new_indices_of(&valid);
    let mut iter = resolved.into_iter();
    olds.iter()
        .map(|old| old.and_then(|_| iter.next().flatten()))
        .collect()
}

/// What `===` compares a row's key by, where it can be looked up: a string
/// by its atom (one per content), an object by identity (its address: the
/// key must stay alive while it is compared), a number by its value. Other
/// keys (a symbol, `NaN`) are never found again: such rows change as one
/// splice, as before.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ItemKey {
    Atom(qjs::JSAtom),
    Object(usize),
    Number(u64),
}

/// `key`'s [`ItemKey`] (borrowed; an atom made is the caller's).
fn item_key(cx: *mut JsContext, key: JsValue) -> Option<ItemKey> {
    // SAFETY: inline tag and pointer reads of a live value, an atom made of
    // a string (owned by the caller) or a pending exception cleared.
    unsafe {
        if qjs::JS_IsObject(key) {
            return Some(ItemKey::Object(qjs::JS_VALUE_GET_PTR(key) as usize));
        }
        if qjs::JS_IsString(key) {
            let atom = qjs::JS_ValueToAtom(cx, key);
            if atom != qjs::JS_ATOM_NULL {
                return Some(ItemKey::Atom(atom));
            }
            qjs::JS_FreeValue(cx, qjs::JS_GetException(cx));
            return None;
        }
        if qjs::JS_IsNumber(key) {
            let mut n = 0f64;
            qjs::JS_ToFloat64(cx, &mut n, key);
            // `===`: NaN is no row's key twice; 0 and -0 are one.
            return (!n.is_nan()).then(|| ItemKey::Number(if n == 0.0 { 0 } else { n.to_bits() }));
        }
    }
    None
}

/// A run of the items effect: tells the core how the items changed and
/// their count.
unsafe extern "C" fn splice_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: three data values; values got are freed.
    unsafe {
        let (node, items, list) = (*data, *data.add(1), *data.add(2));
        let next = qjs::JS_Call(cx, items, UNDEFINED, 0, ptr::null_mut());
        if qjs::JS_IsException(next) {
            return next;
        }
        let len = match source_length(cx, next) {
            Ok(len) => len,
            Err(error) => {
                qjs::JS_FreeValue(cx, next);
                return error;
            }
        };
        qjs::JS_FreeValue(cx, next);
        let mut id = 0f64;
        qjs::JS_ToFloat64(cx, &mut id, list);
        let Some(diffs) = lists(cx)
            .map
            .borrow_mut()
            .get_mut(&(id as NodeId))
            .map(|d| std::mem::take(&mut d.diffs))
        else {
            return UNDEFINED;
        };
        if let Some(id) = dom::node_id(cx, node) {
            for diff in diffs {
                let prop = Prop::ListDiff(diff);
                if let Err(e) = dom::push_op(cx, Op::SetProp { id, prop }) {
                    return e;
                }
            }
        }
        if let Err(e) = set(cx, node, "count", qjs::JS_NewFloat64(len as f64)) {
            return e;
        }
        UNDEFINED
    }
}

/// A run of the forwarding effect: sends the props that changed.
unsafe extern "C" fn forward_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: four data values; the array keeps dups of the values.
    unsafe {
        let (node, props, prev, rest) = (*data, *data.add(1), *data.add(2), *data.add(3));
        let names = forwarded_atoms(cx);
        let mut at = 0;
        for &(wire, atom) in names.iter() {
            if let Err(e) = forward(cx, node, props, prev, at, wire, atom) {
                return e;
            }
            at += 1;
        }
        for i in 0..length(cx, rest) {
            let name = qjs::JS_GetPropertyInt64(cx, rest, i);
            let atom = qjs::JS_ValueToAtom(cx, name);
            if atom == qjs::JS_ATOM_NULL {
                qjs::JS_FreeValue(cx, name);
                return qjs::JS_EXCEPTION;
            }
            let s = qjs::JS_ToCString(cx, name);
            qjs::JS_FreeValue(cx, name);
            if s.is_null() {
                qjs::JS_FreeAtom(cx, atom);
                return qjs::JS_EXCEPTION;
            }
            let result = match CStr::from_ptr(s).to_str() {
                Ok(key) => forward(cx, node, props, prev, at, key, atom),
                Err(_) => Ok(()),
            };
            qjs::JS_FreeCString(cx, s);
            qjs::JS_FreeAtom(cx, atom);
            if let Err(e) = result {
                return e;
            }
            at += 1;
        }
        UNDEFINED
    }
}

/// Sends prop `wire` of the list (`props[atom]`) when it changed from the
/// value kept at `prev[at]`; an element (a `tooltip`) follows a binding of
/// its own, not to be built again when another prop changes.
fn forward(
    cx: *mut JsContext,
    node: JsValue,
    props: JsValue,
    prev: JsValue,
    at: u32,
    wire: &str,
    atom: qjs::JSAtom,
) -> Result<(), JsValue> {
    if dom::takes_element(wire) {
        return dom::bind_element_once(cx, node, props, (wire, atom), prev, at);
    }
    let mut value = get_atom(cx, props, atom);
    // SAFETY: inline checks and reads of live values; `prev` keeps the
    // value, the old one is freed.
    unsafe {
        if qjs::JS_IsException(value) {
            return Err(value);
        }
        if qjs::JS_IsUndefined(value) || qjs::JS_IsNull(value) {
            value = match wire {
                "estimatedItemSize" => qjs::JS_NewFloat64(50.0),
                "loadMoreThreshold" | "loadMoreAtStartThreshold" => qjs::JS_NewFloat64(1.0),
                _ => value,
            };
        }
        let old = qjs::JS_GetPropertyUint32(cx, prev, at);
        let first = qjs::JS_IsUndefined(old)
            && !matches!(
                wire,
                "estimatedItemSize" | "loadMoreThreshold" | "loadMoreAtStartThreshold"
            );
        let result = if qjs::JS_IsStrictEqual(cx, old, value) || first && qjs::JS_IsUndefined(value)
        {
            Ok(())
        } else {
            dom::set_prop_with_prev(cx, node, wire, value, old)
        };
        qjs::JS_FreeValue(cx, old);
        qjs::JS_SetPropertyUint32(cx, prev, at, value);
        result
    }
}

/// The names of the props in `props` (borrowed) the list passes on to its
/// scroll view (all but its own and the ones it forwards by name), as an
/// array (owned). Read once: compiled JSX gives a list the same props for
/// its whole life, their values change behind getters.
fn rest_names(cx: *mut JsContext, props: JsValue) -> Result<JsValue, JsValue> {
    // SAFETY: a new array; an enumeration of a live object's own names,
    // freed after use.
    unsafe {
        let out = qjs::JS_NewArray(cx);
        if !qjs::JS_IsObject(props) {
            return Ok(out);
        }
        let mut tab: *mut qjs::JSPropertyEnum = ptr::null_mut();
        let mut len: u32 = 0;
        if qjs::JS_GetOwnPropertyNames(
            cx,
            &mut tab,
            &mut len,
            props,
            (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_ENUM_ONLY) as c_int,
        ) != 0
        {
            qjs::JS_FreeValue(cx, out);
            return Err(qjs::JS_EXCEPTION);
        }
        let mut n = 0;
        for j in 0..len as usize {
            let name = qjs::JS_AtomToString(cx, (*tab.add(j)).atom);
            let s = qjs::JS_ToCString(cx, name);
            let pass = !s.is_null()
                && CStr::from_ptr(s)
                    .to_str()
                    .is_ok_and(|name| !OWN.contains(&name) && !FORWARDED.contains(&name));
            if !s.is_null() {
                qjs::JS_FreeCString(cx, s);
            }
            if pass {
                qjs::JS_SetPropertyUint32(cx, out, n, name);
                n += 1;
            } else {
                qjs::JS_FreeValue(cx, name);
            }
        }
        qjs::JS_FreePropertyEnum(cx, tab, len);
        Ok(out)
    }
}

/// A list slot's value: a component is called, an element used as is.
unsafe extern "C" fn slot_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: two data values (props, key); values got are freed.
    unsafe {
        let (props, key) = (*data, *data.add(1));
        let atom = qjs::JS_ValueToAtom(cx, key);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        let value = get_atom(cx, props, atom);
        qjs::JS_FreeAtom(cx, atom);
        slot(cx, value)
    }
}

/// `value` (owned) as a list slot renders it.
fn slot(cx: *mut JsContext, value: JsValue) -> JsValue {
    // `<If>` (a memo) and `<Each>` (a reactive handle) must not be called
    // untracked here or the slot would keep their first value; the insert
    // tracks them.
    let (signal, memo) = reactive::signal_kind(cx, value);
    // SAFETY: an inline check; a component is called untracked.
    unsafe {
        if qjs::JS_IsFunction(cx, value)
            && dom::node_id(cx, value).is_none()
            && !signal
            && !memo
            && !dom::is_each(cx, value)
        {
            let mut args = [qjs::JS_NewObject(cx)];
            let r = reactive::untracked_with(cx, || {
                qjs::JS_Call(cx, value, UNDEFINED, 1, args.as_mut_ptr())
            });
            qjs::JS_FreeValue(cx, args[0]);
            qjs::JS_FreeValue(cx, value);
            return r;
        }
    }
    value
}

/// A cell of role `role` (`header`, `footer`) showing `props[key]`, made as
/// a root under the list's owner; returns `Ok(None)` if the list was disposed.
fn extra_cell(
    cx: *mut JsContext,
    id: NodeId,
    role: &str,
    key: &str,
) -> Result<Option<u32>, JsValue> {
    let (props, list, owner) = {
        let map = lists(cx).map.borrow();
        let Some(d) = map.get(&id) else {
            return Ok(None);
        };
        // SAFETY: duplicate handles so mid-render disposal cannot free them while on stack.
        unsafe {
            (
                Guard(cx, qjs::JS_DupValue(cx, d.props)),
                Guard(cx, qjs::JS_DupValue(cx, d.node)),
                d.owner,
            )
        }
    };
    let (root, r) = reactive::with_root_under(cx, owner, || -> Result<(), JsValue> {
        let cell = dom::create_element(cx, Tag::Cell)?;
        let guard = Guard(cx, cell);
        set(cx, cell, "slot", new_string(cx, role))?;
        dom::insert_node(cx, list.1, cell, None)?;
        let key = new_string(cx, key);
        let reader = native(cx, slot_run, 0, &mut [props.1, key]);
        // SAFETY: ours.
        unsafe { qjs::JS_FreeValue(cx, key) };
        let r = dom::insert_value_at(cx, cell, reader, None);
        unsafe { qjs::JS_FreeValue(cx, reader) };
        drop(guard);
        r
    });
    match r {
        Ok(()) => Ok(Some(root)),
        Err(e) => {
            reactive::dispose_owner(cx, root);
            Err(e)
        }
    }
}

/// A JS value freed when dropped.
struct Guard(*mut JsContext, JsValue);

impl Guard {
    fn into_raw(self) -> JsValue {
        let value = self.1;
        std::mem::forget(self);
        value
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // SAFETY: ours.
        unsafe { qjs::JS_FreeValue(self.0, self.1) };
    }
}

fn new_string(cx: *mut JsContext, s: &str) -> JsValue {
    // SAFETY: a new string.
    unsafe { qjs::JS_NewStringLen(cx, s.as_ptr().cast(), s.len() as _) }
}

/// The empty cell's effect: shown while there are no items. Its state is
/// an array: [owner, cell node].
unsafe extern "C" fn empty_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: four data values; values got are freed.
    unsafe {
        let (list, props, state, items) = (*data, *data.add(1), *data.add(2), *data.add(3));
        let each = qjs::JS_Call(cx, items, UNDEFINED, 0, ptr::null_mut());
        if qjs::JS_IsException(each) {
            return each;
        }
        let empty = match source_length(cx, each) {
            Ok(len) => len == 0,
            Err(error) => {
                qjs::JS_FreeValue(cx, each);
                return error;
            }
        };
        qjs::JS_FreeValue(cx, each);
        let Some(id) = dom::node_id(cx, list) else {
            return UNDEFINED;
        };
        let shown = length(cx, state) > 0;
        if empty && !shown {
            let Some(owner) = lists(cx).map.borrow().get(&id).map(|d| d.owner) else {
                return UNDEFINED;
            };
            let mut cell_node = UNDEFINED;
            let (root, r) = reactive::untracked_with(cx, || {
                reactive::with_root_under(cx, owner, || -> Result<(), JsValue> {
                    let cell = dom::create_element(cx, Tag::Cell)?;
                    cell_node = cell;
                    set(cx, cell, "slot", new_string(cx, "empty"))?;
                    dom::insert_node(cx, list, cell, None)?;
                    let key = new_string(cx, "empty");
                    let reader = native(cx, slot_run, 0, &mut [props, key]);
                    qjs::JS_FreeValue(cx, key);
                    let r = dom::insert_value_at(cx, cell, reader, None);
                    qjs::JS_FreeValue(cx, reader);
                    r
                })
            });
            let kept = {
                let mut map = lists(cx).map.borrow_mut();
                match map.get_mut(&id) {
                    Some(d) => {
                        d.empty = Some(root);
                        true
                    }
                    None => false,
                }
            };
            if kept {
                // Define own data properties outside the map borrow so an
                // inherited `Array.prototype` setter cannot run or re-enter.
                qjs::JS_DefinePropertyValueUint32(
                    cx,
                    state,
                    0,
                    qjs::JS_NewFloat64(root as f64),
                    qjs::JS_PROP_C_W_E as c_int,
                );
                qjs::JS_DefinePropertyValueUint32(
                    cx,
                    state,
                    1,
                    cell_node,
                    qjs::JS_PROP_C_W_E as c_int,
                );
            } else {
                reactive::dispose_owner(cx, root);
                if !qjs::JS_IsUndefined(cell_node) {
                    let _ = dom::remove_node(cx, list, cell_node);
                    qjs::JS_FreeValue(cx, cell_node);
                }
            }
            if let Err(e) = r {
                return e;
            }
        } else if !empty && shown {
            // Take the empty root from the live list entry: if the source getter
            // disposed the list, `dispose` already tore down `d.empty` and its
            // numeric owner id may have been reused by newly created reactive work.
            let empty_owner = {
                let mut map = lists(cx).map.borrow_mut();
                let Some(d) = map.get_mut(&id) else {
                    return UNDEFINED;
                };
                d.empty.take()
            };
            let cell = qjs::JS_GetPropertyUint32(cx, state, 1);
            if let Some(root) = empty_owner {
                reactive::dispose_owner(cx, root);
            }
            let r = dom::remove_node(cx, list, cell);
            qjs::JS_FreeValue(cx, cell);
            qjs::JS_SetPropertyStr(cx, state, c"length".as_ptr(), qjs::JS_NewFloat64(0.0));
            if let Err(e) = r {
                return e;
            }
        }
        UNDEFINED
    }
}

/// Answers the core's request for rows: `(slot, item index)` pairs. `None`
/// when `list` is not one of these lists.
pub(crate) fn bind(
    cx: *mut JsContext,
    list: NodeId,
    binds: &[(u32, u32)],
) -> Option<Result<(), ()>> {
    if !lists(cx).map.borrow().contains_key(&list) {
        return None;
    }
    let mut failed = false;
    reactive::batch_with(cx, || {
        for &(slot, index) in binds {
            let existing = {
                let map = lists(cx).map.borrow();
                let Some(d) = map.get(&list) else {
                    break;
                };
                d.cells
                    .get(slot as usize)
                    .and_then(|c| c.as_ref().map(|c| c.index))
            };
            match existing {
                Some(signal) => {
                    if reactive::peek_number(cx, signal) != Some(index as f64) {
                        reactive::set_signal(cx, signal, qjs::JS_NewFloat64(index as f64));
                    }
                }
                // The data shrank after the core asked for this row: a new
                // cell has no previous item to fall back on, so make none.
                // The core unbinds the slot once it sees the new count.
                None => match in_range(cx, list, index) {
                    Ok(true) => {
                        if let Err(e) = make_cell(cx, list, slot, index) {
                            // SAFETY: the pending exception is reported below.
                            let _ = e;
                            failed = true;
                        }
                    }
                    Ok(false) => {}
                    Err(e) => {
                        // SAFETY: the pending exception is reported below.
                        let _ = e;
                        failed = true;
                    }
                },
            }
        }
    });
    let r = reactive::finish_value(cx, UNDEFINED);
    // SAFETY: an inline tag check.
    if unsafe { qjs::JS_IsException(r) } {
        failed = true;
    }
    // After the batch: the cells' new content is in the queue already. The
    // index goes as its op, not through the generic prop decoder: it is a
    // plain number, sent for every bound cell on every scroll.
    for &(slot, index) in binds {
        let id = lists(cx)
            .map
            .borrow()
            .get(&list)
            .and_then(|d| d.cells.get(slot as usize))
            .and_then(|c| c.as_ref())
            .and_then(|c| dom::node_id(cx, c.node));
        if let Some(id) = id
            && dom::push_op(
                cx,
                Op::SetProp {
                    id,
                    prop: Prop::CellIndex(index),
                },
            )
            .is_err()
        {
            failed = true;
        }
    }
    Some(if failed { Err(()) } else { Ok(()) })
}

/// Whether `index` is within the list's current data.
fn in_range(cx: *mut JsContext, list: NodeId, index: u32) -> Result<bool, JsValue> {
    let Some(items) = lists(cx)
        .map
        .borrow()
        .get(&list)
        // SAFETY: retain `items` in case a getter disposes the list mid-call.
        .map(|d| Guard(cx, unsafe { qjs::JS_DupValue(cx, d.items) }))
    else {
        return Ok(false);
    };
    // SAFETY: the items getter, called untracked; the result is guarded.
    let each = Guard(
        cx,
        reactive::untracked_with(cx, || unsafe {
            qjs::JS_Call(cx, items.1, UNDEFINED, 0, ptr::null_mut())
        }),
    );
    if unsafe { qjs::JS_IsException(each.1) } {
        return Err(each.1);
    }
    let len = source_length(cx, each.1)?;
    if !lists(cx).map.borrow().contains_key(&list) {
        return Ok(false);
    }
    Ok(i64::from(index) < len)
}

/// A new cell for `slot`, showing item `first`.
fn make_cell(cx: *mut JsContext, list: NodeId, slot: u32, first: u32) -> Result<(), JsValue> {
    // SAFETY: duplicate the list's owned JS handles before running user code
    // so mid-render list disposal cannot free props/items/list_node while this
    // call is still on the stack.
    let (props, items, list_node, owner) = {
        let map = lists(cx).map.borrow();
        let Some(d) = map.get(&list) else {
            return Ok(());
        };
        unsafe {
            (
                Guard(cx, qjs::JS_DupValue(cx, d.props)),
                Guard(cx, qjs::JS_DupValue(cx, d.items)),
                Guard(cx, qjs::JS_DupValue(cx, d.node)),
                d.owner,
            )
        }
    };
    let mut made = None;
    let (root, r) = reactive::with_root_under(cx, owner, || -> Result<(), JsValue> {
        let index = Guard(
            cx,
            reactive::new_signal(cx, qjs::JS_NewFloat64(first as f64)),
        );
        let item_fn = native(cx, item_run, 0, &mut [items.1, index.1]);
        let item = Guard(cx, reactive::memo(cx, item_fn, false));
        // The eager item memo can read a getter on `each[first]` that disposes the list.
        if !lists(cx).map.borrow().contains_key(&list) {
            return Ok(());
        }
        let cell = dom::create_element(cx, Tag::Cell)?;
        let index_val = index.into_raw();
        made = Some((cell, index_val));
        set(cx, cell, "slot", qjs::JS_NewFloat64(slot as f64))?;
        dom::insert_node(cx, list_node.1, cell, None)?;
        let atoms = list_atoms(cx);
        let children = Guard(cx, get_atom(cx, props.1, atoms.children));
        if unsafe { qjs::JS_IsException(children.1) } {
            return Err(children.1);
        }
        if !lists(cx).map.borrow().contains_key(&list) {
            return Ok(());
        }
        let mut args = [item.1, index_val];
        // SAFETY: the row function, called untracked; values are freed.
        let content = Guard(
            cx,
            reactive::untracked_with(cx, || unsafe {
                qjs::JS_Call(cx, children.1, UNDEFINED, 2, args.as_mut_ptr())
            }),
        );
        drop(children);
        drop(item);
        if unsafe { qjs::JS_IsException(content.1) } {
            return Err(content.1);
        }
        // Rendering the row can dispose the list and free its state.
        if !lists(cx).map.borrow().contains_key(&list) {
            return Ok(());
        }
        let has_separator = has_prop_atom(cx, props.1, atoms.separator)?;
        if !lists(cx).map.borrow().contains_key(&list) {
            return Ok(());
        }
        if has_separator {
            // SAFETY: a placeholder for the separator once made.
            let holder = Guard(cx, unsafe { qjs::JS_NewArray(cx) });
            let owner = qjs::JS_NewFloat64(reactive::current_owner(cx) as f64);
            let list_id = qjs::JS_NewFloat64(list as f64);
            let between = Guard(
                cx,
                native(
                    cx,
                    separated_run,
                    0,
                    &mut [
                        content.1, props.1, index_val, holder.1, owner, items.1, list_id,
                    ],
                ),
            );
            dom::insert_value_at(cx, cell, between.1, None)
        } else {
            dom::insert_value_at(cx, cell, content.1, None)
        }
    });
    match made {
        Some((node, index)) => {
            let mut map = lists(cx).map.borrow_mut();
            match map.get_mut(&list) {
                Some(d) => {
                    let slot = slot as usize;
                    if d.cells.len() <= slot {
                        d.cells.resize_with(slot + 1, || None);
                    }
                    d.cells[slot] = Some(Cell {
                        node,
                        index,
                        owner: root,
                    });
                }
                None => {
                    drop(map);
                    // Dispose the cell's standalone reactive root so cleanups
                    // registered before disposal run and memos do not leak.
                    reactive::dispose_owner(cx, root);
                    // SAFETY: ours (the list went meanwhile).
                    unsafe {
                        qjs::JS_FreeValue(cx, node);
                        qjs::JS_FreeValue(cx, index);
                    }
                }
            }
        }
        None => {
            reactive::dispose_owner(cx, root);
        }
    }
    r
}

/// A cell's item: `items()[index()]`, or the last one past the end (the
/// data shrank before the core unbound the cell).
unsafe extern "C" fn item_run(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: two data values; values got are freed or returned.
    unsafe {
        let (items, index) = (*data, *data.add(1));
        let i = qjs::JS_Call(cx, index, UNDEFINED, 0, ptr::null_mut());
        if qjs::JS_IsException(i) {
            return i;
        }
        let mut n = 0f64;
        qjs::JS_ToFloat64(cx, &mut n, i);
        qjs::JS_FreeValue(cx, i);
        let each = qjs::JS_Call(cx, items, UNDEFINED, 0, ptr::null_mut());
        if qjs::JS_IsException(each) {
            return each;
        }
        let len = match source_length(cx, each) {
            Ok(len) => len,
            Err(error) => {
                qjs::JS_FreeValue(cx, each);
                return error;
            }
        };
        let r = if n >= 0.0 && (n as i64) < len {
            source_item(cx, each, n as i64)
        } else {
            qjs::JS_DupValue(cx, arg(argc, argv, 0))
        };
        qjs::JS_FreeValue(cx, each);
        r
    }
}

/// A row with a separator after it (before it in an inverted list), but
/// the last one.
unsafe extern "C" fn separated_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: seven data values; values got are freed or returned.
    unsafe {
        let (content, props, index, holder, items, list_val) = (
            *data,
            *data.add(1),
            *data.add(2),
            *data.add(3),
            *data.add(5),
            *data.add(6),
        );
        let mut list_id = 0f64;
        qjs::JS_ToFloat64(cx, &mut list_id, list_val);
        let list = list_id as NodeId;
        if !lists(cx).map.borrow().contains_key(&list) {
            return UNDEFINED;
        }
        let i = qjs::JS_Call(cx, index, UNDEFINED, 0, ptr::null_mut());
        let mut n = 0f64;
        qjs::JS_ToFloat64(cx, &mut n, i);
        qjs::JS_FreeValue(cx, i);
        let each = qjs::JS_Call(cx, items, UNDEFINED, 0, ptr::null_mut());
        if qjs::JS_IsException(each) {
            return each;
        }
        let len = match source_length(cx, each) {
            Ok(len) => len,
            Err(error) => {
                qjs::JS_FreeValue(cx, each);
                return error;
            }
        };
        qjs::JS_FreeValue(cx, each);
        if !lists(cx).map.borrow().contains_key(&list) {
            return UNDEFINED;
        }
        let atoms = list_atoms(cx);
        let component = Guard(cx, get_atom(cx, props, atoms.separator));
        if qjs::JS_IsException(component.1) {
            return component.1;
        }
        // The `separator` getter can dispose the list and destroy this cell's
        // owner; never re-enter a disposed owner or evaluate deferred content.
        if !lists(cx).map.borrow().contains_key(&list) {
            return UNDEFINED;
        }
        let shown = (n as i64) < len - 1
            && !qjs::JS_IsNull(component.1)
            && !qjs::JS_IsUndefined(component.1);
        if !shown {
            return qjs::JS_DupValue(cx, content);
        }
        let mut separator = qjs::JS_GetPropertyUint32(cx, holder, 0);
        if qjs::JS_IsUndefined(separator) {
            let mut owner = 0f64;
            qjs::JS_ToFloat64(cx, &mut owner, *data.add(4));
            drop(component);
            // The cached separator lives with the cell, not this rerunning
            // computation: so does what its getter makes (an `<If>`'s memo).
            separator = nsh_core::reactive::with_owner(reactive::Js::new(cx), owner as u32, || {
                let next = get_atom(cx, props, atoms.separator);
                if qjs::JS_IsException(next) {
                    return next;
                }
                if !lists(cx).map.borrow().contains_key(&list) {
                    qjs::JS_FreeValue(cx, next);
                    return UNDEFINED;
                }
                slot(cx, next)
            });
            if qjs::JS_IsException(separator) {
                return separator;
            }
            if !lists(cx).map.borrow().contains_key(&list) {
                qjs::JS_FreeValue(cx, separator);
                return UNDEFINED;
            }
            qjs::JS_SetPropertyUint32(cx, holder, 0, qjs::JS_DupValue(cx, separator));
        } else {
            drop(component);
        }
        let inverted = get_atom(cx, props, atoms.inverted);
        if qjs::JS_IsException(inverted) {
            qjs::JS_FreeValue(cx, separator);
            return inverted;
        }
        if !lists(cx).map.borrow().contains_key(&list) {
            qjs::JS_FreeValue(cx, inverted);
            qjs::JS_FreeValue(cx, separator);
            return UNDEFINED;
        }
        let inverted_now = reactive::untracked_with(cx, || qjs::JS_ToBool(cx, inverted) == 1);
        qjs::JS_FreeValue(cx, inverted);
        let mut pair = if inverted_now {
            [separator, qjs::JS_DupValue(cx, content)]
        } else {
            [qjs::JS_DupValue(cx, content), separator]
        };
        qjs::JS_NewArrayFrom(cx, 2, pair.as_mut_ptr())
    }
}

// --- Viewability ------------------------------------------------------------------

unsafe extern "C" fn on_viewable(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    let mut id = 0f64;
    // SAFETY: one data value (the list id); the event's fields are read.
    unsafe { qjs::JS_ToFloat64(cx, &mut id, *data) };
    let id = id as NodeId;
    let event = arg(argc, argv, 0);
    let atoms = list_atoms(cx);
    let read = |atom: qjs::JSAtom| {
        let v = get_atom(cx, event, atom);
        let mut n = -1f64;
        // SAFETY: converting a live value; freed after.
        unsafe {
            qjs::JS_ToFloat64(cx, &mut n, v);
            qjs::JS_FreeValue(cx, v);
        }
        n as i64
    };
    let latest = (read(atoms.first), read(atoms.last));
    let props = {
        let mut map = lists(cx).map.borrow_mut();
        let Some(d) = map.get_mut(&id) else {
            return UNDEFINED;
        };
        d.latest = latest;
        // SAFETY: a dup for the reads below.
        unsafe { qjs::JS_DupValue(cx, d.props) }
    };
    let config = get_atom(cx, props, atoms.viewability_config);
    let wait = get_atom(cx, config, atoms.minimum_view_time);
    let mut ms = 0f64;
    // SAFETY: values got are freed.
    unsafe {
        qjs::JS_ToFloat64(cx, &mut ms, wait);
        qjs::JS_FreeValue(cx, wait);
        qjs::JS_FreeValue(cx, config);
        qjs::JS_FreeValue(cx, props);
    }
    if ms.is_nan() || ms <= 0.0 {
        return report(cx, id);
    }
    // Reported once the range stayed `minimumViewTime`.
    let previous = lists(cx)
        .map
        .borrow_mut()
        .get_mut(&id)
        .and_then(|d| d.timer.take());
    let timers = |name: &CStr, args: &mut [JsValue]| -> JsValue {
        // SAFETY: calls a global timer function; values are freed.
        unsafe {
            let global = qjs::JS_GetGlobalObject(cx);
            let f = qjs::JS_GetPropertyStr(cx, global, name.as_ptr());
            let r = qjs::JS_Call(cx, f, UNDEFINED, args.len() as c_int, args.as_mut_ptr());
            qjs::JS_FreeValue(cx, f);
            qjs::JS_FreeValue(cx, global);
            r
        }
    };
    if let Some(timer) = previous {
        let r = timers(c"clearTimeout", &mut [qjs::JS_NewFloat64(timer)]);
        unsafe { qjs::JS_FreeValue(cx, r) };
    }
    let fire = native(cx, report_later, 0, &mut [qjs::JS_NewFloat64(id as f64)]);
    let timer = timers(c"setTimeout", &mut [fire, qjs::JS_NewFloat64(ms)]);
    let mut t = 0f64;
    // SAFETY: values made here are freed.
    unsafe {
        qjs::JS_FreeValue(cx, fire);
        qjs::JS_ToFloat64(cx, &mut t, timer);
        qjs::JS_FreeValue(cx, timer);
    }
    if let Some(d) = lists(cx).map.borrow_mut().get_mut(&id) {
        d.timer = Some(t);
    }
    UNDEFINED
}

unsafe extern "C" fn report_later(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    let mut id = 0f64;
    // SAFETY: one data value (the list id).
    unsafe { qjs::JS_ToFloat64(cx, &mut id, *data) };
    if let Some(d) = lists(cx).map.borrow_mut().get_mut(&(id as NodeId)) {
        d.timer = None;
    }
    report(cx, id as NodeId)
}

/// Calls `onViewableItemsChange` with the items now viewable and those
/// that changed, unless the range is the one reported last.
fn report(cx: *mut JsContext, id: NodeId) -> JsValue {
    let (props, items, (first, last), (prev_first, prev_last)) = {
        let map = lists(cx).map.borrow();
        let Some(d) = map.get(&id) else {
            return UNDEFINED;
        };
        if d.latest == d.reported {
            return UNDEFINED;
        }
        (
            // SAFETY: a dup for the reads below.
            unsafe { qjs::JS_DupValue(cx, d.props) },
            unsafe { qjs::JS_DupValue(cx, d.items) },
            d.latest,
            d.reported,
        )
    };
    let each = reactive::untracked_with(cx, || unsafe {
        qjs::JS_Call(cx, items, UNDEFINED, 0, ptr::null_mut())
    });
    // SAFETY: `items` was duped above; free it before returning early on error.
    unsafe { qjs::JS_FreeValue(cx, items) };
    if unsafe { qjs::JS_IsException(each) } {
        unsafe { qjs::JS_FreeValue(cx, props) };
        return each;
    }
    let atoms = list_atoms(cx);
    let key_of = get_atom(cx, props, atoms.key_extractor);
    if unsafe { qjs::JS_IsException(key_of) } {
        // SAFETY: `each` and `props` were owned by this call.
        unsafe {
            qjs::JS_FreeValue(cx, each);
            qjs::JS_FreeValue(cx, props);
        }
        return key_of;
    }
    let len = match source_length(cx, each) {
        Ok(len) => len,
        Err(error) => {
            // SAFETY: these values were read or duplicated above.
            unsafe {
                for value in [each, key_of, props] {
                    qjs::JS_FreeValue(cx, value);
                }
            }
            return error;
        }
    };
    // SAFETY: tokens are new objects; values got are freed or moved.
    let make_token = |item: JsValue, key: JsValue, index: i64, viewable: bool| -> JsValue {
        unsafe {
            let o = qjs::JS_NewObject(cx);
            qjs::JS_SetPropertyStr(cx, o, c"item".as_ptr(), item);
            qjs::JS_SetPropertyStr(cx, o, c"key".as_ptr(), key);
            qjs::JS_SetPropertyStr(cx, o, c"index".as_ptr(), qjs::JS_NewFloat64(index as f64));
            qjs::JS_SetPropertyStr(
                cx,
                o,
                c"isViewable".as_ptr(),
                if viewable {
                    qjs::JS_TRUE
                } else {
                    qjs::JS_FALSE
                },
            );
            o
        }
    };
    let read_row = |index: i64| -> Result<(JsValue, JsValue), JsValue> {
        // SAFETY: reads one row and computes its key once per index.
        unsafe {
            let item = source_item(cx, each, index);
            if qjs::JS_IsException(item) {
                return Err(item);
            }
            let key = named_key(cx, key_of, item, index);
            if qjs::JS_IsException(key) {
                qjs::JS_FreeValue(cx, item);
                return Err(key);
            }
            Ok((item, key))
        }
    };
    let mut viewable = Vec::new();
    let mut changed = Vec::new();
    let collected = (|| -> Result<(), JsValue> {
        if first >= 0 {
            for i in first..=last.min(len - 1) {
                let (item, key) = read_row(i)?;
                if i < prev_first || i > prev_last {
                    // SAFETY: duplicate for the second token so each row is read once.
                    let (changed_item, changed_key) =
                        unsafe { (qjs::JS_DupValue(cx, item), qjs::JS_DupValue(cx, key)) };
                    viewable.push(make_token(item, key, i, true));
                    changed.push(make_token(changed_item, changed_key, i, true));
                } else {
                    viewable.push(make_token(item, key, i, true));
                }
            }
        }
        if prev_first >= 0 {
            for i in prev_first..=prev_last.min(len - 1) {
                if i < first || i > last {
                    let (item, key) = read_row(i)?;
                    changed.push(make_token(item, key, i, false));
                }
            }
        }
        Ok(())
    })();
    if let Err(error) = collected {
        // SAFETY: these token objects and retained source references are ours.
        unsafe {
            for value in viewable
                .into_iter()
                .chain(changed)
                .chain([each, key_of, props])
            {
                qjs::JS_FreeValue(cx, value);
            }
        }
        return error;
    }
    // Read `onViewableItemsChange` before committing `reported`, so a throwing
    // getter leaves the range undelivered instead of suppressing future reports.
    let handler = get_atom(cx, props, atoms.on_viewable_items_change);
    // SAFETY: inline tag check; release all owned values on error.
    if unsafe { qjs::JS_IsException(handler) } {
        unsafe {
            for value in viewable
                .into_iter()
                .chain(changed)
                .chain([each, key_of, props])
            {
                qjs::JS_FreeValue(cx, value);
            }
        }
        return handler;
    }
    // Advance `reported` once all reads and payload setup succeed, immediately
    // before invoking the handler (so re-entrant reports see the updated range).
    let live = {
        let mut map = lists(cx).map.borrow_mut();
        match map.get_mut(&id) {
            Some(d) => {
                d.reported = (first, last);
                true
            }
            None => false,
        }
    };
    if !live {
        // SAFETY: list was disposed during reads; release everything.
        unsafe {
            for value in viewable
                .into_iter()
                .chain(changed)
                .chain([handler, each, key_of, props])
            {
                qjs::JS_FreeValue(cx, value);
            }
        }
        return UNDEFINED;
    }
    // SAFETY: the info object takes the arrays; the handler is called and
    // values are freed.
    unsafe {
        let info = qjs::JS_NewObject(cx);
        let mut v = viewable;
        let mut c = changed;
        qjs::JS_SetPropertyStr(
            cx,
            info,
            c"viewableItems".as_ptr(),
            qjs::JS_NewArrayFrom(cx, v.len() as c_int, v.as_mut_ptr()),
        );
        qjs::JS_SetPropertyStr(
            cx,
            info,
            c"changed".as_ptr(),
            qjs::JS_NewArrayFrom(cx, c.len() as c_int, c.as_mut_ptr()),
        );
        let r = if qjs::JS_IsFunction(cx, handler) {
            let mut args = [info];
            qjs::JS_Call(cx, handler, UNDEFINED, 1, args.as_mut_ptr())
        } else {
            UNDEFINED
        };
        for v in [handler, info, each, key_of, props] {
            qjs::JS_FreeValue(cx, v);
        }
        r
    }
}

/// The key item `item` at `index` goes by in the events that name items
/// (`onViewableItemsChange`'s tokens, `onSelectionChange`'s ends): the
/// list's `keyExtractor`'s (`key_of`), else the item's `key` or `id`, else
/// its index, as a string. `item` is borrowed; the result is the caller's
/// (an exception when `keyExtractor` throws).
///
/// # Safety
///
/// `key_of` and `item` are live values of `cx`.
unsafe fn named_key(cx: *mut JsContext, key_of: JsValue, item: JsValue, index: i64) -> JsValue {
    // SAFETY: the caller's live values; values got are freed or returned.
    unsafe {
        if qjs::JS_IsFunction(cx, key_of) {
            let mut args = [item, qjs::JS_NewFloat64(index as f64)];
            return qjs::JS_Call(cx, key_of, UNDEFINED, 2, args.as_mut_ptr());
        }
        let atoms = list_atoms(cx);
        let mut k = get_atom(cx, item, atoms.key);
        if qjs::JS_IsUndefined(k) || qjs::JS_IsNull(k) {
            qjs::JS_FreeValue(cx, k);
            k = get_atom(cx, item, atoms.id);
        }
        if qjs::JS_IsUndefined(k) || qjs::JS_IsNull(k) {
            qjs::JS_FreeValue(cx, k);
            k = qjs::JS_NewFloat64(index as f64);
        }
        let s = qjs::JS_ToString(cx, k);
        qjs::JS_FreeValue(cx, k);
        s
    }
}

/// What row `index` of list `list` is called ([`named_key`]): where a
/// selection across the list's items starts and ends
/// (`onSelectionChange`'s `anchor` and `focus`).
/// [`ListItemKey::NotMine`] for a list that is not the runtime's;
/// [`ListItemKey::Failed`] for a row past the items or a key that is
/// neither a string nor a number. `Err` when reading the items or
/// `keyExtractor` threw: the exception is pending, for the caller to
/// report.
pub(crate) fn row_key(cx: *mut JsContext, list: NodeId, index: u32) -> Result<ListItemKey, ()> {
    let Some((props, items)) = lists(cx)
        .map
        .borrow()
        .get(&list)
        .map(|d| (d.props, d.items))
    else {
        return Ok(ListItemKey::NotMine);
    };
    let index = i64::from(index);
    // SAFETY: the list's values are duplicated before the calls, which may
    // run JS that drops the list; values got are freed.
    unsafe {
        let props = qjs::JS_DupValue(cx, props);
        let items = qjs::JS_DupValue(cx, items);
        let each = reactive::untracked_with(cx, || {
            qjs::JS_Call(cx, items, UNDEFINED, 0, ptr::null_mut())
        });
        let key = match reactive::untracked_with(cx, || source_length(cx, each)) {
            Ok(len) if index < len => {
                let key_of = get_atom(cx, props, list_atoms(cx).key_extractor);
                if qjs::JS_IsException(key_of) {
                    key_of
                } else {
                    let item = reactive::untracked_with(cx, || source_item(cx, each, index));
                    let key = if qjs::JS_IsException(item) {
                        item
                    } else {
                        reactive::untracked_with(cx, || named_key(cx, key_of, item, index))
                    };
                    qjs::JS_FreeValue(cx, item);
                    qjs::JS_FreeValue(cx, key_of);
                    key
                }
            }
            Ok(_) => UNDEFINED,
            Err(error) => error,
        };
        let named = if qjs::JS_IsException(each) || qjs::JS_IsException(key) {
            Err(())
        } else if qjs::JS_IsString(key) || qjs::JS_IsNumber(key) {
            Ok(dom::string_arg(cx, key).map_or(ListItemKey::Failed, ListItemKey::Named))
        } else {
            Ok(ListItemKey::Failed)
        };
        for v in [key, each, items, props] {
            qjs::JS_FreeValue(cx, v);
        }
        named
    }
}

/// `nsh`'s `List` (its tags compile to `nsh:rt`'s `list`, the same
/// function).
pub(crate) const EXPORTS: &[crate::modules::Item] = &[(
    "List",
    crate::modules::Export::Function(list, 1),
    crate::modules::Ts::function(
        "A virtualized, recycling list on a native scroll view (or, with\n\
         `viewport=\"parent\"`, in the scroll view around it). Only rows near the\n\
         viewport exist; the native side decides which, and cells are reused.\n\
         Positions, columns, sticky headers and viewability are computed natively.\n\n\
         Rows are recycled: keep per-item state in your data (keyed by id), not in\n\
         signals created inside the row.",
        // ES2022 `Array.prototype.at()` returns `T | undefined`, so a single
        // union signature makes `<List each={arr}>` infer `T | undefined`;
        // keeping the array overload first preserves plain-array inference.
        &[
            "<T>(props: Omit<ListProps<T>, \"each\"> & { each: readonly T[] }): JSX.Element",
            "<T>(props: ListProps<T>): JSX.Element",
        ],
    ),
)];

/// `List`'s types.
pub(crate) const TYPES: &str = r#"/** A component (`Header`) or an element (`<Header />`). */
export type ListSlot = (() => JSX.Element) | JSX.Element;

/** An immutable indexed snapshot. Replace its identity to change its rows or
 * length (an integer in `[0, 4194304]`, matching `nsh-core`'s dense per-row
 * geometry budget). Only rendered or viewable rows are read; snapshots are
 * never scanned to compare keys. `at(index)` is called only for indices inside
 * `[0, length)`. */
export interface ReadonlyListSource<T> {
  readonly length: number;
  at(index: number): T;
  /** The changed span in a prior non-empty snapshot, or `undefined` to replace
   * that snapshot. Validated as a function when present on any snapshot. */
  spliceFrom?(previous: readonly T[] | ReadonlyListSource<T>): readonly [at: number, removed: number, inserted: number] | undefined;
}

/** An item that became viewable or stopped being viewable. */
export interface ViewToken<T> {
  item: T;
  key: string;
  index: number;
  isViewable: boolean;
}

export interface ViewabilityConfig {
  /** Points covered at each viewport edge along the scroll axis. Defaults to zero. */
  viewportInset?: Partial<Edges>;
  /** How much of the viewport an item must cover to count as viewable, from 0 to 1. */
  viewAreaCoverageThreshold?: number;
  /** How much of an item must be visible, from 0 to 1. Without either threshold, any visible pixel counts. */
  itemVisibleThreshold?: number;
  /** Milliseconds items must stay viewable before they are reported. */
  minimumViewTime?: number;
}

/** A list's props: its own, and those of the scroll view it is (the test
 * id, accessibility, classes, touch and layout events, ...), which it
 * passes on as they are. */
export interface ListProps<T> extends Omit<ViewProps, "children" | "ref">, ScrollingHostProps, ListHostProps {
  each: readonly T[] | ReadonlyListSource<T>;
  /** Above the items, scrolling with them. */
  header?: ListSlot;
  /** Below the items, scrolling with them. */
  footer?: ListSlot;
  /** Shown instead of the items while `each` is empty. */
  empty?: ListSlot;
  /** Rendered between items (one column). */
  separator?: ListSlot;
  /** Scrolls to this item before the first frame. */
  initialScrollIndex?: number;
  /** Opens at the end before the first frame, following it while rows measure.
   * Short content stays at the top. Takes precedence over initialScrollIndex. */
  initialScrollAtEnd?: boolean;
  /** The item's key: changes are matched by it, so a row that moves keeps its cell (default: the item's
   * identity), and `onViewableItemsChange` tokens and the `anchor` and `focus` of a selectable view's
   * `onSelectionChange` name the item by it (default: `item.key`, `item.id`, or the index). */
  keyExtractor?: (item: T, index: number) => string;
  onViewableItemsChange?: (info: { viewableItems: ViewToken<T>[]; changed: ViewToken<T>[] }) => void;
  style?: StyleProp<ViewStyle>;
  /** Padding and gaps of the content as classes (`p-*`, `gap-*`);
   * `contentStyle` wins over them. */
  contentClass?: string;
  /** The id UI tests find the list's scroll view by (`nsh test`'s `id:`, XCUITest, UI Automator). */
  testID?: string;
  /** How close to the end (in viewports) `onLoadMore` fires; default 1. */
  loadMoreThreshold?: number;
  /** The start came within `loadMoreAtStartThreshold` viewports, after the
   * user or a scroll command moved the list: load what comes before the
   * first item (a chat's newer messages). Once per approach. */
  onLoadMoreAtStart?: () => void;
  /** How close to the start (in viewports) `onLoadMoreAtStart` fires; default 1. */
  loadMoreAtStartThreshold?: number;
  /** Rows came within a few rows past those the list renders, in the direction it
   * scrolls: items `first` to `last` (inclusive) are next, so warm their images
   * (`Image.prefetch`) or parse their text now. Each row once as it enters the
   * lookahead; one that leaves and comes back is reported again, and a change of the
   * items starts over. An idle list reports nothing. */
  onPrefetch?: (e: { first: number; last: number }) => void;
  ref?: ListRef | ((node: ListRef) => void);
  /** Renders one row. Called once per recycled cell; `item` and `index`
   * change when the cell is reused for another item. */
  children: (item: () => T, index: () => number) => JSX.Element;
}

/** What an app passes to a Rust component that lays out a list of rows
 * (an `Items` prop): the data and the rows; the component decides the
 * layout. */
export type ListItemsProps<T> = Pick<ListProps<T>, "each" | "children" | "keyExtractor" | "estimatedItemSize" | "stickyHeaderIndices" | "initialScrollIndex" | "initialScrollAtEnd" | "onViewableItemsChange" | "viewabilityConfig" | "refreshing" | "onRefresh" | "onLoadMore" | "loadMoreThreshold" | "onLoadMoreAtStart" | "loadMoreAtStartThreshold" | "header" | "footer" | "empty">;
"#;

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use nsh_core::{
        EventKind, EventPayload, Op, PayloadValue, Prop,
        element::{Instance, JsObject, Registry, class},
        list_diff::{DiffRun, ListDiff},
        selection::ListItemKey,
    };

    use crate::{Host, HostOptions};

    #[test]
    fn new_indices_of_matches_new_index() {
        let old: Vec<u32> = (0..50).collect();
        let mut new: Vec<u32> = old.iter().copied().filter(|k| k % 7 != 3).collect();
        new.reverse();
        new.extend([100, 101]);
        let diff = ListDiff::new(&old, &new).unwrap();
        let olds: Vec<Option<u32>> = [
            Some(3),
            None,
            Some(0),
            Some(49),
            Some(10),
            Some(3),
            Some(60),
        ]
        .into();
        let want: Vec<Option<u32>> = olds
            .iter()
            .map(|o| o.and_then(|o| diff.new_index(o)).map(|(n, _)| n))
            .collect();
        assert_eq!(super::new_indices_of(&diff, &olds), want);
    }

    #[test]
    fn initial_end_takes_precedence_and_false_preserves_the_index() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(r#"
            import { List } from "nsh";
            List({ each: [0], children: () => null, initialScrollAtEnd: true, initialScrollIndex: 0 });
            List({ each: [0], children: () => null, initialScrollAtEnd: false, initialScrollIndex: 7 });
            List({ each: [], children: () => null, initialScrollAtEnd: false });
        "#).unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let commands: Vec<_> = ops
            .into_iter()
            .filter_map(|op| match op {
                nsh_core::Op::Command { command, .. } => Some(command),
                _ => None,
            })
            .collect();
        assert!(matches!(
            commands.as_slice(),
            [
                nsh_core::Command::ScrollToEnd { animated: false },
                nsh_core::Command::ScrollToIndex {
                    index: 7,
                    animated: false,
                    ..
                },
            ]
        ));
    }

    /// A list's `tooltip` is built once, whatever its other props do, and
    /// follows what it reads.
    #[test]
    fn a_list_builds_its_tooltip_again_only_for_what_it_reads() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            r#"
            import { List, signal } from "nsh";
            import { element, text } from "nsh:rt";
            const id = signal("a");
            const on = signal(true);
            let built = 0;
            List({
                each: [],
                children: () => null,
                get testID() { return id(); },
                get tooltip() {
                    if (!on()) return undefined;
                    built++;
                    return element("view");
                },
            });
            id.set("b");
            id.set("c");
            const kept = built;
            on.set(false);
            on.set(true);
            text(`${kept} ${built}`);
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let tooltips = ops
            .iter()
            .filter(|op| {
                matches!(
                    op,
                    nsh_core::Op::SetProp {
                        prop: nsh_core::Prop::Tooltip(_),
                        ..
                    }
                )
            })
            .count();
        assert_eq!(tooltips, 3, "set, unset and set again: {ops:?}");
        assert!(
            ops.iter()
                .any(|op| matches!(op, nsh_core::Op::CreateText { text, .. } if text == "1 2")),
            "{ops:?}"
        );
    }

    #[test]
    fn cached_separators_keep_their_cell_owner() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.with_raw(|raw| {
            // SAFETY: the host owns the live context for this closure.
            let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(raw)) };
            crate::reactive::install_globals(&cx);
        });
        host.eval_source(
            r#"
            import { List, signal, cleanup, effect } from "nsh";
            import { text } from "nsh:rt";
            const items = signal(["a", "b", "c", "d"].map(id => ({ id })));
            const color = signal("red");
            const state = globalThis.separators = { made: 0, cleaned: 0, colors: [], items, color };
            state.dispose = __nsh_reactive.createRoot(dispose => {
                List({
                    get each() { return items(); },
                    keyExtractor: item => item.id,
                    children: item => text(item().id),
                    separator: () => {
                        const id = state.made++;
                        cleanup(() => state.cleaned++);
                        effect(() => { state.colors[id] = color(); });
                        return text("-");
                    },
                });
                return dispose;
            });
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .iter()
            .find_map(|op| match op {
                nsh_core::Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        host.bind_list(list, &[(0, 0), (1, 1), (2, 2), (3, 3)]);
        let check = |source| {
            assert!(
                host.eval_script("separator-lifetime", source).unwrap(),
                "{source}"
            )
        };
        check("separators.made === 3 && separators.cleaned === 0");
        check(
            "separators.items.set(separators.items().map(item => ({...item}))); separators.cleaned === 0",
        );
        check("separators.color.set('blue'); separators.colors.join() === 'blue,blue,blue'");
        // Reordering and reusing a cell for the last row only hide its cached separator.
        check("separators.items.set([...separators.items()].reverse()); separators.cleaned === 0");
        host.bind_list(list, &[(0, 3), (1, 2), (2, 1), (3, 0)]);
        check("separators.made === 4 && separators.cleaned === 0");
        check("separators.items.set(separators.items().slice(0, 1)); separators.cleaned === 0");
        check(
            "separators.color.set('green'); separators.colors.join() === 'green,green,green,green'",
        );
        check(
            "separators.items.set(['a', 'b', 'c', 'd'].map(id => ({id}))); separators.made === 4",
        );
        host.bind_list(list, &[(0, 0), (1, 1), (2, 2), (3, 3)]);
        check("separators.made === 4 && separators.cleaned === 0");
        check("separators.dispose(); separators.cleaned === 4");
        check("separators.dispose(); separators.cleaned === 4");
        check(
            "separators.color.set('black'); separators.colors.join() === 'green,green,green,green'",
        );
    }

    #[test]
    fn binding_a_batch_stops_building_cells_after_the_list_is_disposed() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.with_raw(|raw| {
            // SAFETY: the host owns the live context for this closure.
            let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(raw)) };
            crate::reactive::install_globals(&cx);
        });
        host.eval_source(
            r#"
            import { List } from "nsh";
            globalThis.builtRows = [];
            globalThis.cleanedRows = 0;
            __nsh_reactive.createRoot(dispose => {
                List({
                    each: ["first", "second"],
                    separator: () => null,
                    children: item => {
                        builtRows.push(item());
                        __nsh_reactive.onCleanup(() => { cleanedRows += 1; });
                        dispose();
                        return null;
                    },
                });
            });
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .into_iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(id),
                _ => None,
            })
            .unwrap();
        host.bind_list(list, &[(0, 0), (1, 1)]);
        assert!(
            host.eval_script(
                "bind-disposed-list",
                "builtRows.join() === 'first' && cleanedRows === 1"
            )
            .unwrap()
        );
    }

    #[test]
    fn disposing_list_inside_children_getter_during_bind_stops_cleanly() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.with_raw(|raw| {
            // SAFETY: the host owns the live context for this closure.
            let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(raw)) };
            crate::reactive::install_globals(&cx);
        });
        host.eval_source(
            r#"
            import { List } from "nsh";
            globalThis.getterCalls = 0;
            globalThis.built = 0;
            __nsh_reactive.createRoot(dispose => {
                List({
                    each: ["first", "second"],
                    get children() {
                        getterCalls += 1;
                        dispose();
                        return () => {
                            built += 1;
                            return null;
                        };
                    },
                });
            });
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .into_iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(id),
                _ => None,
            })
            .unwrap();
        host.bind_list(list, &[(0, 0), (1, 1)]);
        assert!(
            host.eval_script(
                "bind-disposed-in-children-getter",
                "getterCalls === 1 && built === 0"
            )
            .unwrap()
        );
    }

    #[test]
    fn disposing_list_inside_eager_item_getter_builds_no_cell() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.with_raw(|raw| {
            // SAFETY: the host owns the live context for this closure.
            let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(raw)) };
            crate::reactive::install_globals(&cx);
        });
        host.eval_source(
            r#"
            import { List } from "nsh";
            globalThis.childrenGetterCalls = 0;
            globalThis.built = 0;
            __nsh_reactive.createRoot(dispose => {
                const items = ["a", "b"];
                Object.defineProperty(items, 0, {
                    configurable: true,
                    enumerable: true,
                    get() {
                        dispose();
                        return "a";
                    },
                });
                List({
                    each: items,
                    get children() {
                        childrenGetterCalls += 1;
                        return () => {
                            built += 1;
                            return null;
                        };
                    },
                });
            });
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .into_iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(id),
                _ => None,
            })
            .unwrap();
        host.bind_list(list, &[(0, 0), (1, 1)]);
        let mut after_ops = Vec::new();
        after_ops.extend(host.take_ops().ops);
        assert!(
            !after_ops.iter().any(|op| matches!(
                op,
                Op::Create {
                    tag: nsh_core::Tag::Cell,
                    ..
                }
            )),
            "eager item disposal must not create a Cell op: {after_ops:?}"
        );
        assert!(
            host.eval_script(
                "bind-disposed-in-item-getter",
                "childrenGetterCalls === 0 && built === 0"
            )
            .unwrap()
        );
    }

    #[test]
    fn recycled_separator_getter_disposing_list_does_not_run_factory_under_dead_owner() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.with_raw(|raw| {
            // SAFETY: the host owns the live context for this closure.
            let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(raw)) };
            crate::reactive::install_globals(&cx);
        });
        host.eval_source(
            r#"
            import { List } from "nsh";
            globalThis.sepFactoryRuns = 0;
            globalThis.sepGets = 0;
            let disposeNow = false;
            __nsh_reactive.createRoot(dispose => {
                List({
                    each: ["first", "second"],
                    get separator() {
                        sepGets += 1;
                        if (disposeNow) dispose();
                        return () => {
                            sepFactoryRuns += 1;
                            return null;
                        };
                    },
                    children: () => null,
                });
            });
            globalThis.armDispose = () => { disposeNow = true; };
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .into_iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(id),
                _ => None,
            })
            .unwrap();
        // Bind slot 0 to the last row (index 1): separator is not shown yet,
        // so holder stays empty.
        host.bind_list(list, &[(0, 1)]);
        assert!(
            host.eval_script("recycled-sep-before", "sepFactoryRuns === 0")
                .unwrap()
        );
        // Arm disposal in the separator getter, then recycle slot 0 to a
        // non-last row (index 0): the getter disposes the list and its cell
        // owner, so the separator factory must not run.
        assert!(
            host.eval_script("arm-sep-dispose", "armDispose(); true")
                .unwrap()
        );
        host.bind_list(list, &[(0, 0)]);
        assert!(
            host.eval_script("recycled-sep-after", "sepFactoryRuns === 0")
                .unwrap()
        );
    }

    #[test]
    fn separator_disposal_skips_deferred_content_factory_and_inverted_getter() {
        // Case A: first separator getter read disposes a newly created cell ->
        // deferred row content function must not run.
        {
            let host = Host::with_options(HostOptions::default()).unwrap();
            host.with_raw(|raw| {
                // SAFETY: the host owns the live context for this closure.
                let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(raw)) };
                crate::reactive::install_globals(&cx);
            });
            host.eval_source(
                r#"
                import { List } from "nsh";
                globalThis.deferredContentRuns = 0;
                __nsh_reactive.createRoot(dispose => {
                    List({
                        each: ["first", "second"],
                        get separator() {
                            dispose();
                            return () => null;
                        },
                        children: () => () => {
                            deferredContentRuns += 1;
                            return null;
                        },
                    });
                });
                "#,
            )
            .unwrap();
            let mut ops = Vec::new();
            ops.extend(host.take_ops().ops);
            let list = ops
                .into_iter()
                .find_map(|op| match op {
                    Op::Create {
                        id,
                        tag: nsh_core::Tag::List,
                    } => Some(id),
                    _ => None,
                })
                .unwrap();
            host.bind_list(list, &[(0, 0)]);
            assert!(
                host.eval_script("no-deferred-content", "deferredContentRuns === 0")
                    .unwrap()
            );
        }

        // Case B: second separator read (inside with_owner) disposes -> factory
        // and inverted getter must not run.
        {
            let host = Host::with_options(HostOptions::default()).unwrap();
            host.with_raw(|raw| {
                // SAFETY: the host owns the live context for this closure.
                let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(raw)) };
                crate::reactive::install_globals(&cx);
            });
            host.eval_source(
                r#"
                import { List } from "nsh";
                globalThis.secondReadFactoryRuns = 0;
                globalThis.invertedReads = 0;
                let sepReads = 0;
                __nsh_reactive.createRoot(dispose => {
                    List({
                        each: ["first", "second"],
                        get inverted() {
                            invertedReads += 1;
                            return false;
                        },
                        get separator() {
                            sepReads += 1;
                            if (sepReads === 2) dispose();
                            return () => {
                                secondReadFactoryRuns += 1;
                                return null;
                            };
                        },
                        children: () => null,
                    });
                });
                "#,
            )
            .unwrap();
            let mut ops = Vec::new();
            ops.extend(host.take_ops().ops);
            let list = ops
                .into_iter()
                .find_map(|op| match op {
                    Op::Create {
                        id,
                        tag: nsh_core::Tag::List,
                    } => Some(id),
                    _ => None,
                })
                .unwrap();
            assert!(
                host.eval_script("reset-inverted-b", "invertedReads = 0; true")
                    .unwrap()
            );
            host.bind_list(list, &[(0, 0)]);
            assert!(
                host.eval_script(
                    "second-read-dispose",
                    "secondReadFactoryRuns === 0 && invertedReads === 0"
                )
                .unwrap()
            );
        }

        // Case C: separator factory itself disposes -> inverted getter must not run.
        {
            let host = Host::with_options(HostOptions::default()).unwrap();
            host.with_raw(|raw| {
                // SAFETY: the host owns the live context for this closure.
                let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(raw)) };
                crate::reactive::install_globals(&cx);
            });
            host.eval_source(
                r#"
                import { List } from "nsh";
                globalThis.factoryInvertedReads = 0;
                __nsh_reactive.createRoot(dispose => {
                    List({
                        each: ["first", "second"],
                        get inverted() {
                            factoryInvertedReads += 1;
                            return false;
                        },
                        separator: () => {
                            dispose();
                            return null;
                        },
                        children: () => null,
                    });
                });
                "#,
            )
            .unwrap();
            let mut ops = Vec::new();
            ops.extend(host.take_ops().ops);
            let list = ops
                .into_iter()
                .find_map(|op| match op {
                    Op::Create {
                        id,
                        tag: nsh_core::Tag::List,
                    } => Some(id),
                    _ => None,
                })
                .unwrap();
            assert!(
                host.eval_script("reset-inverted-c", "factoryInvertedReads = 0; true")
                    .unwrap()
            );
            host.bind_list(list, &[(0, 0)]);
            assert!(
                host.eval_script("factory-dispose", "factoryInvertedReads === 0")
                    .unwrap()
            );
        }
    }

    #[test]
    fn throwing_separator_has_trap_after_disposal_reports_error() {
        let mut host = Host::with_options(HostOptions::default()).unwrap();
        let errors = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let captured = errors.clone();
        host.set_error_handler(Box::new(move |err| {
            captured.borrow_mut().push(err.message.clone());
        }));
        host.with_raw(|raw| {
            // SAFETY: the host owns the live context for this closure.
            let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(raw)) };
            crate::reactive::install_globals(&cx);
        });
        host.eval_source(
            r#"
            import { List } from "nsh";
            globalThis.reported = 0;
            __nsh_reactive.createRoot(dispose => {
                const raw = {
                    each: ["first"],
                    children: () => null,
                };
                let trapOnSeparator = false;
                const props = new Proxy(raw, {
                    has(target, prop) {
                        if (prop === "separator" && trapOnSeparator) {
                            dispose();
                            throw new Error("separator has failed");
                        }
                        return prop in target;
                    },
                });
                List(props);
                trapOnSeparator = true;
            });
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .into_iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(id),
                _ => None,
            })
            .unwrap();
        host.bind_list(list, &[(0, 0)]);
        let recorded = errors.borrow();
        assert!(
            recorded.iter().any(|m| m.contains("separator has failed")),
            "throwing has trap must report error: {recorded:?}"
        );
    }

    /// Binds the core asked for before the data shrank: a new cell past the
    /// end is not made (its row would read `undefined`), a recycled one keeps
    /// its last item, and the slot binds normally once the data grows again.
    #[test]
    fn binds_past_the_end_after_the_data_shrank_make_no_cell() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            r#"
            import { List, mount, signal } from "nsh";
            import { text } from "nsh:rt";
            const all = Array.from({ length: 6 }, (_, i) => ({ id: `r${i}` }));
            const items = signal(all);
            const state = globalThis.shrink = { all, items, made: 0, undef: 0 };
            mount(() => List({
                get each() { return items(); },
                keyExtractor: item => item.id,
                children: item => {
                    state.made++;
                    return text(() => {
                        const it = item();
                        if (it === undefined) { state.undef++; return ""; }
                        return it.id;
                    });
                },
            }));
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        let check = |source| assert!(host.eval_script("shrink", source).unwrap(), "{source}");
        host.bind_list(list, &[(0, 0), (1, 1)]);
        check("shrink.made === 2");
        // Shrunk, then the core's pending binds arrive: slots 2..4 are new.
        check("shrink.items.set(shrink.all.slice(0, 2)); true");
        host.bind_list(list, &[(1, 1), (2, 2), (3, 3), (4, 4)]);
        check("shrink.made === 2 && shrink.undef === 0");
        // Cleared: a recycled cell past the end keeps its last item.
        check("shrink.items.set([]); true");
        host.bind_list(list, &[(0, 3), (1, 4)]);
        check("shrink.made === 2 && shrink.undef === 0");
        // Grown again: the skipped slots get cells and existing ones rebind.
        check("shrink.items.set(shrink.all); true");
        host.bind_list(list, &[(0, 0), (1, 1), (2, 2), (3, 3), (4, 4), (5, 5)]);
        check("shrink.made === 6 && shrink.undef === 0");
        // Scrolled: cells are reused for other rows, none made.
        host.bind_list(list, &[(0, 5), (1, 4)]);
        check("shrink.made === 6 && shrink.undef === 0");
    }

    /// A list's slots are its own: it makes each once and never passes
    /// them to its scroll view (as compiled JSX passes them: getters that
    /// make the slot's elements each time they are read).
    #[test]
    fn a_lists_slots_stay_with_the_list() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            "import { mount } from \"nsh\";\n\
             import { text } from \"nsh:rt\";\n\
             import { List } from \"nsh\";\n\
             mount(() => List({\n\
               each: [1, 2],\n\
               children: (n) => text(`Row ${n()}`),\n\
               get header() { return text(\"Head\"); },\n\
               get footer() { return text(\"Foot\"); },\n\
               get empty() { return text(\"None\"); },\n\
               get separator() { return () => text(\"-\"); },\n\
             }));",
        )
        .unwrap();
        for name in ["header", "footer", "empty", "separator"] {
            assert!(
                !host.warned(&format!("unsupported prop `{name}`")),
                "`{name}` went to the scroll view"
            );
        }
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let made = |wanted: &str| {
            ops.iter()
                .filter(
                    |op| matches!(op, nsh_core::Op::CreateText { text, .. } if &**text == wanted),
                )
                .count()
        };
        assert_eq!((made("Head"), made("Foot")), (1, 1));
    }

    /// Rows rebuilt as new objects with the same keys are the same rows:
    /// appending one splices only the new row in.
    #[test]
    fn keyed_rows_rebuilt_with_the_same_keys_splice_only_the_new_row() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            r#"
            import { List, mount, signal } from "nsh";
            import { text } from "nsh:rt";
            const items = signal(["a", "b", "c"].map(id => ({ id })));
            globalThis.keyed = { items };
            mount(() => List({
                get each() { return items(); },
                keyExtractor: item => item.id,
                children: item => text(item().id),
            }));
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        ops.clear();
        assert!(
            host.eval_script(
                "keyed-append",
                "keyed.items.set([...keyed.items().map(i => ({...i})), {id: 'd'}]); true",
            )
            .unwrap()
        );
        ops.extend(host.take_ops().ops);
        let diffs = diffs(&ops);
        assert_eq!(diffs.len(), 1, "{diffs:?}");
        assert_eq!(diffs[0].as_splice(), Some((3, 0, 1)), "{diffs:?}");
    }

    /// A window of rows that slides (the first dropped, one appended, rows
    /// rebuilt with the same keys) keeps every row it still shows, not one
    /// change over every row.
    #[test]
    fn a_sliding_window_of_keyed_rows_keeps_the_rows_it_shows() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            r#"
            import { List, mount, signal } from "nsh";
            import { text } from "nsh:rt";
            const items = signal(Array.from({ length: 240 }, (_, i) => ({ id: `r${i}` })));
            globalThis.window = { items, next: 240 };
            mount(() => List({
                get each() { return items(); },
                keyExtractor: item => item.id,
                children: item => text(item().id),
            }));
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        ops.clear();
        assert!(
            host.eval_script(
                "keyed-slide",
                "window.items.set([...window.items().slice(1).map(i => ({...i})), {id: `r${window.next++}`}]); true",
            )
            .unwrap()
        );
        ops.extend(host.take_ops().ops);
        let diffs = diffs(&ops);
        assert_eq!(diffs.len(), 1, "{diffs:?}");
        assert_eq!(
            diffs[0].runs(),
            [
                DiffRun::Kept { from: 1, len: 239 },
                DiffRun::Inserted { len: 1 }
            ],
        );
    }

    /// Keys that are new objects each time are never `===`: such rows are
    /// all new, however the engine reuses the memory of the keys it has
    /// read.
    #[test]
    fn keys_made_anew_as_objects_never_match() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            r#"
            import { List, mount, signal } from "nsh";
            import { text } from "nsh:rt";
            const items = signal(Array.from({ length: 240 }, (_, i) => ({ id: `r${i}` })));
            globalThis.window = { items, next: 240 };
            mount(() => List({
                get each() { return items(); },
                keyExtractor: item => ({ id: item.id }),
                children: item => text(item().id),
            }));
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        ops.clear();
        assert!(
            host.eval_script(
                "object-keys-slide",
                "window.items.set([...window.items().slice(1), {id: `r${window.next++}`}]); true",
            )
            .unwrap()
        );
        ops.extend(host.take_ops().ops);
        let diffs = diffs(&ops);
        assert_eq!(diffs.len(), 1, "{diffs:?}");
        assert_eq!(diffs[0].as_splice(), Some((0, 240, 240)), "{diffs:?}");
    }

    /// A keyed row moved up is one move: the rows it passed stay, and the
    /// cells that show rows follow them to their new indices.
    #[test]
    fn a_keyed_row_moved_up_is_a_move() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            r#"
            import { List, mount, signal } from "nsh";
            import { text } from "nsh:rt";
            const items = signal(Array.from({ length: 12 }, (_, i) => ({ id: `r${i}` })));
            globalThis.moving = { items };
            mount(() => List({
                get each() { return items(); },
                keyExtractor: item => item.id,
                children: item => text(item().id),
            }));
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        ops.clear();
        assert!(
            host.eval_script(
                "keyed-move",
                "const rows = moving.items().map(i => ({...i})); \
                 rows.splice(2, 0, ...rows.splice(10, 1)); moving.items.set(rows); true",
            )
            .unwrap()
        );
        ops.extend(host.take_ops().ops);
        let diffs = diffs(&ops);
        assert_eq!(diffs.len(), 1, "{diffs:?}");
        assert_eq!(
            diffs[0].runs(),
            [
                DiffRun::Kept { from: 0, len: 2 },
                DiffRun::Moved { from: 10, len: 1 },
                DiffRun::Kept { from: 2, len: 8 },
                DiffRun::Kept { from: 11, len: 1 },
            ],
        );
    }

    #[test]
    fn list_reads_each_once_through_its_items_memo() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            r#"
            import { List, mount, signal } from "nsh";
            import { text } from "nsh:rt";
            const data = signal([{ id: "a" }, { id: "b" }, { id: "c" }]);
            const state = globalThis.memoCheck = { reads: 0, reports: [], data };
            mount(() => List({
                get each() { state.reads++; return data(); },
                keyExtractor: item => item.id,
                empty: () => text("empty"),
                separator: () => text("-"),
                onViewableItemsChange: info => state.reports.push(info),
                children: item => text(item().id),
            }));
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        let check = |source| assert!(host.eval_script("memo-each", source).unwrap(), "{source}");
        check("memoCheck.reads === 1");
        host.bind_list(list, &[(0, 0), (1, 1), (2, 2)]);
        host.bind_list(list, &[(0, 2), (1, 1), (2, 0)]);
        check("memoCheck.reads === 1");
        for (first, last) in [(0, 1), (1, 2)] {
            host.dispatch_event(
                list,
                nsh_core::EventKind::ViewableItemsChange,
                &nsh_core::EventPayload::Map(vec![
                    ("first", nsh_core::PayloadValue::Number(first as f64)),
                    ("last", nsh_core::PayloadValue::Number(last as f64)),
                ]),
            );
        }
        check("memoCheck.reads === 1");
        check(
            "memoCheck.reports.length === 2 && memoCheck.reports[1].viewableItems.map(t => t.key).join(',') === 'b,c'",
        );
        check("memoCheck.data.set([{ id: 'x' }, { id: 'y' }]); memoCheck.reads === 2");
        host.bind_list(list, &[(0, 0), (1, 1)]);
        host.dispatch_event(
            list,
            nsh_core::EventKind::ViewableItemsChange,
            &nsh_core::EventPayload::Map(vec![
                ("first", nsh_core::PayloadValue::Number(0.0)),
                ("last", nsh_core::PayloadValue::Number(1.0)),
            ]),
        );
        check("memoCheck.reads === 2");
        check("memoCheck.reports[2].viewableItems.map(t => t.key).join(',') === 'x,y'");
        check("memoCheck.data.set([]); memoCheck.reads === 3");
    }

    #[derive(Clone, JsObject)]
    pub(crate) struct CapturedLine {
        offset: usize,
        text: String,
    }

    #[class]
    struct CapturedFile {
        reads: Arc<AtomicUsize>,
    }

    #[class]
    impl CapturedFile {
        pub(crate) fn new() -> Self {
            Self {
                reads: Arc::new(AtomicUsize::new(0)),
            }
        }

        pub(crate) fn snapshot(&self, revision: String) -> Instance<CapturedRows> {
            Instance::new(CapturedRows {
                reads: self.reads.clone(),
                revision,
            })
        }

        #[getter]
        pub(crate) fn reads(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }
    }

    #[class(interface)]
    struct CapturedRows {
        reads: Arc<AtomicUsize>,
        revision: String,
    }

    #[class]
    impl CapturedRows {
        #[getter]
        pub(crate) fn length(&self) -> usize {
            1_000_000
        }

        pub(crate) fn at(&self, index: usize) -> Result<CapturedLine, String> {
            if !matches!(index, 0 | 999_999) {
                return Err(format!("unrequested file row {index}"));
            }
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(CapturedLine {
                offset: index,
                text: format!("{}:{index}", self.revision),
            })
        }
    }

    #[test]
    fn immutable_native_file_rows_read_only_bound_cells_when_replaced() {
        let mut registry = Registry::ui_set("test/captured-file");
        registry.class::<CapturedFile>().class::<CapturedRows>();
        let host = Host::with_options(HostOptions {
            ui_sets: vec![registry],
            ..Default::default()
        })
        .unwrap();
        host.eval_source(
            r#"
            import { List, mount, signal } from "nsh";
            import { text } from "nsh:rt";
            import { CapturedFile } from "test/captured-file";
            const file = new CapturedFile();
            const before = file.snapshot("before");
            const after = file.snapshot("after");
            const rows = signal(before);
            const tick = signal(0);
            globalThis.readCount = () => file.reads;
            // Invalidate an independent dependency while returning the exact same snapshot
            // so items_run actually re-executes and hits the identity short-circuit.
            globalThis.sameCapture = () => tick.set(tick() + 1);
            globalThis.replaceCapture = () => rows.set(after);
            mount(() => List({
                get each() { tick(); return rows(); },
                keyExtractor: row => String(row.offset),
                children: row => () => text(row().text),
            }));
        "#,
        )
        .unwrap();
        let assert_reads = |expected: usize, msg: &str| {
            assert!(
                host.eval_script("reads", &format!("readCount() === {expected}"))
                    .unwrap(),
                "{msg}"
            );
        };
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::SetProp {
                prop: Prop::Count(1_000_000),
                ..
            }
        )));
        assert_reads(0, "opening a capture must not read its lines");
        host.bind_list(list, &[(0, 0), (1, 999_999)]);
        assert_reads(2, "only the two bound cells should be read");
        assert!(
            host.eval_script("same-capture", "sameCapture(); true")
                .unwrap()
        );
        assert_reads(2, "same-identity snapshot must not re-read rows");
        ops.clear();
        ops.extend(host.take_ops().ops);
        ops.clear();
        assert!(
            host.eval_script("replace-capture", "replaceCapture(); true")
                .unwrap()
        );
        assert_reads(4, "replacement must not compare every row key");
        ops.extend(host.take_ops().ops);
        let mut texts: Vec<_> = ops
            .iter()
            .filter_map(|op| match op {
                Op::CreateText { text, .. } | Op::SetText { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        texts.sort_unstable();
        assert_eq!(texts, ["after:0", "after:999999"]);
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::SetProp {
                prop: Prop::ListDiff(diff),
                ..
            } if diff.as_splice() == Some((0, 1_000_000, 1_000_000))
        )));
    }

    #[test]
    fn indexed_prepend_preserves_the_bound_item() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            r#"
            import { List, mount, signal } from "nsh";
            import { text } from "nsh:rt";
            const first = { length: 3, at(i) { return ["B", "C", "D"][i]; } };
            const rows = signal(first);
            const tupleDep = signal(0);
            globalThis.eachReads = 0;
            globalThis.bumpTupleDep = () => tupleDep.set(tupleDep() + 1);
            globalThis.prepend = () => rows.set({
                length: 4,
                at(i) { return ["A", "B", "C", "D"][i]; },
                spliceFrom(old) {
                    if (old === first) {
                        return new Proxy([0, 0, 1], {
                            get(target, prop, receiver) {
                                tupleDep();
                                return Reflect.get(target, prop, receiver);
                            },
                        });
                    }
                }
            });
            mount(() => List({
                get each() { eachReads++; return rows(); },
                children: row => () => text(row()),
            }));
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        host.bind_list(list, &[(0, 1)]);
        ops.clear();
        ops.extend(host.take_ops().ops);
        assert!(ops.iter().any(|op| matches!(op,
            Op::CreateText { text, .. } if text == "C"
        )));
        ops.clear();
        assert!(host.eval_script("prepend", "prepend(); true").unwrap());
        ops.extend(host.take_ops().ops);
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::SetProp {
                prop: Prop::ListDiff(diff),
                ..
            } if diff.as_splice() == Some((0, 0, 1))
        )));
        assert!(!ops.iter().any(|op| matches!(op, Op::SetText { .. })));
        assert!(
            host.eval_script(
                "tuple-getters-untracked",
                "const before = eachReads; bumpTupleDep(); eachReads === before"
            )
            .unwrap()
        );
    }

    #[test]
    fn indexed_noop_splice_refreshes_bound_cells_without_structural_splice() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            r#"
            import { List, mount, signal } from "nsh";
            import { text } from "nsh:rt";
            const first = { length: 2, at(i) { return ["before-0", "before-1"][i]; } };
            const rows = signal(first);
            globalThis.refreshInPlace = () => rows.set({
                length: 2,
                at(i) { return ["after-0", "after-1"][i]; },
                spliceFrom(old) { if (old === first) return [0, 0, 0]; }
            });
            mount(() => List({
                get each() { return rows(); },
                children: row => () => text(row()),
            }));
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        host.bind_list(list, &[(0, 1)]);
        ops.clear();
        ops.extend(host.take_ops().ops);
        ops.clear();
        assert!(
            host.eval_script("refresh", "refreshInPlace(); true")
                .unwrap()
        );
        ops.extend(host.take_ops().ops);
        assert!(
            ops.iter().any(|op| matches!(op,
                Op::CreateText { text, .. } | Op::SetText { text, .. }
                    if &**text == "after-1"
            )),
            "{ops:?}"
        );
        assert!(
            !ops.iter().any(|op| matches!(
                op,
                Op::SetProp {
                    prop: Prop::ListDiff(_) | Prop::Splice(..),
                    ..
                }
            )),
            "{ops:?}"
        );
    }

    #[test]
    fn retained_keyed_cells_refresh_without_structural_splices() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            r#"
            import { List, mount, signal } from "nsh";
            import { text } from "nsh:rt";
            const items = signal([{ id: "a", label: "before" }]);
            globalThis.updateRow = () => items.set([{ id: "a", label: "after" }]);
            mount(() => List({
                get each() { return items(); },
                keyExtractor: item => item.id,
                children: item => () => text(item().label),
            }));
        "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        host.bind_list(list, &[(0, 0)]);
        ops.clear();
        ops.extend(host.take_ops().ops);
        ops.clear();
        assert!(host.eval_script("update-row", "updateRow(); true").unwrap());
        ops.extend(host.take_ops().ops);
        assert!(
            ops.iter().any(|op| matches!(op,
                Op::CreateText { text, .. } | Op::SetText { text, .. }
                    if &**text == "after"
            )),
            "{ops:?}"
        );
        assert!(
            !ops.iter().any(|op| matches!(
                op,
                Op::SetProp {
                    prop: Prop::ListDiff(_) | Prop::Splice(..),
                    ..
                }
            )),
            "{ops:?}"
        );
    }

    #[test]
    fn readonly_list_source_validates_shape_and_splice_results() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            r#"
            import { List, mount, signal } from "nsh";
            const errors = [];
            globalThis.validationErrors = errors;
            const expectThrows = (label, fn, name) => {
                try {
                    fn();
                    errors.push(label + ": did not throw " + name);
                } catch (e) {
                    if (e.name !== name) errors.push(label + ": " + name + " != " + e.name);
                }
            };
            expectThrows("missing-at", () => List({ each: { length: 1 }, children: () => null }), "TypeError");
            expectThrows("neg-len", () => List({ each: { length: -1, at: () => 0 }, children: () => null }), "RangeError");
            expectThrows("frac-len", () => List({ each: { length: 1.5, at: () => 0 }, children: () => null }), "RangeError");
            expectThrows("nan-len", () => List({ each: { length: NaN, at: () => 0 }, children: () => null }), "RangeError");
            expectThrows("inf-len", () => List({ each: { length: Infinity, at: () => 0 }, children: () => null }), "RangeError");
            expectThrows("over-cap", () => List({ each: { length: 4194305, at: () => 0 }, children: () => null }), "RangeError");
            expectThrows("str-len", () => List({ each: { length: "1", at: () => 0 }, children: () => null }), "RangeError");
            // Non-function spliceFrom is rejected on initial mount and after an empty source too.
            expectThrows("bad-splice-mount", () => List({ each: { length: 2, at: i => i, spliceFrom: 123 }, children: () => null }), "TypeError");
            List({ each: { length: 4194304, at: i => i }, children: () => null });

            const emptyFirst = signal({ length: 0, at: i => i });
            mount(() => List({ get each() { return emptyFirst(); }, children: () => null }));
            expectThrows("bad-splice-after-empty", () => emptyFirst.set({ length: 1, at: i => i, spliceFrom: 123 }), "TypeError");

            const badSplice = signal({ length: 2, at: i => i });
            mount(() => List({ get each() { return badSplice(); }, children: () => null }));
            expectThrows("bad-splice-fn", () => badSplice.set({ length: 2, at: i => i, spliceFrom: 123 }), "TypeError");
            expectThrows("short-tuple", () => badSplice.set({ length: 2, at: i => i, spliceFrom: () => [0, 1] }), "RangeError");
            expectThrows("oob-remove", () => badSplice.set({ length: 2, at: i => i, spliceFrom: () => [2, 1, 1] }), "RangeError");
            expectThrows("len-mismatch", () => badSplice.set({ length: 3, at: i => i, spliceFrom: () => [0, 0, 2] }), "RangeError");
            expectThrows("neg-at", () => badSplice.set({ length: 2, at: i => i, spliceFrom: () => [-1, 0, 0] }), "RangeError");
            // Proxy-wrapped valid tuple is accepted; throwing getter & revoked proxy propagate their own errors.
            badSplice.set({ length: 3, at: i => i, spliceFrom: () => new Proxy([0, 0, 1], {}) });
            expectThrows("proxy-getter-err", () => badSplice.set({
                length: 3,
                at: i => i,
                spliceFrom: () => new Proxy([0, 0, 0], {
                    get(t, p, r) {
                        if (p === "1") throw new SyntaxError("proxy boom");
                        return Reflect.get(t, p, r);
                    },
                }),
            }), "SyntaxError");
            const revocable = Proxy.revocable([0, 0, 0], {});
            revocable.revoke();
            expectThrows("revoked-proxy", () => badSplice.set({
                length: 3,
                at: i => i,
                spliceFrom: () => revocable.proxy,
            }), "TypeError");
            // Proxy tuple with non-number length ("3") must NOT coerce via ToLength.
            expectThrows("proxy-str-len", () => badSplice.set({
                length: 3,
                at: i => i,
                spliceFrom: () => new Proxy([0, 0, 0], {
                    get(t, p, r) { return p === "length" ? "3" : Reflect.get(t, p, r); },
                }),
            }), "RangeError");
            // Transparent array proxy uses array semantics (does not call .at).
            let atCalled = false;
            const arrProxy = new Proxy(["x", "y"], {
                get(t, p, r) {
                    if (p === "at") atCalled = true;
                    return Reflect.get(t, p, r);
                },
            });
            List({ each: arrProxy, children: () => null });
            if (atCalled) errors.push("arr-proxy-called-at");

            // Overriding Array.isArray must not bypass snapshot validation or length cap.
            const origIsArray = Array.isArray;
            try {
                Array.isArray = () => true;
                expectThrows("spoof-no-at", () => List({ each: { length: 1 }, children: () => null }), "TypeError");
                expectThrows("spoof-over-cap", () => List({ each: { length: 5000000, at: i => i }, children: () => null }), "RangeError");
            } finally {
                Array.isArray = origIsArray;
            }

            // Throwing indexed getters on array proxies must propagate during replacement diffing
            // (both prefix/suffix scan and middle keyed diff).
            const proxyList = signal(["a", "b", "c"]);
            mount(() => List({
                get each() { return proxyList(); },
                keyExtractor: item => item,
                children: () => null,
            }));
            expectThrows("proxy-diff-prefix", () => proxyList.set(new Proxy(["a", "b", "c"], {
                get(t, p, r) {
                    if (p === "0") throw new SyntaxError("prefix-getter-boom");
                    return Reflect.get(t, p, r);
                },
            })), "SyntaxError");
            // Outer ends differ ("x" !== "a", "z" !== "c") so prefix/suffix stop at 0 and
            // index 2 throws inside the middle keyed diff after earlier keys were collected.
            expectThrows("proxy-diff-middle", () => proxyList.set(new Proxy(["x", "b", "y", "z"], {
                get(t, p, r) {
                    if (p === "2") throw new SyntaxError("middle-getter-boom");
                    return Reflect.get(t, p, r);
                },
            })), "SyntaxError");
            // Proxied array length must stay an integer in 0..=u32::MAX (rejecting > u32::MAX or strings).
            expectThrows("proxy-arr-over-u32", () => List({
                each: new Proxy([], { get(t, p, r) { return p === "length" ? 4294967296 : Reflect.get(t, p, r); } }),
                children: () => null,
            }), "RangeError");
            expectThrows("proxy-arr-str-len", () => List({
                each: new Proxy([], { get(t, p, r) { return p === "length" ? "2" : Reflect.get(t, p, r); } }),
                children: () => null,
            }), "RangeError");
            "#,
        )
        .unwrap();
        assert!(
            host.eval_script("check-validation", "validationErrors.length === 0")
                .unwrap(),
            "source validation failed: {:?}",
            host.eval_script(
                "dump-validation",
                "if (validationErrors.length) throw new Error(validationErrors.join('; '))"
            )
        );
    }

    #[test]
    fn readonly_list_source_viewability_and_row_key_read_requested_rows_once() {
        let mut host = Host::with_options(HostOptions::default()).unwrap();
        let errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let recorded = errors.clone();
        host.set_error_handler(Box::new(move |err| {
            recorded.lock().unwrap().push(err.message.clone());
        }));
        host.eval_source(
            r#"
            import { List, mount, signal } from "nsh";
            globalThis.atCalls = [];
            globalThis.viewLog = [];
            const failAt = signal(false);
            globalThis.setFailure = v => failAt.set(v);
            const src = {
                length: 100,
                at(i) {
                    atCalls.push(i);
                    if (failAt() && i === 11) throw new Error("boom at 11");
                    return { id: "row-" + i, label: "L" + i };
                },
            };
            mount(() => List({
                each: src,
                keyExtractor: item => item.id,
                onViewableItemsChange: ({ viewableItems, changed }) => {
                    viewLog.push({
                        v: viewableItems.map(t => t.key + ":" + t.isViewable).join(","),
                        c: changed.map(t => t.key + ":" + t.isViewable).join(","),
                    });
                },
                children: () => null,
            }));
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .unwrap();

        // Cross-item selection key lookup uses ReadonlyListSource.at(index).
        assert_eq!(
            host.list_item_key(list, 42),
            ListItemKey::Named("row-42".into())
        );
        assert_eq!(host.list_item_key(list, 100), ListItemKey::Failed);
        assert!(
            host.eval_script("key-read-once", "atCalls.join(',') === '42'")
                .unwrap()
        );

        // Viewability report reads each newly viewable index only once.
        host.dispatch_event(
            list,
            EventKind::ViewableItemsChange,
            &EventPayload::Map(vec![
                ("first", PayloadValue::Number(10.0)),
                ("last", PayloadValue::Number(11.0)),
            ]),
        );
        assert!(
            host.eval_script(
                "viewable-once",
                "atCalls.join(',') === '42,10,11' && viewLog.length === 1 && viewLog[0].v === 'row-10:true,row-11:true' && viewLog[0].c === 'row-10:true,row-11:true'"
            )
            .unwrap()
        );

        // Throwing at() on the 2nd row (index 11 after index 10 succeeded) cleans up
        // partial tokens and must NOT advance the reported range, so retrying the same
        // range after recovery still fires onViewableItemsChange.
        assert!(
            host.eval_script("arm-fail", "setFailure(true); true")
                .unwrap()
        );
        host.dispatch_event(
            list,
            EventKind::ViewableItemsChange,
            &EventPayload::Map(vec![
                ("first", PayloadValue::Number(12.0)),
                ("last", PayloadValue::Number(13.0)),
            ]),
        );
        assert!(
            errors
                .lock()
                .unwrap()
                .iter()
                .any(|m| m.contains("boom at 11")),
            "expected boom at 11 error, got {:?}",
            errors.lock().unwrap()
        );
        assert!(
            host.eval_script("not-delivered", "viewLog.length === 1")
                .unwrap()
        );
        assert!(
            host.eval_script("disarm-fail", "setFailure(false); true")
                .unwrap()
        );
        host.dispatch_event(
            list,
            EventKind::ViewableItemsChange,
            &EventPayload::Map(vec![
                ("first", PayloadValue::Number(12.0)),
                ("last", PayloadValue::Number(13.0)),
            ]),
        );
        assert!(
            host.eval_script(
                "retry-succeeds",
                "viewLog.length === 2 && viewLog[1].v === 'row-12:true,row-13:true' && viewLog[1].c === 'row-12:true,row-13:true,row-10:false,row-11:false'"
            )
            .unwrap()
        );
    }

    #[test]
    fn disposing_list_from_source_getter_during_bind_does_not_panic_or_leak() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.with_raw(|raw| {
            // SAFETY: the host owns the live context for this closure.
            let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(raw)) };
            crate::reactive::install_globals(&cx);
        });
        host.eval_source(
            r#"
            import { List } from "nsh";
            globalThis.disposalLog = [];
            let disposeLen, lenReads = 0;
            __nsh_reactive.createRoot(dispose => {
                disposeLen = dispose;
                List({
                    each: {
                        get length() {
                            lenReads++;
                            // First read is items_run, second is splice_run; 3rd is in_range during bind.
                            if (lenReads === 3) disposeLen();
                            return 2;
                        },
                        at(i) { disposalLog.push("len-at-" + i); return "row-" + i; },
                    },
                    children: () => { disposalLog.push("len-child"); return null; },
                });
            });

            let disposeAt;
            __nsh_reactive.createRoot(dispose => {
                disposeAt = dispose;
                List({
                    each: {
                        length: 2,
                        at(i) {
                            disposalLog.push("at-" + i);
                            disposeAt();
                            return "row-" + i;
                        },
                    },
                    children: () => { disposalLog.push("at-child"); return null; },
                });
            });

            let disposeInit;
            __nsh_reactive.createRoot(dispose => {
                disposeInit = dispose;
                List({
                    each: {
                        get length() {
                            disposeInit();
                            return 2;
                        },
                        at(i) { disposalLog.push("init-at-" + i); return "row-" + i; },
                    },
                    children: () => { disposalLog.push("init-child"); return null; },
                });
            });
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let lists: Vec<_> = ops
            .iter()
            .filter_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(lists.len(), 3);
        assert_eq!(host.list_item_key(lists[2], 0), ListItemKey::NotMine);
        host.bind_list(lists[0], &[(0, 0), (1, 1)]);
        host.bind_list(lists[1], &[(0, 0), (1, 1)]);
        host.bind_list(lists[2], &[(0, 0), (1, 1)]);
        assert!(
            host.eval_script("check-disposal", "disposalLog.join(',') === 'at-0'")
                .unwrap()
        );

        // Proxy `has` traps disposing on "header" or "empty", empty renderer disposing
        // the list, and `splice_run` length getter disposing must not panic, UAF, leak
        // the empty root, or emit a post-disposal count op.
        ops.clear();
        ops.extend(host.take_ops().ops);
        ops.clear();
        host.eval_source(
            r#"
            import { List } from "nsh";
            globalThis.extraDisposal = { emptyCleanups: 0, emptyTicks: 0, headerCalls: 0, emptyCalls: 0 };
            const ping = __nsh_reactive.createSignal(0);
            globalThis.bumpPing = () => ping[1](ping[0]() + 1);

            let disposeHeaderHas;
            __nsh_reactive.createRoot(dispose => {
                disposeHeaderHas = dispose;
                const props = new Proxy(
                    {
                        each: { length: 1, at: () => "x" },
                        header: () => { extraDisposal.headerCalls++; return null; },
                        children: () => null,
                    },
                    {
                        has(target, key) {
                            if (key === "header") disposeHeaderHas();
                            return Reflect.has(target, key);
                        },
                    },
                );
                List(props);
            });

            let disposeEmptyHas;
            __nsh_reactive.createRoot(dispose => {
                disposeEmptyHas = dispose;
                const props = new Proxy(
                    {
                        each: { length: 0, at: () => "x" },
                        empty: () => { extraDisposal.emptyCalls++; return null; },
                        children: () => null,
                    },
                    {
                        has(target, key) {
                            if (key === "empty") disposeEmptyHas();
                            return Reflect.has(target, key);
                        },
                    },
                );
                List(props);
            });

            let disposeEmptyRender;
            __nsh_reactive.createRoot(dispose => {
                disposeEmptyRender = dispose;
                List({
                    each: { length: 0, at: () => "x" },
                    empty: () => {
                        __nsh_reactive.onCleanup(() => { extraDisposal.emptyCleanups++; });
                        __nsh_reactive.createEffect(() => { ping[0](); extraDisposal.emptyTicks++; });
                        disposeEmptyRender();
                        return null;
                    },
                    children: () => null,
                });
            });

            let disposeSplice, spliceReads = 0;
            __nsh_reactive.createRoot(dispose => {
                disposeSplice = dispose;
                List({
                    each: {
                        get length() {
                            spliceReads++;
                            // 1st read is items_run, 2nd is splice_run.
                            if (spliceReads === 2) disposeSplice();
                            return 7;
                        },
                        at: () => "x",
                    },
                    children: () => null,
                });
            });
            "#,
        )
        .unwrap();
        ops.extend(host.take_ops().ops);
        let splice_list = ops
            .iter()
            .filter_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .next_back()
            .unwrap();
        assert!(!ops.iter().any(|op| matches!(
            op,
            Op::SetProp { id, prop: Prop::Count(_) } if *id == splice_list
        )));
        assert!(
            host.eval_script(
                "check-extra-disposal",
                "const ticksBefore = extraDisposal.emptyTicks; bumpPing(); extraDisposal.headerCalls === 0 && extraDisposal.emptyCalls === 0 && extraDisposal.emptyCleanups === 1 && extraDisposal.emptyTicks === ticksBefore"
            )
            .unwrap()
        );

        // 1) An inherited Array.prototype[0] setter must not run when recording empty state.
        // 2) Removing an already-visible empty cell after the non-empty snapshot's length getter
        //    disposed the list must not dispose a newly created root that reused the owner slot.
        host.eval_source(
            r#"
            import { List, signal } from "nsh";
            globalThis.emptyRemovalCheck = { protoSetterCalls: 0, reusedDisposed: 0, reusedTicks: 0 };
            const pulse = __nsh_reactive.createSignal(0);
            globalThis.bumpPulse = () => pulse[1](pulse[0]() + 1);

            const protoSrc = signal({ length: 1, at: () => "x" });
            let disposeProtoList;
            __nsh_reactive.createRoot(dispose => {
                disposeProtoList = dispose;
                List({ get each() { return protoSrc(); }, empty: () => null, children: () => null });
            });
            Object.defineProperty(Array.prototype, "0", {
                configurable: true,
                set() { emptyRemovalCheck.protoSetterCalls++; disposeProtoList(); },
            });
            try {
                protoSrc.set({ length: 0, at: () => "x" });
                disposeProtoList();
            } finally {
                delete Array.prototype[0];
            }

            const src = signal({ length: 0, at: () => "x" });
            let disposeVisibleEmpty;
            __nsh_reactive.createRoot(dispose => {
                disposeVisibleEmpty = dispose;
                List({
                    get each() { return src(); },
                    empty: () => null,
                    children: () => null,
                });
            });
            globalThis.nonEmptyReads = 0;
            let disposeReused;
            src.set({
                get length() {
                    nonEmptyReads++;
                    // 1: items_run, 2: splice_run, 3: empty_run (removing visible empty cell).
                    if (nonEmptyReads === 3) {
                        disposeVisibleEmpty();
                        __nsh_reactive.createRoot(dispose => {
                            disposeReused = dispose;
                            __nsh_reactive.onCleanup(() => { emptyRemovalCheck.reusedDisposed++; });
                            __nsh_reactive.createEffect(() => { pulse[0](); emptyRemovalCheck.reusedTicks++; });
                        });
                    }
                    return 2;
                },
                at: i => "row-" + i,
            });
            globalThis.cleanupReused = () => disposeReused?.();
            "#,
        )
        .unwrap();
        assert!(
            host.eval_script(
                "check-empty-removal-disposal",
                "const before = emptyRemovalCheck.reusedTicks; bumpPulse(); const ok = nonEmptyReads === 3 && emptyRemovalCheck.protoSetterCalls === 0 && emptyRemovalCheck.reusedDisposed === 0 && emptyRemovalCheck.reusedTicks === before + 1; cleanupReused(); ok"
            )
            .unwrap()
        );
    }

    #[test]
    fn throwing_viewability_handler_getter_does_not_consume_range() {
        let mut host = Host::with_options(HostOptions::default()).unwrap();
        let errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let recorded = errors.clone();
        host.set_error_handler(Box::new(move |err| {
            recorded.lock().unwrap().push(err.message.clone());
        }));
        host.eval_source(
            r#"
            import { List, mount } from "nsh";
            let failHandler = true;
            globalThis.disarmHandler = () => { failHandler = false; };
            globalThis.delivered = [];
            const props = {
                each: { length: 5, at: i => ({ id: "r" + i }) },
                children: () => null,
                get onViewableItemsChange() {
                    if (failHandler) throw new Error("handler getter boom");
                    return ({ viewableItems }) => {
                        delivered.push(viewableItems.map(t => t.key).join(","));
                    };
                },
            };
            mount(() => List(props));
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        let range = EventPayload::Map(vec![
            ("first", PayloadValue::Number(1.0)),
            ("last", PayloadValue::Number(2.0)),
        ]);
        host.dispatch_event(list, EventKind::ViewableItemsChange, &range);
        assert!(
            errors
                .lock()
                .unwrap()
                .iter()
                .any(|m| m.contains("handler getter boom")),
            "{:?}",
            errors.lock().unwrap()
        );
        assert!(
            host.eval_script("not-sent", "delivered.length === 0")
                .unwrap()
        );
        assert!(host.eval_script("disarm", "disarmHandler(); true").unwrap());
        host.dispatch_event(list, EventKind::ViewableItemsChange, &range);
        assert!(
            host.eval_script("retry-sent", "delivered.join('|') === 'r1,r2'")
                .unwrap()
        );
    }

    #[test]
    fn replacing_closed_or_revoked_previous_source_does_not_freeze_list() {
        let mut host = Host::with_options(HostOptions::default()).unwrap();
        let errors: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let sink = errors.clone();
        host.set_error_handler(Box::new(move |err| {
            sink.lock().unwrap().push(err.to_string());
        }));
        host.eval_source(
            r#"
            import { List, Text, signal, mount } from "nsh";
            let closed = false;
            const initial = {
                get length() {
                    if (closed) throw new Error("source closed");
                    return 2;
                },
                at(i) {
                    if (closed) throw new Error("source closed");
                    return i === 0 ? "old0" : "old1";
                },
            };
            const rows = signal(initial);
            globalThis.closeSource = () => { closed = true; };
            globalThis.setRows = next => rows.set(next);
            globalThis.seen = [];
            mount(() => List({
                get each() { return rows(); },
                children: (item, index) => Text({
                    get children() {
                        const v = index() + ":" + item();
                        seen.push(v);
                        return v;
                    },
                }),
            }));
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        host.bind_list(list, &[(0, 0)]);
        ops.clear();
        ops.extend(host.take_ops().ops);
        assert!(
            host.eval_script("bound-initial", "seen[seen.length - 1] === '0:old0'")
                .unwrap()
        );

        // A rejected spliceFrom must not corrupt the cached previous length/kind.
        assert!(
            host.eval_script(
                "rejected-splice",
                r#"(() => {
                    try {
                        setRows({
                            length: 5,
                            at: i => "bad" + i,
                            spliceFrom() { throw new Error("splice boom"); },
                        });
                        return false;
                    } catch (e) {
                        return /splice boom/.test(String(e));
                    }
                })()"#,
            )
            .unwrap()
        );
        ops.clear();
        ops.extend(host.take_ops().ops);

        // Close the previous snapshot (both length and at throw), then replace with arrays.
        assert!(
            host.eval_script("close-and-replace-1", "closeSource(); setRows(['a']); true")
                .unwrap()
        );
        ops.clear();
        ops.extend(host.take_ops().ops);
        assert_eq!(diffs(&ops), vec![ListDiff::splice(2, 0, 2, 1)]);
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::SetProp {
                prop: Prop::Count(1),
                ..
            }
        )));
        assert!(
            host.eval_script("cell-updated-a", "seen[seen.length - 1] === '0:a'")
                .unwrap()
        );

        assert!(
            host.eval_script("replace-2", "setRows(['a', 'b', 'c']); true")
                .unwrap()
        );
        ops.clear();
        ops.extend(host.take_ops().ops);
        assert_eq!(diffs(&ops), vec![ListDiff::splice(1, 1, 0, 2)]);
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::SetProp {
                prop: Prop::Count(3),
                ..
            }
        )));

        // A revoked Proxy source must also transition cleanly without Array.isArray(old)
        // or old.length throwing, including when spliceFrom shifts live cells.
        assert!(
            host.eval_script(
                "install-revoked-proxy",
                r#"(() => {
                    const { proxy, revoke } = Proxy.revocable(
                        { length: 2, at: i => i === 0 ? "p0" : "p1" },
                        {},
                    );
                    globalThis.revokedPrev = proxy;
                    globalThis.revokePrev = revoke;
                    setRows(proxy);
                    return true;
                })()"#,
            )
            .unwrap()
        );
        ops.clear();
        ops.extend(host.take_ops().ops);
        assert_eq!(diffs(&ops), vec![ListDiff::splice(3, 0, 3, 2)]);
        assert!(
            host.eval_script("cell-proxy-0", "seen[seen.length - 1] === '0:p0'")
                .unwrap()
        );

        assert!(
            host.eval_script(
                "revoke-and-prepend",
                r#"(() => {
                    revokePrev();
                    const prevRef = revokedPrev;
                    const items = ["n0", "n1", "p0", "p1"];
                    setRows({
                        length: items.length,
                        at: i => items[i],
                        spliceFrom(prev) { return prev === prevRef ? [0, 0, 2] : undefined; },
                    });
                    return true;
                })()"#,
            )
            .unwrap()
        );
        ops.clear();
        ops.extend(host.take_ops().ops);
        assert_eq!(diffs(&ops), vec![ListDiff::splice(2, 0, 0, 2)]);
        assert!(ops.iter().any(|op| matches!(
            op,
            Op::SetProp {
                prop: Prop::Count(4),
                ..
            }
        )));
        assert!(
            host.eval_script("cell-shifted", "seen[seen.length - 1] === '2:p0'")
                .unwrap()
        );
        assert!(
            errors.lock().unwrap().is_empty(),
            "{:?}",
            errors.lock().unwrap()
        );
    }

    fn diffs(ops: &[Op]) -> Vec<ListDiff> {
        ops.iter()
            .filter_map(|op| match op {
                Op::SetProp {
                    prop: Prop::ListDiff(diff),
                    ..
                } => Some((**diff).clone()),
                _ => None,
            })
            .collect()
    }

    /// Each bound cell's index reaches the core after everything else the
    /// bind queued (the cell's new content), for new and recycled cells,
    /// and again when a cell is bound to the row it already shows.
    #[test]
    fn bind_sends_each_cells_index_after_its_content() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            r#"
            import { List, mount } from "nsh";
            import { element, insert } from "nsh:rt";
            mount(() => List({
                each: ["a", "b", "c", "d"],
                children: item => {
                    const label = element("text");
                    insert(label, () => item());
                    return label;
                },
            }));
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        let is_index = |op: &Op| {
            matches!(
                op,
                Op::SetProp {
                    prop: Prop::CellIndex(_),
                    ..
                }
            )
        };
        let indices = |ops: &[Op]| -> Vec<(nsh_core::NodeId, u32)> {
            ops.iter()
                .filter_map(|op| match op {
                    Op::SetProp {
                        id,
                        prop: Prop::CellIndex(index),
                    } => Some((*id, *index)),
                    _ => None,
                })
                .collect()
        };
        // Everything from the first index on is an index (`take_ops`
        // appends releases after the queue).
        let last = |ops: &[Op]| {
            let first = ops.iter().position(is_index).unwrap();
            ops[first..]
                .iter()
                .all(|op| is_index(op) || matches!(op, Op::Release { .. } | Op::Animation(_)))
        };

        ops.clear();
        host.bind_list(list, &[(0, 0), (1, 2)]);
        ops.extend(host.take_ops().ops);
        let cells: Vec<nsh_core::NodeId> = ops
            .iter()
            .filter_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::Cell,
                } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(cells.len(), 2, "{ops:?}");
        assert_eq!(indices(&ops), [(cells[0], 0), (cells[1], 2)], "{ops:?}");
        assert!(last(&ops), "{ops:?}");

        // Recycled: slot 0 now shows row 3; its text changes first.
        ops.clear();
        host.bind_list(list, &[(0, 3)]);
        ops.extend(host.take_ops().ops);
        assert!(
            ops.iter()
                .any(|op| matches!(op, Op::SetText { text, .. } if text == "d")),
            "{ops:?}"
        );
        assert_eq!(indices(&ops), [(cells[0], 3)], "{ops:?}");
        assert!(last(&ops), "{ops:?}");

        // The same row again: nothing changes, the index is confirmed.
        ops.clear();
        host.bind_list(list, &[(0, 3)]);
        ops.extend(host.take_ops().ops);
        assert_eq!(indices(&ops), [(cells[0], 3)], "{ops:?}");
        assert!(
            !ops.iter().any(|op| matches!(op, Op::SetText { .. })),
            "{ops:?}"
        );
    }

    /// Release microbenchmark for the index `list::bind` sends each bound
    /// cell: the generic prop path it took before against the op it pushes
    /// now, then whole rebinds (`cargo test --release -p nsh-js --lib
    /// bench_list_cell_index -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn bench_list_cell_index() {
        use std::time::{Duration, Instant};

        use rquickjs::qjs;

        const ROWS: u32 = 10_000;
        const CELLS: u32 = 32;
        const ROUNDS: u32 = 2_000;
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(&format!(
            r#"
            import {{ List, mount }} from "nsh";
            import {{ element, insert }} from "nsh:rt";
            mount(() => List({{
                each: Array.from({{ length: {ROWS} }}, (_, i) => i),
                children: item => {{
                    const label = element("text");
                    insert(label, () => String(item()));
                    return label;
                }},
            }}));
            "#
        ))
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        let binds: Vec<(u32, u32)> = (0..CELLS).map(|slot| (slot, slot)).collect();
        ops.clear();
        host.bind_list(list, &binds);
        ops.extend(host.take_ops().ops);
        let cells: Vec<nsh_core::NodeId> = ops
            .iter()
            .filter_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::Cell,
                } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(cells.len(), CELLS as usize);

        // 1. The index alone, both ways, on the same cells.
        let (mut old, mut new) = (Duration::MAX, Duration::MAX);
        host.with_raw(|cx| {
            let nodes: Vec<qjs::JSValue> = cells
                .iter()
                .map(|&id| crate::dom::node_value(cx, id))
                .collect();
            for _ in 0..5 {
                let t = Instant::now();
                for round in 0..ROUNDS {
                    for &node in &nodes {
                        let value = qjs::JS_NewFloat64(f64::from(round));
                        assert!(super::set(cx, node, "cellIndex", value).is_ok());
                    }
                    ops.clear();
                    ops.extend(host.take_ops().ops);
                }
                old = old.min(t.elapsed());
                let t = Instant::now();
                for round in 0..ROUNDS {
                    for &id in &cells {
                        let op = Op::SetProp {
                            id,
                            prop: Prop::CellIndex(round),
                        };
                        assert!(crate::dom::push_op(cx, op).is_ok());
                    }
                    ops.clear();
                    ops.extend(host.take_ops().ops);
                }
                new = new.min(t.elapsed());
            }
            for node in nodes {
                // SAFETY: the references `node_value` gave this test.
                unsafe { qjs::JS_FreeValue(cx, node) };
            }
        });
        let per_cell = |d: Duration| d.as_nanos() as f64 / f64::from(ROUNDS * CELLS);
        println!(
            "cellIndex x{}: set_prop {:.1}ns/cell, direct op {:.1}ns/cell",
            ROUNDS * CELLS,
            per_cell(old),
            per_cell(new)
        );

        // 2. Whole rebinds: every cell to the next window of rows.
        let t = Instant::now();
        for round in 0..ROUNDS {
            let start = (round * CELLS) % (ROWS - CELLS);
            let binds: Vec<(u32, u32)> = (0..CELLS).map(|slot| (slot, start + slot)).collect();
            host.bind_list(list, &binds);
            ops.clear();
            ops.extend(host.take_ops().ops);
        }
        println!(
            "bind_list of {CELLS} cells: {:.2}us/bind",
            t.elapsed().as_secs_f64() * 1e6 / f64::from(ROUNDS)
        );
    }

    #[test]
    fn large_array_sort_skips_full_key_extraction_and_updates_cells() {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_source(
            r#"
            import { List, Text, mount, signal } from "nsh";
            const N = 10_000;
            const rows = signal(Array.from({ length: N }, (_, i) => ({ id: "r" + i })));
            const state = globalThis.largeSort = { rows, keyCalls: 0, seen: [] };
            mount(() => List({
                get each() { return rows(); },
                keyExtractor: item => { state.keyCalls++; return item.id; },
                children: (item, index) => Text({
                    get children() {
                        const v = index() + ":" + item().id;
                        state.seen.push(v);
                        return v;
                    },
                }),
            }));
            "#,
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let list = ops
            .iter()
            .find_map(|op| match op {
                Op::Create {
                    id,
                    tag: nsh_core::Tag::List,
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        host.bind_list(list, &[(0, 0), (1, 1), (2, 2)]);
        ops.clear();
        ops.extend(host.take_ops().ops);
        assert!(
            host.eval_script(
                "reverse-10k",
                "largeSort.keyCalls = 0; largeSort.rows.set([...largeSort.rows()].reverse()); true",
            )
            .unwrap()
        );
        ops.clear();
        ops.extend(host.take_ops().ops);
        let d = diffs(&ops);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].as_splice(), Some((0, 10_000, 10_000)));
        // Only the prefix/suffix boundary checks ran `keyExtractor`, not 20,000 calls.
        assert!(
            host.eval_script("few-key-calls", "largeSort.keyCalls <= 8")
                .unwrap()
        );
        // Bound cells immediately show the newly sorted items at their slots.
        assert!(
            host.eval_script(
                "cells-updated",
                "largeSort.seen.includes('0:r9999') && largeSort.seen.includes('1:r9998')",
            )
            .unwrap()
        );
    }

    /// `cargo test -p nsh-js --release bench_js_list_reorder -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_js_list_reorder() {
        use std::time::Instant;

        for n in [100_000usize, 1_000_000] {
            let host = Host::with_options(HostOptions::default()).unwrap();
            host.eval_source(&format!(
                r#"
                import {{ List, Text, mount, signal }} from "nsh";
                const initial = Array.from({{ length: {n} }}, (_, i) => ({{ id: "r" + i }}));
                const reversed = [...initial].reverse();
                const rows = signal(initial);
                globalThis.benchList = {{ rows, initial, reversed }};
                mount(() => List({{
                    get each() {{ return rows(); }},
                    keyExtractor: item => item.id,
                    children: item => Text({{ get children() {{ return item().id; }} }}),
                }}));
                "#
            ))
            .unwrap();
            let mut ops = Vec::new();
            ops.extend(host.take_ops().ops);
            let list = ops
                .iter()
                .find_map(|op| match op {
                    Op::Create {
                        id,
                        tag: nsh_core::Tag::List,
                    } => Some(*id),
                    _ => None,
                })
                .unwrap();
            let binds: Vec<(u32, u32)> = (0..45).map(|i| (i, i)).collect();
            host.bind_list(list, &binds);
            ops.clear();
            ops.extend(host.take_ops().ops);

            let t = Instant::now();
            assert!(
                host.eval_script("reorder", "benchList.rows.set(benchList.reversed); true")
                    .unwrap()
            );
            let elapsed = t.elapsed();
            ops.clear();
            ops.extend(host.take_ops().ops);
            assert_eq!(diffs(&ops).len(), 1);
            eprintln!("js list reorder {n} rows (45 cells): {elapsed:?}");
        }
    }
}
