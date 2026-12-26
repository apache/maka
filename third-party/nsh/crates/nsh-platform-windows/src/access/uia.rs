//! The UI Automation providers: [`Root`] for the window's content (the
//! fragment root, hosted by the window's own provider) and [`Element`] for
//! each exposed view, with the control patterns.
//!
//! Providers are made whenever UI Automation asks for one and hold only
//! the surface's key and the node id: each call finds the surface and the
//! view again ([`target`]), and answers `UIA_E_ELEMENTNOTAVAILABLE` when
//! either is gone or the view is no longer exposed. Two providers of one
//! node are the same element to UIA (same runtime id).
//!
//! The providers are server-side and use COM threading: calls from other
//! processes are marshalled to the window's (main) thread, which owns the
//! surfaces ([`Surface::by_key`] is per thread, so a call that arrived
//! elsewhere would find no surface rather than touch one).

// UIA's constants (`UIA_NamePropertyId`, ...) are matched as patterns.
#![allow(non_upper_case_globals)]

use std::{cell::RefCell, mem::ManuallyDrop, ops::Range, rc::Rc};

use nsh_core::{
    AccessibilityCurrent, Checked, Command, EventKind, NodeId, Points, ROOT_ID, ViewKind,
};
use rustc_hash::FxHashMap;
use windows::{
    Win32::{
        Foundation::{
            E_INVALIDARG, E_OUTOFMEMORY, HWND, LPARAM, LRESULT, POINT, VARIANT_FALSE, VARIANT_TRUE,
            WPARAM,
        },
        Graphics::Gdi::{ClientToScreen, ScreenToClient},
        System::{
            Com::SAFEARRAY,
            Ole::{SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement},
            Variant::{
                VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_I4, VT_R8, VT_UNKNOWN, VariantClear,
            },
        },
        UI::{
            Accessibility::*,
            WindowsAndMessaging::{KillTimer, OBJID_CLIENT, SetTimer, USER_TIMER_MINIMUM},
        },
    },
    core::{
        BOOL, BSTR, Error, HRESULT, IUnknown, IUnknownImpl, Interface, PCWSTR, Result, implement,
    },
};

use super::{
    Control, Exposed, Part, is_selected, part, table,
    text_spans::{SpanId, SpanPart},
    toggled_as,
};
use crate::{
    geom::Mat4,
    surface::Surface,
    view::{NshView, ViewState, WeakView},
};

mod text;

// --- VARIANTs --------------------------------------------------------------

/// A VARIANT this module made; cleared when dropped (event values), or
/// handed over to UIA with [`Var::into_raw`] (property values).
struct Var(VARIANT);

impl Var {
    fn empty() -> Var {
        Var(VARIANT::default())
    }

    fn i32(v: i32) -> Var {
        let mut var = VARIANT::default();
        // SAFETY: setting the type and the member it names of an empty
        // VARIANT.
        unsafe {
            let inner = &mut *var.Anonymous.Anonymous;
            inner.vt = VT_I4;
            inner.Anonymous.lVal = v;
        }
        Var(var)
    }

    fn f64(v: f64) -> Var {
        let mut var = VARIANT::default();
        // SAFETY: as in `Var::i32`.
        unsafe {
            let inner = &mut *var.Anonymous.Anonymous;
            inner.vt = VT_R8;
            inner.Anonymous.dblVal = v;
        }
        Var(var)
    }

    fn bool(v: bool) -> Var {
        let mut var = VARIANT::default();
        // SAFETY: as in `Var::i32`.
        unsafe {
            let inner = &mut *var.Anonymous.Anonymous;
            inner.vt = VT_BOOL;
            inner.Anonymous.boolVal = if v { VARIANT_TRUE } else { VARIANT_FALSE };
        }
        Var(var)
    }

    fn str(v: &str) -> Var {
        let mut var = VARIANT::default();
        // SAFETY: as in `Var::i32`; the VARIANT owns the string from now
        // on (`VariantClear` frees it).
        unsafe {
            let inner = &mut *var.Anonymous.Anonymous;
            inner.vt = VT_BSTR;
            inner.Anonymous.bstrVal = ManuallyDrop::new(BSTR::from(v));
        }
        Var(var)
    }

    fn opt_str(v: Option<&str>) -> Var {
        v.map_or_else(Var::empty, Var::str)
    }

    /// A ControllerFor property owns a SAFEARRAY of provider references.
    fn providers(providers: &[IRawElementProviderSimple]) -> Result<Var> {
        if providers.is_empty() {
            return Ok(Var::empty());
        }
        let mut var = Var::empty();
        // SAFETY: the VARIANT owns the array before the first insertion,
        // so its Drop also clears partially filled arrays on error.
        unsafe {
            let array = SafeArrayCreateVector(VT_UNKNOWN, 0, providers.len() as u32);
            if array.is_null() {
                return Err(Error::from_hresult(E_OUTOFMEMORY));
            }
            let inner = &mut *var.0.Anonymous.Anonymous;
            inner.vt = VT_ARRAY | VT_UNKNOWN;
            inner.Anonymous.parray = array;
            for (index, provider) in providers.iter().enumerate() {
                // VT_UNKNOWN takes the interface pointer itself and AddRefs it.
                SafeArrayPutElement(array, &(index as i32), provider.as_raw())?;
            }
        }
        Ok(var)
    }

    /// A COM object (`VT_UNKNOWN`, AddRef'd).
    fn unknown(v: &IUnknown) -> Var {
        let mut var = Var::empty();
        // SAFETY: a fresh VARIANT takes its own reference.
        unsafe {
            let inner = &mut *var.0.Anonymous.Anonymous;
            inner.vt = VT_UNKNOWN;
            inner.Anonymous.punkVal = ManuallyDrop::new(Some(v.clone()));
        }
        var
    }

    /// Hands the value over (UIA frees it).
    fn into_raw(self) -> VARIANT {
        let this = ManuallyDrop::new(self);
        // SAFETY: `this` is never used or dropped again.
        unsafe { std::ptr::read(&this.0) }
    }
}

impl Drop for Var {
    fn drop(&mut self) {
        // SAFETY: a VARIANT this module initialized.
        let _ = unsafe { VariantClear(&mut self.0) };
    }
}

/// Builds an owned 1D `VT_UNKNOWN` `SAFEARRAY` of UIA providers (possibly empty).
fn providers_safearray(providers: &[IRawElementProviderSimple]) -> Result<*mut SAFEARRAY> {
    // SAFETY: allocates a 1D VT_UNKNOWN array; SafeArrayPutElement AddRefs
    // each interface pointer, and partial arrays are destroyed on error.
    unsafe {
        let array = SafeArrayCreateVector(VT_UNKNOWN, 0, providers.len() as u32);
        if array.is_null() {
            return Err(Error::from_hresult(E_OUTOFMEMORY));
        }
        for (index, provider) in providers.iter().enumerate() {
            if let Err(err) = SafeArrayPutElement(array, &(index as i32), provider.as_raw()) {
                let _ = SafeArrayDestroy(array);
                return Err(err);
            }
        }
        Ok(array)
    }
}

fn not_available() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}

fn not_enabled() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTENABLED as i32))
}

fn not_supported() -> Error {
    Error::from_hresult(HRESULT(UIA_E_NOTSUPPORTED as i32))
}

/// A null result (COM's "no such element" for out parameters).
fn none<T>() -> Result<T> {
    Err(Error::empty())
}

// --- Finding views ---------------------------------------------------------

/// The surface and the exposed view a provider stands for.
struct Target {
    surface: Rc<Surface>,
    view: NshView,
}

fn surface_of(key: u64) -> Result<Rc<Surface>> {
    Surface::by_key(key).ok_or_else(not_available)
}

impl Target {
    /// Refuses what a client asks of a disabled element, or of one a modal
    /// covers: a client may still hold such an element, though the tree no
    /// longer has it. [`target`] already refused one a drawn alert or action
    /// sheet covers.
    fn accepts_actions(&self) -> Result<()> {
        if self.view.state().props.accessibility.state.disabled {
            return Err(not_enabled());
        }
        if is_behind_modal(&self.surface, &self.view) {
            return Err(not_available());
        }
        Ok(())
    }
}

fn target(key: u64, id: NodeId) -> Result<Target> {
    let surface = surface_of(key)?;
    let view = surface
        .mounter
        .try_borrow()
        .ok()
        .and_then(|m| m.views.get(id))
        .ok_or_else(not_available)?;
    let window = window_of(&surface, &view);
    if crate::system::dialog_shown_in(&surface, window) {
        return Err(not_available());
    }
    match super::exposed(&view) {
        Ok(Some(e)) if e == view => Ok(Target { surface, view }),
        _ => Err(not_available()),
    }
}

fn control_of(view: &NshView) -> Option<Control> {
    match view.try_state().map(|s| part(&s)) {
        Some(Part::Element(c)) => Some(c),
        _ => None,
    }
}

fn element(key: u64, view: &NshView) -> IRawElementProviderFragment {
    Element { key, id: view.id() }.into()
}

fn simple(key: u64, view: Option<&NshView>) -> IRawElementProviderSimple {
    match view {
        Some(v) => Element { key, id: v.id() }.into(),
        None => Root {
            key,
            window: ROOT_ID,
        }
        .into(),
    }
}

// --- Windows ---------------------------------------------------------------

/// The root view and native window of tree `window`: a window's (`ROOT_ID`:
/// the main one; else a window of the app's own, by its dialog root), or an
/// open popup's (by its overlay: [`crate::popup`]), which hosts its tree.
fn window(surface: &Surface, window: NodeId) -> Option<(NshView, HWND)> {
    if window == ROOT_ID {
        return Some((surface.root.clone(), surface.hwnd()));
    }
    if let Some(popup) = crate::popup::exposed(surface, window) {
        return Some((popup.view, popup.hwnd));
    }
    Some((
        crate::app_window::root_view(surface, window)?,
        crate::app_window::hwnd_of(surface, window)?,
    ))
}

/// The window `view` shows in, whose client area its rectangles are in.
fn window_of(surface: &Surface, view: &NshView) -> NodeId {
    crate::app_window::window_of(surface, view)
}

/// The tree `view` is exposed in: the open popup's that draws it (its
/// overlay's node), else its window's. Each native window exposes its own
/// tree, as a system menu's window does beside the window it belongs to.
fn tree_of(surface: &Surface, view: &NshView) -> NodeId {
    match crate::popup::overlay_of(surface, view) {
        Some(overlay) => overlay.id(),
        None => window_of(surface, view),
    }
}

/// Cache key for ordered accessible children during UIA tree navigation.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SiblingKey {
    Parent(usize),
    Top(u64, NodeId),
}

struct CachedSiblings {
    views: Vec<WeakView>,
    positions: FxHashMap<usize, usize>,
}

impl CachedSiblings {
    fn from_views(views: Vec<NshView>) -> Self {
        let mut positions = FxHashMap::with_capacity_and_hasher(views.len(), Default::default());
        let mut weak = Vec::with_capacity(views.len());
        for (i, view) in views.into_iter().enumerate() {
            positions.insert(view.ptr_id(), i);
            weak.push(view.downgrade());
        }
        Self {
            views: weak,
            positions,
        }
    }

    fn first(&self) -> Option<NshView> {
        self.views.first().and_then(WeakView::upgrade)
    }

    fn last(&self) -> Option<NshView> {
        self.views.last().and_then(WeakView::upgrade)
    }

    fn is_last(&self, view: &NshView) -> bool {
        self.positions
            .get(&view.ptr_id())
            .is_some_and(|&i| i + 1 == self.views.len())
    }

    fn step(&self, view: &NshView, next: bool) -> Option<NshView> {
        let i = *self.positions.get(&view.ptr_id())?;
        let target = if next { i + 1 } else { i.checked_sub(1)? };
        self.views.get(target).and_then(WeakView::upgrade)
    }
}

#[derive(Default)]
struct SiblingCache {
    stamp: (u64, u64),
    entries: FxHashMap<SiblingKey, CachedSiblings>,
}

thread_local! {
    /// Ordered accessible children cached across consecutive UIA `Navigate`
    /// calls on the same unchanged view tree, avoiding $O(N^2 \log N)$ sorts
    /// and linear sibling scans during full-tree traversal.
    static SIBLING_CACHE: RefCell<SiblingCache> = RefCell::default();
}

/// Drops cached sibling and table lists (e.g. after a mount batch or structural change).
pub(super) fn clear_sibling_cache() {
    SIBLING_CACHE.with(|c| c.borrow_mut().entries.clear());
    table::clear_cache();
}

fn with_cached_siblings<R>(
    key: SiblingKey,
    build: impl FnOnce() -> Vec<NshView>,
    f: impl FnOnce(&CachedSiblings) -> R,
) -> R {
    let now = (crate::view::change_stamp(), crate::view::state_stamp());
    let mut f = Some(f);
    let hit = SIBLING_CACHE.with(|c| {
        let cache = c.borrow();
        if cache.stamp == now {
            cache
                .entries
                .get(&key)
                .map(|entry| f.take().expect("closure called once")(entry))
        } else {
            None
        }
    });
    if let Some(res) = hit {
        return res;
    }
    let entry = CachedSiblings::from_views(build());
    let res = f.take().expect("closure called once")(&entry);
    SIBLING_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.stamp != now {
            cache.entries.clear();
            cache.stamp = now;
        }
        cache.entries.insert(key, entry);
    });
    res
}

/// The elements at the top of tree `tree`: a window's root view's, but those
/// an open popup exposes; an open popup's overlay, or the elements in it.
fn top_elements(surface: &Surface, tree: NodeId) -> Vec<NshView> {
    if let Some(popup) = crate::popup::exposed(surface, tree) {
        if crate::system::dialog_shown_in(surface, popup.host_root) {
            return Vec::new();
        }
        return match control_of(&popup.view) {
            Some(_) => vec![popup.view],
            None => super::element_children(&popup.view, true),
        };
    }
    if crate::system::dialog_shown_in(surface, tree) {
        return Vec::new();
    }
    let Some((root, _)) = window(surface, tree) else {
        return Vec::new();
    };
    // A modal open in the window leaves the views behind it out, as it
    // keeps the keyboard from them.
    let (root, root_is_modal) = match crate::navigation::modal_of(surface, tree) {
        Some(modal) => (modal, true),
        None => (root, false),
    };
    if root_is_modal && matches!(super::exposed(&root), Ok(Some(e)) if e == root) {
        return vec![root];
    }
    let mut kids = super::element_children(&root, true);
    kids.retain(|v| tree_of(surface, v) == tree);
    kids
}

/// Whether `view` is hidden behind a modal open in its UIA tree.
pub(super) fn is_behind_modal(surface: &Surface, view: &NshView) -> bool {
    behind_modal(surface, tree_of(surface, view), view)
}

/// Whether `view` is left out of its tree by a modal open over it.
fn behind_modal(surface: &Surface, tree: NodeId, view: &NshView) -> bool {
    crate::navigation::modal_of(surface, tree).is_some_and(|m| !is_within(&m, view))
}

/// Whether `view` is `ancestor` or inside it.
pub(super) fn is_within(ancestor: &NshView, view: &NshView) -> bool {
    let mut at = Some(view.clone());
    while let Some(v) = at {
        if &v == ancestor {
            return true;
        }
        at = v.parent_view();
    }
    false
}

/// Pixels per point in window `window`: a window of the app's own has the
/// scale of the monitor it is on.
fn scale_in(surface: &Surface, window: NodeId, hwnd: HWND) -> f32 {
    if window == ROOT_ID {
        surface.scale()
    } else {
        crate::window::dpi(hwnd) as f32 / 96.0
    }
}

fn runtime_id(id: NodeId) -> [i32; 2] {
    [UiaAppendRuntimeId as i32, id as i32]
}

// --- Geometry --------------------------------------------------------------

/// Where `child` goes in `parent`'s coordinates.
fn local(parent: &NshView, child: &NshView) -> Option<Mat4> {
    let p = parent.try_state()?;
    let s = child.try_state()?;
    Some(p.child_matrix(&s))
}

/// A rectangle (x, y, width, height).
type Area = (f32, f32, f32, f32);

fn intersect(a: Area, b: Area) -> Area {
    let x = a.0.max(b.0);
    let y = a.1.max(b.1);
    let r = (a.0 + a.2).min(b.0 + b.2);
    let bottom = (a.1 + a.3).min(b.1 + b.3);
    (x, y, (r - x).max(0.0), (bottom - y).max(0.0))
}

/// View coordinates to root points, with the clip applied by the window
/// and ancestors. Text providers also need the actual visible portion.
struct Placement {
    to_root: Mat4,
    bounds: Area,
    visible: Option<Area>,
}

fn placement(view: &NshView) -> Option<Placement> {
    let mut chain = vec![view.clone()];
    while let Some(p) = chain.last().and_then(NshView::parent_view) {
        chain.push(p);
    }
    chain.reverse();
    let root = chain.first()?;
    let (w, h) = {
        let s = root.try_state()?;
        (s.frame.size.width.0, s.frame.size.height.0)
    };
    let mut clip = (0.0, 0.0, w, h);
    let mut m = Mat4::new();
    for pair in chain.windows(2) {
        m = Mat4::mul(&local(&pair[0], &pair[1])?, &m);
        let s = pair[1].try_state()?;
        // An overlay shown beyond its root view (in a popup window of its
        // own: [`crate::popup`]) is not clipped by the window.
        if s.props.beyond_root {
            clip = (
                f32::MIN / 4.0,
                f32::MIN / 4.0,
                f32::MAX / 2.0,
                f32::MAX / 2.0,
            );
        }
        if pair[1] != *view && s.clips() {
            let b = m.bounds(0.0, 0.0, s.frame.size.width.0, s.frame.size.height.0)?;
            clip = intersect(clip, b);
        }
    }
    let s = view.try_state()?;
    let bounds = m.bounds(0.0, 0.0, s.frame.size.width.0, s.frame.size.height.0)?;
    let shown = intersect(bounds, clip);
    Some(Placement {
        to_root: m,
        bounds,
        visible: (shown.2 > 0.0 && shown.3 > 0.0 && s.opacity() > 0.0).then_some(shown),
    })
}

/// The client area's origin on the screen (pixels).
fn client_origin(hwnd: HWND) -> (f64, f64) {
    let mut p = POINT::default();
    // SAFETY: a point to fill; a stale window handle fails harmlessly.
    let _ = unsafe { ClientToScreen(hwnd, &mut p) };
    (p.x as f64, p.y as f64)
}

/// The deepest view under `(x, y)` (root points), topmost first.
fn hit(view: &NshView, m: &Mat4, x: f32, y: f32) -> Option<NshView> {
    let (w, h, clips) = {
        let s = view.try_state()?;
        if s.concealed || s.style.hidden || s.props.accessibility.hidden {
            return None;
        }
        (s.frame.size.width.0, s.frame.size.height.0, s.clips())
    };
    let inside = m
        .unproject(x, y)
        .is_some_and(|(lx, ly)| lx >= 0.0 && ly >= 0.0 && lx < w && ly < h);
    if clips && !inside {
        return None;
    }
    for child in view.child_views().iter().rev() {
        let Some(l) = local(view, child) else {
            continue;
        };
        if let Some(found) = hit(child, &Mat4::mul(&l, m), x, y) {
            return Some(found);
        }
    }
    inside.then(|| view.clone())
}

// --- Events ----------------------------------------------------------------

/// Every UIA tree root of `surface` that receives `ChildrenInvalidated`:
/// the main window, each app window, and each open popup overlay.
fn structure_roots(surface: &Surface) -> Vec<NodeId> {
    let mut roots = vec![ROOT_ID];
    roots.extend(crate::app_window::ids(surface));
    roots.extend(crate::popup::exposed_ids(surface));
    roots
}

/// Views came or went: the tree under each root is read again.
pub(super) fn structure_changed(surface: &Rc<Surface>) {
    clear_sibling_cache();
    for window in structure_roots(surface) {
        let root: IRawElementProviderSimple = Root {
            key: surface.key(),
            window,
        }
        .into();
        let mut id = runtime_id(window);
        // SAFETY: the runtime id outlives the call.
        let _ = unsafe {
            UiaRaiseStructureChangedEvent(
                &root,
                StructureChangeType_ChildrenInvalidated,
                id.as_mut_ptr(),
                id.len() as i32,
            )
        };
    }
}

fn property_changed(provider: &IRawElementProviderSimple, id: UIA_PROPERTY_ID, old: Var, new: Var) {
    // SAFETY: the values live through the call.
    let _ = unsafe { UiaRaiseAutomationPropertyChangedEvent(provider, id, &old.0, &new.0) };
}

fn toggle_state(c: Option<Checked>) -> ToggleState {
    match c {
        Some(Checked::True) => ToggleState_On,
        Some(Checked::Mixed) => ToggleState_Indeterminate,
        _ => ToggleState_Off,
    }
}

fn expand_state(e: Option<bool>) -> ExpandCollapseState {
    match e {
        Some(true) => ExpandCollapseState_Expanded,
        Some(false) => ExpandCollapseState_Collapsed,
        None => ExpandCollapseState_LeafNode,
    }
}

fn diff_properties(old: &Exposed, new: &Exposed, mut emit: impl FnMut(UIA_PROPERTY_ID, Var, Var)) {
    if old.help != new.help {
        emit(
            UIA_HelpTextPropertyId,
            Var::opt_str(old.help.as_deref()),
            Var::opt_str(new.help.as_deref()),
        );
    }
    if old.description != new.description {
        emit(
            UIA_FullDescriptionPropertyId,
            Var::opt_str(old.description.as_deref()),
            Var::opt_str(new.description.as_deref()),
        );
    }
    if old.enabled != new.enabled {
        emit(
            UIA_IsEnabledPropertyId,
            Var::bool(old.enabled),
            Var::bool(new.enabled),
        );
    }
    if old.checked != new.checked {
        emit(
            UIA_ToggleToggleStatePropertyId,
            Var::i32(toggle_state(old.checked).0),
            Var::i32(toggle_state(new.checked).0),
        );
    }
    if old.expanded != new.expanded {
        emit(
            UIA_ExpandCollapseExpandCollapseStatePropertyId,
            Var::i32(expand_state(old.expanded).0),
            Var::i32(expand_state(new.expanded).0),
        );
    }
    if old.selected != new.selected {
        emit(
            UIA_SelectionItemIsSelectedPropertyId,
            Var::bool(old.selected),
            Var::bool(new.selected),
        );
    }
    if old.busy != new.busy {
        emit(
            UIA_ItemStatusPropertyId,
            Var::str(if old.busy { "busy" } else { "" }),
            Var::str(if new.busy { "busy" } else { "" }),
        );
    }
    if old.invalid != new.invalid {
        emit(
            UIA_IsDataValidForFormPropertyId,
            Var::bool(!old.invalid),
            Var::bool(!new.invalid),
        );
    }
    if old.current != new.current || old.invalid != new.invalid {
        emit(
            UIA_AriaPropertiesPropertyId,
            Var::opt_str(aria_properties_from(old.current, old.invalid).as_deref()),
            Var::opt_str(aria_properties_from(new.current, new.invalid).as_deref()),
        );
    }
    if old.level != new.level && old.control == new.control {
        match new.control {
            Some(Control::Heading) => {
                let old_id = heading_level_id(old.level);
                let new_id = heading_level_id(new.level);
                if old_id != new_id {
                    emit(
                        UIA_HeadingLevelPropertyId,
                        Var::i32(old_id),
                        Var::i32(new_id),
                    );
                }
            }
            Some(Control::TreeItem) => {
                emit(
                    UIA_LevelPropertyId,
                    tree_level_var(old.level),
                    tree_level_var(new.level),
                );
            }
            _ => {}
        }
    }
    if old.range != new.range
        && let Some((new_min, new_max, new_now)) = new.range
    {
        let (old_min, old_max, old_now) = match old.range {
            Some((min, max, now)) => (Some(min), Some(max), Some(now)),
            None => (None, None, None),
        };
        if old_min != Some(new_min) {
            emit(
                UIA_RangeValueMinimumPropertyId,
                old_min.map_or_else(Var::empty, Var::f64),
                Var::f64(new_min),
            );
        }
        if old_max != Some(new_max) {
            emit(
                UIA_RangeValueMaximumPropertyId,
                old_max.map_or_else(Var::empty, Var::f64),
                Var::f64(new_max),
            );
        }
        if old_now != Some(new_now) {
            emit(
                UIA_RangeValueValuePropertyId,
                old_now.map_or_else(Var::empty, Var::f64),
                Var::f64(new_now),
            );
        }
    }
}

/// The element `view` exposes other states than before.
pub(super) fn changed(surface: &Rc<Surface>, view: &NshView, old: &Exposed, new: &Exposed) {
    let p = simple(surface.key(), Some(view));
    if old.name != new.name {
        // A grouping element without a label is named by its content.
        let name = super::name_of(view);
        property_changed(
            &p,
            UIA_NamePropertyId,
            Var::opt_str(old.name.as_deref()),
            Var::opt_str(name.as_deref()),
        );
    }
    diff_properties(old, new, |id, old_val, new_val| {
        property_changed(&p, id, old_val, new_val);
    });
    if old.selected != new.selected && new.selected {
        // SAFETY: plain call.
        let _ = unsafe { UiaRaiseAutomationEvent(&p, UIA_SelectionItem_ElementSelectedEventId) };
    }
    if old.controls != new.controls
        && let Ok(val) = controller_for(surface.key(), &new.controls)
    {
        property_changed(&p, UIA_ControllerForPropertyId, Var::empty(), val);
    }
}

/// Exposed UIA providers for `controls`, in declaration order.
fn controller_for(key: u64, controls: &[NodeId]) -> Result<Var> {
    let providers: Vec<_> = controls
        .iter()
        .copied()
        .filter_map(|id| target(key, id).ok())
        .map(|t| simple(key, Some(&t.view)))
        .collect();
    Var::providers(&providers)
}

fn heading_level_id(level: Option<u32>) -> i32 {
    // `HeadingLevel1` to `HeadingLevel9`; level 1 without one.
    HeadingLevel1.0 + level.unwrap_or(1).clamp(1, 9) as i32 - 1
}

fn tree_level_var(level: Option<u32>) -> Var {
    match level {
        Some(level) => Var::i32(level.min(i32::MAX as u32) as i32),
        None => Var::empty(),
    }
}

/// ARIA's `aria-current` and `aria-invalid` as browsers expose them
/// (`AriaProperties`: `name=value` pairs split by `;`); `None` without
/// either.
fn aria_properties_from(current: Option<AccessibilityCurrent>, invalid: bool) -> Option<String> {
    let current = current.map(|current| match current {
        AccessibilityCurrent::True => "current=true",
        AccessibilityCurrent::Page => "current=page",
        AccessibilityCurrent::Step => "current=step",
        AccessibilityCurrent::Location => "current=location",
        AccessibilityCurrent::Date => "current=date",
        AccessibilityCurrent::Time => "current=time",
    });
    let parts: Vec<&str> = current
        .into_iter()
        .chain(invalid.then_some("invalid=true"))
        .collect();
    (!parts.is_empty()).then(|| parts.join(";"))
}

fn aria_properties(s: &nsh_core::AccessibilityState) -> Option<String> {
    aria_properties_from(s.current, s.invalid)
}

/// The name of `view` (an element that groups its content) changed with
/// its content.
pub(super) fn name_changed(surface: &Rc<Surface>, view: &NshView) {
    let p = simple(surface.key(), Some(view));
    let name = super::name_of(view);
    property_changed(
        &p,
        UIA_NamePropertyId,
        Var::empty(),
        Var::opt_str(name.as_deref()),
    );
}

/// The spoken label of inline `span` inside `view` changed in place.
pub(super) fn span_name_changed(
    surface: &Rc<Surface>,
    view: &NshView,
    span: SpanId,
    old: &str,
    new: &str,
) {
    let p: IRawElementProviderSimple = TextSpan {
        key: surface.key(),
        owner: view.id(),
        span,
    }
    .into();
    property_changed(&p, UIA_NamePropertyId, Var::str(old), Var::str(new));
}

/// Has `text` read (a live region's change, an announcement).
pub(super) fn notify(surface: &Rc<Surface>, view: Option<&NshView>, text: &str, assertive: bool) {
    let p = simple(surface.key(), view);
    let processing = if assertive {
        NotificationProcessing_ImportantMostRecent
    } else {
        NotificationProcessing_MostRecent
    };
    let activity = BSTR::from(if view.is_some() {
        "nsh.live"
    } else {
        "nsh.announce"
    });
    // SAFETY: the strings live through the call.
    let _ = unsafe {
        UiaRaiseNotificationEvent(
            &p,
            NotificationKind_Other,
            processing,
            &BSTR::from(text),
            &activity,
        )
    };
}

/// An input's text changed: its value and its Text pattern.
pub(super) fn field_text_changed(surface: &Rc<Surface>, view: &NshView, value: &str) {
    let p = simple(surface.key(), Some(view));
    property_changed(&p, UIA_ValueValuePropertyId, Var::empty(), Var::str(value));
    // SAFETY: plain call.
    let _ = unsafe { UiaRaiseAutomationEvent(&p, UIA_Text_TextChangedEventId) };
}

/// An input's caret or selection moved.
pub(super) fn field_selection_changed(surface: &Rc<Surface>, view: &NshView) {
    let p = simple(surface.key(), Some(view));
    // SAFETY: plain call.
    let _ = unsafe { UiaRaiseAutomationEvent(&p, UIA_Text_TextSelectionChangedEventId) };
}

/// A live region's content changed.
pub(super) fn live_region_changed(surface: &Rc<Surface>, view: &NshView) {
    let p = simple(surface.key(), Some(view));
    // SAFETY: plain call.
    let _ = unsafe { UiaRaiseAutomationEvent(&p, UIA_LiveRegionChangedEventId) };
}

#[derive(Clone, Copy)]
enum FocusTarget {
    Element(u64, NodeId),
    TextSpan(u64, NodeId, SpanId),
    SystemDialog(u64, u64, Option<crate::system::DialogFocus>),
}

thread_local! {
    /// The element whose focus event waits for the next turn of the
    /// message loop, by surface key.
    static FOCUS_EVENT: std::cell::Cell<Option<FocusTarget>> = const { std::cell::Cell::new(None) };
}

fn schedule_focus(focus: FocusTarget) {
    let pending = FOCUS_EVENT.replace(Some(focus)).is_some();
    if !pending {
        // SAFETY: a thread timer with a plain callback; failing, the event
        // is raised at once.
        let timer = unsafe { SetTimer(None, 0, USER_TIMER_MINIMUM, Some(raise_focus_changed)) };
        if timer == 0 {
            FOCUS_EVENT.set(None);
            raise_focus_target(focus);
        }
    }
}

/// The focus moved to `view`. Raised on the next turn of the message loop:
/// UI Automation drops a focus event raised while the change that moved it
/// is still being applied (a menu opening or closing, a dialog presented),
/// and only the last element of a run of moves (the button that opens a
/// dialog, then the dialog's field) is read.
pub(super) fn focus_changed(surface: &Rc<Surface>, view: &NshView) {
    schedule_focus(FocusTarget::Element(surface.key(), view.id()));
}

/// The focus moved to inline `span` inside `view`.
pub(super) fn span_focus_changed(surface: &Rc<Surface>, view: &NshView, span: SpanId) {
    schedule_focus(FocusTarget::TextSpan(surface.key(), view.id(), span));
}

/// The focus moved into or within an active drawn dialog.
pub(super) fn system_dialog_focus_changed(
    surface: &Rc<Surface>,
    serial: u64,
    focus: Option<crate::system::DialogFocus>,
) {
    schedule_focus(FocusTarget::SystemDialog(surface.key(), serial, focus));
}

/// The text, selection, or required-button enabled state of an active drawn
/// dialog's input changed.
pub(super) fn system_dialog_input_changed(
    surface: &Rc<Surface>,
    serial: u64,
    value: Option<&str>,
    selection_changed: bool,
    enabled_changes: &[(usize, bool)],
) {
    let key = surface.key();
    if value.is_some() || selection_changed {
        let p: IRawElementProviderSimple = SystemDialogPart {
            key,
            serial,
            part: DialogPart::Input,
        }
        .into();
        if let Some(value) = value {
            property_changed(&p, UIA_ValueValuePropertyId, Var::empty(), Var::str(value));
            // SAFETY: plain call.
            let _ = unsafe { UiaRaiseAutomationEvent(&p, UIA_Text_TextChangedEventId) };
        }
        if selection_changed {
            // SAFETY: plain call.
            let _ = unsafe { UiaRaiseAutomationEvent(&p, UIA_Text_TextSelectionChangedEventId) };
        }
    }
    for &(index, enabled) in enabled_changes {
        let p: IRawElementProviderSimple = SystemDialogPart {
            key,
            serial,
            part: DialogPart::Button(index),
        }
        .into();
        property_changed(
            &p,
            UIA_IsEnabledPropertyId,
            Var::bool(!enabled),
            Var::bool(enabled),
        );
        property_changed(
            &p,
            UIA_IsKeyboardFocusablePropertyId,
            Var::bool(!enabled),
            Var::bool(enabled),
        );
    }
}

unsafe extern "system" fn raise_focus_changed(_: HWND, _: u32, id: usize, _: u32) {
    // SAFETY: the thread timer `schedule_focus` set.
    let _ = unsafe { KillTimer(None, id) };
    if let Some(focus) = FOCUS_EVENT.take() {
        raise_focus_target(focus);
    }
}

fn raise_focus_target(focus: FocusTarget) {
    let p: IRawElementProviderSimple = match focus {
        FocusTarget::Element(key, id) => {
            // The surface or the element may be gone by now.
            let Ok(t) = target(key, id) else {
                return;
            };
            let view = super::effective_focus(&t.surface, &t.view);
            if view.id() != id && target(key, view.id()).is_err() {
                return;
            }
            Element { key, id: view.id() }.into()
        }
        FocusTarget::TextSpan(key, owner, span) => {
            if resolve_span(key, owner, span).is_err() {
                return;
            }
            TextSpan { key, owner, span }.into()
        }
        FocusTarget::SystemDialog(key, serial, focus) => {
            let Ok(surface) = surface_of(key) else {
                return;
            };
            let Some(dialog) = crate::system::dialog_access(&surface, serial) else {
                return;
            };
            match focus {
                Some(crate::system::DialogFocus::Input) if dialog.input.is_some() => {
                    SystemDialogPart {
                        key,
                        serial,
                        part: DialogPart::Input,
                    }
                    .into()
                }
                Some(crate::system::DialogFocus::Button(index)) if index < dialog.labels.len() => {
                    SystemDialogPart {
                        key,
                        serial,
                        part: DialogPart::Button(index),
                    }
                    .into()
                }
                _ => SystemDialog { key, serial }.into(),
            }
        }
    };
    // SAFETY: plain call.
    let _ = unsafe { UiaRaiseAutomationEvent(&p, UIA_AutomationFocusChangedEventId) };
}

/// `WM_GETOBJECT`: answers a request for window `window` with its root
/// provider. UI Automation asks for the root itself; Microsoft Active
/// Accessibility for the window's client area, or for the element of an event
/// (UI Automation numbers those from 1), which it makes an `IAccessible` for.
/// The touch keyboard asks the second way: it opens for a tapped field, and
/// stays, only when the focus is on one there. The window's own parts (title
/// bar, caret, ...) are left to `DefWindowProc`.
pub(super) fn get_object(
    surface: &Rc<Surface>,
    window: NodeId,
    hwnd: HWND,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    let object = lparam.0 as i32;
    if object != UiaRootObjectId && object != OBJID_CLIENT.0 && object <= 0 {
        return None;
    }
    let root: IRawElementProviderSimple = Root {
        key: surface.key(),
        window,
    }
    .into();
    // SAFETY: the window's own message, answered with a live provider.
    let result = unsafe { UiaReturnRawElementProvider(hwnd, wparam, lparam, &root) };
    (result.0 != 0).then_some(result)
}

// --- The root --------------------------------------------------------------

/// A window's content: the fragment root.
#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot
)]
struct Root {
    key: u64,
    /// The window (`ROOT_ID`: the main one).
    window: NodeId,
}

impl Root_Impl {
    /// The surface, and the window's root view and native window.
    fn window(&self) -> Result<(Rc<Surface>, NshView, HWND)> {
        let surface = surface_of(self.key)?;
        let (root, hwnd) = window(&surface, self.window).ok_or_else(not_available)?;
        Ok((surface, root, hwnd))
    }

    fn this(&self) -> IRawElementProviderFragment {
        Root {
            key: self.key,
            window: self.window,
        }
        .into()
    }
}

impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, _pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        none()
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        self.window()?;
        Ok(match property {
            UIA_FrameworkIdPropertyId | UIA_ProviderDescriptionPropertyId => Var::str("nsh"),
            _ => Var::empty(),
        }
        .into_raw())
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        let (_, _, hwnd) = self.window()?;
        // SAFETY: the window's live handle.
        unsafe { UiaHostProviderFromHwnd(hwnd) }
    }
}

impl IRawElementProviderFragment_Impl for Root_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let (surface, _, _) = self.window()?;
        if direction != NavigateDirection_FirstChild && direction != NavigateDirection_LastChild {
            return none();
        }
        // The dev host's update prompt comes after the app's elements (and any
        // active drawn dialog).
        let prompt = prompt_fragment(self.key, self.window);
        if direction == NavigateDirection_LastChild
            && let Some(prompt) = prompt
        {
            return Ok(prompt);
        }
        if let Some(dialog) = system_dialog_fragment(&surface, self.key, self.window) {
            return Ok(dialog);
        }
        let found = with_cached_siblings(
            SiblingKey::Top(self.key, self.window),
            || top_elements(&surface, self.window),
            |kids| {
                if direction == NavigateDirection_FirstChild {
                    kids.first()
                } else {
                    kids.last()
                }
            },
        );
        match found {
            Some(v) => Ok(element(self.key, &v)),
            None => prompt.map_or_else(none, Ok),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        // The window's provider gives the root its runtime id.
        Ok(std::ptr::null_mut())
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        // The window's provider gives the root its bounds.
        Ok(UiaRect::default())
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root {
            key: self.key,
            window: self.window,
        }
        .into())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let (surface, root, hwnd) = self.window()?;
        // An open popup's views are where its overlay is in its window's
        // root view, whose client area the point is taken into.
        let popup = crate::popup::exposed(&surface, self.window);
        let (hwnd, scale, start, m) = match &popup {
            Some(p) => {
                let (host_root, _) = window(&surface, p.host_root).ok_or_else(not_available)?;
                let m = local(&host_root, &p.view).ok_or_else(not_available)?;
                (p.host_hwnd, p.host_scale, p.view.clone(), m)
            }
            None => (
                hwnd,
                scale_in(&surface, self.window, hwnd),
                root,
                Mat4::new(),
            ),
        };
        let mut p = POINT {
            x: x as i32,
            y: y as i32,
        };
        // SAFETY: a point to convert.
        let _ = unsafe { ScreenToClient(hwnd, &mut p) };
        if let Some(prompt) = prompt_at(self.key, self.window, p) {
            return Ok(prompt);
        }
        let scale = scale.max(0.01);
        let (px, py) = (p.x as f32 / scale, p.y as f32 / scale);
        if let Some(popup) = &popup {
            if crate::system::dialog_shown_in(&surface, popup.host_root) {
                return Ok(self.this());
            }
        } else if let Some(dialog) = crate::system::active_dialog(&surface, self.window) {
            return Ok(system_dialog_hit(self.key, &dialog, px, py).unwrap_or_else(|| self.this()));
        }
        let found = hit(&start, &m, px, py)
            .and_then(|v| super::exposed(&v).ok().flatten())
            // What an open popup exposes is its tree's: over the window it
            // is the popup that is asked.
            .filter(|v| tree_of(&surface, v) == self.window)
            .filter(|v| !behind_modal(&surface, self.window, v));
        Ok(match found {
            Some(v) => {
                if super::text_spans::snapshot(&v).is_some()
                    && let Some(p) = placement(&v)
                    && let Some((lx, ly)) = p.to_root.unproject(px, py)
                    && let Some(offset) =
                        v.try_state().and_then(|s| crate::text::char_at(&s, lx, ly))
                    && let Some(part) = super::text_spans::span_at(&v, offset)
                {
                    TextSpan {
                        key: self.key,
                        owner: v.id(),
                        span: part.id,
                    }
                    .into()
                } else {
                    element(self.key, &v)
                }
            }
            None => self.this(),
        })
    }

    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        let (surface, _, _) = self.window()?;
        if let Some(prompt) = prompt_focus(self.key, self.window) {
            return Ok(prompt);
        }
        if let Some(popup) = crate::popup::exposed(&surface, self.window) {
            if crate::system::dialog_shown_in(&surface, popup.host_root) {
                return none();
            }
        } else if let Some(focus) = system_dialog_focus(&surface, self.key, self.window) {
            return Ok(focus);
        }
        // Each window keeps its own keyboard and accessibility focus; an open
        // popup's views share their host window's.
        let keys =
            crate::popup::exposed(&surface, self.window).map_or(self.window, |p| p.host_root);
        let focused = super::focused_item_in(&surface, keys);
        // A popup (a menu) has no native focus of its own: the keys stay
        // with the window it opened over, whose focus is in the popup.
        let mine = |v: &NshView| {
            let tree = tree_of(&surface, v);
            tree == self.window
                || crate::popup::exposed(&surface, tree).is_some_and(|p| p.host_root == self.window)
        };
        match focused {
            Some(super::FocusedItem::View(v)) if mine(&v) => Ok(element(self.key, &v)),
            Some(super::FocusedItem::TextSpan(v, span)) if mine(&v) => Ok(TextSpan {
                key: self.key,
                owner: v.id(),
                span,
            }
            .into()),
            _ => none(),
        }
    }
}

// --- Elements --------------------------------------------------------------

/// One exposed view.
#[implement(
    IRawElementProviderSimple,
    IRawElementProviderSimple2,
    IRawElementProviderFragment,
    IInvokeProvider,
    IValueProvider,
    IRangeValueProvider,
    IToggleProvider,
    IExpandCollapseProvider,
    ISelectionItemProvider,
    IScrollProvider,
    IGridProvider,
    IGridItemProvider,
    ITableProvider,
    ITableItemProvider
)]
struct Element {
    key: u64,
    id: NodeId,
}

impl Element_Impl {
    fn target(&self) -> Result<Target> {
        target(self.key, self.id)
    }

    /// The view and its control type, refusing changes to disabled elements
    /// and to those a modal covers.
    fn enabled(&self) -> Result<Target> {
        let t = self.target()?;
        t.accepts_actions()?;
        Ok(t)
    }

    fn range(&self) -> Result<(Target, (f64, f64, f64))> {
        let t = self.target()?;
        let range = {
            let s = t.view.state();
            match part(&s) {
                Part::Element(c) => super::range_of(&s.props.accessibility, c),
                _ => None,
            }
        };
        let range = range.ok_or_else(not_supported)?;
        Ok((t, range))
    }

    fn scroll_metrics(&self) -> Result<Scroll> {
        let t = self.target()?;
        let s = t.view.state();
        let sc = s.scroll.as_ref().ok_or_else(not_supported)?;
        let viewport = (s.frame.size.width.0, s.frame.size.height.0);
        let max = sc.max(s.frame.size);
        let inset = sc.behavior.content_inset;
        Ok(Scroll {
            offset: (sc.x.0, sc.y.0),
            max: (max.x.0, max.y.0),
            viewport,
            extent: (
                sc.content.width.0 + inset.left.0 + inset.right.0,
                sc.content.height.0 + inset.top.0 + inset.bottom.0,
            ),
        })
    }

    fn scroll_to(&self, x: f32, y: f32) -> Result<()> {
        let t = self.target()?;
        let command = Command::ScrollTo {
            x: Points(x),
            y: Points(y),
            animated: false,
        };
        crate::scroll::command(&t.surface, &t.view, &command);
        Ok(())
    }
}

/// A scroll view's offset, largest offsets, viewport and content extent.
struct Scroll {
    offset: (f32, f32),
    max: (f32, f32),
    viewport: (f32, f32),
    extent: (f32, f32),
}

/// What a scroll by `amount` moves in a viewport of `size`.
fn scroll_step(amount: ScrollAmount, size: f32) -> f32 {
    match amount {
        ScrollAmount_LargeIncrement => size,
        ScrollAmount_LargeDecrement => -size,
        ScrollAmount_SmallIncrement => (size * 0.1).max(16.0),
        ScrollAmount_SmallDecrement => -(size * 0.1).max(16.0),
        _ => 0.0,
    }
}

fn percent(offset: f32, max: f32) -> f64 {
    if max <= 0.0 {
        UIA_ScrollPatternNoScroll
    } else {
        (offset / max * 100.0).clamp(0.0, 100.0) as f64
    }
}

/// Whether an element with view state `s` exposes UIA pattern `pattern`.
fn supports_pattern(s: &ViewState, pattern: UIA_PATTERN_ID) -> bool {
    let a = &s.props.accessibility;
    let Part::Element(control) = part(s) else {
        return false;
    };
    match pattern {
        UIA_InvokePatternId => {
            // Checkable menu items keep Invoke beside Toggle, per Microsoft's
            // MenuItem control-type guidance, so UIA clients and the
            // LegacyIAccessible bridge can invoke every enabled item.
            (toggled_as(a, Some(control)).is_none() || control == Control::MenuItem)
                && (s.events.contains(nsh_core::EventKind::Press)
                    || s.props.window_control.is_some()
                    || a.actions.iter().any(|x| &*x.name == "activate"))
        }
        UIA_TogglePatternId => toggled_as(a, Some(control)).is_some(),
        UIA_ExpandCollapsePatternId => a.state.expanded.is_some(),
        UIA_SelectionItemPatternId => {
            is_selected(a, Some(control))
                || matches!(
                    control,
                    Control::TabItem | Control::RadioButton | Control::ListItem | Control::TreeItem
                )
        }
        UIA_RangeValuePatternId => super::range_of(a, control).is_some(),
        UIA_ValuePatternId => s.kind == ViewKind::Input,
        UIA_ScrollPatternId => s.scroll.is_some(),
        UIA_GridPatternId | UIA_TablePatternId => matches!(control, Control::Table | Control::Grid),
        _ => false,
    }
}

/// Whether `s` can receive keyboard focus in UI Automation, honoring
/// explicit `focusable` overrides and disabled state.
fn is_keyboard_focusable(s: &ViewState, control: Control) -> bool {
    s.props
        .focus_stop(control.focusable() || s.events.contains(nsh_core::EventKind::Press))
}

impl IRawElementProviderSimple_Impl for Element_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        let t = self.target()?;
        if pattern == UIA_TextPatternId {
            return if t.view.state().kind == ViewKind::Input {
                Ok(text::Text {
                    key: self.key,
                    source: text::Source::View(self.id),
                }
                .into())
            } else {
                none()
            };
        }
        if matches!(pattern, UIA_GridItemPatternId | UIA_TableItemPatternId) {
            return if table::cell_info(&t.view).is_some() {
                Ok(self.to_object().to_interface())
            } else {
                none()
            };
        }
        let supported = supports_pattern(&t.view.state(), pattern);
        if supported {
            Ok(self.to_object().to_interface())
        } else {
            none()
        }
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let t = self.target()?;
        let view = &t.view;
        let Some(control) = control_of(view) else {
            return Err(not_available());
        };
        let var = match property {
            UIA_ControlTypePropertyId => Var::i32(control_type(control).0),
            UIA_NamePropertyId => Var::opt_str(super::name_of(view).as_deref()),
            UIA_ControllerForPropertyId => {
                controller_for(self.key, &view.state().props.accessibility.controls)?
            }
            UIA_LocalizedControlTypePropertyId => {
                // A button with a pressed state is a toggle button, as
                // browsers name ARIA's `aria-pressed`.
                let toggle = control == Control::Button
                    && view.state().props.accessibility.state.pressed.is_some();
                Var::opt_str(if toggle {
                    Some("toggle button")
                } else {
                    control.localized()
                })
            }
            UIA_AutomationIdPropertyId => Var::opt_str(view.state().props.test_id.as_deref()),
            UIA_HelpTextPropertyId => {
                let s = view.state();
                Var::opt_str(super::help_of(&s.props.accessibility, Some(control)).as_deref())
            }
            UIA_FullDescriptionPropertyId => {
                Var::opt_str(view.state().props.accessibility.description.as_deref())
            }
            UIA_IsEnabledPropertyId => Var::bool(!view.state().props.accessibility.state.disabled),
            UIA_IsKeyboardFocusablePropertyId => {
                let has_focus = super::keyboard_focused_in(&t.surface, window_of(&t.surface, view))
                    .is_some_and(|f| f == *view);
                Var::bool(is_keyboard_focusable(&view.state(), control) || has_focus)
            }
            UIA_HasKeyboardFocusPropertyId => {
                let window = window_of(&t.surface, view);
                Var::bool(
                    super::keyboard_focused_in(&t.surface, window).is_some_and(|f| f == *view),
                )
            }
            UIA_IsOffscreenPropertyId => {
                Var::bool(placement(view).and_then(|p| p.visible).is_none())
            }
            UIA_IsPasswordPropertyId => Var::bool(
                crate::text_input::accessible_flags(view).is_some_and(|(_, password)| password),
            ),
            UIA_ItemStatusPropertyId if view.state().props.accessibility.state.busy => {
                Var::str("busy")
            }
            // An element in a live region is live too (the region may be a
            // plain view, which exposes no element).
            UIA_LiveSettingPropertyId => match super::live_region(view) {
                nsh_core::LiveRegion::None => Var::empty(),
                nsh_core::LiveRegion::Polite => Var::i32(Polite.0),
                nsh_core::LiveRegion::Assertive => Var::i32(Assertive.0),
            },
            UIA_HeadingLevelPropertyId if control == Control::Heading => {
                Var::i32(heading_level_id(view.state().props.accessibility.level))
            }
            UIA_LevelPropertyId if control == Control::TreeItem => {
                tree_level_var(view.state().props.accessibility.level)
            }
            UIA_LandmarkTypePropertyId => match control {
                Control::Navigation => Var::i32(UIA_NavigationLandmarkTypeId.0),
                Control::Region => Var::i32(UIA_CustomLandmarkTypeId.0),
                _ => Var::empty(),
            },
            UIA_LocalizedLandmarkTypePropertyId if control == Control::Region => Var::str("region"),
            // Narrator says "dialog" and the name as the focus enters one.
            UIA_IsDialogPropertyId => {
                Var::bool(matches!(control, Control::Dialog | Control::AlertDialog))
            }
            UIA_AriaPropertiesPropertyId => {
                Var::opt_str(aria_properties(&view.state().props.accessibility.state).as_deref())
            }
            // ARIA's `aria-invalid`, as browsers expose it; valid is UIA's
            // default.
            UIA_IsDataValidForFormPropertyId if view.state().props.accessibility.state.invalid => {
                Var::bool(false)
            }
            UIA_FrameworkIdPropertyId | UIA_ProviderDescriptionPropertyId => Var::str("nsh"),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => Var::bool(true),
            _ => Var::empty(),
        };
        Ok(var.into_raw())
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

impl IRawElementProviderFragment_Impl for Element_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let t = self.target()?;
        let view = &t.view;
        let found = match direction {
            NavigateDirection_Parent => {
                // An open popup's top elements are its tree's root's
                // children, not their window's.
                let tree = tree_of(&t.surface, view);
                return Ok(match super::parent_element(view) {
                    Some(p)
                        if tree_of(&t.surface, &p) == tree
                            && !behind_modal(&t.surface, tree, &p) =>
                    {
                        element(self.key, &p)
                    }
                    _ => Root {
                        key: self.key,
                        window: tree,
                    }
                    .into(),
                });
            }
            NavigateDirection_FirstChild => {
                if let Some(kids) = text_children(view) {
                    return match kids.first() {
                        Some(child) => Ok(text_child_fragment(self.key, view.id(), child)),
                        None => none(),
                    };
                }
                with_cached_siblings(
                    SiblingKey::Parent(view.ptr_id()),
                    || super::element_children(view, false),
                    CachedSiblings::first,
                )
            }
            NavigateDirection_LastChild => {
                if let Some(kids) = text_children(view) {
                    return match kids.last() {
                        Some(child) => Ok(text_child_fragment(self.key, view.id(), child)),
                        None => none(),
                    };
                }
                with_cached_siblings(
                    SiblingKey::Parent(view.ptr_id()),
                    || super::element_children(view, false),
                    CachedSiblings::last,
                )
            }
            NavigateDirection_NextSibling | NavigateDirection_PreviousSibling => {
                let tree = tree_of(&t.surface, view);
                let inner = |p: &NshView| {
                    tree_of(&t.surface, p) == tree && !behind_modal(&t.surface, tree, p)
                };
                let parent = super::parent_element(view).filter(inner);
                let next = direction == NavigateDirection_NextSibling;
                let (is_last, sibling) = match parent {
                    Some(p) => {
                        if let Some(kids) = text_children(&p) {
                            let pos = kids
                                .iter()
                                .position(|c| matches!(c, TextChild::View(v) if v == view));
                            let found = pos.and_then(|i| {
                                if next {
                                    kids.get(i + 1)
                                } else {
                                    i.checked_sub(1).and_then(|j| kids.get(j))
                                }
                            });
                            return match found {
                                Some(child) => Ok(text_child_fragment(self.key, p.id(), child)),
                                None => none(),
                            };
                        }
                        with_cached_siblings(
                            SiblingKey::Parent(p.ptr_id()),
                            || super::element_children(&p, false),
                            |kids| (false, kids.step(view, next)),
                        )
                    }
                    None => with_cached_siblings(
                        SiblingKey::Top(self.key, tree),
                        || top_elements(&t.surface, tree),
                        |kids| (next && kids.is_last(view), kids.step(view, next)),
                    ),
                };
                // The dev host's update prompt follows the last top
                // element.
                if is_last && let Some(prompt) = prompt_fragment(self.key, tree) {
                    return Ok(prompt);
                }
                sibling
            }
            _ => None,
        };
        match found {
            Some(v) => Ok(element(self.key, &v)),
            None => none(),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        let id = runtime_id(self.id);
        // SAFETY: a new array of two VT_I4 elements, filled in place and
        // handed over to the caller.
        unsafe {
            let array = SafeArrayCreateVector(VT_I4, 0, id.len() as u32);
            if array.is_null() {
                return Err(Error::from_hresult(
                    windows::Win32::Foundation::E_OUTOFMEMORY,
                ));
            }
            for (i, v) in id.iter().enumerate() {
                let index = i as i32;
                SafeArrayPutElement(array, &index, (v as *const i32).cast())?;
            }
            Ok(array)
        }
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let t = self.target()?;
        // An editor's keyboard sink is a 1-point field at the caret: it
        // stands for the editor, whose box is its parent's.
        let framed = if super::is_editor_sink(&t.view.state()) {
            t.view.parent_view().unwrap_or_else(|| t.view.clone())
        } else {
            t.view.clone()
        };
        let Some(Placement { bounds, .. }) = placement(&framed) else {
            return Ok(UiaRect::default());
        };
        Ok(area_to_uia_rect(&t.surface, &t.view, bounds))
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        let t = self.enabled()?;
        if t.view.kind() == ViewKind::Input {
            crate::text_input::focus(&t.view);
            super::focus_changed(&t.surface, &t.view);
        } else if !crate::keyboard::focus_control(&t.surface, &t.view) {
            // A stop of the keyboard takes the focus as Tab gives it; the
            // others keep UI Automation's focus alone.
            super::focus(&t.surface, &t.view, super::FocusedBy::Client);
        }
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        let t = self.target()?;
        Ok(Root {
            key: self.key,
            window: tree_of(&t.surface, &t.view),
        }
        .into())
    }
}

// `ShowContextMenu`: what screen readers and other clients open an
// element's context menu with.
impl IRawElementProviderSimple2_Impl for Element_Impl {
    fn ShowContextMenu(&self) -> Result<()> {
        let t = self.enabled()?;
        if !crate::input::show_context_menu(&t.surface, &t.view) {
            return Err(not_supported());
        }
        Ok(())
    }
}

impl IInvokeProvider_Impl for Element_Impl {
    fn Invoke(&self) -> Result<()> {
        let t = self.enabled()?;
        if !super::activate(&t.surface, &t.view) {
            return Err(not_supported());
        }
        let p = simple(self.key, Some(&t.view));
        // SAFETY: plain call.
        let _ = unsafe { UiaRaiseAutomationEvent(&p, UIA_Invoke_InvokedEventId) };
        Ok(())
    }
}

impl IValueProvider_Impl for Element_Impl {
    fn SetValue(&self, value: &PCWSTR) -> Result<()> {
        let t = self.enabled()?;
        // SAFETY: UIA passes a NUL-terminated string.
        let text = unsafe { value.to_string() }.map_err(|_| not_supported())?;
        if crate::text_input::set_accessible_value(&t.surface, &t.view, &text) {
            Ok(())
        } else {
            Err(not_enabled())
        }
    }

    fn Value(&self) -> Result<BSTR> {
        let t = self.target()?;
        let text = crate::text_input::accessible_utf16(&t.view)
            .map(|(w, _)| BSTR::from_wide(&w))
            .unwrap_or_default();
        Ok(text)
    }

    fn IsReadOnly(&self) -> Result<BOOL> {
        let t = self.target()?;
        let read_only =
            crate::text_input::accessible_flags(&t.view).is_none_or(|(read_only, _)| read_only);
        Ok(read_only.into())
    }
}

impl IRangeValueProvider_Impl for Element_Impl {
    fn SetValue(&self, value: f64) -> Result<()> {
        let (t, (_, _, now)) = self.range()?;
        t.accepts_actions()?;
        // Apps change their value in steps: one step toward the target.
        let name = if value > now {
            "increment"
        } else if value < now {
            "decrement"
        } else {
            return Ok(());
        };
        if super::action_or_press(&t.surface, &t.view, name, false) {
            Ok(())
        } else {
            Err(not_enabled())
        }
    }

    fn Value(&self) -> Result<f64> {
        Ok(self.range()?.1.2)
    }

    fn IsReadOnly(&self) -> Result<BOOL> {
        let (t, _) = self.range()?;
        let s = t.view.state();
        let adjustable = s
            .props
            .accessibility
            .actions
            .iter()
            .any(|a| &*a.name == "increment" || &*a.name == "decrement");
        Ok((!adjustable).into())
    }

    fn Maximum(&self) -> Result<f64> {
        Ok(self.range()?.1.1)
    }

    fn Minimum(&self) -> Result<f64> {
        Ok(self.range()?.1.0)
    }

    fn LargeChange(&self) -> Result<f64> {
        let (min, max, _) = self.range()?.1;
        Ok((max - min) / 5.0)
    }

    fn SmallChange(&self) -> Result<f64> {
        let (min, max, _) = self.range()?.1;
        Ok((max - min) / 20.0)
    }
}

impl IToggleProvider_Impl for Element_Impl {
    fn Toggle(&self) -> Result<()> {
        let t = self.enabled()?;
        if super::activate(&t.surface, &t.view) {
            Ok(())
        } else {
            Err(not_supported())
        }
    }

    fn ToggleState(&self) -> Result<ToggleState> {
        let t = self.target()?;
        let s = t.view.state();
        Ok(toggle_state(toggled_as(
            &s.props.accessibility,
            control_of(&t.view),
        )))
    }
}

impl Element_Impl {
    /// Expands (or collapses) with the `expand` (`collapse`) action, else
    /// as a tap would.
    fn expand(&self, expand: bool) -> Result<()> {
        let t = self.enabled()?;
        let state = t.view.state().props.accessibility.state.expanded;
        if state == Some(expand) {
            return Ok(());
        }
        let name = if expand { "expand" } else { "collapse" };
        if super::action_or_press(&t.surface, &t.view, name, false)
            || super::activate(&t.surface, &t.view)
        {
            Ok(())
        } else {
            Err(not_supported())
        }
    }

    /// Selects (or deselects) as a tap would.
    fn select(&self, select: bool) -> Result<()> {
        let t = self.enabled()?;
        if is_selected(&t.view.state().props.accessibility, control_of(&t.view)) == select {
            return Ok(());
        }
        if super::activate(&t.surface, &t.view) {
            Ok(())
        } else {
            Err(not_supported())
        }
    }
}

impl IExpandCollapseProvider_Impl for Element_Impl {
    fn Expand(&self) -> Result<()> {
        self.expand(true)
    }

    fn Collapse(&self) -> Result<()> {
        self.expand(false)
    }

    fn ExpandCollapseState(&self) -> Result<ExpandCollapseState> {
        let t = self.target()?;
        Ok(expand_state(
            t.view.state().props.accessibility.state.expanded,
        ))
    }
}

impl ISelectionItemProvider_Impl for Element_Impl {
    fn Select(&self) -> Result<()> {
        self.select(true)
    }

    fn AddToSelection(&self) -> Result<()> {
        self.select(true)
    }

    fn RemoveFromSelection(&self) -> Result<()> {
        self.select(false)
    }

    fn IsSelected(&self) -> Result<BOOL> {
        let t = self.target()?;
        Ok(is_selected(&t.view.state().props.accessibility, control_of(&t.view)).into())
    }

    fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
        let t = self.target()?;
        match super::parent_element(&t.view) {
            Some(p) => Ok(simple(self.key, Some(&p))),
            None => none(),
        }
    }
}

impl IScrollProvider_Impl for Element_Impl {
    fn Scroll(&self, horizontal: ScrollAmount, vertical: ScrollAmount) -> Result<()> {
        let m = self.scroll_metrics()?;
        let x = (m.offset.0 + scroll_step(horizontal, m.viewport.0)).clamp(0.0, m.max.0);
        let y = (m.offset.1 + scroll_step(vertical, m.viewport.1)).clamp(0.0, m.max.1);
        self.scroll_to(x, y)
    }

    fn SetScrollPercent(&self, horizontal: f64, vertical: f64) -> Result<()> {
        let m = self.scroll_metrics()?;
        let at = |p: f64, offset: f32, max: f32| {
            if p == UIA_ScrollPatternNoScroll {
                offset
            } else {
                (p.clamp(0.0, 100.0) as f32 / 100.0) * max
            }
        };
        self.scroll_to(
            at(horizontal, m.offset.0, m.max.0),
            at(vertical, m.offset.1, m.max.1),
        )
    }

    fn HorizontalScrollPercent(&self) -> Result<f64> {
        let m = self.scroll_metrics()?;
        Ok(percent(m.offset.0, m.max.0))
    }

    fn VerticalScrollPercent(&self) -> Result<f64> {
        let m = self.scroll_metrics()?;
        Ok(percent(m.offset.1, m.max.1))
    }

    fn HorizontalViewSize(&self) -> Result<f64> {
        let m = self.scroll_metrics()?;
        Ok(view_size(m.viewport.0, m.extent.0))
    }

    fn VerticalViewSize(&self) -> Result<f64> {
        let m = self.scroll_metrics()?;
        Ok(view_size(m.viewport.1, m.extent.1))
    }

    fn HorizontallyScrollable(&self) -> Result<BOOL> {
        Ok((self.scroll_metrics()?.max.0 > 0.0).into())
    }

    fn VerticallyScrollable(&self) -> Result<BOOL> {
        Ok((self.scroll_metrics()?.max.1 > 0.0).into())
    }
}

impl IGridProvider_Impl for Element_Impl {
    fn GetItem(&self, row: i32, column: i32) -> Result<IRawElementProviderSimple> {
        let t = self.target()?;
        match table::item(&t.view, row, column).ok_or_else(not_supported)? {
            table::ItemLookup::Found(v) => Ok(simple(self.key, Some(&v))),
            table::ItemLookup::Empty => none(),
            table::ItemLookup::OutOfRange => Err(Error::from_hresult(E_INVALIDARG)),
        }
    }

    fn RowCount(&self) -> Result<i32> {
        let t = self.target()?;
        let (rows, _) = table::dimensions(&t.view).ok_or_else(not_supported)?;
        Ok(rows as i32)
    }

    fn ColumnCount(&self) -> Result<i32> {
        let t = self.target()?;
        let (_, cols) = table::dimensions(&t.view).ok_or_else(not_supported)?;
        Ok(cols as i32)
    }
}

impl ITableProvider_Impl for Element_Impl {
    fn GetRowHeaders(&self) -> Result<*mut SAFEARRAY> {
        let t = self.target()?;
        if !table::is_table(&t.view) {
            return Err(not_supported());
        }
        providers_safearray(&[])
    }

    fn GetColumnHeaders(&self) -> Result<*mut SAFEARRAY> {
        let t = self.target()?;
        let headers = table::table_column_headers(&t.view).ok_or_else(not_supported)?;
        let providers: Vec<_> = headers.iter().map(|v| simple(self.key, Some(v))).collect();
        providers_safearray(&providers)
    }

    fn RowOrColumnMajor(&self) -> Result<RowOrColumnMajor> {
        let t = self.target()?;
        if !table::is_table(&t.view) {
            return Err(not_supported());
        }
        Ok(RowOrColumnMajor_RowMajor)
    }
}

impl IGridItemProvider_Impl for Element_Impl {
    fn Row(&self) -> Result<i32> {
        let t = self.target()?;
        let info = table::cell_info(&t.view).ok_or_else(not_supported)?;
        Ok(info.row as i32)
    }

    fn Column(&self) -> Result<i32> {
        let t = self.target()?;
        let info = table::cell_info(&t.view).ok_or_else(not_supported)?;
        Ok(info.column as i32)
    }

    fn RowSpan(&self) -> Result<i32> {
        let t = self.target()?;
        if table::cell_info(&t.view).is_none() {
            return Err(not_supported());
        }
        Ok(1)
    }

    fn ColumnSpan(&self) -> Result<i32> {
        let t = self.target()?;
        if table::cell_info(&t.view).is_none() {
            return Err(not_supported());
        }
        Ok(1)
    }

    fn ContainingGrid(&self) -> Result<IRawElementProviderSimple> {
        let t = self.target()?;
        let info = table::cell_info(&t.view).ok_or_else(not_supported)?;
        Ok(simple(self.key, Some(&info.table)))
    }
}

impl ITableItemProvider_Impl for Element_Impl {
    fn GetRowHeaderItems(&self) -> Result<*mut SAFEARRAY> {
        let t = self.target()?;
        if table::cell_info(&t.view).is_none() {
            return Err(not_supported());
        }
        providers_safearray(&[])
    }

    fn GetColumnHeaderItems(&self) -> Result<*mut SAFEARRAY> {
        let t = self.target()?;
        let headers = table::cell_column_headers(&t.view).ok_or_else(not_supported)?;
        let providers: Vec<_> = headers.iter().map(|v| simple(self.key, Some(v))).collect();
        providers_safearray(&providers)
    }
}

/// The part of the content the viewport shows, in percent.
fn view_size(viewport: f32, extent: f32) -> f64 {
    if extent <= 0.0 {
        100.0
    } else {
        (viewport / extent * 100.0).min(100.0) as f64
    }
}

/// Converts `bounds` (root points of `view`'s window) into screen pixels.
fn area_to_uia_rect(surface: &Surface, view: &NshView, bounds: Area) -> UiaRect {
    let id = window_of(surface, view);
    let Some((_, hwnd)) = window(surface, id) else {
        return UiaRect::default();
    };
    let scale = scale_in(surface, id, hwnd) as f64;
    let (ox, oy) = client_origin(hwnd);
    UiaRect {
        left: ox + bounds.0 as f64 * scale,
        top: oy + bounds.1 as f64 * scale,
        width: bounds.2 as f64 * scale,
        height: bounds.3 as f64 * scale,
    }
}

// --- Inline text spans and links -------------------------------------------

enum TextChild {
    View(NshView),
    Span(SpanId),
}

fn text_children(view: &NshView) -> Option<Vec<TextChild>> {
    let snap = super::text_spans::snapshot(view)?;
    let views = super::element_children(view, false);
    if views.is_empty() {
        return Some(snap.parts.iter().map(|p| TextChild::Span(p.id)).collect());
    }
    let parts = snap
        .parts
        .iter()
        .map(|p| (p.range.start, TextChild::Span(p.id)))
        .collect();
    let inline = views
        .into_iter()
        .map(|v| {
            (
                super::text_spans::inline_offset(view, &v),
                TextChild::View(v),
            )
        })
        .collect();
    Some(super::text_spans::reading_order(parts, inline))
}

fn text_child_fragment(key: u64, owner: NodeId, child: &TextChild) -> IRawElementProviderFragment {
    match child {
        TextChild::View(v) => element(key, v),
        TextChild::Span(span) => TextSpan {
            key,
            owner,
            span: *span,
        }
        .into(),
    }
}

fn resolve_span(key: u64, owner: NodeId, span: SpanId) -> Result<(Target, SpanPart)> {
    let t = target(key, owner)?;
    let part = super::text_spans::resolve(&t.view, span).ok_or_else(not_available)?;
    Ok((t, part))
}

fn span_placement(view: &NshView, range: Range<u32>) -> Option<(Area, bool)> {
    let local = {
        let s = view.try_state()?;
        crate::text::range_bounds(&s, range.start, range.end)?
    };
    let p = placement(view)?;
    let root_bounds = p.to_root.bounds(
        local.origin.x.0,
        local.origin.y.0,
        local.size.width.0,
        local.size.height.0,
    )?;
    let visible = p.visible.is_some_and(|clip| {
        let shown = intersect(root_bounds, clip);
        shown.2 > 0.0 && shown.3 > 0.0
    });
    Some((root_bounds, visible))
}

fn span_is_pressable(view: &NshView, node: NodeId) -> bool {
    view.try_state().is_some_and(|s| {
        s.text.as_ref().is_some_and(|t| {
            t.text
                .links
                .iter()
                .any(|link| link.node == node && link.events.contains(EventKind::Press))
        })
    })
}

/// An inline pressable link or plain text stretch inside a text view.
#[implement(
    IRawElementProviderSimple,
    IRawElementProviderSimple2,
    IRawElementProviderFragment,
    IInvokeProvider
)]
struct TextSpan {
    key: u64,
    owner: NodeId,
    span: SpanId,
}

impl TextSpan_Impl {
    fn resolve(&self) -> Result<(Target, SpanPart)> {
        resolve_span(self.key, self.owner, self.span)
    }
}

impl IRawElementProviderSimple_Impl for TextSpan_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        let _ = self.resolve()?;
        if pattern == UIA_InvokePatternId && self.span.node.is_some() {
            Ok(self.to_object().to_interface())
        } else {
            none()
        }
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let (t, part) = self.resolve()?;
        let disabled = t.view.state().props.accessibility.state.disabled;
        let var = match property {
            UIA_ControlTypePropertyId => Var::i32(if self.span.node.is_some() {
                UIA_HyperlinkControlTypeId.0
            } else {
                UIA_TextControlTypeId.0
            }),
            UIA_NamePropertyId => Var::str(&part.label),
            UIA_IsEnabledPropertyId => {
                let enabled = !disabled
                    && self
                        .span
                        .node
                        .is_none_or(|node| span_is_pressable(&t.view, node));
                Var::bool(enabled)
            }
            UIA_IsKeyboardFocusablePropertyId | UIA_HasKeyboardFocusPropertyId => Var::bool(false),
            UIA_IsOffscreenPropertyId => {
                Var::bool(!span_placement(&t.view, part.range).is_some_and(|(_, visible)| visible))
            }
            UIA_LiveSettingPropertyId => match super::live_region(&t.view) {
                nsh_core::LiveRegion::None => Var::empty(),
                nsh_core::LiveRegion::Polite => Var::i32(Polite.0),
                nsh_core::LiveRegion::Assertive => Var::i32(Assertive.0),
            },
            UIA_FrameworkIdPropertyId | UIA_ProviderDescriptionPropertyId => Var::str("nsh"),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => Var::bool(true),
            _ => Var::empty(),
        };
        Ok(var.into_raw())
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

impl IRawElementProviderSimple2_Impl for TextSpan_Impl {
    fn ShowContextMenu(&self) -> Result<()> {
        let (t, part) = self.resolve()?;
        t.accepts_actions()?;
        if !crate::input::show_context_menu_span(&t.surface, &t.view, self.span.node, part.range) {
            return Err(not_supported());
        }
        Ok(())
    }
}

impl IRawElementProviderFragment_Impl for TextSpan_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let (t, _) = self.resolve()?;
        match direction {
            NavigateDirection_Parent => Ok(element(self.key, &t.view)),
            NavigateDirection_NextSibling | NavigateDirection_PreviousSibling => {
                let Some(kids) = text_children(&t.view) else {
                    return none();
                };
                let pos = kids
                    .iter()
                    .position(|c| matches!(c, TextChild::Span(span) if *span == self.span));
                let found = pos.and_then(|i| {
                    if direction == NavigateDirection_NextSibling {
                        kids.get(i + 1)
                    } else {
                        i.checked_sub(1).and_then(|j| kids.get(j))
                    }
                });
                match found {
                    Some(child) => Ok(text_child_fragment(self.key, self.owner, child)),
                    None => none(),
                }
            }
            _ => none(),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        let (kind, node) = match self.span.node {
            Some(node) => (1, node as i32),
            None => (0, 0),
        };
        // Six parts: disjoint from views (2), dev prompt (3), dialogs (4),
        // and dialog parts (5).
        make_runtime_id_array(&[
            UiaAppendRuntimeId as i32,
            -4,
            self.owner as i32,
            kind,
            node,
            self.span.ordinal as i32,
        ])
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let (t, part) = self.resolve()?;
        let Some((bounds, _)) = span_placement(&t.view, part.range) else {
            return Ok(UiaRect::default());
        };
        Ok(area_to_uia_rect(&t.surface, &t.view, bounds))
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        let (t, _) = self.resolve()?;
        t.accepts_actions()?;
        super::focus_span(&t.surface, &t.view, self.span);
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        let (t, _) = self.resolve()?;
        Ok(Root {
            key: self.key,
            window: tree_of(&t.surface, &t.view),
        }
        .into())
    }
}

impl IInvokeProvider_Impl for TextSpan_Impl {
    fn Invoke(&self) -> Result<()> {
        let (t, _) = self.resolve()?;
        let Some(node) = self.span.node else {
            return Err(not_supported());
        };
        t.accepts_actions()?;
        if !super::activate_span(&t.surface, &t.view, node) {
            return Err(not_supported());
        }
        let p: IRawElementProviderSimple = self.to_object().to_interface();
        // SAFETY: plain call.
        let _ = unsafe { UiaRaiseAutomationEvent(&p, UIA_Invoke_InvokedEventId) };
        Ok(())
    }
}

// --- The dev host's update prompt -------------------------------------------

/// The update prompt of window `window`, when the dev host shows one there.
#[cfg(feature = "dev")]
fn prompt_fragment(key: u64, window: NodeId) -> Option<IRawElementProviderFragment> {
    crate::dev::prompt_element(key)
        .filter(|p| p.window == window)
        .map(|_| Prompt { key }.into())
}

/// The update prompt, when it is at `p` (client pixels) in window `window`.
#[cfg(feature = "dev")]
fn prompt_at(key: u64, window: NodeId, p: POINT) -> Option<IRawElementProviderFragment> {
    let e = crate::dev::prompt_element(key).filter(|e| e.window == window)?;
    let r = e.rect?;
    (p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom)
        .then(|| Prompt { key }.into())
}

/// The update prompt, when it has the keyboard focus in window `window`.
#[cfg(feature = "dev")]
fn prompt_focus(key: u64, window: NodeId) -> Option<IRawElementProviderFragment> {
    crate::dev::prompt_element(key)
        .filter(|e| e.window == window && e.focused)
        .map(|_| Prompt { key }.into())
}

#[cfg(not(feature = "dev"))]
fn prompt_fragment(_key: u64, _window: NodeId) -> Option<IRawElementProviderFragment> {
    None
}

#[cfg(not(feature = "dev"))]
fn prompt_at(_key: u64, _window: NodeId, _p: POINT) -> Option<IRawElementProviderFragment> {
    None
}

#[cfg(not(feature = "dev"))]
fn prompt_focus(_key: u64, _window: NodeId) -> Option<IRawElementProviderFragment> {
    None
}

/// Whether the dev host's update prompt holds focus in `window`.
pub(super) fn is_prompt_focused(surface: &Surface, window: NodeId) -> bool {
    prompt_focus(surface.key(), window).is_some()
}

/// The update prompt showed: the window's tree changed, and assistive
/// technologies say what it offers.
#[cfg(feature = "dev")]
pub(super) fn prompt_shown(surface: &Rc<Surface>) {
    structure_changed(surface);
    let p: IRawElementProviderSimple = Prompt { key: surface.key() }.into();
    let text = format!(
        "{}. Press {} or F6.",
        crate::dev::PROMPT_NAME,
        crate::dev::PROMPT_KEYS
    );
    // SAFETY: the strings live through the call.
    let _ = unsafe {
        UiaRaiseNotificationEvent(
            &p,
            NotificationKind_ActionCompleted,
            NotificationProcessing_ImportantMostRecent,
            &BSTR::from(text),
            &BSTR::from("nsh.dev.update"),
        )
    };
}

/// The update prompt took the keyboard focus.
#[cfg(feature = "dev")]
pub(super) fn prompt_focused(surface: &Rc<Surface>) {
    let p: IRawElementProviderSimple = Prompt { key: surface.key() }.into();
    // SAFETY: plain call.
    let _ = unsafe { UiaRaiseAutomationEvent(&p, UIA_AutomationFocusChangedEventId) };
}

/// The dev host's update prompt: a button after the app's elements, in the
/// window it shows in. It holds only the surface's key: each call asks the
/// dev host again, and a prompt that went away is not available.
#[cfg(feature = "dev")]
#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IInvokeProvider
)]
struct Prompt {
    key: u64,
}

#[cfg(feature = "dev")]
impl Prompt_Impl {
    fn shown(&self) -> Result<(Rc<Surface>, crate::dev::PromptElement)> {
        let surface = surface_of(self.key)?;
        let e = crate::dev::prompt_element(self.key).ok_or_else(not_available)?;
        Ok((surface, e))
    }
}

#[cfg(feature = "dev")]
impl IRawElementProviderSimple_Impl for Prompt_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        self.shown()?;
        if pattern == UIA_InvokePatternId {
            let p: IInvokeProvider = Prompt { key: self.key }.into();
            return Ok(p.into());
        }
        none()
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let (_, e) = self.shown()?;
        Ok(match property {
            UIA_ControlTypePropertyId => Var::i32(UIA_ButtonControlTypeId.0),
            UIA_NamePropertyId => Var::str(crate::dev::PROMPT_NAME),
            UIA_AcceleratorKeyPropertyId => Var::str(crate::dev::PROMPT_KEYS),
            UIA_AutomationIdPropertyId => Var::str("nsh.dev.reload"),
            UIA_IsEnabledPropertyId
            | UIA_IsKeyboardFocusablePropertyId
            | UIA_IsControlElementPropertyId
            | UIA_IsContentElementPropertyId => Var::bool(true),
            UIA_HasKeyboardFocusPropertyId => Var::bool(e.focused),
            UIA_IsOffscreenPropertyId => Var::bool(e.rect.is_none()),
            UIA_FrameworkIdPropertyId | UIA_ProviderDescriptionPropertyId => Var::str("nsh"),
            _ => Var::empty(),
        }
        .into_raw())
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

#[cfg(feature = "dev")]
impl IRawElementProviderFragment_Impl for Prompt_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let (surface, e) = self.shown()?;
        match direction {
            NavigateDirection_Parent => Ok(Root {
                key: self.key,
                window: e.window,
            }
            .into()),
            NavigateDirection_PreviousSibling => {
                if let Some(dialog) = system_dialog_fragment(&surface, self.key, e.window) {
                    return Ok(dialog);
                }
                match with_cached_siblings(
                    SiblingKey::Top(self.key, e.window),
                    || top_elements(&surface, e.window),
                    CachedSiblings::last,
                ) {
                    Some(v) => Ok(element(self.key, &v)),
                    None => none(),
                }
            }
            _ => none(),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        // Three parts: no view's id (two parts) is the same.
        let id = [UiaAppendRuntimeId as i32, -1, 1];
        // SAFETY: a new array of VT_I4 elements, filled in place and
        // handed over to the caller.
        unsafe {
            let array = SafeArrayCreateVector(VT_I4, 0, id.len() as u32);
            if array.is_null() {
                return Err(Error::from_hresult(
                    windows::Win32::Foundation::E_OUTOFMEMORY,
                ));
            }
            for (i, v) in id.iter().enumerate() {
                let index = i as i32;
                SafeArrayPutElement(array, &index, (v as *const i32).cast())?;
            }
            Ok(array)
        }
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let (surface, e) = self.shown()?;
        let (Some(r), Some((_, hwnd))) = (e.rect, window(&surface, e.window)) else {
            return Ok(UiaRect::default());
        };
        let (ox, oy) = client_origin(hwnd);
        Ok(UiaRect {
            left: ox + r.left as f64,
            top: oy + r.top as f64,
            width: (r.right - r.left) as f64,
            height: (r.bottom - r.top) as f64,
        })
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        self.shown()?;
        crate::dev::focus_prompt(self.key);
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        let (_, e) = self.shown()?;
        Ok(Root {
            key: self.key,
            window: e.window,
        }
        .into())
    }
}

#[cfg(feature = "dev")]
impl IInvokeProvider_Impl for Prompt_Impl {
    fn Invoke(&self) -> Result<()> {
        self.shown()?;
        let p: IRawElementProviderSimple = Prompt { key: self.key }.into();
        // SAFETY: plain call.
        let _ = unsafe { UiaRaiseAutomationEvent(&p, UIA_Invoke_InvokedEventId) };
        crate::dev::invoke_prompt(self.key);
        Ok(())
    }
}

// --- Drawn alert dialogs and action sheets ---------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogPart {
    Title,
    Message,
    Input,
    Button(usize),
}

fn dialog_children(dialog: &crate::system::DialogAccess) -> Vec<DialogPart> {
    let mut children = Vec::with_capacity(dialog.order.len() + 3);
    if dialog.title.as_deref().is_some_and(|t| !t.is_empty()) {
        children.push(DialogPart::Title);
    }
    if dialog.message.as_deref().is_some_and(|m| !m.is_empty()) {
        children.push(DialogPart::Message);
    }
    if dialog.input.is_some() {
        children.push(DialogPart::Input);
    }
    for &index in &dialog.order {
        if index < dialog.labels.len() {
            children.push(DialogPart::Button(index));
        }
    }
    children
}

fn system_dialog_fragment(
    surface: &Surface,
    key: u64,
    window: NodeId,
) -> Option<IRawElementProviderFragment> {
    let dialog = crate::system::active_dialog(surface, window)?;
    Some(
        SystemDialog {
            key,
            serial: dialog.serial,
        }
        .into(),
    )
}

fn system_dialog_focus(
    surface: &Surface,
    key: u64,
    window: NodeId,
) -> Option<IRawElementProviderFragment> {
    let dialog = crate::system::active_dialog(surface, window)?;
    Some(match dialog.focus {
        Some(crate::system::DialogFocus::Input) if dialog.input.is_some() => SystemDialogPart {
            key,
            serial: dialog.serial,
            part: DialogPart::Input,
        }
        .into(),
        Some(crate::system::DialogFocus::Button(index)) if index < dialog.labels.len() => {
            SystemDialogPart {
                key,
                serial: dialog.serial,
                part: DialogPart::Button(index),
            }
            .into()
        }
        _ => SystemDialog {
            key,
            serial: dialog.serial,
        }
        .into(),
    })
}

fn contains_point(r: &nsh_core::Bounds<Points>, x: f32, y: f32) -> bool {
    x >= r.origin.x.0
        && y >= r.origin.y.0
        && x < r.origin.x.0 + r.size.width.0
        && y < r.origin.y.0 + r.size.height.0
}

fn system_dialog_hit(
    key: u64,
    dialog: &crate::system::DialogAccess,
    px: f32,
    py: f32,
) -> Option<IRawElementProviderFragment> {
    if dialog
        .input
        .as_ref()
        .and_then(|i| i.rect.as_ref())
        .is_some_and(|r| contains_point(r, px, py))
    {
        return Some(
            SystemDialogPart {
                key,
                serial: dialog.serial,
                part: DialogPart::Input,
            }
            .into(),
        );
    }
    if let Some(index) = dialog
        .buttons
        .iter()
        .position(|r| contains_point(r, px, py))
        && index < dialog.labels.len()
    {
        return Some(
            SystemDialogPart {
                key,
                serial: dialog.serial,
                part: DialogPart::Button(index),
            }
            .into(),
        );
    }
    if dialog.title.as_deref().is_some_and(|t| !t.is_empty())
        && dialog
            .title_rect
            .as_ref()
            .is_some_and(|r| contains_point(r, px, py))
    {
        return Some(
            SystemDialogPart {
                key,
                serial: dialog.serial,
                part: DialogPart::Title,
            }
            .into(),
        );
    }
    if dialog.message.as_deref().is_some_and(|m| !m.is_empty())
        && dialog
            .message_rect
            .as_ref()
            .is_some_and(|r| contains_point(r, px, py))
    {
        return Some(
            SystemDialogPart {
                key,
                serial: dialog.serial,
                part: DialogPart::Message,
            }
            .into(),
        );
    }
    dialog
        .cards
        .iter()
        .any(|r| contains_point(r, px, py))
        .then(|| {
            SystemDialog {
                key,
                serial: dialog.serial,
            }
            .into()
        })
}

fn bounds_to_uia_rect(surface: &Surface, id: NodeId, bounds: nsh_core::Bounds<Points>) -> UiaRect {
    let Some((_, hwnd)) = window(surface, id) else {
        return UiaRect::default();
    };
    let scale = scale_in(surface, id, hwnd) as f64;
    let (ox, oy) = client_origin(hwnd);
    UiaRect {
        left: ox + bounds.origin.x.0 as f64 * scale,
        top: oy + bounds.origin.y.0 as f64 * scale,
        width: bounds.size.width.0 as f64 * scale,
        height: bounds.size.height.0 as f64 * scale,
    }
}

fn cards_union(cards: &[nsh_core::Bounds<Points>]) -> Option<nsh_core::Bounds<Points>> {
    let first = *cards.first()?;
    let mut left = first.origin.x.0;
    let mut top = first.origin.y.0;
    let mut right = left + first.size.width.0;
    let mut bottom = top + first.size.height.0;
    for c in &cards[1..] {
        left = left.min(c.origin.x.0);
        top = top.min(c.origin.y.0);
        right = right.max(c.origin.x.0 + c.size.width.0);
        bottom = bottom.max(c.origin.y.0 + c.size.height.0);
    }
    Some(crate::geom::rect(
        left,
        top,
        (right - left).max(0.0),
        (bottom - top).max(0.0),
    ))
}

fn dialog_part_rect(
    dialog: &crate::system::DialogAccess,
    part: DialogPart,
) -> Option<nsh_core::Bounds<Points>> {
    match part {
        DialogPart::Title => dialog.title_rect,
        DialogPart::Message => dialog.message_rect,
        DialogPart::Input => dialog.input.as_ref().and_then(|i| i.rect),
        DialogPart::Button(i) => dialog.buttons.get(i).copied(),
    }
}

fn dialog_input_provider(key: u64, serial: u64) -> IRawElementProviderSimple {
    SystemDialogPart {
        key,
        serial,
        part: DialogPart::Input,
    }
    .into()
}

fn make_runtime_id_array(id: &[i32]) -> Result<*mut SAFEARRAY> {
    // SAFETY: a new array of VT_I4 elements, filled in place and handed over
    // to the caller.
    unsafe {
        let array = SafeArrayCreateVector(VT_I4, 0, id.len() as u32);
        if array.is_null() {
            return Err(Error::from_hresult(E_OUTOFMEMORY));
        }
        for (i, v) in id.iter().enumerate() {
            let index = i as i32;
            SafeArrayPutElement(array, &index, (v as *const i32).cast())?;
        }
        Ok(array)
    }
}

/// An active NSH-drawn alert dialog or action sheet hosted over a window.
#[implement(IRawElementProviderSimple, IRawElementProviderFragment)]
struct SystemDialog {
    key: u64,
    serial: u64,
}

impl SystemDialog_Impl {
    fn active(&self) -> Result<(Rc<Surface>, crate::system::DialogAccess)> {
        let surface = surface_of(self.key)?;
        let dialog =
            crate::system::dialog_access(&surface, self.serial).ok_or_else(not_available)?;
        Ok((surface, dialog))
    }
}

impl IRawElementProviderSimple_Impl for SystemDialog_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, _pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        self.active()?;
        none()
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let (_, d) = self.active()?;
        let title = d.title.as_deref().filter(|s| !s.is_empty());
        let message = d.message.as_deref().filter(|s| !s.is_empty());
        Ok(match property {
            UIA_ControlTypePropertyId => Var::i32(UIA_PaneControlTypeId.0),
            UIA_IsDialogPropertyId => Var::bool(true),
            UIA_LocalizedControlTypePropertyId => {
                Var::str(if d.sheet { "dialog" } else { "alert dialog" })
            }
            UIA_NamePropertyId => Var::opt_str(title.or(message)),
            UIA_FullDescriptionPropertyId => {
                if title.is_some() {
                    Var::opt_str(message)
                } else {
                    Var::empty()
                }
            }
            UIA_IsEnabledPropertyId
            | UIA_IsControlElementPropertyId
            | UIA_IsContentElementPropertyId => Var::bool(true),
            UIA_IsKeyboardFocusablePropertyId => {
                Var::bool(d.input.is_none() && d.enabled.iter().all(|&e| !e))
            }
            UIA_HasKeyboardFocusPropertyId => Var::bool(match d.focus {
                Some(crate::system::DialogFocus::Input) => d.input.is_none(),
                Some(crate::system::DialogFocus::Button(i)) => i >= d.labels.len(),
                None => true,
            }),
            UIA_IsOffscreenPropertyId => Var::bool(cards_union(&d.cards).is_none()),
            UIA_FrameworkIdPropertyId | UIA_ProviderDescriptionPropertyId => Var::str("nsh"),
            _ => Var::empty(),
        }
        .into_raw())
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

impl IRawElementProviderFragment_Impl for SystemDialog_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let (_, d) = self.active()?;
        match direction {
            NavigateDirection_Parent => Ok(Root {
                key: self.key,
                window: d.window,
            }
            .into()),
            NavigateDirection_FirstChild => match dialog_children(&d).first().copied() {
                Some(part) => Ok(SystemDialogPart {
                    key: self.key,
                    serial: self.serial,
                    part,
                }
                .into()),
                None => none(),
            },
            NavigateDirection_LastChild => match dialog_children(&d).last().copied() {
                Some(part) => Ok(SystemDialogPart {
                    key: self.key,
                    serial: self.serial,
                    part,
                }
                .into()),
                None => none(),
            },
            NavigateDirection_NextSibling => {
                prompt_fragment(self.key, d.window).map_or_else(none, Ok)
            }
            _ => none(),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        // Four parts: disjoint from views (2 parts) and dev prompt (3 parts).
        make_runtime_id_array(&[
            UiaAppendRuntimeId as i32,
            -2,
            self.serial as i32,
            (self.serial >> 32) as i32,
        ])
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let (surface, d) = self.active()?;
        let Some(bounds) = cards_union(&d.cards) else {
            return Ok(UiaRect::default());
        };
        Ok(bounds_to_uia_rect(&surface, d.window, bounds))
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        let (surface, d) = self.active()?;
        match d.focus {
            Some(crate::system::DialogFocus::Input) if d.input.is_some() => {
                let _ = crate::system::focus_dialog_input(&surface, self.serial);
            }
            Some(crate::system::DialogFocus::Button(index)) if d.button_enabled(index) => {
                let _ = crate::system::focus_dialog_button(&surface, self.serial, index);
            }
            _ if d.input.is_some() => {
                let _ = crate::system::focus_dialog_input(&surface, self.serial);
            }
            _ => {
                if let Some(index) = d.order.iter().copied().find(|&i| d.button_enabled(i)) {
                    let _ = crate::system::focus_dialog_button(&surface, self.serial, index);
                }
            }
        }
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        let (_, d) = self.active()?;
        Ok(Root {
            key: self.key,
            window: d.window,
        }
        .into())
    }
}

/// One child part (title text, message text, input field, or button) of a
/// [`SystemDialog`].
#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IInvokeProvider,
    IValueProvider
)]
struct SystemDialogPart {
    key: u64,
    serial: u64,
    part: DialogPart,
}

impl SystemDialogPart_Impl {
    fn active(&self) -> Result<(Rc<Surface>, crate::system::DialogAccess)> {
        let surface = surface_of(self.key)?;
        let dialog =
            crate::system::dialog_access(&surface, self.serial).ok_or_else(not_available)?;
        let exists = match self.part {
            DialogPart::Title => dialog.title.as_deref().is_some_and(|t| !t.is_empty()),
            DialogPart::Message => dialog.message.as_deref().is_some_and(|m| !m.is_empty()),
            DialogPart::Input => dialog.input.is_some(),
            DialogPart::Button(i) => i < dialog.labels.len(),
        };
        if !exists {
            return Err(not_available());
        }
        Ok((surface, dialog))
    }
}

impl IRawElementProviderSimple_Impl for SystemDialogPart_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        self.active()?;
        match (self.part, pattern) {
            (DialogPart::Button(_), UIA_InvokePatternId) => Ok(self.to_object().to_interface()),
            (DialogPart::Input, UIA_ValuePatternId) => Ok(self.to_object().to_interface()),
            (DialogPart::Input, UIA_TextPatternId) => Ok(text::Text {
                key: self.key,
                source: text::Source::DialogInput(self.serial),
            }
            .into()),
            _ => none(),
        }
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let (_, d) = self.active()?;
        Ok(match property {
            UIA_ControlTypePropertyId => Var::i32(match self.part {
                DialogPart::Button(_) => UIA_ButtonControlTypeId.0,
                DialogPart::Input => UIA_EditControlTypeId.0,
                DialogPart::Title | DialogPart::Message => UIA_TextControlTypeId.0,
            }),
            UIA_NamePropertyId => match self.part {
                DialogPart::Title => Var::opt_str(d.title.as_deref()),
                DialogPart::Message => Var::opt_str(d.message.as_deref()),
                DialogPart::Input => Var::opt_str(d.input.as_ref().and_then(|i| i.name.as_deref())),
                DialogPart::Button(i) => Var::opt_str(d.labels.get(i).map(String::as_str)),
            },
            UIA_IsEnabledPropertyId => Var::bool(match self.part {
                DialogPart::Button(i) => d.button_enabled(i),
                _ => true,
            }),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => Var::bool(true),
            UIA_IsKeyboardFocusablePropertyId => Var::bool(match self.part {
                DialogPart::Input => true,
                DialogPart::Button(i) => d.button_enabled(i),
                DialogPart::Title | DialogPart::Message => false,
            }),
            UIA_HasKeyboardFocusPropertyId => Var::bool(match self.part {
                DialogPart::Input => d.focus == Some(crate::system::DialogFocus::Input),
                DialogPart::Button(i) => d.focus == Some(crate::system::DialogFocus::Button(i)),
                DialogPart::Title | DialogPart::Message => false,
            }),
            UIA_IsPasswordPropertyId if self.part == DialogPart::Input => Var::bool(false),
            UIA_IsRequiredForFormPropertyId if self.part == DialogPart::Input => {
                Var::bool(d.input.as_ref().is_some_and(|i| i.required))
            }
            UIA_IsOffscreenPropertyId => Var::bool(dialog_part_rect(&d, self.part).is_none()),
            UIA_FrameworkIdPropertyId | UIA_ProviderDescriptionPropertyId => Var::str("nsh"),
            _ => Var::empty(),
        }
        .into_raw())
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

impl IRawElementProviderFragment_Impl for SystemDialogPart_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let (_, d) = self.active()?;
        match direction {
            NavigateDirection_Parent => Ok(SystemDialog {
                key: self.key,
                serial: self.serial,
            }
            .into()),
            NavigateDirection_NextSibling | NavigateDirection_PreviousSibling => {
                let children = dialog_children(&d);
                let pos = children
                    .iter()
                    .position(|&p| p == self.part)
                    .ok_or_else(not_available)?;
                let target = if direction == NavigateDirection_NextSibling {
                    children.get(pos + 1).copied()
                } else {
                    pos.checked_sub(1).and_then(|i| children.get(i).copied())
                };
                match target {
                    Some(part) => Ok(SystemDialogPart {
                        key: self.key,
                        serial: self.serial,
                        part,
                    }
                    .into()),
                    None => none(),
                }
            }
            _ => none(),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        let tag = match self.part {
            DialogPart::Title => 0,
            DialogPart::Message => 1,
            DialogPart::Input => 2,
            DialogPart::Button(i) => 3 + i as i32,
        };
        // Five parts: disjoint from views (2), dev prompt (3), and dialog (4).
        make_runtime_id_array(&[
            UiaAppendRuntimeId as i32,
            -3,
            self.serial as i32,
            (self.serial >> 32) as i32,
            tag,
        ])
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let (surface, d) = self.active()?;
        let Some(bounds) = dialog_part_rect(&d, self.part) else {
            return Ok(UiaRect::default());
        };
        Ok(bounds_to_uia_rect(&surface, d.window, bounds))
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        let (surface, d) = self.active()?;
        match self.part {
            DialogPart::Input => {
                let _ = crate::system::focus_dialog_input(&surface, self.serial);
                Ok(())
            }
            DialogPart::Button(index) => {
                if !d.button_enabled(index) {
                    return Err(not_enabled());
                }
                let _ = crate::system::focus_dialog_button(&surface, self.serial, index);
                Ok(())
            }
            DialogPart::Title | DialogPart::Message => Ok(()),
        }
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        let (_, d) = self.active()?;
        Ok(Root {
            key: self.key,
            window: d.window,
        }
        .into())
    }
}

impl IInvokeProvider_Impl for SystemDialogPart_Impl {
    fn Invoke(&self) -> Result<()> {
        let (surface, d) = self.active()?;
        let DialogPart::Button(index) = self.part else {
            return Err(not_supported());
        };
        if !d.button_enabled(index) {
            return Err(not_enabled());
        }
        if !crate::system::invoke_dialog_button(&surface, self.serial, index) {
            return Err(not_available());
        }
        let p: IRawElementProviderSimple = self.to_object().to_interface();
        // SAFETY: plain call.
        let _ = unsafe { UiaRaiseAutomationEvent(&p, UIA_Invoke_InvokedEventId) };
        Ok(())
    }
}

impl IValueProvider_Impl for SystemDialogPart_Impl {
    fn SetValue(&self, value: &PCWSTR) -> Result<()> {
        let (surface, _) = self.active()?;
        if self.part != DialogPart::Input {
            return Err(not_supported());
        }
        // SAFETY: UIA passes a NUL-terminated string.
        let text = unsafe { value.to_string() }.map_err(|_| not_supported())?;
        if crate::system::set_dialog_input_value(&surface, self.serial, &text) {
            Ok(())
        } else {
            Err(not_available())
        }
    }

    fn Value(&self) -> Result<BSTR> {
        let (_, d) = self.active()?;
        if self.part != DialogPart::Input {
            return Err(not_supported());
        }
        let input = d.input.as_ref().ok_or_else(not_available)?;
        Ok(BSTR::from_wide(&input.utf16))
    }

    fn IsReadOnly(&self) -> Result<BOOL> {
        self.active()?;
        if self.part != DialogPart::Input {
            return Err(not_supported());
        }
        Ok(BOOL(0))
    }
}

/// The UIA control type of `c`.
fn control_type(c: Control) -> UIA_CONTROLTYPE_ID {
    match c {
        Control::Button | Control::Switch => UIA_ButtonControlTypeId,
        Control::Hyperlink => UIA_HyperlinkControlTypeId,
        Control::Edit | Control::SearchBox => UIA_EditControlTypeId,
        Control::Image => UIA_ImageControlTypeId,
        Control::Text | Control::Heading | Control::Timer => UIA_TextControlTypeId,
        Control::Slider => UIA_SliderControlTypeId,
        Control::Status => UIA_StatusBarControlTypeId,
        Control::Alert
        | Control::RadioGroup
        | Control::Group
        | Control::Region
        | Control::Navigation => UIA_GroupControlTypeId,
        Control::Table => UIA_TableControlTypeId,
        Control::Grid => UIA_DataGridControlTypeId,
        Control::Row | Control::Cell => UIA_DataItemControlTypeId,
        Control::ColumnHeader => UIA_HeaderItemControlTypeId,
        Control::Tree => UIA_TreeControlTypeId,
        Control::TreeItem => UIA_TreeItemControlTypeId,
        Control::CheckBox => UIA_CheckBoxControlTypeId,
        Control::ComboBox => UIA_ComboBoxControlTypeId,
        Control::Menu => UIA_MenuControlTypeId,
        Control::MenuBar => UIA_MenuBarControlTypeId,
        Control::MenuItem => UIA_MenuItemControlTypeId,
        Control::ProgressBar => UIA_ProgressBarControlTypeId,
        Control::RadioButton => UIA_RadioButtonControlTypeId,
        Control::ScrollBar => UIA_ScrollBarControlTypeId,
        Control::Spinner => UIA_SpinnerControlTypeId,
        Control::TabItem => UIA_TabItemControlTypeId,
        Control::TabList => UIA_TabControlTypeId,
        Control::ToolBar => UIA_ToolBarControlTypeId,
        Control::List => UIA_ListControlTypeId,
        Control::ListItem => UIA_ListItemControlTypeId,
        Control::Pane | Control::Dialog | Control::AlertDialog | Control::TabPanel => {
            UIA_PaneControlTypeId
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The touch keyboard finds the focus through Microsoft Active
    /// Accessibility, and opens only for an editable text there.
    #[test]
    fn active_accessibility_finds_the_focused_field() {
        use windows::Win32::{
            System::Variant::VT_DISPATCH,
            UI::{
                Accessibility::{AccessibleObjectFromWindow, IAccessible, ROLE_SYSTEM_TEXT},
                WindowsAndMessaging::{OBJID_CARET, OBJID_WINDOW},
            },
        };
        let app = crate::AppView::new(None, Default::default()).unwrap();
        let (surface, hwnd) = (app.surface(), app.hwnd());
        for item in [
            nsh_core::MountItem::Create {
                id: 2,
                kind: ViewKind::Input,
            },
            nsh_core::MountItem::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ] {
            surface.mounter.borrow_mut().apply(surface, &item);
        }
        let field = surface.view(2).unwrap();
        field.state_mut().frame.size =
            nsh_core::geometry::size(nsh_core::Points(200.0), nsh_core::Points(40.0));
        crate::text_input::focus(&field);
        assert_eq!(crate::text_input::focused(surface), Some(field.clone()));

        // SAFETY: the test's own live window; the call fills the pointer
        // with an owned interface, and the variants are initialized.
        let role = unsafe {
            let mut client = std::ptr::null_mut();
            AccessibleObjectFromWindow(hwnd, OBJID_CLIENT.0 as u32, &IAccessible::IID, &mut client)
                .unwrap();
            let client = IAccessible::from_raw(client);
            let focus = Var(client.accFocus().unwrap());
            let inner = &*focus.0.Anonymous.Anonymous;
            assert_eq!(inner.vt, VT_DISPATCH, "an element of its own");
            let element: IAccessible = (*inner.Anonymous.pdispVal)
                .as_ref()
                .unwrap()
                .cast()
                .unwrap();
            let role = Var(element.get_accRole(&Var::i32(0).0).unwrap());
            (*role.0.Anonymous.Anonymous).Anonymous.lVal
        };
        assert_eq!(role, ROLE_SYSTEM_TEXT as i32);

        for part in [OBJID_WINDOW, OBJID_CARET] {
            let asked = LPARAM(part.0 as isize);
            assert_eq!(
                get_object(surface, ROOT_ID, hwnd, WPARAM(0), asked),
                None,
                "the window's own part {part:?}"
            );
        }
        crate::text_input::destroyed(surface);
    }

    #[test]
    fn controller_for_returns_the_direct_row_providers() {
        use nsh_core::{AccessibilityRole as Role, MountItem, ViewProps};
        use windows::Win32::System::Ole::{SafeArrayGetElement, SafeArrayGetUBound};
        let surface = Surface::new(Default::default());
        {
            let mut m = surface.mounter.borrow_mut();
            for (id, name, role, ctrls) in [
                (2, "Projects", Role::Button, &[4, 6][..]),
                (4, "Design", Role::Row, &[6]),
                (6, "Docs", Role::Row, &[]),
            ] {
                let mut props = ViewProps {
                    test_id: Some(name.into()),
                    ..Default::default()
                };
                (props.accessibility.role, props.accessibility.controls) = (role, ctrls.to_vec());
                let mk = MountItem::Create {
                    id,
                    kind: ViewKind::View,
                };
                let ins = MountItem::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                };
                let vp = MountItem::ViewProps {
                    id,
                    props: Box::new(props),
                };
                for item in [mk, ins, vp] {
                    m.apply(&surface, &item);
                }
            }
        }
        for (id, expected) in [(2, &["Design", "Docs"][..]), (4, &["Docs"])] {
            let provider = simple(surface.key(), Some(&surface.view(id).unwrap()));
            // SAFETY: GetPropertyValue initializes owned VARIANTs; SafeArrayGetElement AddRefs.
            let got: Vec<String> = unsafe {
                let val = Var(provider
                    .GetPropertyValue(UIA_ControllerForPropertyId)
                    .unwrap());
                let inner = &*val.0.Anonymous.Anonymous;
                assert_eq!(inner.vt, VT_ARRAY | VT_UNKNOWN);
                let arr = inner.Anonymous.parray;
                (0..=SafeArrayGetUBound(arr, 1).unwrap())
                    .map(|i| {
                        let mut item: Option<IUnknown> = None;
                        SafeArrayGetElement(arr, &i, (&raw mut item).cast()).unwrap();
                        let t: IRawElementProviderSimple = item.unwrap().cast().unwrap();
                        let p = Var(t.GetPropertyValue(UIA_AutomationIdPropertyId).unwrap());
                        let id = &*p.0.Anonymous.Anonymous;
                        assert_eq!(id.vt, VT_BSTR);
                        id.Anonymous.bstrVal.to_string()
                    })
                    .collect()
            };
            assert_eq!(got, expected);
        }
    }

    #[test]
    fn aria_properties_name_current_and_invalid() {
        use nsh_core::AccessibilityState;
        assert_eq!(aria_properties(&AccessibilityState::default()), None);
        let page = AccessibilityState {
            current: Some(AccessibilityCurrent::Page),
            ..Default::default()
        };
        assert_eq!(aria_properties(&page).as_deref(), Some("current=page"));
        let invalid = AccessibilityState {
            invalid: true,
            ..Default::default()
        };
        assert_eq!(aria_properties(&invalid).as_deref(), Some("invalid=true"));
        let both = AccessibilityState {
            invalid: true,
            ..page
        };
        assert_eq!(
            aria_properties(&both).as_deref(),
            Some("current=page;invalid=true")
        );
    }

    #[test]
    fn control_types() {
        assert_eq!(control_type(Control::Switch), UIA_ButtonControlTypeId);
        assert_eq!(control_type(Control::Heading), UIA_TextControlTypeId);
        assert_eq!(control_type(Control::TabList), UIA_TabControlTypeId);
        assert_eq!(control_type(Control::Pane), UIA_PaneControlTypeId);
        assert_eq!(control_type(Control::ListItem), UIA_ListItemControlTypeId);
        assert_eq!(control_type(Control::Dialog), UIA_PaneControlTypeId);
        assert_eq!(control_type(Control::AlertDialog), UIA_PaneControlTypeId);
        assert_eq!(control_type(Control::TabPanel), UIA_PaneControlTypeId);
        assert_eq!(control_type(Control::Table), UIA_TableControlTypeId);
        assert_eq!(control_type(Control::Grid), UIA_DataGridControlTypeId);
        assert_eq!(control_type(Control::Row), UIA_DataItemControlTypeId);
        assert_eq!(control_type(Control::Cell), UIA_DataItemControlTypeId);
        assert_eq!(
            control_type(Control::ColumnHeader),
            UIA_HeaderItemControlTypeId
        );
    }

    fn read_providers(arr: *mut SAFEARRAY) -> Vec<(String, Option<String>)> {
        use windows::Win32::System::Ole::{SafeArrayGetElement, SafeArrayGetUBound};
        assert!(!arr.is_null());
        // SAFETY: arr is an owned 1D VT_UNKNOWN SAFEARRAY returned by a provider method.
        unsafe {
            let ub = SafeArrayGetUBound(arr, 1).unwrap();
            let mut out = Vec::with_capacity((ub + 1).max(0) as usize);
            for i in 0..=ub {
                let mut item: Option<IUnknown> = None;
                SafeArrayGetElement(arr, &i, (&raw mut item).cast()).unwrap();
                let p: IRawElementProviderSimple = item.unwrap().cast().unwrap();
                let id_var = Var(p.GetPropertyValue(UIA_AutomationIdPropertyId).unwrap());
                let name_var = Var(p.GetPropertyValue(UIA_NamePropertyId).unwrap());
                let id = match read_var(&id_var) {
                    VarVal::Str(s) => s,
                    other => panic!("expected AutomationId string, got {other:?}"),
                };
                let name = match read_var(&name_var) {
                    VarVal::Str(s) => Some(s),
                    VarVal::Empty => None,
                    other => panic!("expected Name string or empty, got {other:?}"),
                };
                out.push((id, name));
            }
            let _ = SafeArrayDestroy(arr);
            out
        }
    }

    #[test]
    fn table_and_grid_expose_uia_grid_and_table_patterns() {
        use std::sync::Arc;

        use nsh_core::{
            Accessibility, AccessibilityRole as Role, AccessibilityState, AttributedText,
            EventKind, EventMask, MountItem, ViewProps,
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();

        let mount = |parent: NodeId,
                     id: NodeId,
                     kind: ViewKind,
                     test_id: &str,
                     role: Role,
                     selected: bool,
                     pressable: bool| {
            let mut m = surface.mounter.borrow_mut();
            let props = ViewProps {
                test_id: Some(test_id.into()),
                accessibility: Accessibility {
                    role,
                    state: AccessibilityState {
                        selected,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut events = EventMask::default();
            if pressable {
                events.set(EventKind::Press, true);
            }
            for item in [
                MountItem::Create { id, kind },
                MountItem::Insert {
                    parent,
                    child: id,
                    before: None,
                },
                MountItem::ViewProps {
                    id,
                    props: Box::new(props),
                },
                MountItem::Events { id, events },
            ] {
                m.apply(surface, &item);
            }
        };
        let mount_text = |parent: NodeId, id: NodeId, content: &str| {
            {
                let mut m = surface.mounter.borrow_mut();
                for item in [
                    MountItem::Create {
                        id,
                        kind: ViewKind::Text,
                    },
                    MountItem::Insert {
                        parent,
                        child: id,
                        before: None,
                    },
                ] {
                    m.apply(surface, &item);
                }
            }
            let v = surface.view(id).unwrap();
            crate::text::set(
                &v,
                &Arc::new(AttributedText {
                    text: content.into(),
                    ..Default::default()
                }),
                &nsh_core::TextLayout(Arc::new(())),
                Default::default(),
            );
        };

        // Main table with grouped headers (2 header rows), body rowgroup, a
        // pressable selected row, and a ragged second data row (1 cell).
        mount(
            ROOT_ID,
            10,
            ViewKind::View,
            "orders",
            Role::Table,
            false,
            false,
        );
        mount(
            10,
            11,
            ViewKind::View,
            "thead",
            Role::RowGroup,
            false,
            false,
        );
        mount(11, 12, ViewKind::View, "group-row", Role::Row, false, false);
        mount(
            12,
            13,
            ViewKind::View,
            "hdr-item-grp",
            Role::ColumnHeader,
            false,
            false,
        );
        mount_text(13, 14, "Item");
        mount(
            12,
            15,
            ViewKind::View,
            "hdr-meta-grp",
            Role::ColumnHeader,
            false,
            false,
        );
        mount_text(15, 16, "Meta");
        mount(
            11,
            17,
            ViewKind::View,
            "header-row",
            Role::Row,
            false,
            false,
        );
        mount(
            17,
            18,
            ViewKind::View,
            "hdr-product",
            Role::ColumnHeader,
            false,
            false,
        );
        mount_text(18, 19, "Product");
        mount(
            17,
            20,
            ViewKind::View,
            "hdr-quantity",
            Role::ColumnHeader,
            false,
            false,
        );
        mount_text(20, 21, "Quantity");

        mount(
            10,
            22,
            ViewKind::View,
            "tbody",
            Role::RowGroup,
            false,
            false,
        );
        mount(22, 23, ViewKind::View, "first-row", Role::Row, true, true);
        mount(23, 24, ViewKind::View, "apple", Role::Cell, false, false);
        mount_text(24, 25, "Apple");
        mount(23, 26, ViewKind::View, "three", Role::Cell, false, false);
        mount_text(26, 27, "3");

        mount(
            22,
            28,
            ViewKind::View,
            "second-row",
            Role::Row,
            false,
            false,
        );
        mount(28, 29, ViewKind::View, "pear", Role::Cell, false, false);
        mount_text(29, 30, "Pear");

        // Grid with nested Table.
        mount(
            ROOT_ID,
            40,
            ViewKind::View,
            "outer-grid",
            Role::Grid,
            false,
            false,
        );
        mount(40, 41, ViewKind::View, "grid-row", Role::Row, false, false);
        mount(
            41,
            42,
            ViewKind::View,
            "grid-cell",
            Role::Cell,
            false,
            false,
        );
        mount(
            41,
            43,
            ViewKind::View,
            "nested-table",
            Role::Table,
            false,
            false,
        );
        mount(
            43,
            44,
            ViewKind::View,
            "nested-row",
            Role::Row,
            false,
            false,
        );
        mount(
            44,
            45,
            ViewKind::View,
            "nested-cell",
            Role::Cell,
            false,
            false,
        );

        // Standalone row/cell/header outside any table.
        mount(
            ROOT_ID,
            50,
            ViewKind::View,
            "lone-row",
            Role::Row,
            false,
            false,
        );
        mount(
            ROOT_ID,
            51,
            ViewKind::View,
            "lone-cell",
            Role::Cell,
            false,
            false,
        );
        mount(
            ROOT_ID,
            52,
            ViewKind::View,
            "lone-hdr",
            Role::ColumnHeader,
            false,
            false,
        );

        // A beyond_root popup nested under a table must stay isolated.
        mount(
            10,
            60,
            ViewKind::View,
            "popup-root",
            Role::None,
            false,
            false,
        );
        surface.view(60).unwrap().state_mut().props.beyond_root = true;
        mount(60, 61, ViewKind::View, "popup-row", Role::Row, false, false);
        mount(
            61,
            62,
            ViewKind::View,
            "popup-cell",
            Role::Cell,
            false,
            false,
        );

        // A table mounted inside a beyond_root popup works independently.
        mount(
            60,
            63,
            ViewKind::View,
            "popup-table",
            Role::Table,
            false,
            false,
        );
        mount(
            63,
            64,
            ViewKind::View,
            "popup-trow",
            Role::Row,
            false,
            false,
        );
        mount(
            64,
            65,
            ViewKind::View,
            "popup-tcell",
            Role::Cell,
            false,
            false,
        );

        let prov = |id: NodeId| simple(surface.key(), Some(&surface.view(id).unwrap()));
        let prop = |id: NodeId, pid: UIA_PROPERTY_ID| -> VarVal {
            // SAFETY: GetPropertyValue initializes an owned VARIANT.
            let v = Var(unsafe { prov(id).GetPropertyValue(pid) }.unwrap());
            read_var(&v)
        };
        let auto_id = |p: &IRawElementProviderSimple| -> String {
            // SAFETY: GetPropertyValue initializes an owned VARIANT.
            let v = Var(unsafe { p.GetPropertyValue(UIA_AutomationIdPropertyId) }.unwrap());
            match read_var(&v) {
                VarVal::Str(s) => s,
                other => panic!("expected AutomationId string, got {other:?}"),
            }
        };

        // Control types & localized names.
        assert_eq!(
            prop(10, UIA_ControlTypePropertyId),
            VarVal::I32(UIA_TableControlTypeId.0)
        );
        assert_eq!(
            prop(11, UIA_ControlTypePropertyId),
            VarVal::I32(UIA_GroupControlTypeId.0)
        );
        assert_eq!(
            prop(23, UIA_ControlTypePropertyId),
            VarVal::I32(UIA_DataItemControlTypeId.0)
        );
        assert_eq!(
            prop(23, UIA_LocalizedControlTypePropertyId),
            VarVal::Str("row".to_owned())
        );
        assert_eq!(
            prop(24, UIA_ControlTypePropertyId),
            VarVal::I32(UIA_DataItemControlTypeId.0)
        );
        assert_eq!(
            prop(18, UIA_ControlTypePropertyId),
            VarVal::I32(UIA_HeaderItemControlTypeId.0)
        );
        assert_eq!(
            prop(40, UIA_ControlTypePropertyId),
            VarVal::I32(UIA_DataGridControlTypeId.0)
        );

        // Pressable selected row retains Invoke & SelectionItem and has no GridItem/TableItem.
        let first_row = prov(23);
        // SAFETY: COM pattern queries on live providers.
        unsafe {
            assert!(first_row.GetPatternProvider(UIA_InvokePatternId).is_ok());
            assert!(
                first_row
                    .GetPatternProvider(UIA_SelectionItemPatternId)
                    .is_ok()
            );
            assert!(first_row.GetPatternProvider(UIA_GridItemPatternId).is_err());
            assert!(
                first_row
                    .GetPatternProvider(UIA_TableItemPatternId)
                    .is_err()
            );
        }

        // Grid & Table patterns on the main table (popup-row excluded).
        let orders = prov(10);
        // SAFETY: COM calls on live providers.
        unsafe {
            let grid: IGridProvider = orders
                .GetPatternProvider(UIA_GridPatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert_eq!(grid.RowCount().unwrap(), 4);
            assert_eq!(grid.ColumnCount().unwrap(), 2);
            assert_eq!(auto_id(&grid.GetItem(0, 0).unwrap()), "hdr-item-grp");
            assert_eq!(auto_id(&grid.GetItem(1, 1).unwrap()), "hdr-quantity");
            assert_eq!(auto_id(&grid.GetItem(2, 0).unwrap()), "apple");
            assert_eq!(auto_id(&grid.GetItem(2, 1).unwrap()), "three");
            assert_eq!(auto_id(&grid.GetItem(3, 0).unwrap()), "pear");

            // Empty slot in a ragged row returns S_OK with empty error.
            let empty_err = grid.GetItem(3, 1).unwrap_err();
            assert_eq!(empty_err.code(), HRESULT(0));

            // Out-of-range coordinates return E_INVALIDARG.
            for (r, c) in [(-1, 0), (0, -1), (4, 0), (0, 2)] {
                let err = grid.GetItem(r, c).unwrap_err();
                assert_eq!(err.code(), E_INVALIDARG, "({r}, {c})");
            }

            let tbl: ITableProvider = orders
                .GetPatternProvider(UIA_TablePatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert_eq!(tbl.RowOrColumnMajor().unwrap(), RowOrColumnMajor_RowMajor);
            assert!(read_providers(tbl.GetRowHeaders().unwrap()).is_empty());
            assert_eq!(
                read_providers(tbl.GetColumnHeaders().unwrap()),
                vec![
                    ("hdr-item-grp".to_owned(), Some("Item".to_owned())),
                    ("hdr-meta-grp".to_owned(), Some("Meta".to_owned())),
                    ("hdr-product".to_owned(), Some("Product".to_owned())),
                    ("hdr-quantity".to_owned(), Some("Quantity".to_owned())),
                ]
            );
        }

        // GridItem & TableItem on body cell "three" (2, 1) and header "hdr-quantity" (1, 1).
        let three = prov(26);
        let hdr_qty = prov(20);
        // SAFETY: COM calls on live providers.
        unsafe {
            let gi: IGridItemProvider = three
                .GetPatternProvider(UIA_GridItemPatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert_eq!(gi.Row().unwrap(), 2);
            assert_eq!(gi.Column().unwrap(), 1);
            assert_eq!(gi.RowSpan().unwrap(), 1);
            assert_eq!(gi.ColumnSpan().unwrap(), 1);
            assert_eq!(auto_id(&gi.ContainingGrid().unwrap()), "orders");

            let ti: ITableItemProvider = three
                .GetPatternProvider(UIA_TableItemPatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert!(read_providers(ti.GetRowHeaderItems().unwrap()).is_empty());
            assert_eq!(
                read_providers(ti.GetColumnHeaderItems().unwrap()),
                vec![
                    ("hdr-meta-grp".to_owned(), Some("Meta".to_owned())),
                    ("hdr-quantity".to_owned(), Some("Quantity".to_owned())),
                ]
            );

            // Header cell never reports itself, but still reports ancestor column headers.
            let hti: ITableItemProvider = hdr_qty
                .GetPatternProvider(UIA_TableItemPatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert_eq!(
                read_providers(hti.GetColumnHeaderItems().unwrap()),
                vec![("hdr-meta-grp".to_owned(), Some("Meta".to_owned()))]
            );
        }

        // Nested table isolation.
        // SAFETY: COM calls on live providers.
        unsafe {
            let outer_grid: IGridProvider = prov(40)
                .GetPatternProvider(UIA_GridPatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert_eq!(outer_grid.RowCount().unwrap(), 1);
            assert_eq!(outer_grid.ColumnCount().unwrap(), 1);

            let nested_tbl: IGridProvider = prov(43)
                .GetPatternProvider(UIA_GridPatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert_eq!(nested_tbl.RowCount().unwrap(), 1);
            assert_eq!(nested_tbl.ColumnCount().unwrap(), 1);

            let nested_gi: IGridItemProvider = prov(45)
                .GetPatternProvider(UIA_GridItemPatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert_eq!(
                (nested_gi.Row().unwrap(), nested_gi.Column().unwrap()),
                (0, 0)
            );
            assert_eq!(
                auto_id(&nested_gi.ContainingGrid().unwrap()),
                "nested-table"
            );
        }

        // Popup table isolation: popup-cell has no table, popup-tcell belongs to popup-table.
        // SAFETY: COM calls on live providers.
        unsafe {
            assert!(prov(62).GetPatternProvider(UIA_GridItemPatternId).is_err());
            assert!(prov(62).GetPatternProvider(UIA_TableItemPatternId).is_err());

            let popup_gi: IGridItemProvider = prov(65)
                .GetPatternProvider(UIA_GridItemPatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert_eq!(auto_id(&popup_gi.ContainingGrid().unwrap()), "popup-table");
            assert_eq!(
                (popup_gi.Row().unwrap(), popup_gi.Column().unwrap()),
                (0, 0)
            );
        }

        // Standalone rows/cells/headers outside a table expose no GridItem/TableItem.
        for id in [50, 51, 52] {
            let p = prov(id);
            // SAFETY: COM pattern queries on live providers.
            unsafe {
                assert!(p.GetPatternProvider(UIA_GridItemPatternId).is_err());
                assert!(p.GetPatternProvider(UIA_TableItemPatternId).is_err());
            }
        }
        assert_eq!(
            prop(50, UIA_ControlTypePropertyId),
            VarVal::I32(UIA_DataItemControlTypeId.0)
        );
        assert_eq!(
            prop(51, UIA_ControlTypePropertyId),
            VarVal::I32(UIA_DataItemControlTypeId.0)
        );
        assert_eq!(
            prop(52, UIA_ControlTypePropertyId),
            VarVal::I32(UIA_HeaderItemControlTypeId.0)
        );

        // Hiding a header row via style.hidden updates RowCount, cell coordinates, and headers.
        surface.view(12).unwrap().state_mut().style.hidden = true;
        // SAFETY: COM calls on live providers.
        unsafe {
            let grid: IGridProvider = orders
                .GetPatternProvider(UIA_GridPatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert_eq!(grid.RowCount().unwrap(), 3);
            let gi: IGridItemProvider = three
                .GetPatternProvider(UIA_GridItemPatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert_eq!((gi.Row().unwrap(), gi.Column().unwrap()), (1, 1));
            let tbl: ITableProvider = orders
                .GetPatternProvider(UIA_TablePatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert_eq!(
                read_providers(tbl.GetColumnHeaders().unwrap()),
                vec![
                    ("hdr-product".to_owned(), Some("Product".to_owned())),
                    ("hdr-quantity".to_owned(), Some("Quantity".to_owned())),
                ]
            );
            // Single remaining header row reports empty column header items for itself.
            let hti: ITableItemProvider = hdr_qty
                .GetPatternProvider(UIA_TableItemPatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert!(read_providers(hti.GetColumnHeaderItems().unwrap()).is_empty());
        }

        // Hiding a data row via accessibility.hidden updates RowCount immediately.
        surface
            .view(28)
            .unwrap()
            .state_mut()
            .props
            .accessibility
            .hidden = true;
        // SAFETY: COM calls on live providers.
        unsafe {
            let grid: IGridProvider = orders
                .GetPatternProvider(UIA_GridPatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert_eq!(grid.RowCount().unwrap(), 2);
        }

        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn scrolling() {
        assert_eq!(scroll_step(ScrollAmount_LargeIncrement, 400.0), 400.0);
        assert_eq!(scroll_step(ScrollAmount_SmallDecrement, 400.0), -40.0);
        assert_eq!(scroll_step(ScrollAmount_SmallIncrement, 50.0), 16.0);
        assert_eq!(scroll_step(ScrollAmount_NoAmount, 400.0), 0.0);
        assert_eq!(percent(50.0, 200.0), 25.0);
        assert_eq!(percent(0.0, 0.0), UIA_ScrollPatternNoScroll);
        assert_eq!(view_size(100.0, 400.0), 25.0);
        assert_eq!(view_size(100.0, 0.0), 100.0);
    }

    /// Checkable menu items expose both Invoke and Toggle when activatable,
    /// while checkboxes, switches and toggle buttons keep Toggle alone.
    #[test]
    fn checkable_menu_items_expose_invoke_and_toggle() {
        use nsh_core::{
            Accessibility, AccessibilityActionDef, AccessibilityRole as Role, AccessibilityState,
            EventKind, ViewProps,
        };

        let make = |a: Accessibility, press: bool| {
            let v = NshView::new(2, ViewKind::View);
            {
                let mut s = v.state_mut();
                *s.props = ViewProps {
                    accessibility: a,
                    ..Default::default()
                };
                if press {
                    s.events.set(EventKind::Press, true);
                }
            }
            v
        };

        for (role, checked) in [
            (Role::MenuItemCheckbox, Checked::False),
            (Role::MenuItemRadio, Checked::True),
        ] {
            let v = make(
                Accessibility {
                    role,
                    state: AccessibilityState {
                        checked: Some(checked),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                true,
            );
            assert!(
                supports_pattern(&v.state(), UIA_InvokePatternId),
                "{role:?}"
            );
            assert!(
                supports_pattern(&v.state(), UIA_TogglePatternId),
                "{role:?}"
            );
        }

        let by_action = make(
            Accessibility {
                role: Role::MenuItemCheckbox,
                state: AccessibilityState {
                    checked: Some(Checked::False),
                    ..Default::default()
                },
                actions: vec![AccessibilityActionDef {
                    name: "activate".into(),
                    label: None,
                }],
                ..Default::default()
            },
            false,
        );
        assert!(supports_pattern(&by_action.state(), UIA_InvokePatternId));
        assert!(supports_pattern(&by_action.state(), UIA_TogglePatternId));

        let inactive = make(
            Accessibility {
                role: Role::MenuItemCheckbox,
                state: AccessibilityState {
                    checked: Some(Checked::False),
                    ..Default::default()
                },
                ..Default::default()
            },
            false,
        );
        assert!(!supports_pattern(&inactive.state(), UIA_InvokePatternId));
        assert!(supports_pattern(&inactive.state(), UIA_TogglePatternId));

        let plain = make(
            Accessibility {
                role: Role::Menuitem,
                ..Default::default()
            },
            true,
        );
        assert!(supports_pattern(&plain.state(), UIA_InvokePatternId));
        assert!(!supports_pattern(&plain.state(), UIA_TogglePatternId));

        for (role, state) in [
            (
                Role::Checkbox,
                AccessibilityState {
                    checked: Some(Checked::False),
                    ..Default::default()
                },
            ),
            (
                Role::Switch,
                AccessibilityState {
                    checked: Some(Checked::True),
                    ..Default::default()
                },
            ),
            (
                Role::Button,
                AccessibilityState {
                    pressed: Some(Checked::True),
                    ..Default::default()
                },
            ),
        ] {
            let v = make(
                Accessibility {
                    role,
                    state,
                    ..Default::default()
                },
                true,
            );
            assert!(
                !supports_pattern(&v.state(), UIA_InvokePatternId),
                "{role:?}"
            );
            assert!(
                supports_pattern(&v.state(), UIA_TogglePatternId),
                "{role:?}"
            );
        }
    }

    /// A radio button reports its `checked` through SelectionItem alone, as
    /// UI Automation's RadioButton type has it, whether or not it is
    /// selected too; a toggle button keeps Toggle while selected (#5896).
    #[test]
    fn radios_select_and_toggle_buttons_toggle() {
        use nsh_core::{
            Accessibility, AccessibilityRole as Role, AccessibilityState, EventKind, ViewProps,
        };
        let make = |role, state| {
            let v = NshView::new(2, ViewKind::View);
            {
                let mut s = v.state_mut();
                *s.props = ViewProps {
                    accessibility: Accessibility {
                        role,
                        state,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                s.events.set(EventKind::Press, true);
            }
            v
        };
        for checked in [Checked::False, Checked::True] {
            let radio = make(
                Role::Radio,
                AccessibilityState {
                    checked: Some(checked),
                    ..Default::default()
                },
            );
            let s = radio.state();
            assert!(supports_pattern(&s, UIA_SelectionItemPatternId));
            assert!(!supports_pattern(&s, UIA_TogglePatternId));
            assert!(supports_pattern(&s, UIA_InvokePatternId));
            assert_eq!(
                is_selected(&s.props.accessibility, Some(Control::RadioButton)),
                checked == Checked::True
            );
        }
        for selected in [false, true] {
            let toggle = make(
                Role::Button,
                AccessibilityState {
                    selected,
                    pressed: Some(if selected {
                        Checked::True
                    } else {
                        Checked::False
                    }),
                    ..Default::default()
                },
            );
            assert!(supports_pattern(&toggle.state(), UIA_TogglePatternId));
        }
    }

    #[test]
    fn areas() {
        assert_eq!(
            intersect((0.0, 0.0, 100.0, 100.0), (50.0, 80.0, 100.0, 100.0)),
            (50.0, 80.0, 50.0, 20.0)
        );
        assert_eq!(
            intersect((0.0, 0.0, 10.0, 10.0), (20.0, 0.0, 5.0, 5.0)).2,
            0.0
        );
    }

    #[test]
    fn sibling_cache_reuses_order_and_invalidates_on_mutation() {
        use nsh_core::{
            Accessibility, AccessibilityRole as Role, Bounds, ViewProps,
            geometry::{Point, Size},
        };

        let frame = |y: f32| {
            Bounds::new(
                Point::new(Points(0.0), Points(y)),
                Size::new(Points(100.0), Points(24.0)),
            )
        };
        let scroll = NshView::new(1, ViewKind::Scroll);
        let mut items = Vec::new();
        for i in 0..5u32 {
            let child = NshView::new(10 + i, ViewKind::View);
            {
                let mut s = child.state_mut();
                *s.props = ViewProps {
                    accessibility: Accessibility {
                        role: Role::Button,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                // Place out of tree order so reading_order sorts them.
                s.frame = frame(((4 - i) * 30) as f32);
            }
            child.insert_before(&scroll, None);
            items.push(child);
        }

        let mut builds = 0usize;
        let key = SiblingKey::Parent(scroll.ptr_id());
        let first = with_cached_siblings(
            key,
            || {
                builds += 1;
                crate::access::element_children(&scroll, false)
            },
            CachedSiblings::first,
        )
        .expect("first child");
        assert_eq!(first.id(), 14);
        assert_eq!(builds, 1);

        // Full sibling walk reuses the cached sorted list without rebuilding.
        let mut walked = vec![first.id()];
        let mut cur = first;
        while let Some(next) = with_cached_siblings(
            key,
            || {
                builds += 1;
                crate::access::element_children(&scroll, false)
            },
            |kids| kids.step(&cur, true),
        ) {
            walked.push(next.id());
            cur = next;
        }
        assert_eq!(walked, vec![14, 13, 12, 11, 10]);
        assert_eq!(builds, 1);

        // Mutating a child's frame invalidates the cache immediately.
        items[0].state_mut().frame = frame(0.0);
        items[4].state_mut().frame = frame(200.0);
        let new_first = with_cached_siblings(
            key,
            || {
                builds += 1;
                crate::access::element_children(&scroll, false)
            },
            CachedSiblings::first,
        )
        .expect("rebuilt first child");
        assert_eq!(new_first.id(), 10);
        assert_eq!(builds, 2);
    }

    #[test]
    fn get_focus_and_has_keyboard_focus_are_scoped_per_window() {
        use nsh_core::{
            Accessibility, AccessibilityRole as Role, Bounds, MountItem, Point, Points, Size,
            ViewProps,
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let _ = crate::app_window::tests::open_test_window(surface, 7, None);
        let _ = crate::app_window::tests::open_test_window(surface, 8, None);

        {
            let mut m = surface.mounter.borrow_mut();
            let add = |m: &mut crate::mount::Mounter,
                       parent: NodeId,
                       id: NodeId,
                       kind: ViewKind,
                       name: &str,
                       role: Role,
                       focusable: Option<bool>| {
                let props = ViewProps {
                    test_id: Some(name.into()),
                    focusable,
                    accessibility: Accessibility {
                        role,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                for item in [
                    MountItem::Create { id, kind },
                    MountItem::Insert {
                        parent,
                        child: id,
                        before: None,
                    },
                    MountItem::ViewProps {
                        id,
                        props: Box::new(props),
                    },
                ] {
                    m.apply(surface, &item);
                }
            };
            add(&mut m, 7, 70, ViewKind::Input, "field7", Role::None, None);
            add(
                &mut m,
                8,
                80,
                ViewKind::View,
                "heading8",
                Role::Header,
                None,
            );
            add(
                &mut m,
                8,
                81,
                ViewKind::View,
                "button8",
                Role::Button,
                Some(true),
            );
        }

        let field7 = surface.view(70).unwrap();
        let heading8 = surface.view(80).unwrap();
        let button8 = surface.view(81).unwrap();
        for v in [&field7, &heading8, &button8] {
            v.state_mut().frame = Bounds {
                origin: Point::new(Points(0.0), Points(0.0)),
                size: Size::new(Points(120.0), Points(32.0)),
            };
        }
        crate::text_input::create(surface, &field7);
        crate::text_input::config(surface, &field7, &nsh_core::InputConfig::default());

        // Place explicit accessibility focus on heading8 in window 8 FIRST,
        // then focus text input field7 in window 7. Window 7's focus change
        // must neither erase window 8's explicit accessibility focus nor
        // shadow it in root8.GetFocus().
        crate::access::focus(surface, &heading8, crate::access::FocusedBy::Client);
        crate::text_input::focus(&field7);

        let automation_id = |frag: IRawElementProviderFragment| -> String {
            let simple: IRawElementProviderSimple = frag.cast().unwrap();
            // SAFETY: GetPropertyValue initializes an owned VARIANT.
            unsafe {
                let p = Var(simple.GetPropertyValue(UIA_AutomationIdPropertyId).unwrap());
                let inner = &*p.0.Anonymous.Anonymous;
                assert_eq!(inner.vt, VT_BSTR);
                inner.Anonymous.bstrVal.to_string()
            }
        };
        let has_focus = |view: &NshView| -> bool {
            let provider = simple(surface.key(), Some(view));
            // SAFETY: GetPropertyValue initializes an owned VARIANT.
            unsafe {
                let p = Var(provider
                    .GetPropertyValue(UIA_HasKeyboardFocusPropertyId)
                    .unwrap());
                let inner = &*p.0.Anonymous.Anonymous;
                assert_eq!(inner.vt, VT_BOOL);
                inner.Anonymous.boolVal.as_bool()
            }
        };

        let root7: IRawElementProviderFragmentRoot = Root {
            key: surface.key(),
            window: 7,
        }
        .into();
        let root8: IRawElementProviderFragmentRoot = Root {
            key: surface.key(),
            window: 8,
        }
        .into();

        // SAFETY: GetFocus returns an owned COM interface on the test thread.
        let focus7 = unsafe { root7.GetFocus() }.expect("window 7 should report field7");
        assert_eq!(automation_id(focus7), "field7");
        // SAFETY: GetFocus returns an owned COM interface on the test thread.
        let focus8 = unsafe { root8.GetFocus() }.expect("window 8 should report heading8");
        assert_eq!(automation_id(focus8), "heading8");

        assert!(has_focus(&field7));
        assert!(!has_focus(&heading8));
        assert!(!has_focus(&button8));

        // Focusing button8 in window 8 gives each window its own keyboard focus.
        assert!(crate::keyboard::focus_control(surface, &button8));
        // SAFETY: GetFocus returns an owned COM interface on the test thread.
        let focus7 = unsafe { root7.GetFocus() }.expect("window 7 still reports field7");
        assert_eq!(automation_id(focus7), "field7");
        // SAFETY: GetFocus returns an owned COM interface on the test thread.
        let focus8 = unsafe { root8.GetFocus() }.expect("window 8 reports button8");
        assert_eq!(automation_id(focus8), "button8");
        assert!(has_focus(&field7));
        assert!(has_focus(&button8));

        // Blurring button8 leaves window 8 with no focus (heading8's explicit
        // accessibility focus was cleared when button8 took focus in window 8),
        // while window 7 still reports field7.
        crate::keyboard::blur(surface, &button8);
        // SAFETY: GetFocus returns an owned COM interface (or empty HRESULT(0)) on the test thread.
        assert!(unsafe { root8.GetFocus() }.is_err());
        // SAFETY: GetFocus returns an owned COM interface on the test thread.
        let focus7 = unsafe { root7.GetFocus() }.expect("window 7 still reports field7");
        assert_eq!(automation_id(focus7), "field7");

        crate::access::clear_focus(surface, 7);
        crate::access::clear_focus(surface, 8);
        crate::text_input::destroyed(surface);
        crate::app_window::close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[derive(Debug, PartialEq)]
    enum VarVal {
        Empty,
        I32(i32),
        F64(f64),
        Bool(bool),
        Str(String),
    }

    fn read_var(v: &Var) -> VarVal {
        // SAFETY: reads initialized VARIANT fields matching `vt`.
        unsafe {
            let inner = &*v.0.Anonymous.Anonymous;
            match inner.vt {
                x if x == windows::Win32::System::Variant::VT_EMPTY => VarVal::Empty,
                VT_I4 => VarVal::I32(inner.Anonymous.lVal),
                VT_R8 => VarVal::F64(inner.Anonymous.dblVal),
                VT_BOOL => VarVal::Bool(inner.Anonymous.boolVal.as_bool()),
                VT_BSTR => VarVal::Str(inner.Anonymous.bstrVal.to_string()),
                other => panic!("unexpected vt: {other:?}"),
            }
        }
    }

    fn collect_diff(old: &Exposed, new: &Exposed) -> Vec<(UIA_PROPERTY_ID, VarVal, VarVal)> {
        let mut out = Vec::new();
        diff_properties(old, new, |id, old_v, new_v| {
            out.push((id, read_var(&old_v), read_var(&new_v)));
        });
        out
    }

    fn base_exposed(control: Control) -> Exposed {
        Exposed {
            control: Some(control),
            name: None,
            help: None,
            description: None,
            enabled: true,
            selected: false,
            checked: None,
            expanded: None,
            busy: false,
            invalid: false,
            current: None,
            level: None,
            range: None,
            controls: Vec::new(),
        }
    }

    #[test]
    fn diff_properties_reports_level_current_invalid_and_range_bounds() {
        // Heading: None and Some(1) share HeadingLevel1; 1 -> 3 emits HeadingLevel3.
        let mut h_old = base_exposed(Control::Heading);
        let mut h_new = h_old.clone();
        h_new.level = Some(1);
        assert!(collect_diff(&h_old, &h_new).is_empty());

        h_old.level = Some(1);
        h_new.level = Some(3);
        assert_eq!(
            collect_diff(&h_old, &h_new),
            vec![(
                UIA_HeadingLevelPropertyId,
                VarVal::I32(HeadingLevel1.0),
                VarVal::I32(HeadingLevel3.0),
            )]
        );

        // TreeItem: level updates and clearing back to None.
        let mut t_old = base_exposed(Control::TreeItem);
        t_old.level = Some(1);
        let mut t_new = t_old.clone();
        t_new.level = Some(2);
        assert_eq!(
            collect_diff(&t_old, &t_new),
            vec![(UIA_LevelPropertyId, VarVal::I32(1), VarVal::I32(2))]
        );
        t_old.level = Some(2);
        t_new.level = None;
        assert_eq!(
            collect_diff(&t_old, &t_new),
            vec![(UIA_LevelPropertyId, VarVal::I32(2), VarVal::Empty)]
        );

        // current alone updates AriaProperties.
        let c_old = base_exposed(Control::Hyperlink);
        let mut c_new = c_old.clone();
        c_new.current = Some(AccessibilityCurrent::Page);
        assert_eq!(
            collect_diff(&c_old, &c_new),
            vec![(
                UIA_AriaPropertiesPropertyId,
                VarVal::Empty,
                VarVal::Str("current=page".to_owned()),
            )]
        );

        // invalid updates both IsDataValidForForm and AriaProperties (preserving current).
        let mut i_old = base_exposed(Control::Edit);
        i_old.current = Some(AccessibilityCurrent::Step);
        let mut i_new = i_old.clone();
        i_new.invalid = true;
        assert_eq!(
            collect_diff(&i_old, &i_new),
            vec![
                (
                    UIA_IsDataValidForFormPropertyId,
                    VarVal::Bool(true),
                    VarVal::Bool(false),
                ),
                (
                    UIA_AriaPropertiesPropertyId,
                    VarVal::Str("current=step".to_owned()),
                    VarVal::Str("current=step;invalid=true".to_owned()),
                ),
            ]
        );

        // Range: changing bounds emits only min/max; changing value emits only value.
        let mut r_old = base_exposed(Control::Slider);
        r_old.range = Some((0.0, 100.0, 50.0));
        let mut r_new = r_old.clone();
        r_new.range = Some((10.0, 200.0, 50.0));
        assert_eq!(
            collect_diff(&r_old, &r_new),
            vec![
                (
                    UIA_RangeValueMinimumPropertyId,
                    VarVal::F64(0.0),
                    VarVal::F64(10.0),
                ),
                (
                    UIA_RangeValueMaximumPropertyId,
                    VarVal::F64(100.0),
                    VarVal::F64(200.0),
                ),
            ]
        );

        r_old.range = Some((10.0, 200.0, 50.0));
        r_new.range = Some((10.0, 200.0, 75.0));
        assert_eq!(
            collect_diff(&r_old, &r_new),
            vec![(
                UIA_RangeValueValuePropertyId,
                VarVal::F64(50.0),
                VarVal::F64(75.0),
            )]
        );
    }

    #[test]
    fn structure_roots_include_open_popup_overlays() {
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow};

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        // SAFETY: shows the host window without stealing focus so `popup::sync` opens popups.
        unsafe {
            let _ = ShowWindow(app.hwnd(), SW_SHOWNOACTIVATE);
        }
        let _ = crate::app_window::tests::open_test_window(surface, 7, None);

        let overlay = NshView::new(42, ViewKind::View);
        overlay.state_mut().frame = crate::geom::rect(10.0, 10.0, 80.0, 40.0);
        overlay.state_mut().props.beyond_root = true;
        overlay.insert_before(&surface.root, None);

        crate::popup::sync(surface);
        let roots = structure_roots(surface);
        assert!(roots.contains(&ROOT_ID));
        assert!(roots.contains(&7));
        assert!(roots.contains(&42));

        // `popup::clear` runs on the host's `WM_DESTROY`, once it no longer
        // shows: hide it first so a batch run while the popup window goes
        // (activation returning to the host) cannot open the popup again.
        // SAFETY: hides the test's own host window.
        unsafe {
            let _ = ShowWindow(app.hwnd(), SW_HIDE);
        }
        crate::popup::clear(surface, app.hwnd());
        let roots_after = structure_roots(surface);
        assert!(roots_after.contains(&ROOT_ID));
        assert!(roots_after.contains(&7));
        assert!(!roots_after.contains(&42));

        crate::app_window::close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn is_keyboard_focusable_respects_disabled_and_focusable_prop() {
        use nsh_core::{
            Accessibility, AccessibilityRole as Role, AccessibilityState, EventKind, EventMask,
            MountItem, ViewProps,
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();

        let mount = |id: NodeId,
                     kind: ViewKind,
                     role: Role,
                     focusable: Option<bool>,
                     disabled: bool,
                     pressable: bool| {
            let mut m = surface.mounter.borrow_mut();
            let props = ViewProps {
                focusable,
                accessibility: Accessibility {
                    role,
                    state: AccessibilityState {
                        disabled,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut events = EventMask::default();
            if pressable {
                events.set(EventKind::Press, true);
            }
            for item in [
                MountItem::Create { id, kind },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
                MountItem::ViewProps {
                    id,
                    props: Box::new(props),
                },
                MountItem::Events { id, events },
            ] {
                m.apply(surface, &item);
            }
        };

        mount(10, ViewKind::View, Role::Button, None, false, false);
        mount(11, ViewKind::View, Role::Button, None, true, true);
        mount(12, ViewKind::View, Role::Button, Some(false), false, true);
        mount(13, ViewKind::View, Role::Region, Some(true), false, false);
        mount(14, ViewKind::View, Role::Region, Some(true), true, false);
        mount(15, ViewKind::Input, Role::None, None, false, false);
        mount(16, ViewKind::Input, Role::None, None, true, false);
        mount(17, ViewKind::Input, Role::None, Some(false), false, false);
        mount(18, ViewKind::Text, Role::None, None, false, false);

        let query = |id: NodeId| -> bool {
            let view = surface.view(id).unwrap();
            let provider = simple(surface.key(), Some(&view));
            // SAFETY: GetPropertyValue initializes an owned VARIANT.
            unsafe {
                let p = Var(provider
                    .GetPropertyValue(UIA_IsKeyboardFocusablePropertyId)
                    .unwrap());
                let inner = &*p.0.Anonymous.Anonymous;
                assert_eq!(inner.vt, VT_BOOL);
                inner.Anonymous.boolVal.as_bool()
            }
        };

        assert!(query(10), "enabled button");
        assert!(!query(11), "disabled pressable button");
        assert!(!query(12), "button with focusable=false");
        assert!(query(13), "region with focusable=true");
        assert!(!query(14), "disabled region with focusable=true");
        assert!(query(15), "enabled input");
        assert!(!query(16), "disabled input");
        assert!(!query(17), "input with focusable=false");
        assert!(!query(18), "plain text");

        crate::text_input::destroyed(surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn window_control_without_press_exposes_invoke_pattern() {
        let view = NshView::new(40, ViewKind::View);
        view.state_mut().props.window_control = Some(nsh_core::desktop::WindowControl::Close);
        assert!(supports_pattern(&view.state(), UIA_InvokePatternId));

        view.state_mut().props.window_control = None;
        assert!(!supports_pattern(&view.state(), UIA_InvokePatternId));
    }

    fn read_prop(frag: &IRawElementProviderFragment, id: UIA_PROPERTY_ID) -> VarVal {
        let simple: IRawElementProviderSimple = frag.cast().unwrap();
        // SAFETY: GetPropertyValue initializes an owned VARIANT.
        let v = Var(unsafe { simple.GetPropertyValue(id) }.unwrap());
        read_var(&v)
    }

    fn read_runtime_id(frag: &IRawElementProviderFragment) -> Vec<i32> {
        use windows::Win32::System::Ole::{
            SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetUBound,
        };
        // SAFETY: GetRuntimeId allocates a 1D VT_I4 SAFEARRAY owned by caller.
        unsafe {
            let arr = frag.GetRuntimeId().unwrap();
            assert!(!arr.is_null());
            let ub = SafeArrayGetUBound(arr, 1).unwrap();
            let mut out = Vec::with_capacity((ub + 1) as usize);
            for i in 0..=ub {
                let mut val = 0i32;
                SafeArrayGetElement(arr, &i, (&raw mut val).cast()).unwrap();
                out.push(val);
            }
            let _ = SafeArrayDestroy(arr);
            out
        }
    }

    fn walk_children(parent: &IRawElementProviderFragment) -> Vec<IRawElementProviderFragment> {
        let mut out = Vec::new();
        // SAFETY: Navigate returns owned COM interfaces on the test thread.
        let mut cur = unsafe { parent.Navigate(NavigateDirection_FirstChild) }.ok();
        while let Some(child) = cur {
            let next = unsafe { child.Navigate(NavigateDirection_NextSibling) }.ok();
            out.push(child);
            cur = next;
        }
        out
    }

    #[test]
    fn drawn_alert_dialog_exposes_uia_tree_focus_hittest_invoke_and_modal_isolation() {
        use nsh_core::{
            Accessibility, AccessibilityRole as Role, AlertDialogRequest, Bounds, DialogButton,
            DialogButtonStyle, EventKind, EventMask, MountItem, Point, Size, ViewProps,
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        env.window = Size::new(Points(640.0), Points(400.0));
        surface.environment.set(env);
        surface.root.state_mut().frame = Bounds::new(
            Point::new(Points(0.0), Points(0.0)),
            Size::new(Points(640.0), Points(400.0)),
        );

        let _ = crate::app_window::tests::open_test_window(&surface, 8, None);
        {
            let mut m = surface.mounter.borrow_mut();
            for (parent, id, label) in [(ROOT_ID, 20, "Background Action"), (8, 80, "Other Window")]
            {
                let props = ViewProps {
                    test_id: Some(label.into()),
                    accessibility: Accessibility {
                        role: Role::Button,
                        label: Some(label.into()),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut events = EventMask::default();
                events.set(EventKind::Press, true);
                for item in [
                    MountItem::Create {
                        id,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent,
                        child: id,
                        before: None,
                    },
                    MountItem::ViewProps {
                        id,
                        props: Box::new(props),
                    },
                    MountItem::Events { id, events },
                ] {
                    m.apply(&surface, &item);
                }
            }
        }
        let bg_btn = surface.view(20).unwrap();
        bg_btn.state_mut().frame = crate::geom::rect(0.0, 0.0, 200.0, 80.0);
        let cached_bg: IRawElementProviderSimple = simple(surface.key(), Some(&bg_btn));
        let cached_bg_invoke: IInvokeProvider = cached_bg.cast().unwrap();
        let other_btn = surface.view(80).unwrap();
        other_btn.state_mut().frame = crate::geom::rect(0.0, 0.0, 120.0, 40.0);

        let req = AlertDialogRequest {
            id: 7,
            title: Some("Delete draft?".into()),
            message: Some("This action cannot be undone.".into()),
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
        crate::system::show_dialog(&surface, ROOT_ID, &req);

        let root_frag: IRawElementProviderFragment = Root {
            key: surface.key(),
            window: ROOT_ID,
        }
        .into();
        let root: IRawElementProviderFragmentRoot = root_frag.cast().unwrap();

        // Root exposes only the modal dialog (not occluded background views).
        let top = walk_children(&root_frag);
        assert_eq!(top.len(), 1);
        let dialog = &top[0];
        assert_eq!(
            read_prop(dialog, UIA_ControlTypePropertyId),
            VarVal::I32(UIA_PaneControlTypeId.0)
        );
        assert_eq!(
            read_prop(dialog, UIA_IsDialogPropertyId),
            VarVal::Bool(true)
        );
        assert_eq!(
            read_prop(dialog, UIA_LocalizedControlTypePropertyId),
            VarVal::Str("alert dialog".to_owned())
        );
        assert_eq!(
            read_prop(dialog, UIA_NamePropertyId),
            VarVal::Str("Delete draft?".to_owned())
        );
        assert_eq!(
            read_prop(dialog, UIA_FullDescriptionPropertyId),
            VarVal::Str("This action cannot be undone.".to_owned())
        );
        let dialog_rid = read_runtime_id(dialog);
        assert_eq!(dialog_rid.len(), 4);

        // Dialog children: Title, Message, Cancel, Delete.
        let kids = walk_children(dialog);
        assert_eq!(kids.len(), 4);
        assert_eq!(
            read_prop(&kids[0], UIA_ControlTypePropertyId),
            VarVal::I32(UIA_TextControlTypeId.0)
        );
        assert_eq!(
            read_prop(&kids[0], UIA_NamePropertyId),
            VarVal::Str("Delete draft?".to_owned())
        );
        assert_eq!(
            read_prop(&kids[1], UIA_NamePropertyId),
            VarVal::Str("This action cannot be undone.".to_owned())
        );
        assert_eq!(
            read_prop(&kids[2], UIA_ControlTypePropertyId),
            VarVal::I32(UIA_ButtonControlTypeId.0)
        );
        assert_eq!(
            read_prop(&kids[2], UIA_NamePropertyId),
            VarVal::Str("Cancel".to_owned())
        );
        assert_eq!(
            read_prop(&kids[3], UIA_NamePropertyId),
            VarVal::Str("Delete".to_owned())
        );

        // Distinct 5-part runtime IDs for dialog parts, bidirectional links.
        let rids: Vec<Vec<i32>> = kids.iter().map(read_runtime_id).collect();
        for rid in &rids {
            assert_eq!(rid.len(), 5);
            assert_ne!(rid, &dialog_rid);
        }
        assert_ne!(rids[2], rids[3]);
        // SAFETY: Navigate on live providers.
        unsafe {
            let prev = kids[3].Navigate(NavigateDirection_PreviousSibling).unwrap();
            assert_eq!(read_runtime_id(&prev), rids[2]);
            let parent = kids[3].Navigate(NavigateDirection_Parent).unwrap();
            assert_eq!(read_runtime_id(&parent), dialog_rid);
        }

        // Initial focus is on Cancel (index 0); SetFocus moves it to Delete (index 1).
        // SAFETY: GetFocus & SetFocus on live providers.
        unsafe {
            let focused = root.GetFocus().expect("dialog button focused");
            assert_eq!(
                read_prop(&focused, UIA_NamePropertyId),
                VarVal::Str("Cancel".to_owned())
            );
            assert_eq!(
                read_prop(&kids[2], UIA_HasKeyboardFocusPropertyId),
                VarVal::Bool(true)
            );
            assert_eq!(
                read_prop(&kids[3], UIA_HasKeyboardFocusPropertyId),
                VarVal::Bool(false)
            );

            kids[3].SetFocus().unwrap();
            let focused2 = root.GetFocus().expect("Delete focused");
            assert_eq!(
                read_prop(&focused2, UIA_NamePropertyId),
                VarVal::Str("Delete".to_owned())
            );
            assert_eq!(
                read_prop(&kids[3], UIA_HasKeyboardFocusPropertyId),
                VarVal::Bool(true)
            );
        }

        // Hit-testing: button center returns Delete; scrim at (1, 1) where bg_btn sits
        // returns Root rather than leaking the occluded background button.
        // SAFETY: BoundingRectangle & ElementProviderFromPoint on live providers.
        unsafe {
            let del_rect = kids[3].BoundingRectangle().unwrap();
            assert!(del_rect.width > 0.0 && del_rect.height > 0.0);
            let hit_del = root
                .ElementProviderFromPoint(
                    del_rect.left + del_rect.width / 2.0,
                    del_rect.top + del_rect.height / 2.0,
                )
                .unwrap();
            assert_eq!(read_runtime_id(&hit_del), rids[3]);

            let (ox, oy) = client_origin(surface.hwnd());
            let hit_scrim = root.ElementProviderFromPoint(ox + 2.0, oy + 2.0).unwrap();
            let scrim_rid = hit_scrim.GetRuntimeId().unwrap();
            assert!(
                scrim_rid.is_null(),
                "scrim hit must return Root, not occluded view"
            );
        }

        // Modal isolation: cached background provider in ROOT_ID is unavailable,
        // while window 8's provider remains unaffected.
        // SAFETY: COM calls checking UIA_E_ELEMENTNOTAVAILABLE vs S_OK.
        unsafe {
            let err = cached_bg.GetPropertyValue(UIA_NamePropertyId).unwrap_err();
            assert_eq!(err.code(), HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32));
            let invoke_err = cached_bg_invoke.Invoke().unwrap_err();
            assert_eq!(invoke_err.code(), HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32));

            let other_simple = simple(surface.key(), Some(&other_btn));
            let other_name = Var(other_simple.GetPropertyValue(UIA_NamePropertyId).unwrap());
            assert_eq!(
                read_var(&other_name),
                VarVal::Str("Other Window".to_owned())
            );
        }

        // Invoking Delete answers the dialog, invalidates dialog providers, and
        // immediately restores access to the background view tree.
        let delete_simple: IRawElementProviderSimple = kids[3].cast().unwrap();
        // SAFETY: GetPatternProvider & Invoke on live provider.
        unsafe {
            let pat = delete_simple
                .GetPatternProvider(UIA_InvokePatternId)
                .unwrap();
            let invoke: IInvokeProvider = pat.cast().unwrap();
            invoke.Invoke().unwrap();

            let stale = delete_simple
                .GetPropertyValue(UIA_NamePropertyId)
                .unwrap_err();
            assert_eq!(stale.code(), HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32));

            let restored = Var(cached_bg.GetPropertyValue(UIA_NamePropertyId).unwrap());
            assert_eq!(
                read_var(&restored),
                VarVal::Str("Background Action".to_owned())
            );
        }

        crate::system::clear(&surface);
        crate::app_window::close_all(&surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn drawn_alert_dialog_with_input_exposes_edit_value_text_and_required_disabled_buttons() {
        use nsh_core::{
            AlertDialogRequest, Bounds, DialogButton, DialogButtonStyle, DialogInput, Point, Size,
        };
        use windows::Win32::System::Ole::{SafeArrayGetElement, SafeArrayGetUBound};

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        env.window = Size::new(Points(640.0), Points(480.0));
        surface.environment.set(env);
        surface.root.state_mut().frame = Bounds::new(
            Point::new(Points(0.0), Points(0.0)),
            Size::new(Points(640.0), Points(480.0)),
        );

        let req = AlertDialogRequest {
            id: 9,
            title: Some("Rename item".into()),
            message: Some("Enter a new name.".into()),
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
            input: Some(DialogInput::new("").placeholder("Item name").required(true)),
        };
        crate::system::show_dialog(&surface, ROOT_ID, &req);

        let root_frag: IRawElementProviderFragment = Root {
            key: surface.key(),
            window: ROOT_ID,
        }
        .into();
        let root: IRawElementProviderFragmentRoot = root_frag.cast().unwrap();

        let top = walk_children(&root_frag);
        assert_eq!(top.len(), 1);
        let dialog = &top[0];
        let kids = walk_children(dialog);
        // Title, Message, Input, Cancel, Rename.
        assert_eq!(kids.len(), 5);
        let input = &kids[2];
        let cancel = &kids[3];
        let rename = &kids[4];

        assert_eq!(
            read_prop(input, UIA_ControlTypePropertyId),
            VarVal::I32(UIA_EditControlTypeId.0)
        );
        assert_eq!(
            read_prop(input, UIA_NamePropertyId),
            VarVal::Str("Item name".to_owned())
        );
        assert_eq!(
            read_prop(input, UIA_IsRequiredForFormPropertyId),
            VarVal::Bool(true)
        );
        assert_eq!(
            read_prop(input, UIA_IsPasswordPropertyId),
            VarVal::Bool(false)
        );
        assert_eq!(
            read_prop(input, UIA_IsEnabledPropertyId),
            VarVal::Bool(true)
        );
        assert_eq!(
            read_prop(input, UIA_IsKeyboardFocusablePropertyId),
            VarVal::Bool(true)
        );
        assert_eq!(
            read_prop(input, UIA_HasKeyboardFocusPropertyId),
            VarVal::Bool(true)
        );

        let input_rid = read_runtime_id(input);
        let cancel_rid = read_runtime_id(cancel);
        let rename_rid = read_runtime_id(rename);
        assert_eq!(input_rid.len(), 5);
        assert_ne!(input_rid, cancel_rid);
        assert_ne!(input_rid, rename_rid);

        // Initial UIA focus is the input field; hit-testing its center returns it.
        // SAFETY: COM calls on live UIA providers.
        unsafe {
            let focused = root.GetFocus().expect("input focused");
            assert_eq!(read_runtime_id(&focused), input_rid);

            let input_rect = input.BoundingRectangle().unwrap();
            assert!(input_rect.width > 0.0 && input_rect.height > 0.0);
            let hit = root
                .ElementProviderFromPoint(
                    input_rect.left + input_rect.width / 2.0,
                    input_rect.top + input_rect.height / 2.0,
                )
                .unwrap();
            assert_eq!(read_runtime_id(&hit), input_rid);
        }

        // While required input is empty, Cancel is enabled and Rename is disabled.
        assert_eq!(
            read_prop(cancel, UIA_IsEnabledPropertyId),
            VarVal::Bool(true)
        );
        assert_eq!(
            read_prop(cancel, UIA_IsKeyboardFocusablePropertyId),
            VarVal::Bool(true)
        );
        assert_eq!(
            read_prop(rename, UIA_IsEnabledPropertyId),
            VarVal::Bool(false)
        );
        assert_eq!(
            read_prop(rename, UIA_IsKeyboardFocusablePropertyId),
            VarVal::Bool(false)
        );

        let rename_simple: IRawElementProviderSimple = rename.cast().unwrap();
        let input_simple: IRawElementProviderSimple = input.cast().unwrap();
        // SAFETY: COM pattern and focus calls on live providers.
        unsafe {
            let focus_err = rename.SetFocus().unwrap_err();
            assert_eq!(focus_err.code(), HRESULT(UIA_E_ELEMENTNOTENABLED as i32));
            let rename_invoke: IInvokeProvider = rename_simple
                .GetPatternProvider(UIA_InvokePatternId)
                .unwrap()
                .cast()
                .unwrap();
            let invoke_err = rename_invoke.Invoke().unwrap_err();
            assert_eq!(invoke_err.code(), HRESULT(UIA_E_ELEMENTNOTENABLED as i32));
            assert!(crate::system::dialog_shown(&surface));

            // Value pattern sets text and enables Rename.
            let value_pat: IValueProvider = input_simple
                .GetPatternProvider(UIA_ValuePatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert!(!value_pat.IsReadOnly().unwrap().as_bool());
            assert_eq!(value_pat.Value().unwrap().to_string(), "");
            value_pat.SetValue(&BSTR::from("Quarterly Report")).unwrap();
            assert_eq!(value_pat.Value().unwrap().to_string(), "Quarterly Report");

            assert_eq!(
                read_prop(rename, UIA_IsEnabledPropertyId),
                VarVal::Bool(true)
            );
            assert_eq!(
                read_prop(rename, UIA_IsKeyboardFocusablePropertyId),
                VarVal::Bool(true)
            );

            // Text pattern reads document text, enclosing element, and updates selection.
            let text_pat: ITextProvider = input_simple
                .GetPatternProvider(UIA_TextPatternId)
                .unwrap()
                .cast()
                .unwrap();
            let doc = text_pat.DocumentRange().unwrap();
            assert_eq!(doc.GetText(-1).unwrap().to_string(), "Quarterly Report");
            let enclosing: IRawElementProviderFragment =
                doc.GetEnclosingElement().unwrap().cast().unwrap();
            assert_eq!(read_runtime_id(&enclosing), input_rid);

            let sub = doc.Clone().unwrap();
            sub.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, 10)
                .unwrap();
            assert_eq!(sub.GetText(-1).unwrap().to_string(), "Report");
            sub.Select().unwrap();
            let sel_arr = text_pat.GetSelection().unwrap();
            assert!(!sel_arr.is_null());
            assert_eq!(SafeArrayGetUBound(sel_arr, 1).unwrap(), 0);
            let mut sel_unk: Option<IUnknown> = None;
            SafeArrayGetElement(sel_arr, &0, (&raw mut sel_unk).cast()).unwrap();
            let sel_range: ITextRangeProvider = sel_unk.unwrap().cast().unwrap();
            assert_eq!(sel_range.GetText(-1).unwrap().to_string(), "Report");
            let _ = SafeArrayDestroy(sel_arr);

            // Clearing the required input while Rename has focus disables Rename
            // and moves UIA focus back to the input.
            rename.SetFocus().unwrap();
            assert_eq!(
                read_prop(rename, UIA_HasKeyboardFocusPropertyId),
                VarVal::Bool(true)
            );
            value_pat.SetValue(&BSTR::from("")).unwrap();
            assert_eq!(
                read_prop(rename, UIA_IsEnabledPropertyId),
                VarVal::Bool(false)
            );
            assert_eq!(read_runtime_id(&root.GetFocus().unwrap()), input_rid);

            // Filling again and invoking Rename closes the dialog and invalidates providers.
            value_pat.SetValue(&BSTR::from("Final Report")).unwrap();
            rename_invoke.Invoke().unwrap();
            let stale_input = input_simple
                .GetPropertyValue(UIA_NamePropertyId)
                .unwrap_err();
            assert_eq!(
                stale_input.code(),
                HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32)
            );
        }

        // Without a placeholder, the input falls back to the dialog title as its Name.
        crate::system::clear(&surface);
        let fallback_req = AlertDialogRequest {
            id: 10,
            title: Some("New Folder".into()),
            message: None,
            buttons: vec![DialogButton {
                text: "Create".into(),
                style: DialogButtonStyle::Default,
            }],
            cancelable: true,
            sheet: false,
            input: Some(DialogInput::new("Untitled").select_all(true)),
        };
        crate::system::show_dialog(&surface, ROOT_ID, &fallback_req);
        let dialog2 = &walk_children(&root_frag)[0];
        let kids2 = walk_children(dialog2);
        assert_eq!(
            read_prop(&kids2[1], UIA_NamePropertyId),
            VarVal::Str("New Folder".to_owned())
        );

        crate::system::clear(&surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn drawn_action_sheet_focus_order_and_stacked_dialogs_expose_topmost_only() {
        use nsh_core::{AlertDialogRequest, Bounds, DialogButton, DialogButtonStyle, Point, Size};

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        env.window = Size::new(Points(640.0), Points(480.0));
        surface.environment.set(env);
        surface.root.state_mut().frame = Bounds::new(
            Point::new(Points(0.0), Points(0.0)),
            Size::new(Points(640.0), Points(480.0)),
        );

        let sheet = AlertDialogRequest {
            id: 1,
            title: Some("Export options".into()),
            message: None,
            buttons: vec![
                DialogButton {
                    text: "Cancel".into(),
                    style: DialogButtonStyle::Cancel,
                },
                DialogButton {
                    text: "Copy Link".into(),
                    style: DialogButtonStyle::Default,
                },
                DialogButton {
                    text: "Remove".into(),
                    style: DialogButtonStyle::Destructive,
                },
            ],
            cancelable: true,
            sheet: true,
            input: None,
        };
        crate::system::show_dialog(&surface, ROOT_ID, &sheet);

        let root_frag: IRawElementProviderFragment = Root {
            key: surface.key(),
            window: ROOT_ID,
        }
        .into();

        let top = walk_children(&root_frag);
        assert_eq!(top.len(), 1);
        let sheet_frag = &top[0];
        assert_eq!(
            read_prop(sheet_frag, UIA_LocalizedControlTypePropertyId),
            VarVal::Str("dialog".to_owned())
        );
        let sheet_kids = walk_children(sheet_frag);
        let names: Vec<VarVal> = sheet_kids
            .iter()
            .map(|c| read_prop(c, UIA_NamePropertyId))
            .collect();
        // Action sheet puts options before Cancel regardless of declaration order.
        assert_eq!(
            names,
            vec![
                VarVal::Str("Export options".to_owned()),
                VarVal::Str("Copy Link".to_owned()),
                VarVal::Str("Remove".to_owned()),
                VarVal::Str("Cancel".to_owned()),
            ]
        );

        // Stacking a second alert on top exposes only the topmost alert,
        // and invalidates the covered sheet's provider until the top closes.
        let top_alert = AlertDialogRequest {
            id: 2,
            title: Some("Confirm remove?".into()),
            message: None,
            buttons: vec![DialogButton {
                text: "OK".into(),
                style: DialogButtonStyle::Default,
            }],
            cancelable: false,
            sheet: false,
            input: None,
        };
        crate::system::show_dialog(&surface, ROOT_ID, &top_alert);

        let top2 = walk_children(&root_frag);
        assert_eq!(top2.len(), 1);
        assert_eq!(
            read_prop(&top2[0], UIA_NamePropertyId),
            VarVal::Str("Confirm remove?".to_owned())
        );
        let covered_simple: IRawElementProviderSimple = sheet_frag.cast().unwrap();
        // SAFETY: checking UIA_E_ELEMENTNOTAVAILABLE on covered dialog.
        unsafe {
            let err = covered_simple
                .GetPropertyValue(UIA_NamePropertyId)
                .unwrap_err();
            assert_eq!(err.code(), HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32));
        }

        // Invoking OK on the top alert exposes the underlying sheet again.
        let top_kids = walk_children(&top2[0]);
        let ok_simple: IRawElementProviderSimple = top_kids[1].cast().unwrap();
        // SAFETY: invoking top alert's OK button.
        unsafe {
            let invoke: IInvokeProvider = ok_simple
                .GetPatternProvider(UIA_InvokePatternId)
                .unwrap()
                .cast()
                .unwrap();
            invoke.Invoke().unwrap();
        }
        let restored_top = walk_children(&root_frag);
        assert_eq!(restored_top.len(), 1);
        assert_eq!(
            read_prop(&restored_top[0], UIA_NamePropertyId),
            VarVal::Str("Export options".to_owned())
        );

        crate::system::clear(&surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn drawn_dialog_blocks_hosted_popup_uia_tree_focus_and_hit_test() {
        use nsh_core::{
            Accessibility, AccessibilityRole as Role, AlertDialogRequest, Bounds, DialogButton,
            DialogButtonStyle, EventKind, EventMask, MountItem, Point, Size, ViewProps,
        };
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow};

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        // SAFETY: shows the host window without stealing focus so `popup::sync` opens popups.
        unsafe {
            let _ = ShowWindow(app.hwnd(), SW_SHOWNOACTIVATE);
        }
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        env.window = Size::new(Points(640.0), Points(400.0));
        surface.environment.set(env);
        surface.root.state_mut().frame = Bounds::new(
            Point::new(Points(0.0), Points(0.0)),
            Size::new(Points(640.0), Points(400.0)),
        );

        {
            let mut m = surface.mounter.borrow_mut();
            let mut events = EventMask::default();
            events.set(EventKind::Press, true);
            let item_props = ViewProps {
                test_id: Some("menu-item".into()),
                accessibility: Accessibility {
                    role: Role::Menuitem,
                    label: Some("Menu Item".into()),
                    ..Default::default()
                },
                ..Default::default()
            };
            for item in [
                MountItem::Create {
                    id: 42,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 42,
                    before: None,
                },
                MountItem::Create {
                    id: 43,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 42,
                    child: 43,
                    before: None,
                },
                MountItem::ViewProps {
                    id: 43,
                    props: Box::new(item_props),
                },
                MountItem::Events { id: 43, events },
            ] {
                m.apply(&surface, &item);
            }
        }
        let overlay = surface.view(42).unwrap();
        overlay.state_mut().frame = crate::geom::rect(10.0, 10.0, 120.0, 48.0);
        overlay.state_mut().props.beyond_root = true;
        let menu_item = surface.view(43).unwrap();
        menu_item.state_mut().frame = crate::geom::rect(0.0, 0.0, 120.0, 48.0);
        crate::popup::sync(&surface);
        crate::access::focus(&surface, &menu_item, crate::access::FocusedBy::App);

        let popup_root_frag: IRawElementProviderFragment = Root {
            key: surface.key(),
            window: 42,
        }
        .into();
        let popup_root: IRawElementProviderFragmentRoot = popup_root_frag.cast().unwrap();
        assert_eq!(walk_children(&popup_root_frag).len(), 1);

        let req = AlertDialogRequest {
            id: 9,
            title: Some("Modal over popup".into()),
            message: None,
            buttons: vec![DialogButton {
                text: "OK".into(),
                style: DialogButtonStyle::Default,
            }],
            cancelable: false,
            sheet: false,
            input: None,
        };
        crate::system::show_dialog(&surface, ROOT_ID, &req);

        // Popup hosted over ROOT_ID exposes no elements, no focus, and no hits while modal is open.
        assert!(walk_children(&popup_root_frag).is_empty());
        // SAFETY: COM calls on live popup root provider.
        unsafe {
            assert!(popup_root.GetFocus().is_err());
            let (ox, oy) = client_origin(surface.hwnd());
            let hit = popup_root
                .ElementProviderFromPoint(ox + 30.0, oy + 30.0)
                .unwrap();
            assert!(
                hit.GetRuntimeId().unwrap().is_null(),
                "popup hit must return Root while host window has modal dialog"
            );
        }

        crate::system::clear(&surface);
        // Hide the host before clearing popups so activation returning to the
        // host cannot re-open the popup while it closes.
        // SAFETY: hides this test's own host window.
        unsafe {
            let _ = ShowWindow(app.hwnd(), SW_HIDE);
        }
        crate::popup::clear(&surface, app.hwnd());
        crate::access::clear_focus(&surface, ROOT_ID);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn inline_text_links_expose_uia_hyperlinks_order_geometry_hit_test_focus_and_actions() {
        use std::sync::Arc;

        use nsh_core::{
            Accessibility, AccessibilityRole as Role, AttributedText, Bounds, EventKind, EventMask,
            EventPayload, MountItem, Point, ResolvedTextStyle, Size, TextEngine as _, TextLink,
            ViewProps,
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        env.window = Size::new(Points(640.0), Points(480.0));
        surface.environment.set(env);
        surface.root.state_mut().frame = Bounds::new(
            Point::new(Points(0.0), Points(0.0)),
            Size::new(Points(640.0), Points(480.0)),
        );

        let engine = crate::text::DWriteTextEngine::default();
        let style = ResolvedTextStyle {
            font_size: Points(15.0),
            ..Default::default()
        };
        let press_and_menu = |press: bool, menu: bool| {
            let mut events = EventMask::default();
            if press {
                events.set(EventKind::PressDown, true);
                events.set(EventKind::PressUp, true);
                events.set(EventKind::Press, true);
            }
            if menu {
                events.set(EventKind::ContextMenu, true);
            }
            events
        };

        // Create body text (id 2), inline badge (id 3), heading (id 4), labelled text (id 5).
        {
            let mut m = surface.mounter.borrow_mut();
            for (id, kind, parent) in [
                (2, ViewKind::Text, ROOT_ID),
                (3, ViewKind::View, 2),
                (4, ViewKind::Text, ROOT_ID),
                (5, ViewKind::Text, ROOT_ID),
            ] {
                m.apply(&surface, &MountItem::Create { id, kind });
                m.apply(
                    &surface,
                    &MountItem::Insert {
                        parent,
                        child: id,
                        before: None,
                    },
                );
            }
            m.apply(
                &surface,
                &MountItem::ViewProps {
                    id: 3,
                    props: Box::new(ViewProps {
                        accessibility: Accessibility {
                            role: Role::Link,
                            label: Some("Source 1".into()),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                },
            );
            m.apply(
                &surface,
                &MountItem::ViewProps {
                    id: 4,
                    props: Box::new(ViewProps {
                        accessibility: Accessibility {
                            role: Role::Header,
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                },
            );
            m.apply(
                &surface,
                &MountItem::ViewProps {
                    id: 5,
                    props: Box::new(ViewProps {
                        accessibility: Accessibility {
                            label: Some("Summary".into()),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                },
            );
        }

        // Body text interleaves plain text, inline badge, and two links on one line.
        let mut body_attr = AttributedText::default();
        body_attr.push("Read ", style);
        let badge_at = body_attr.len_utf16();
        body_attr.push_attachment(Size::new(Points(18.0), Points(18.0)), style);
        body_attr.push(" the ", style);
        let link1_start = body_attr.len_utf16();
        body_attr.push("flight report", style);
        let link1_end = body_attr.len_utf16();
        body_attr.push(" or ", style);
        let link2_start = body_attr.len_utf16();
        body_attr.push("landing timeline", style);
        let link2_end = body_attr.len_utf16();
        body_attr.push(" now", style);
        body_attr.links.push(TextLink {
            start: link1_start,
            end: link1_end,
            node: 101,
            events: press_and_menu(true, true),
            focus_stop: true,
        });
        body_attr.links.push(TextLink {
            start: link2_start,
            end: link2_end,
            node: 102,
            events: press_and_menu(true, false),
            focus_stop: true,
        });
        let body_prepared = engine.prepare(&body_attr);
        let body_layout = engine.layout(&body_prepared, Size::new(Points(600.0), Points(120.0)));
        let badge_pt = engine
            .attachments(&body_layout)
            .first()
            .copied()
            .flatten()
            .expect("inline badge placement");
        let body = surface.view(2).unwrap();
        body.state_mut().frame = crate::geom::rect(10.0, 20.0, 600.0, 40.0);
        crate::text::set(
            &body,
            &Arc::new(body_attr),
            &body_layout,
            crate::geom::rect(0.0, 0.0, 600.0, 40.0),
        );
        let badge = surface.view(3).unwrap();
        badge.state_mut().frame = crate::geom::rect(badge_pt.x.0, badge_pt.y.0, 18.0, 18.0);
        assert!(badge_at > 0);

        // Heading with an inline link.
        let mut head_attr = AttributedText::default();
        head_attr.push("Heading ", style);
        let head_link_start = head_attr.len_utf16();
        head_attr.push("Guide", style);
        let head_link_end = head_attr.len_utf16();
        head_attr.links.push(TextLink {
            start: head_link_start,
            end: head_link_end,
            node: 201,
            events: press_and_menu(true, false),
            focus_stop: true,
        });
        let head_prepared = engine.prepare(&head_attr);
        let head_layout = engine.layout(&head_prepared, Size::new(Points(400.0), Points(60.0)));
        let heading = surface.view(4).unwrap();
        heading.state_mut().frame = crate::geom::rect(10.0, 80.0, 400.0, 30.0);
        crate::text::set(
            &heading,
            &Arc::new(head_attr),
            &head_layout,
            crate::geom::rect(0.0, 0.0, 400.0, 30.0),
        );

        // App-labelled text with an inline link.
        let mut label_attr = AttributedText::default();
        label_attr.push("Shown ", style);
        let label_link_start = label_attr.len_utf16();
        label_attr.push("Docs", style);
        let label_link_end = label_attr.len_utf16();
        label_attr.links.push(TextLink {
            start: label_link_start,
            end: label_link_end,
            node: 301,
            events: press_and_menu(true, false),
            focus_stop: true,
        });
        let label_prepared = engine.prepare(&label_attr);
        let label_layout = engine.layout(&label_prepared, Size::new(Points(400.0), Points(60.0)));
        let labelled = surface.view(5).unwrap();
        labelled.state_mut().frame = crate::geom::rect(10.0, 120.0, 400.0, 30.0);
        crate::text::set(
            &labelled,
            &Arc::new(label_attr),
            &label_layout,
            crate::geom::rect(0.0, 0.0, 400.0, 30.0),
        );

        let root_frag: IRawElementProviderFragment = Root {
            key: surface.key(),
            window: ROOT_ID,
        }
        .into();
        let root: IRawElementProviderFragmentRoot = root_frag.cast().unwrap();
        let body_frag = element(surface.key(), &body);
        assert_eq!(
            read_prop(&body_frag, UIA_ControlTypePropertyId),
            VarVal::I32(UIA_GroupControlTypeId.0)
        );
        assert_eq!(read_prop(&body_frag, UIA_NamePropertyId), VarVal::Empty);

        // Walk forward and backward: "Read ", badge, " the ", "flight report", " or ",
        // "landing timeline", " now".
        let kids = walk_children(&body_frag);
        let got: Vec<(VarVal, VarVal)> = kids
            .iter()
            .map(|c| {
                (
                    read_prop(c, UIA_ControlTypePropertyId),
                    read_prop(c, UIA_NamePropertyId),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    VarVal::I32(UIA_TextControlTypeId.0),
                    VarVal::Str("Read ".to_owned())
                ),
                (
                    VarVal::I32(UIA_HyperlinkControlTypeId.0),
                    VarVal::Str("Source 1".to_owned())
                ),
                (
                    VarVal::I32(UIA_TextControlTypeId.0),
                    VarVal::Str(" the ".to_owned())
                ),
                (
                    VarVal::I32(UIA_HyperlinkControlTypeId.0),
                    VarVal::Str("flight report".to_owned())
                ),
                (
                    VarVal::I32(UIA_TextControlTypeId.0),
                    VarVal::Str(" or ".to_owned())
                ),
                (
                    VarVal::I32(UIA_HyperlinkControlTypeId.0),
                    VarVal::Str("landing timeline".to_owned())
                ),
                (
                    VarVal::I32(UIA_TextControlTypeId.0),
                    VarVal::Str(" now".to_owned())
                ),
            ]
        );

        let rids: Vec<Vec<i32>> = kids.iter().map(read_runtime_id).collect();
        assert_eq!(rids[1].len(), 2, "inline badge keeps Element runtime id");
        for i in [0, 2, 3, 4, 5, 6] {
            assert_eq!(rids[i].len(), 6, "span {i} has 6-part runtime id");
            assert_ne!(rids[i], rids[1]);
        }

        // Reverse navigation and Parent round-trip match forward order.
        // SAFETY: COM calls on live test-thread providers.
        unsafe {
            let mut rev = Vec::new();
            let mut cur = body_frag.Navigate(NavigateDirection_LastChild).ok();
            while let Some(child) = cur {
                let parent = child.Navigate(NavigateDirection_Parent).unwrap();
                assert_eq!(read_runtime_id(&parent), read_runtime_id(&body_frag));
                rev.push(read_runtime_id(&child));
                cur = child.Navigate(NavigateDirection_PreviousSibling).ok();
            }
            rev.reverse();
            assert_eq!(rev, rids);
        }

        // Plain stretch has no Invoke pattern; links do.
        let plain_simple: IRawElementProviderSimple = kids[0].cast().unwrap();
        let link1_simple: IRawElementProviderSimple = kids[3].cast().unwrap();
        let link1_simple2: IRawElementProviderSimple2 = kids[3].cast().unwrap();
        // SAFETY: pattern queries on live test-thread providers.
        unsafe {
            assert!(
                plain_simple
                    .GetPatternProvider(UIA_InvokePatternId)
                    .is_err()
            );
            let invoke: IInvokeProvider = link1_simple
                .GetPatternProvider(UIA_InvokePatternId)
                .unwrap()
                .cast()
                .unwrap();

            surface.record_events();
            invoke.Invoke().unwrap();
            let events = surface.take_events();
            let pressed: Vec<_> = events.iter().map(|(id, kind, _)| (*id, *kind)).collect();
            assert_eq!(
                pressed,
                vec![
                    (101, EventKind::PressDown),
                    (101, EventKind::PressUp),
                    (101, EventKind::Press),
                ]
            );

            surface.record_events();
            link1_simple2.ShowContextMenu().unwrap();
            let menu_events = surface.take_events();
            assert_eq!(menu_events.len(), 1);
            assert_eq!(menu_events[0].0, 101);
            assert_eq!(menu_events[0].1, EventKind::ContextMenu);
            assert!(matches!(menu_events[0].2, EventPayload::ContextMenu(_)));
        }

        // Distinct non-overlapping screen bounding rects & ElementProviderFromPoint hit tests.
        // SAFETY: COM geometry and hit-test calls on live providers.
        unsafe {
            let r1 = kids[3].BoundingRectangle().unwrap();
            let r2 = kids[5].BoundingRectangle().unwrap();
            let rb = kids[1].BoundingRectangle().unwrap();
            assert!(r1.width > 0.0 && r1.height > 0.0);
            assert!(r2.width > 0.0 && r2.height > 0.0);
            assert!(
                r1.left + r1.width <= r2.left + 1.0,
                "links must not overlap: {r1:?} vs {r2:?}"
            );

            let hit1 = root
                .ElementProviderFromPoint(r1.left + r1.width * 0.5, r1.top + r1.height * 0.5)
                .unwrap();
            assert_eq!(read_runtime_id(&hit1), rids[3]);

            let hit_badge = root
                .ElementProviderFromPoint(rb.left + rb.width * 0.5, rb.top + rb.height * 0.5)
                .unwrap();
            assert_eq!(read_runtime_id(&hit_badge), rids[1]);

            // Heading keeps its name and exposes only the link child.
            let head_frag = element(surface.key(), &heading);
            assert_eq!(
                read_prop(&head_frag, UIA_NamePropertyId),
                VarVal::Str("Heading Guide".to_owned())
            );
            let head_kids = walk_children(&head_frag);
            assert_eq!(head_kids.len(), 1);
            assert_eq!(
                read_prop(&head_kids[0], UIA_NamePropertyId),
                VarVal::Str("Guide".to_owned())
            );
            let hr = head_frag.BoundingRectangle().unwrap();
            let hlr = head_kids[0].BoundingRectangle().unwrap();
            let hit_head_text = root
                .ElementProviderFromPoint(hr.left + 6.0, hlr.top + hlr.height * 0.5)
                .unwrap();
            assert_eq!(read_runtime_id(&hit_head_text), read_runtime_id(&head_frag));
            let hit_head_link = root
                .ElementProviderFromPoint(hlr.left + hlr.width * 0.5, hlr.top + hlr.height * 0.5)
                .unwrap();
            assert_eq!(
                read_runtime_id(&hit_head_link),
                read_runtime_id(&head_kids[0])
            );

            // Labelled text keeps its label and exposes only the link child.
            let label_frag = element(surface.key(), &labelled);
            assert_eq!(
                read_prop(&label_frag, UIA_NamePropertyId),
                VarVal::Str("Summary".to_owned())
            );
            let label_kids = walk_children(&label_frag);
            assert_eq!(label_kids.len(), 1);
            assert_eq!(
                read_prop(&label_kids[0], UIA_NamePropertyId),
                VarVal::Str("Docs".to_owned())
            );

            // Focus round-trips through Root::GetFocus.
            kids[3].SetFocus().unwrap();
            let focused = root.GetFocus().expect("link focused");
            assert_eq!(read_runtime_id(&focused), rids[3]);
            // A focused link has no active descendant to report.
            assert!(super::super::collect_active_descendant_focus_changes(&surface).is_empty());
            let focused = root.GetFocus().expect("link still focused");
            assert_eq!(read_runtime_id(&focused), rids[3]);

            // Disabled text reports disabled and rejects Invoke.
            body.state_mut().props.accessibility.state.disabled = true;
            assert_eq!(
                read_prop(&kids[3], UIA_IsEnabledPropertyId),
                VarVal::Bool(false)
            );
            let invoke: IInvokeProvider = link1_simple
                .GetPatternProvider(UIA_InvokePatternId)
                .unwrap()
                .cast()
                .unwrap();
            assert_eq!(
                invoke.Invoke().unwrap_err().code(),
                HRESULT(UIA_E_ELEMENTNOTENABLED as i32)
            );
            body.state_mut().props.accessibility.state.disabled = false;

            // Clipping the text view offscreen marks the span IsOffscreen.
            body.state_mut().frame = crate::geom::rect(10.0, 900.0, 600.0, 40.0);
            assert_eq!(
                read_prop(&kids[3], UIA_IsOffscreenPropertyId),
                VarVal::Bool(true)
            );
            body.state_mut().frame = crate::geom::rect(10.0, 20.0, 600.0, 40.0);

            // An open drawn dialog makes the link provider unavailable and blocks Invoke.
            let dialog = nsh_core::AlertDialogRequest {
                id: 99,
                title: Some("Modal".into()),
                message: None,
                buttons: vec![nsh_core::DialogButton {
                    text: "OK".into(),
                    style: nsh_core::DialogButtonStyle::Default,
                }],
                cancelable: false,
                sheet: false,
                input: None,
            };
            crate::system::show_dialog(&surface, ROOT_ID, &dialog);
            let modal_prop = link1_simple
                .GetPropertyValue(UIA_NamePropertyId)
                .unwrap_err();
            assert_eq!(modal_prop.code(), HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32));
            let modal_invoke = invoke.Invoke().unwrap_err();
            assert_eq!(
                modal_invoke.code(),
                HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32)
            );
            crate::system::clear(&surface);
            assert_eq!(
                read_prop(&kids[3], UIA_NamePropertyId),
                VarVal::Str("flight report".to_owned())
            );

            // Removing the link invalidates the cached TextSpan provider.
            let mut plain_attr = AttributedText::default();
            plain_attr.push("Read now", style);
            let plain_prepared = engine.prepare(&plain_attr);
            let plain_layout =
                engine.layout(&plain_prepared, Size::new(Points(600.0), Points(120.0)));
            crate::text::set(
                &body,
                &Arc::new(plain_attr),
                &plain_layout,
                crate::geom::rect(0.0, 0.0, 600.0, 40.0),
            );
            let stale = link1_simple
                .GetPropertyValue(UIA_NamePropertyId)
                .unwrap_err();
            assert_eq!(stale.code(), HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32));
        }

        crate::access::clear_focus(&surface, ROOT_ID);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    /// The accessibility focus is where it was put last: a client's
    /// `SetFocus` on what the keyboard cannot reach wins over the control that
    /// keeps the keyboard, until the keyboard focus moves or is asked for
    /// again.
    #[test]
    fn set_focus_reports_what_the_keyboard_cannot_reach_and_refuses_disabled_or_covered() {
        use std::sync::Arc;

        use nsh_core::{
            Accessibility, AccessibilityRole as Role, AttributedText, EventKind, EventMask,
            ModalAnimation, ModalConfig, MountItem, ResolvedTextStyle, TextEngine as _, TextLink,
            ViewProps,
        };
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_F9};

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        {
            let mut m = surface.mounter.borrow_mut();
            for (id, parent, kind, role, focusable) in [
                (10, ROOT_ID, ViewKind::Input, Role::None, None),
                (11, ROOT_ID, ViewKind::View, Role::Button, Some(true)),
                (12, ROOT_ID, ViewKind::View, Role::Header, None),
                (13, ROOT_ID, ViewKind::Text, Role::None, None),
                (14, 11, ViewKind::View, Role::Button, None),
            ] {
                let props = ViewProps {
                    focusable,
                    accessibility: Accessibility {
                        role,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                for item in [
                    MountItem::Create { id, kind },
                    MountItem::Insert {
                        parent,
                        child: id,
                        before: None,
                    },
                    MountItem::ViewProps {
                        id,
                        props: Box::new(props),
                    },
                ] {
                    m.apply(&surface, &item);
                }
            }
        }
        let [input, button, heading, text] = [10, 11, 12, 13].map(|id| surface.view(id).unwrap());
        for (i, view) in [&input, &button, &heading, &text].into_iter().enumerate() {
            view.state_mut().frame = crate::geom::rect(0.0, 40.0 * i as f32, 300.0, 32.0);
        }
        crate::text_input::create(&surface, &input);
        crate::text_input::config(&surface, &input, &nsh_core::InputConfig::default());

        let mut events = EventMask::default();
        events.set(EventKind::Press, true);
        let mut content = AttributedText::default();
        content.push("See ", ResolvedTextStyle::default());
        let start = content.len_utf16();
        content.push("the guide", ResolvedTextStyle::default());
        content.links.push(TextLink {
            start,
            end: content.len_utf16(),
            node: 101,
            events,
            focus_stop: true,
        });
        let engine = crate::text::DWriteTextEngine::default();
        let layout = engine.layout(
            &engine.prepare(&content),
            nsh_core::Size::new(nsh_core::Points(300.0), nsh_core::Points(32.0)),
        );
        crate::text::set(
            &text,
            &Arc::new(content),
            &layout,
            crate::geom::rect(0.0, 0.0, 300.0, 32.0),
        );

        let root: IRawElementProviderFragmentRoot = Root {
            key: surface.key(),
            window: ROOT_ID,
        }
        .into();
        let link = walk_children(&element(surface.key(), &text))
            .into_iter()
            .find(|c| {
                read_prop(c, UIA_ControlTypePropertyId) == VarVal::I32(UIA_HyperlinkControlTypeId.0)
            })
            .expect("the link");
        let [input_at, button_at, heading_at] =
            [&input, &button, &heading].map(|v| element(surface.key(), v));
        // SAFETY: COM calls on live providers of this thread.
        let focused = || unsafe { root.GetFocus() }.ok().map(|f| read_runtime_id(&f));
        let is = |at: &IRawElementProviderFragment| Some(read_runtime_id(at));
        // SAFETY: as above.
        let set_focus = |at: &IRawElementProviderFragment| unsafe { at.SetFocus() };
        let changes = || {
            super::super::collect_active_descendant_focus_changes(&surface)
                .iter()
                .map(NshView::id)
                .collect::<Vec<_>>()
        };

        let press = |vk: u16| {
            crate::input::key(
                &surface,
                crate::input::KeyEvent {
                    vk,
                    down: true,
                    repeat: false,
                    modifiers: Default::default(),
                    scan: 0,
                    extended: false,
                    sys: false,
                    translated: false,
                    time: None,
                },
            )
        };

        for (stop, stop_at) in [(&input, &input_at), (&button, &button_at)] {
            for target in [&link, &heading_at] {
                set_focus(stop_at).unwrap();
                assert_eq!(focused(), is(stop_at));

                // 1-3. The focus event and `GetFocus` name the same element,
                // and the next commit keeps it. The keyboard stays put.
                set_focus(target).unwrap();
                assert_eq!(focused(), is(target));
                assert_eq!(changes(), Vec::<NodeId>::new());
                assert_eq!(focused(), is(target));
                assert_eq!(
                    super::super::keyboard_focus_owner_in(&surface, ROOT_ID).as_ref(),
                    Some(stop)
                );
                assert_eq!(
                    read_prop(stop_at, UIA_HasKeyboardFocusPropertyId),
                    VarVal::Bool(true)
                );

                // A press or `focus()` on the control that has the keyboard
                // brings the accessibility focus back to it.
                if stop.kind() == ViewKind::Input {
                    crate::text_input::focus(stop);
                } else {
                    assert!(crate::keyboard::focus_control(&surface, stop));
                }
                assert_eq!(focused(), is(stop_at));
            }
        }

        // The keyboard focus moving, as Tab moves it, takes it too.
        for (target, next, next_at) in [
            (&link, &input, &input_at),
            (&heading_at, &button, &button_at),
        ] {
            set_focus(target).unwrap();
            assert_eq!(focused(), is(target));
            if next.kind() == ViewKind::Input {
                crate::text_input::focus(next);
            } else {
                assert!(crate::keyboard::focus_control(&surface, next));
            }
            assert_eq!(focused(), is(next_at));
        }

        // What the control names as active does not take a client's focus: a
        // list names another node, or none, as it scrolls too.
        crate::text_input::focus(&input);
        // Without a client on the machine, a focus change is not on record yet.
        let settle = || {
            if !super::super::clients_listening() {
                changes();
            }
        };
        for (target, option) in [(&link, &heading), (&heading_at, &text), (&link, &heading)] {
            set_focus(target).unwrap();
            settle();
            for named in [None, Some(option.id()), None, Some(option.id())] {
                input.state_mut().props.accessibility.active_descendant = named;
                assert_eq!(changes(), Vec::<NodeId>::new());
                assert_eq!(focused(), is(target));
            }

            // A key the control gets does, whichever node is named by then;
            // holding a modifier does not (it silences a screen reader).
            press(VK_CONTROL.0);
            assert_eq!(focused(), is(target));
            press(VK_F9.0);
            assert_eq!(focused(), is(&element(surface.key(), option)));
            settle();
            assert_eq!(changes(), Vec::<NodeId>::new());

            // From then on clients hear of the option the arrow keys reach.
            input.state_mut().props.accessibility.active_descendant = Some(button.id());
            assert_eq!(changes(), vec![button.id()]);
            assert_eq!(focused(), is(&button_at));
        }
        input.state_mut().props.accessibility.active_descendant = None;
        assert!(crate::keyboard::focus_control(&surface, &button));

        // The app's focus wins outside the control with the keyboard, until a
        // key; a row it marks inside leaves the focus on the control.
        use crate::access::{FocusedBy, focus};
        let row = surface.view(14).unwrap();
        focus(&surface, &heading, FocusedBy::App);
        assert_eq!(focused(), is(&heading_at));
        press(VK_F9.0);
        assert_eq!(focused(), is(&button_at));
        focus(&surface, &row, FocusedBy::App);
        assert_eq!(focused(), is(&button_at));
        press(VK_F9.0);
        assert_eq!(focused(), is(&button_at));
        for target in [&link, &heading_at, &element(surface.key(), &row)] {
            set_focus(target).unwrap();
            assert_eq!(focused(), is(target));
            press(VK_F9.0);
            assert_eq!(focused(), is(&button_at));
        }

        // 4. A disabled element refuses the focus.
        for (view, at) in [(&text, &link), (&heading, &heading_at), (&input, &input_at)] {
            view.state_mut().props.accessibility.state.disabled = true;
            assert_eq!(
                set_focus(at).unwrap_err().code(),
                HRESULT(UIA_E_ELEMENTNOTENABLED as i32)
            );
            assert_eq!(focused(), is(&button_at));
            view.state_mut().props.accessibility.state.disabled = false;
        }

        // 4. So does one a modal covers, and one that had the focus as the
        // modal opened gives it up.
        set_focus(&link).unwrap();
        let modal = NshView::new(20, ViewKind::Modal);
        modal.state_mut().frame = crate::geom::rect(0.0, 0.0, 300.0, 200.0);
        crate::navigation::modal_config(
            &surface,
            &modal,
            &ModalConfig {
                animation: ModalAnimation::None,
                ..Default::default()
            },
        );
        crate::navigation::present(&surface, &modal);
        assert_ne!(focused(), is(&link));
        for at in [&link, &heading_at, &input_at, &button_at] {
            assert_eq!(
                set_focus(at).unwrap_err().code(),
                HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32)
            );
            assert_ne!(focused(), is(at));
        }
        let covered: IInvokeProvider = button_at.cast().unwrap();
        // SAFETY: a COM call on a live provider of this thread.
        assert_eq!(
            unsafe { covered.Invoke() }.unwrap_err().code(),
            HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32)
        );
        crate::navigation::dismiss(&surface, &modal);
        set_focus(&link).unwrap();
        assert_eq!(focused(), is(&link));

        // 4. So does one a drawn alert or action sheet covers; the dialog's
        // own buttons take the focus and answer it.
        for sheet in [false, true] {
            crate::system::show_dialog(
                &surface,
                ROOT_ID,
                &nsh_core::AlertDialogRequest {
                    id: 7,
                    title: Some("Delete draft?".into()),
                    message: None,
                    buttons: ["Cancel", "Delete"]
                        .map(|text| nsh_core::DialogButton {
                            text: text.into(),
                            style: nsh_core::DialogButtonStyle::Default,
                        })
                        .into(),
                    cancelable: true,
                    sheet,
                    input: None,
                },
            );
            for at in [&link, &heading_at, &input_at, &button_at] {
                assert_eq!(
                    set_focus(at).unwrap_err().code(),
                    HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32)
                );
                assert_ne!(focused(), is(at));
            }
            for at in [&link, &button_at] {
                let covered: IInvokeProvider = at.cast().unwrap();
                // SAFETY: a COM call on a live provider of this thread.
                assert_eq!(
                    unsafe { covered.Invoke() }.unwrap_err().code(),
                    HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32)
                );
            }
            let dialog = &walk_children(&root.cast().unwrap())[0];
            let delete = walk_children(dialog)
                .into_iter()
                .find(|c| read_prop(c, UIA_NamePropertyId) == VarVal::Str("Delete".to_owned()))
                .expect("the dialog's button");
            set_focus(&delete).unwrap();
            assert_eq!(focused(), is(&delete));
            let answer: IInvokeProvider = delete.cast().unwrap();
            // SAFETY: as above.
            unsafe { answer.Invoke() }.unwrap();
            set_focus(&heading_at).unwrap();
            assert_eq!(focused(), is(&heading_at));
            set_focus(&link).unwrap();
        }

        crate::system::clear(&surface);
        crate::access::clear_focus(&surface, ROOT_ID);
        crate::text_input::destroyed(&surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    /// A tree that keeps the keyboard marks its current row with
    /// `AccessibilityFocus`. Giving the tree the focus it already has keeps
    /// the mark, whose row the tree then stands for; an element outside the
    /// tree, or a mark that shows no more, still gives way to the tree.
    #[test]
    fn focusing_the_control_that_has_the_keyboard_keeps_the_row_the_app_marked_in_it() {
        use nsh_core::{Accessibility, AccessibilityRole as Role, MountItem, ViewProps};

        use crate::access::{FocusedBy, focus};

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        {
            let mut m = surface.mounter.borrow_mut();
            for (id, parent, role, focusable) in [
                (10, ROOT_ID, Role::List, Some(true)),
                (11, 10, Role::Button, Some(false)),
                (12, ROOT_ID, Role::Header, None),
            ] {
                let props = ViewProps {
                    focusable,
                    accessibility: Accessibility {
                        role,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                for item in [
                    MountItem::Create {
                        id,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent,
                        child: id,
                        before: None,
                    },
                    MountItem::ViewProps {
                        id,
                        props: Box::new(props),
                    },
                ] {
                    m.apply(&surface, &item);
                }
            }
        }
        let [tree, row, heading] = [10, 11, 12].map(|id| surface.view(id).unwrap());
        for (i, view) in [&tree, &row, &heading].into_iter().enumerate() {
            view.state_mut().frame = crate::geom::rect(0.0, 40.0 * i as f32, 300.0, 32.0);
        }
        let focused = || match super::super::focused_item_in(&surface, ROOT_ID) {
            Some(super::super::FocusedItem::View(v)) => Some(v.id()),
            _ => None,
        };
        let focus_tree = || assert!(crate::keyboard::focus_control(&surface, &tree));

        focus_tree();
        focus(&surface, &row, FocusedBy::App);
        assert_eq!(focused(), Some(tree.id()));
        // Announcing the tree again would record it here (or nothing, without
        // a client on the machine).
        super::super::record_reported_focus(&surface, ROOT_ID, row.id());
        focus_tree();
        assert_eq!(
            super::super::REPORTED_FOCUS.with_borrow(|r| r.get(&(surface.key(), ROOT_ID)).copied()),
            Some(row.id())
        );
        assert_eq!(focused(), Some(tree.id()));
        // The tree hid the mark behind itself; without the keyboard it shows.
        crate::keyboard::blur(&surface, &tree);
        assert_eq!(focused(), Some(row.id()));

        // What a client focused, in the tree or outside it, gives way.
        for (view, by) in [
            (&row, FocusedBy::Client),
            (&heading, FocusedBy::Client),
            (&heading, FocusedBy::App),
        ] {
            focus_tree();
            focus(&surface, view, by);
            assert_eq!(focused(), Some(view.id()));
            focus_tree();
            assert_eq!(focused(), Some(tree.id()));
            crate::keyboard::blur(&surface, &tree);
            assert_eq!(focused(), None);
        }

        // So does an element hidden meanwhile, which must not take the focus
        // from the tree when it shows again.
        focus_tree();
        focus(&surface, &heading, FocusedBy::Client);
        heading.state_mut().style.hidden = true;
        focus_tree();
        heading.state_mut().style.hidden = false;
        assert_eq!(focused(), Some(tree.id()));

        crate::access::clear_focus(&surface, ROOT_ID);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn initial_environment_enables_reads_active_descendants_across_updates() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        assert!(surface.environment.get().reads_active_descendants);
        crate::system::host_environment_changed(surface);
        assert!(surface.environment.get().reads_active_descendants);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn input_combobox_active_descendant_redirects_uia_focus_and_keeps_editor_focus() {
        use nsh_core::{Accessibility, AccessibilityRole as Role, MountItem, ViewProps};

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        {
            let mut m = surface.mounter.borrow_mut();
            let mount_item = |m: &mut crate::mount::Mounter,
                              id: NodeId,
                              kind: ViewKind,
                              test_id: &str,
                              role: Role,
                              focusable: Option<bool>| {
                let props = ViewProps {
                    test_id: Some(test_id.into()),
                    focusable,
                    accessibility: Accessibility {
                        role,
                        label: Some(test_id.into()),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                for item in [
                    MountItem::Create { id, kind },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: id,
                        before: None,
                    },
                    MountItem::ViewProps {
                        id,
                        props: Box::new(props),
                    },
                ] {
                    m.apply(surface, &item);
                }
            };
            mount_item(&mut m, 10, ViewKind::Input, "combo", Role::Combobox, None);
            mount_item(
                &mut m,
                11,
                ViewKind::View,
                "opt1",
                Role::Option,
                Some(false),
            );
            mount_item(
                &mut m,
                12,
                ViewKind::View,
                "opt2",
                Role::Option,
                Some(false),
            );
        }

        let input = surface.view(10).unwrap();
        let opt1 = surface.view(11).unwrap();
        let opt2 = surface.view(12).unwrap();
        crate::text_input::create(surface, &input);
        crate::text_input::config(surface, &input, &nsh_core::InputConfig::default());
        crate::text_input::focus(&input);

        let root: IRawElementProviderFragmentRoot = Root {
            key: surface.key(),
            window: ROOT_ID,
        }
        .into();
        let bool_prop = |view: &NshView, prop: UIA_PROPERTY_ID| -> bool {
            let frag: IRawElementProviderFragment = Element {
                key: surface.key(),
                id: view.id(),
            }
            .into();
            read_prop(&frag, prop) == VarVal::Bool(true)
        };

        // SAFETY: GetFocus on live test root provider.
        unsafe {
            assert_eq!(
                read_prop(&root.GetFocus().unwrap(), UIA_AutomationIdPropertyId),
                VarVal::Str("combo".to_owned())
            );
        }
        assert!(bool_prop(&input, UIA_HasKeyboardFocusPropertyId));
        assert!(bool_prop(&input, UIA_IsKeyboardFocusablePropertyId));
        assert!(!bool_prop(&opt1, UIA_HasKeyboardFocusPropertyId));
        assert!(!bool_prop(&opt1, UIA_IsKeyboardFocusablePropertyId));

        input.state_mut().props.accessibility.active_descendant = Some(11);
        assert_eq!(
            crate::text_input::focused_in(surface, ROOT_ID),
            Some(input.clone())
        );
        // SAFETY: GetFocus on live test root provider.
        unsafe {
            assert_eq!(
                read_prop(&root.GetFocus().unwrap(), UIA_AutomationIdPropertyId),
                VarVal::Str("opt1".to_owned())
            );
        }
        assert!(!bool_prop(&input, UIA_HasKeyboardFocusPropertyId));
        assert!(bool_prop(&input, UIA_IsKeyboardFocusablePropertyId));
        assert!(bool_prop(&opt1, UIA_HasKeyboardFocusPropertyId));
        assert!(bool_prop(&opt1, UIA_IsKeyboardFocusablePropertyId));
        assert!(!bool_prop(&opt2, UIA_HasKeyboardFocusPropertyId));
        assert!(!bool_prop(&opt2, UIA_IsKeyboardFocusablePropertyId));

        input.state_mut().props.accessibility.active_descendant = Some(12);
        // SAFETY: GetFocus on live test root provider.
        unsafe {
            assert_eq!(
                read_prop(&root.GetFocus().unwrap(), UIA_AutomationIdPropertyId),
                VarVal::Str("opt2".to_owned())
            );
        }
        assert!(!bool_prop(&opt1, UIA_HasKeyboardFocusPropertyId));
        assert!(!bool_prop(&opt1, UIA_IsKeyboardFocusablePropertyId));
        assert!(bool_prop(&opt2, UIA_HasKeyboardFocusPropertyId));
        assert!(bool_prop(&opt2, UIA_IsKeyboardFocusablePropertyId));

        input.state_mut().props.accessibility.active_descendant = None;
        // SAFETY: GetFocus on live test root provider.
        unsafe {
            assert_eq!(
                read_prop(&root.GetFocus().unwrap(), UIA_AutomationIdPropertyId),
                VarVal::Str("combo".to_owned())
            );
        }
        assert!(bool_prop(&input, UIA_HasKeyboardFocusPropertyId));
        assert!(!bool_prop(&opt2, UIA_HasKeyboardFocusPropertyId));

        crate::access::clear_focus(surface, ROOT_ID);
        crate::text_input::destroyed(surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn popup_active_descendant_reports_focus_on_host_and_popup_roots_and_blocks_under_dialog() {
        use nsh_core::{
            Accessibility, AccessibilityRole as Role, AlertDialogRequest, Bounds, DialogButton,
            DialogButtonStyle, MountItem, Point, Size, ViewProps,
        };
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow};

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        // SAFETY: shows the host window without stealing focus so `popup::sync` opens popups.
        unsafe {
            let _ = ShowWindow(app.hwnd(), SW_SHOWNOACTIVATE);
        }
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        env.window = Size::new(Points(640.0), Points(400.0));
        surface.environment.set(env);
        surface.root.state_mut().frame = Bounds::new(
            Point::new(Points(0.0), Points(0.0)),
            Size::new(Points(640.0), Points(400.0)),
        );

        {
            let mut m = surface.mounter.borrow_mut();
            let trigger_props = ViewProps {
                test_id: Some("trigger".into()),
                focusable: Some(true),
                accessibility: Accessibility {
                    role: Role::Combobox,
                    label: Some("Fruit".into()),
                    ..Default::default()
                },
                ..Default::default()
            };
            let opt_props = ViewProps {
                test_id: Some("popup-opt".into()),
                focusable: Some(false),
                accessibility: Accessibility {
                    role: Role::Option,
                    label: Some("Apple".into()),
                    ..Default::default()
                },
                ..Default::default()
            };
            for item in [
                MountItem::Create {
                    id: 20,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 20,
                    before: None,
                },
                MountItem::ViewProps {
                    id: 20,
                    props: Box::new(trigger_props),
                },
                MountItem::Create {
                    id: 42,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 42,
                    before: None,
                },
                MountItem::Create {
                    id: 43,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 42,
                    child: 43,
                    before: None,
                },
                MountItem::ViewProps {
                    id: 43,
                    props: Box::new(opt_props),
                },
            ] {
                m.apply(&surface, &item);
            }
        }

        let trigger = surface.view(20).unwrap();
        trigger.state_mut().frame = crate::geom::rect(0.0, 0.0, 120.0, 32.0);
        let overlay = surface.view(42).unwrap();
        overlay.state_mut().frame = crate::geom::rect(10.0, 10.0, 120.0, 48.0);
        overlay.state_mut().props.beyond_root = true;
        let opt = surface.view(43).unwrap();
        opt.state_mut().frame = crate::geom::rect(0.0, 0.0, 120.0, 48.0);
        crate::popup::sync(&surface);
        assert!(crate::keyboard::focus_control(&surface, &trigger));

        let host_root: IRawElementProviderFragmentRoot = Root {
            key: surface.key(),
            window: ROOT_ID,
        }
        .into();
        let popup_root: IRawElementProviderFragmentRoot = Root {
            key: surface.key(),
            window: 42,
        }
        .into();
        let opt_frag: IRawElementProviderFragment = Element {
            key: surface.key(),
            id: 43,
        }
        .into();

        trigger.state_mut().props.accessibility.active_descendant = Some(43);
        // SAFETY: COM calls on live test providers.
        unsafe {
            assert_eq!(
                read_prop(&host_root.GetFocus().unwrap(), UIA_AutomationIdPropertyId),
                VarVal::Str("popup-opt".to_owned())
            );
            assert_eq!(
                read_prop(&popup_root.GetFocus().unwrap(), UIA_AutomationIdPropertyId),
                VarVal::Str("popup-opt".to_owned())
            );
            let opt_root = opt_frag.FragmentRoot().unwrap();
            let opt_root_frag: IRawElementProviderFragment = opt_root.cast().unwrap();
            let first = opt_root_frag
                .Navigate(NavigateDirection_FirstChild)
                .unwrap();
            assert_eq!(
                read_prop(&first, UIA_AutomationIdPropertyId),
                VarVal::Str("popup-opt".to_owned())
            );
            assert_eq!(
                read_prop(&opt_frag, UIA_HasKeyboardFocusPropertyId),
                VarVal::Bool(true)
            );
            assert_eq!(
                read_prop(&opt_frag, UIA_IsKeyboardFocusablePropertyId),
                VarVal::Bool(true)
            );
        }

        trigger.state_mut().props.accessibility.active_descendant = None;
        // SAFETY: COM calls on live test providers.
        unsafe {
            assert_eq!(
                read_prop(&host_root.GetFocus().unwrap(), UIA_AutomationIdPropertyId),
                VarVal::Str("trigger".to_owned())
            );
            assert!(popup_root.GetFocus().is_err());
        }

        trigger.state_mut().props.accessibility.active_descendant = Some(43);
        let req = AlertDialogRequest {
            id: 11,
            title: Some("Modal".into()),
            message: None,
            buttons: vec![DialogButton {
                text: "OK".into(),
                style: DialogButtonStyle::Default,
            }],
            cancelable: false,
            sheet: false,
            input: None,
        };
        crate::system::show_dialog(&surface, ROOT_ID, &req);
        // SAFETY: COM calls on live test providers.
        unsafe {
            assert_eq!(
                read_prop(&host_root.GetFocus().unwrap(), UIA_NamePropertyId),
                VarVal::Str("OK".to_owned())
            );
            assert!(popup_root.GetFocus().is_err());
        }

        crate::system::clear(&surface);
        // Hide the host before clearing popups so activation returning to the
        // host cannot re-open the popup while it closes.
        // SAFETY: hides this test's own host window.
        unsafe {
            let _ = ShowWindow(app.hwnd(), SW_HIDE);
        }
        crate::popup::clear(&surface, app.hwnd());
        crate::access::clear_focus(&surface, ROOT_ID);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn active_descendant_ignores_hidden_self_detached_and_other_window_targets() {
        use nsh_core::{Accessibility, AccessibilityRole as Role, MountItem, ViewProps};

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let _ = crate::app_window::tests::open_test_window(surface, 7, None);
        {
            let mut m = surface.mounter.borrow_mut();
            let mount_in = |m: &mut crate::mount::Mounter,
                            parent: NodeId,
                            id: NodeId,
                            test_id: &str,
                            role: Role,
                            focusable: Option<bool>| {
                let props = ViewProps {
                    test_id: Some(test_id.into()),
                    focusable,
                    accessibility: Accessibility {
                        role,
                        label: Some(test_id.into()),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                for item in [
                    MountItem::Create {
                        id,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent,
                        child: id,
                        before: None,
                    },
                    MountItem::ViewProps {
                        id,
                        props: Box::new(props),
                    },
                ] {
                    m.apply(surface, &item);
                }
            };
            mount_in(&mut m, ROOT_ID, 10, "owner", Role::Combobox, Some(true));
            mount_in(&mut m, ROOT_ID, 11, "hidden", Role::Option, Some(false));
            mount_in(&mut m, 7, 70, "other-window", Role::Option, Some(false));
        }

        let owner = surface.view(10).unwrap();
        owner.state_mut().frame = crate::geom::rect(0.0, 0.0, 120.0, 32.0);
        surface.view(11).unwrap().state_mut().style.hidden = true;
        assert!(crate::keyboard::focus_control(surface, &owner));

        let root: IRawElementProviderFragmentRoot = Root {
            key: surface.key(),
            window: ROOT_ID,
        }
        .into();
        let owner_frag: IRawElementProviderFragment = Element {
            key: surface.key(),
            id: 10,
        }
        .into();

        for target in [10, 11, 999, 70] {
            owner.state_mut().props.accessibility.active_descendant = Some(target);
            // SAFETY: GetFocus on live test root provider.
            unsafe {
                assert_eq!(
                    read_prop(&root.GetFocus().unwrap(), UIA_AutomationIdPropertyId),
                    VarVal::Str("owner".to_owned()),
                    "target {target} must fall back to owner"
                );
            }
            assert_eq!(
                read_prop(&owner_frag, UIA_HasKeyboardFocusPropertyId),
                VarVal::Bool(true),
                "target {target} must keep focus on owner"
            );
            assert!(
                super::super::collect_active_descendant_focus_changes(surface).is_empty(),
                "target {target} must not emit a focus change"
            );
        }

        crate::access::clear_focus(surface, ROOT_ID);
        crate::app_window::close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    /// A client hears of the row the app marks in the tree with the keyboard,
    /// and of nothing after it: the end of that batch, or a later one, does not
    /// announce the whole tree over the row.
    #[test]
    fn a_row_the_app_marks_is_the_last_focus_a_client_hears_of() {
        use nsh_core::{Accessibility, AccessibilityRole as Role, MountItem, ViewProps};

        use crate::access::{FocusedBy, focus};

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        {
            let mut m = surface.mounter.borrow_mut();
            for (id, parent, role, focusable) in [
                (10, ROOT_ID, Role::Tree, Some(true)),
                (11, 10, Role::TreeItem, Some(false)),
                (12, 10, Role::TreeItem, Some(false)),
                (13, ROOT_ID, Role::Header, None),
            ] {
                let props = ViewProps {
                    focusable,
                    accessibility: Accessibility {
                        role,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                for item in [
                    MountItem::Create {
                        id,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent,
                        child: id,
                        before: None,
                    },
                    MountItem::ViewProps {
                        id,
                        props: Box::new(props),
                    },
                ] {
                    m.apply(&surface, &item);
                }
            }
        }
        let [tree, row, other, heading] = [10, 11, 12, 13].map(|id| surface.view(id).unwrap());
        for (i, view) in [&tree, &row, &other, &heading].into_iter().enumerate() {
            view.state_mut().frame = crate::geom::rect(0.0, 40.0 * i as f32, 300.0, 32.0);
        }
        // Ends a batch, then takes the focus event the message loop would raise.
        let heard = || {
            for view in super::super::collect_active_descendant_focus_changes(&surface) {
                super::focus_changed(&surface, &view);
            }
            match FOCUS_EVENT.take() {
                Some(FocusTarget::Element(_, id)) => Some(id),
                _ => None,
            }
        };
        let name = |id| tree.state_mut().props.accessibility.active_descendant = id;

        super::super::LISTENING.set(true);
        assert!(crate::keyboard::focus_control(&surface, &tree));
        assert_eq!(heard(), Some(tree.id()));
        for marked in [&row, &other, &row] {
            focus(&surface, marked, FocusedBy::App);
            assert_eq!(heard(), Some(marked.id()));
            assert_eq!(heard(), None);
        }

        // The tree's active descendant is still followed, before and after a
        // mark.
        name(Some(other.id()));
        assert_eq!(heard(), Some(other.id()));
        focus(&surface, &row, FocusedBy::App);
        assert_eq!(heard(), Some(row.id()));
        assert_eq!(heard(), None);
        name(Some(row.id()));
        assert_eq!(heard(), Some(row.id()));
        name(None);
        assert_eq!(heard(), Some(tree.id()));

        // An element outside the tree, and what a client focuses, are the focus
        // themselves.
        for (view, by) in [
            (&heading, FocusedBy::App),
            (&heading, FocusedBy::Client),
            (&row, FocusedBy::Client),
        ] {
            focus(&surface, view, by);
            assert_eq!(heard(), Some(view.id()));
            assert_eq!(heard(), None);
            assert!(crate::keyboard::focus_control(&surface, &tree));
            assert_eq!(heard(), Some(tree.id()));
        }

        super::super::LISTENING.set(false);
        crate::access::clear_focus(&surface, ROOT_ID);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn active_descendant_focus_changes_track_transitions_and_guards() {
        use nsh_core::{
            Accessibility, AccessibilityRole as Role, AlertDialogRequest, DialogButton,
            DialogButtonStyle, MountItem, ViewProps,
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        {
            let mut m = surface.mounter.borrow_mut();
            let mount_item = |m: &mut crate::mount::Mounter,
                              id: NodeId,
                              test_id: &str,
                              role: Role,
                              focusable: Option<bool>| {
                let props = ViewProps {
                    test_id: Some(test_id.into()),
                    focusable,
                    accessibility: Accessibility {
                        role,
                        label: Some(test_id.into()),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                for item in [
                    MountItem::Create {
                        id,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: id,
                        before: None,
                    },
                    MountItem::ViewProps {
                        id,
                        props: Box::new(props),
                    },
                ] {
                    m.apply(surface, &item);
                }
            };
            mount_item(&mut m, 10, "owner", Role::Combobox, Some(true));
            mount_item(&mut m, 11, "opt1", Role::Option, Some(false));
            mount_item(&mut m, 12, "opt2", Role::Option, Some(false));
        }

        let owner = surface.view(10).unwrap();
        owner.state_mut().frame = crate::geom::rect(0.0, 0.0, 120.0, 32.0);
        let opt2 = surface.view(12).unwrap();
        let changed = |surface: &Surface| -> Vec<NodeId> {
            super::super::collect_active_descendant_focus_changes(surface)
                .into_iter()
                .map(|v| v.id())
                .collect()
        };

        // Unfocused control changing active descendant emits nothing.
        owner.state_mut().props.accessibility.active_descendant = Some(11);
        assert!(changed(surface).is_empty());

        owner.state_mut().props.accessibility.active_descendant = None;
        assert!(crate::keyboard::focus_control(surface, &owner));
        assert!(changed(surface).is_empty());
        assert!(changed(surface).is_empty());

        owner.state_mut().props.accessibility.active_descendant = Some(11);
        assert_eq!(changed(surface), vec![11]);
        assert!(changed(surface).is_empty());

        owner.state_mut().props.accessibility.active_descendant = Some(12);
        assert_eq!(changed(surface), vec![12]);

        opt2.state_mut().style.hidden = true;
        assert_eq!(changed(surface), vec![10]);

        opt2.state_mut().style.hidden = false;
        assert_eq!(changed(surface), vec![12]);

        owner.state_mut().props.accessibility.active_descendant = None;
        assert_eq!(changed(surface), vec![10]);

        // Deferred activation suppresses active-descendant focus events until cleared.
        crate::keyboard::set_activation_deferred_for_test(surface, ROOT_ID, true);
        owner.state_mut().props.accessibility.active_descendant = Some(11);
        assert!(changed(surface).is_empty());
        crate::keyboard::set_activation_deferred_for_test(surface, ROOT_ID, false);
        assert_eq!(changed(surface), vec![11]);

        // Covering drawn dialog suppresses active-descendant focus events until dismissed.
        let req = AlertDialogRequest {
            id: 12,
            title: Some("Modal".into()),
            message: None,
            buttons: vec![DialogButton {
                text: "OK".into(),
                style: DialogButtonStyle::Default,
            }],
            cancelable: false,
            sheet: false,
            input: None,
        };
        crate::system::show_dialog(surface, ROOT_ID, &req);
        owner.state_mut().props.accessibility.active_descendant = Some(12);
        assert!(changed(surface).is_empty());
        crate::system::clear(surface);
        assert_eq!(changed(surface), vec![12]);

        crate::access::clear_focus(surface, ROOT_ID);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[nsh_core::prelude::component]
    fn ScrolledFixedDataTable() -> impl nsh_core::prelude::IntoElement {
        use nsh_base::{
            DataTable, DataTableApi, DataTableColumn, DataTableRows, data_table,
            data_table::ColumnFixed,
        };
        use nsh_core::prelude::*;

        let table = component_ref::<DataTable>();
        let col = |key: &str, title: &str, width: f32, fixed: ColumnFixed| {
            let mut c = DataTableColumn::default();
            c.key = key.to_owned().into();
            c.title = Some(title.to_owned().into());
            c.width = Some(px(width));
            c.fixed = fixed;
            c
        };
        let columns = vec![
            col("id", "ID", 60.0, ColumnFixed::Left),
            col("symbol", "Symbol", 80.0, ColumnFixed::Left),
            col("name", "Name", 100.0, ColumnFixed::None),
            col("market", "Market", 90.0, ColumnFixed::None),
            col("price", "Price", 90.0, ColumnFixed::None),
            col("chg", "Chg%", 90.0, ColumnFixed::None),
            col("volume", "Volume", 100.0, ColumnFixed::None),
            col("high", "High", 90.0, ColumnFixed::None),
            col("action", "Action", 70.0, ColumnFixed::Right),
        ];
        let count = 60usize;
        let col_vals = |prefix: &str| -> Vec<String> {
            (0..count).map(|i| format!("{prefix}{i:02}")).collect()
        };
        let rows = DataTableRows::new(count)
            .texts("id", col_vals("R"))
            .texts("symbol", col_vals("SYM"))
            .texts("name", col_vals("Name"))
            .texts("market", col_vals("Mkt"))
            .texts("price", col_vals("P"))
            .texts("chg", col_vals("Chg"))
            .texts("volume", col_vals("Vol"))
            .texts("high", col_vals("Hi"))
            .texts("action", col_vals("Act"));

        view()
            .flex_col()
            .w(px(460.0))
            .h(px(260.0))
            .child(
                data_table()
                    .component_ref(&table)
                    .test_id("stock-grid")
                    .w(px(460.0))
                    .h(px(220.0))
                    .row_height(px(30.0))
                    .header_height(px(30.0))
                    .row_header(true)
                    .columns(columns)
                    .data(rows),
            )
            .child(
                view()
                    .test_id("scroll-grid")
                    .label("Scroll")
                    .h(px(24.0))
                    .on_press(move || {
                        if let Some(api) = table.api::<DataTableApi>() {
                            api.scroll_to_offset(point(px(210.0), px(720.0)), Some(false));
                        }
                    }),
            )
    }

    #[test]
    fn data_table_with_fixed_columns_and_scrolling_exposes_screen_ordered_grid_and_headers() {
        use nsh_core::{Bounds, Point, Size};
        use windows::Win32::System::Ole::{SafeArrayGetElement, SafeArrayGetUBound};

        fn find_by_test_id(view: &NshView, id: &str) -> Option<NshView> {
            if view
                .try_state()
                .is_some_and(|s| s.props.test_id.as_deref() == Some(id))
            {
                return Some(view.clone());
            }
            for child in view.child_views() {
                if let Some(found) = find_by_test_id(&child, id) {
                    return Some(found);
                }
            }
            None
        }

        fn read_name(p: &IRawElementProviderSimple) -> String {
            // SAFETY: GetPropertyValue on a live provider.
            let v = Var(unsafe { p.GetPropertyValue(UIA_NamePropertyId).unwrap() });
            match read_var(&v) {
                VarVal::Str(s) => s,
                VarVal::Empty => String::new(),
                other => panic!("expected Name string or empty, got {other:?}"),
            }
        }

        fn read_names(arr: *mut SAFEARRAY) -> Vec<String> {
            assert!(!arr.is_null());
            // SAFETY: arr is an owned 1D VT_UNKNOWN SAFEARRAY returned by a provider method.
            unsafe {
                let ub = SafeArrayGetUBound(arr, 1).unwrap();
                let mut out = Vec::with_capacity((ub + 1).max(0) as usize);
                for i in 0..=ub {
                    let mut item: Option<IUnknown> = None;
                    SafeArrayGetElement(arr, &i, (&raw mut item).cast()).unwrap();
                    let p: IRawElementProviderSimple = item.unwrap().cast().unwrap();
                    out.push(read_name(&p));
                }
                let _ = SafeArrayDestroy(arr);
                out
            }
        }

        fn read_runtime_id(frag: &IRawElementProviderFragment) -> Vec<i32> {
            // SAFETY: GetRuntimeId returns an owned 1D VT_I4 SAFEARRAY.
            unsafe {
                let arr = frag.GetRuntimeId().unwrap();
                assert!(!arr.is_null());
                let ub = SafeArrayGetUBound(arr, 1).unwrap();
                let mut out = Vec::with_capacity((ub + 1).max(0) as usize);
                for i in 0..=ub {
                    let mut v = 0i32;
                    SafeArrayGetElement(arr, &i, (&raw mut v).cast()).unwrap();
                    out.push(v);
                }
                let _ = SafeArrayDestroy(arr);
                out
            }
        }

        fn cell_text(p: &IRawElementProviderSimple) -> String {
            let own = read_name(p);
            if !own.is_empty() {
                return own;
            }
            let frag: IRawElementProviderFragment = p.cast().unwrap();
            walk_children(&frag)
                .into_iter()
                .map(|c| match read_prop(&c, UIA_NamePropertyId) {
                    VarVal::Str(s) => s,
                    _ => String::new(),
                })
                .collect()
        }

        fn expected_value(header: &str, row_id: usize) -> String {
            let prefix = match header {
                "ID" => "R",
                "Symbol" => "SYM",
                "Name" => "Name",
                "Market" => "Mkt",
                "Price" => "P",
                "Chg%" => "Chg",
                "Volume" => "Vol",
                "High" => "Hi",
                "Action" => "Act",
                other => panic!("unexpected column header {other:?}"),
            };
            format!("{prefix}{row_id:02}")
        }

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        env.window = Size::new(Points(460.0), Points(260.0));
        surface.environment.set(env);
        surface.root.state_mut().frame = Bounds::new(
            Point::new(Points(0.0), Points(0.0)),
            Size::new(Points(460.0), Points(260.0)),
        );
        surface.start(nsh_engine::EngineConfig {
            viewport: Size::new(Points(460.0), Points(260.0)),
            ..nsh_engine::EngineConfig::new(nsh_core::element::Root::new::<ScrolledFixedDataTable>(
                || (),
            ))
        });

        let drain = || {
            let (tx, rx) = crossbeam_channel::bounded(1);
            surface.control(|c| c.flush(move |_| tx.send(()).unwrap()));
            rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            surface.drain();
        };
        for _ in 0..3 {
            drain();
        }

        let grid_view = find_by_test_id(&surface.root, "stock-grid").expect("DataTable view");
        let scroll_btn = find_by_test_id(&surface.root, "scroll-grid").expect("scroll button");

        let verify_grid = |grid_view: &NshView| -> (Vec<String>, Vec<usize>) {
            let grid_simple: IRawElementProviderSimple = Element {
                key: surface.key(),
                id: grid_view.id(),
            }
            .into();
            let grid_frag: IRawElementProviderFragment = grid_simple.cast().unwrap();
            let grid_rid = read_runtime_id(&grid_frag);

            // SAFETY: COM pattern calls on live providers.
            unsafe {
                let grid: IGridProvider = grid_simple
                    .GetPatternProvider(UIA_GridPatternId)
                    .unwrap()
                    .cast()
                    .unwrap();
                let table: ITableProvider = grid_simple
                    .GetPatternProvider(UIA_TablePatternId)
                    .unwrap()
                    .cast()
                    .unwrap();

                let row_count = grid.RowCount().unwrap();
                let col_count = grid.ColumnCount().unwrap();
                assert!(
                    row_count > 2 && row_count < 61,
                    "expected virtualized mounted row count (not doubled per region), got {row_count}"
                );
                assert!(col_count >= 4, "expected >= 4 columns, got {col_count}");

                let headers = read_names(table.GetColumnHeaders().unwrap());
                assert_eq!(headers.len(), col_count as usize);
                assert_eq!(headers.first().map(String::as_str), Some("ID"));
                assert_eq!(headers.get(1).map(String::as_str), Some("Symbol"));
                assert_eq!(headers.last().map(String::as_str), Some("Action"));

                let unique: std::collections::HashSet<&str> =
                    headers.iter().map(String::as_str).collect();
                assert_eq!(
                    unique.len(),
                    headers.len(),
                    "duplicate headers: {headers:?}"
                );

                for c in 0..col_count {
                    let item = grid.GetItem(0, c).unwrap();
                    assert_eq!(read_name(&item), headers[c as usize]);
                }

                let mut row_ids = Vec::with_capacity((row_count - 1) as usize);
                for r in 1..row_count {
                    let first = grid.GetItem(r, 0).unwrap();
                    let first_text = cell_text(&first);
                    let row_id: usize = first_text
                        .strip_prefix('R')
                        .unwrap_or_else(|| panic!("unexpected ID cell {first_text:?} at row {r}"))
                        .parse()
                        .unwrap();
                    if let Some(&prev) = row_ids.last() {
                        assert_eq!(
                            row_id,
                            prev + 1,
                            "body rows out of screen order at UIA row {r}: {prev} -> {row_id}"
                        );
                    }
                    row_ids.push(row_id);

                    for c in 0..col_count {
                        let item = grid.GetItem(r, c).unwrap();
                        let grid_item: IGridItemProvider = item.cast().unwrap();
                        let table_item: ITableItemProvider = item.cast().unwrap();
                        assert_eq!(grid_item.Row().unwrap(), r);
                        assert_eq!(grid_item.Column().unwrap(), c);
                        let containing: IRawElementProviderFragment =
                            grid_item.ContainingGrid().unwrap().cast().unwrap();
                        assert_eq!(read_runtime_id(&containing), grid_rid);

                        let col_headers = read_names(table_item.GetColumnHeaderItems().unwrap());
                        assert_eq!(
                            col_headers,
                            vec![headers[c as usize].clone()],
                            "wrong header for cell ({r}, {c})"
                        );
                        assert_eq!(
                            cell_text(&item),
                            expected_value(&headers[c as usize], row_id),
                            "cell value mismatch for header {:?} at UIA ({r}, {c})",
                            headers[c as usize]
                        );
                    }
                }
                (headers, row_ids)
            }
        };

        let (headers_before, rows_before) = verify_grid(&grid_view);
        assert_eq!(rows_before[0], 0);
        assert!(
            headers_before.iter().any(|h| h == "Name"),
            "expected Name column before scroll: {headers_before:?}"
        );

        let btn_simple: IRawElementProviderSimple = Element {
            key: surface.key(),
            id: scroll_btn.id(),
        }
        .into();
        // SAFETY: Invoke on live test button provider.
        unsafe {
            let invoke: IInvokeProvider = btn_simple
                .GetPatternProvider(UIA_InvokePatternId)
                .unwrap()
                .cast()
                .unwrap();
            invoke.Invoke().unwrap();
        }
        for _ in 0..3 {
            drain();
        }

        let (headers_after, rows_after) = verify_grid(&grid_view);
        assert!(
            rows_after[0] >= 10,
            "expected vertical scroll and slot recycling, got first row {}",
            rows_after[0]
        );
        assert!(
            headers_after.iter().any(|h| h == "Volume" || h == "High"),
            "expected horizontal scroll to reveal Volume/High, got {headers_after:?}"
        );

        app.stop();
        // SAFETY: the window belongs to this test thread.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
        }
    }
}
