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

use std::{cell::RefCell, mem::ManuallyDrop, rc::Rc};

use nsh_core::{AccessibilityCurrent, Checked, Command, NodeId, Points, ROOT_ID, ViewKind};
use rustc_hash::FxHashMap;
use windows::{
    Win32::{
        Foundation::{
            E_OUTOFMEMORY, HWND, LPARAM, LRESULT, POINT, VARIANT_FALSE, VARIANT_TRUE, WPARAM,
        },
        Graphics::Gdi::{ClientToScreen, ScreenToClient},
        System::{
            Com::SAFEARRAY,
            Ole::{SafeArrayCreateVector, SafeArrayPutElement},
            Variant::{
                VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_I4, VT_R8, VT_UNKNOWN, VariantClear,
            },
        },
        UI::{
            Accessibility::*,
            WindowsAndMessaging::{KillTimer, SetTimer, USER_TIMER_MINIMUM},
        },
    },
    core::{
        BOOL, BSTR, Error, HRESULT, IUnknown, IUnknownImpl, Interface, PCWSTR, Result, implement,
    },
};

use super::{Control, Exposed, Part, is_selected, part, toggled_as};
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

fn target(key: u64, id: NodeId) -> Result<Target> {
    let surface = surface_of(key)?;
    let view = surface
        .mounter
        .try_borrow()
        .ok()
        .and_then(|m| m.views.get(id))
        .ok_or_else(not_available)?;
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

/// Drops cached sibling lists (e.g. after a mount batch or structural change).
pub(super) fn clear_sibling_cache() {
    SIBLING_CACHE.with(|c| c.borrow_mut().entries.clear());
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
        return match control_of(&popup.view) {
            Some(_) => vec![popup.view],
            None => super::element_children(&popup.view, true),
        };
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

/// Whether `view` is left out of its tree by a modal open over it.
fn behind_modal(surface: &Surface, tree: NodeId, view: &NshView) -> bool {
    crate::navigation::modal_of(surface, tree).is_some_and(|m| !is_within(&m, view))
}

fn is_within(ancestor: &NshView, view: &NshView) -> bool {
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

/// The view's bounds in root points, and whether any of it shows (inside
/// the window and the views that clip it).
fn placement(view: &NshView) -> Option<(Area, bool)> {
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
    Some((bounds, shown.2 > 0.0 && shown.3 > 0.0 && s.opacity() > 0.0))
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

/// Views came or went: the tree under the root is read again.
pub(super) fn structure_changed(surface: &Rc<Surface>) {
    clear_sibling_cache();
    let mut windows = vec![ROOT_ID];
    windows.extend(crate::app_window::ids(surface));
    for window in windows {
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
    if old.help != new.help {
        property_changed(
            &p,
            UIA_HelpTextPropertyId,
            Var::opt_str(old.help.as_deref()),
            Var::opt_str(new.help.as_deref()),
        );
    }
    if old.description != new.description {
        property_changed(
            &p,
            UIA_FullDescriptionPropertyId,
            Var::opt_str(old.description.as_deref()),
            Var::opt_str(new.description.as_deref()),
        );
    }
    if old.enabled != new.enabled {
        property_changed(
            &p,
            UIA_IsEnabledPropertyId,
            Var::bool(old.enabled),
            Var::bool(new.enabled),
        );
    }
    if old.checked != new.checked {
        property_changed(
            &p,
            UIA_ToggleToggleStatePropertyId,
            Var::i32(toggle_state(old.checked).0),
            Var::i32(toggle_state(new.checked).0),
        );
    }
    if old.expanded != new.expanded {
        property_changed(
            &p,
            UIA_ExpandCollapseExpandCollapseStatePropertyId,
            Var::i32(expand_state(old.expanded).0),
            Var::i32(expand_state(new.expanded).0),
        );
    }
    if old.selected != new.selected {
        property_changed(
            &p,
            UIA_SelectionItemIsSelectedPropertyId,
            Var::bool(old.selected),
            Var::bool(new.selected),
        );
        if new.selected {
            // SAFETY: plain call.
            let _ =
                unsafe { UiaRaiseAutomationEvent(&p, UIA_SelectionItem_ElementSelectedEventId) };
        }
    }
    if old.busy != new.busy {
        property_changed(
            &p,
            UIA_ItemStatusPropertyId,
            Var::str(if old.busy { "busy" } else { "" }),
            Var::str(if new.busy { "busy" } else { "" }),
        );
    }
    if old.invalid != new.invalid {
        property_changed(
            &p,
            UIA_IsDataValidForFormPropertyId,
            Var::bool(!old.invalid),
            Var::bool(!new.invalid),
        );
    }
    if old.now != new.now
        && let Some(now) = new.now
    {
        property_changed(
            &p,
            UIA_RangeValueValuePropertyId,
            old.now.map_or_else(Var::empty, |v| Var::f64(v as f64)),
            Var::f64(now as f64),
        );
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

/// ARIA's `aria-current` and `aria-invalid` as browsers expose them
/// (`AriaProperties`: `name=value` pairs split by `;`); `None` without
/// either.
fn aria_properties(s: &nsh_core::AccessibilityState) -> Option<String> {
    let current = s.current.map(|current| match current {
        AccessibilityCurrent::True => "current=true",
        AccessibilityCurrent::Page => "current=page",
        AccessibilityCurrent::Step => "current=step",
        AccessibilityCurrent::Location => "current=location",
        AccessibilityCurrent::Date => "current=date",
        AccessibilityCurrent::Time => "current=time",
    });
    let parts: Vec<&str> = current
        .into_iter()
        .chain(s.invalid.then_some("invalid=true"))
        .collect();
    (!parts.is_empty()).then(|| parts.join(";"))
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

thread_local! {
    /// The element whose focus event waits for the next turn of the
    /// message loop, by surface key.
    static FOCUS_EVENT: std::cell::Cell<Option<(u64, NodeId)>> = const { std::cell::Cell::new(None) };
}

/// The focus moved to `view`. Raised on the next turn of the message loop:
/// UI Automation drops a focus event raised while the change that moved it
/// is still being applied (a menu opening or closing, a dialog presented),
/// and only the last element of a run of moves (the button that opens a
/// dialog, then the dialog's field) is read.
pub(super) fn focus_changed(surface: &Rc<Surface>, view: &NshView) {
    let pending = FOCUS_EVENT
        .replace(Some((surface.key(), view.id())))
        .is_some();
    if !pending {
        // SAFETY: a thread timer with a plain callback; failing, the event
        // is raised at once.
        let timer = unsafe { SetTimer(None, 0, USER_TIMER_MINIMUM, Some(raise_focus_changed)) };
        if timer == 0 {
            FOCUS_EVENT.set(None);
            raise_focus(surface.key(), view.id());
        }
    }
}

unsafe extern "system" fn raise_focus_changed(_: HWND, _: u32, id: usize, _: u32) {
    // SAFETY: the thread timer `focus_changed` set.
    let _ = unsafe { KillTimer(None, id) };
    if let Some((key, id)) = FOCUS_EVENT.take() {
        raise_focus(key, id);
    }
}

fn raise_focus(key: u64, id: NodeId) {
    // The surface or the element may be gone by now.
    if target(key, id).is_err() {
        return;
    }
    let p: IRawElementProviderSimple = Element { key, id }.into();
    // SAFETY: plain call.
    let _ = unsafe { UiaRaiseAutomationEvent(&p, UIA_AutomationFocusChangedEventId) };
}

/// `WM_GETOBJECT`: answers UI Automation's request with the root provider
/// of window `window`.
pub(super) fn get_object(
    surface: &Rc<Surface>,
    window: NodeId,
    hwnd: HWND,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    if lparam.0 as i32 != UiaRootObjectId {
        return None;
    }
    let root: IRawElementProviderSimple = Root {
        key: surface.key(),
        window,
    }
    .into();
    // SAFETY: the window's own message, answered with a live provider.
    Some(unsafe { UiaReturnRawElementProvider(hwnd, wparam, lparam, &root) })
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
        // The dev host's update prompt comes after the app's elements.
        let prompt = prompt_fragment(self.key, self.window);
        if direction == NavigateDirection_LastChild
            && let Some(prompt) = prompt
        {
            return Ok(prompt);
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
        let found = hit(&start, &m, px, py)
            .and_then(|v| super::exposed(&v).ok().flatten())
            // What an open popup exposes is its tree's: over the window it
            // is the popup that is asked.
            .filter(|v| tree_of(&surface, v) == self.window)
            .filter(|v| !behind_modal(&surface, self.window, v));
        Ok(match found {
            Some(v) => element(self.key, &v),
            None => self.this(),
        })
    }

    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        let (surface, _, _) = self.window()?;
        if let Some(prompt) = prompt_focus(self.key, self.window) {
            return Ok(prompt);
        }
        // Each window keeps its own keyboard and accessibility focus; an open
        // popup's views share their host window's.
        let keys =
            crate::popup::exposed(&surface, self.window).map_or(self.window, |p| p.host_root);
        let focused = super::focused_in(&surface, keys);
        // A popup (a menu) has no native focus of its own: the keys stay
        // with the window it opened over, whose focus is in the popup.
        let mine = |v: &NshView| {
            let tree = tree_of(&surface, v);
            tree == self.window
                || crate::popup::exposed(&surface, tree).is_some_and(|p| p.host_root == self.window)
        };
        match focused.filter(mine) {
            Some(v) => Ok(element(self.key, &v)),
            None => none(),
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
    IScrollProvider
)]
struct Element {
    key: u64,
    id: NodeId,
}

impl Element_Impl {
    fn target(&self) -> Result<Target> {
        target(self.key, self.id)
    }

    /// The view and its control type, refusing changes to disabled
    /// elements.
    fn enabled(&self) -> Result<Target> {
        let t = self.target()?;
        if t.view.state().props.accessibility.state.disabled {
            return Err(not_enabled());
        }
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
        _ => false,
    }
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
                    id: self.id,
                }
                .into())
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
            UIA_IsKeyboardFocusablePropertyId => Var::bool(
                control.focusable() || view.state().events.contains(nsh_core::EventKind::Press),
            ),
            UIA_HasKeyboardFocusPropertyId => {
                let window = window_of(&t.surface, view);
                let focused = crate::keyboard::focused_in(&t.surface, window)
                    .or_else(|| crate::text_input::focused_in(&t.surface, window));
                Var::bool(focused.is_some_and(|f| f == *view))
            }
            UIA_IsOffscreenPropertyId => {
                Var::bool(!placement(view).is_some_and(|(_, shown)| shown))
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
                // `HeadingLevel1` to `HeadingLevel9`; level 1 without one.
                let level = view.state().props.accessibility.level.unwrap_or(1);
                Var::i32(HeadingLevel1.0 + level.clamp(1, 9) as i32 - 1)
            }
            UIA_LevelPropertyId if control == Control::TreeItem => {
                match view.state().props.accessibility.level {
                    Some(level) => Var::i32(level.min(i32::MAX as u32) as i32),
                    None => Var::empty(),
                }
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
            NavigateDirection_FirstChild => with_cached_siblings(
                SiblingKey::Parent(view.ptr_id()),
                || super::element_children(view, false),
                CachedSiblings::first,
            ),
            NavigateDirection_LastChild => with_cached_siblings(
                SiblingKey::Parent(view.ptr_id()),
                || super::element_children(view, false),
                CachedSiblings::last,
            ),
            NavigateDirection_NextSibling | NavigateDirection_PreviousSibling => {
                let tree = tree_of(&t.surface, view);
                let inner = |p: &NshView| {
                    tree_of(&t.surface, p) == tree && !behind_modal(&t.surface, tree, p)
                };
                let parent = super::parent_element(view).filter(inner);
                let next = direction == NavigateDirection_NextSibling;
                let (is_last, sibling) = match parent {
                    Some(p) => with_cached_siblings(
                        SiblingKey::Parent(p.ptr_id()),
                        || super::element_children(&p, false),
                        |kids| (false, kids.step(view, next)),
                    ),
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
        let Some(((x, y, w, h), _)) = placement(&framed) else {
            return Ok(UiaRect::default());
        };
        let id = window_of(&t.surface, &t.view);
        let Some((_, hwnd)) = window(&t.surface, id) else {
            return Ok(UiaRect::default());
        };
        let scale = scale_in(&t.surface, id, hwnd) as f64;
        let (ox, oy) = client_origin(hwnd);
        Ok(UiaRect {
            left: ox + x as f64 * scale,
            top: oy + y as f64 * scale,
            width: w as f64 * scale,
            height: h as f64 * scale,
        })
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        let t = self.target()?;
        if t.view.kind() == ViewKind::Input {
            crate::text_input::focus(&t.view);
            super::focus_changed(&t.surface, &t.view);
        } else if !crate::keyboard::focus_control(&t.surface, &t.view) {
            // A stop of the keyboard takes the focus as Tab gives it; the
            // others keep UI Automation's focus alone.
            super::focus(&t.surface, &t.view);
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
        if t.view.state().props.accessibility.state.disabled {
            return Err(not_enabled());
        }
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

/// The part of the content the viewport shows, in percent.
fn view_size(viewport: f32, extent: f32) -> f64 {
    if extent <= 0.0 {
        100.0
    } else {
        (viewport / extent * 100.0).min(100.0) as f64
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
        | Control::Grid
        | Control::Group
        | Control::Region
        | Control::Navigation => UIA_GroupControlTypeId,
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
        crate::access::focus(surface, &heading8);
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
}
