//! OLE file and web-link drop destinations, using the surface's retained
//! hit-test tree.
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    rc::{Rc, Weak},
};

use nsh_core::{EventKind, EventPayload, FileContents, NodeId, Point, Points, ROOT_ID};
use windows::{
    Win32::{
        Foundation::{HGLOBAL, HWND, POINT, POINTL},
        Globalization::{CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar},
        Graphics::Gdi::ScreenToClient,
        System::{
            Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, TYMED_HGLOBAL},
            DataExchange::RegisterClipboardFormatW,
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{
                CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, IDropTarget,
                IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
            },
            SystemServices::MODIFIERKEYS_FLAGS,
        },
        UI::Shell::{CFSTR_INETURLA, CFSTR_INETURLW, DragQueryFileW, HDROP},
    },
    core::{PCWSTR, Ref, Result, implement},
};

use crate::{input, surface::Surface, view::NshView};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Offered {
    uris: Vec<String>,
    links: Vec<String>,
}

impl Offered {
    fn is_empty(&self) -> bool {
        self.uris.is_empty() && self.links.is_empty()
    }

    fn clear(&mut self) {
        self.uris.clear();
        self.links.clear();
    }

    fn drag_payload(&self) -> EventPayload {
        if self.links.is_empty() {
            EventPayload::FileDrop(self.uris.clone())
        } else {
            EventPayload::FileContents(Box::new(
                FileContents::new(Vec::new(), Vec::new(), None)
                    .with_uris(self.uris.clone())
                    .with_links(self.links.clone()),
            ))
        }
    }

    fn drop_payload(self, page_position: Point<Points>) -> EventPayload {
        if self.links.is_empty() {
            EventPayload::FileDropAt {
                uris: self.uris,
                page_position,
            }
        } else {
            EventPayload::FileContents(Box::new(
                FileContents::new(Vec::new(), Vec::new(), Some(page_position))
                    .with_uris(self.uris)
                    .with_links(self.links),
            ))
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    target: RefCell<Option<NshView>>,
    destinations: RefCell<Destinations>,
    /// The windows a destination is registered on: the main window's and
    /// those of the app's own (`<Window>`), each taking drops for the
    /// views it shows.
    registered: RefCell<Vec<HWND>>,
    offered: Cell<bool>,
    payload: RefCell<Offered>,
}

#[derive(Default)]
struct Destinations {
    /// The views that take drops, by id (a table that follows the views
    /// alive, not every id made).
    enabled: nsh_core::id_table::IdTable<()>,
}

impl Destinations {
    fn set(&mut self, id: NodeId, enabled: bool) {
        let index = id as usize;
        if self.enabled.contains(index) == enabled {
            return;
        }
        if enabled {
            self.enabled.insert(index, ());
        } else {
            self.enabled.remove(index);
        }
    }

    fn count(&self) -> usize {
        self.enabled.len()
    }
}

pub(crate) fn events_changed(surface: &Rc<Surface>, view: &NshView) {
    let enabled = view.state().events.contains(EventKind::FileDrop);
    if enabled {
        surface
            .file_drop
            .destinations
            .borrow_mut()
            .set(view.id(), true);
        register(surface, ROOT_ID, surface.hwnd());
        for id in crate::app_window::ids(surface) {
            if let Some(hwnd) = crate::app_window::hwnd_of(surface, id) {
                register(surface, id, hwnd);
            }
        }
    } else {
        deleted(surface, view.id());
    }
}

/// A window of the app's own opened: it takes drops too while views listen.
pub(crate) fn window_opened(surface: &Rc<Surface>, id: NodeId, hwnd: HWND) {
    if surface.file_drop.destinations.borrow().count() > 0 {
        register(surface, id, hwnd);
    }
}

/// A window of the app's own is about to be destroyed.
pub(crate) fn window_closing(surface: &Surface, hwnd: HWND) {
    let mut registered = surface.file_drop.registered.borrow_mut();
    if let Some(index) = registered.iter().position(|h| *h == hwnd) {
        registered.swap_remove(index);
        revoke(hwnd);
    }
}

/// Registers a destination on `hwnd`, the window showing `window`'s tree
/// (`ROOT_ID`: the main window's), unless it has one.
fn register(surface: &Rc<Surface>, window: NodeId, hwnd: HWND) {
    if hwnd.is_invalid() || surface.file_drop.registered.borrow().contains(&hwnd) {
        return;
    }
    let destination: IDropTarget = Destination {
        surface: Rc::downgrade(surface),
        window,
        hwnd,
    }
    .into();
    // SAFETY: mounted views and OLE destinations belong to the window's
    // UI thread. OLE retains the interface until RevokeDragDrop.
    match unsafe { RegisterDragDrop(hwnd, &destination) } {
        Ok(()) => surface.file_drop.registered.borrow_mut().push(hwnd),
        Err(error) => log::warn!("Could not register file drop destination: {error}"),
    }
}

fn revoke(hwnd: HWND) {
    // SAFETY: the registration belongs to this live HWND on this thread.
    if let Err(error) = unsafe { RevokeDragDrop(hwnd) } {
        log::warn!("Could not revoke file drop destination: {error}");
    }
}

pub(crate) fn deleted(surface: &Surface, id: NodeId) {
    surface.file_drop.destinations.borrow_mut().set(id, false);
    invalidate(surface, id);
    if surface.file_drop.destinations.borrow().count() == 0 {
        reset(surface);
    }
}

/// Ends the old destination's drag state without discarding OLE's offer.
pub(crate) fn invalidate(surface: &Surface, id: NodeId) {
    let matches = surface
        .file_drop
        .target
        .borrow()
        .as_ref()
        .is_some_and(|view| view.id() == id);
    if matches {
        set_target(surface, None);
    }
}

/// Ends the active drag target when it lives inside a removed subtree,
/// without discarding OLE's drag offer or sibling drop destinations.
pub(crate) fn invalidate_subtree(surface: &Surface, view: &NshView) {
    let matches = surface
        .file_drop
        .target
        .borrow()
        .as_ref()
        .is_some_and(|target| crate::input::holds(view, target));
    if matches {
        set_target(surface, None);
    }
}

/// Ends an active drag hover without revoking HWND drop targets or
/// clearing mounted view destinations.
pub(crate) fn clear(surface: &Surface) {
    surface.file_drop.offered.set(false);
    surface.file_drop.payload.borrow_mut().clear();
    set_target(surface, None);
}

pub(crate) fn reset(surface: &Surface) {
    for hwnd in std::mem::take(&mut *surface.file_drop.registered.borrow_mut()) {
        revoke(hwnd);
    }
    *surface.file_drop.destinations.borrow_mut() = Destinations::default();
    clear(surface);
}

fn set_target(surface: &Surface, next: Option<NshView>) {
    let previous = {
        let mut current = surface.file_drop.target.borrow_mut();
        if current.as_ref().map(NshView::id) == next.as_ref().map(NshView::id) {
            return;
        }
        std::mem::replace(&mut *current, next.clone())
    };
    if let Some(previous) = previous
        && previous.state().events.contains(EventKind::FileDragLeave)
    {
        surface.event(previous.id(), EventKind::FileDragLeave, EventPayload::None);
    }
    if let Some(next) = next
        && next.state().events.contains(EventKind::FileDragEnter)
    {
        let payload = surface.file_drop.payload.borrow().drag_payload();
        surface.event(next.id(), EventKind::FileDragEnter, payload);
    }
}

fn update(surface: &Surface, place: Place, point: &POINTL, effect: *mut DROPEFFECT) {
    if effect.is_null() {
        set_target(surface, None);
        return;
    }
    // SAFETY: OLE supplies an in/out effect pointer for this callback.
    let copy_allowed = unsafe { (*effect).0 & DROPEFFECT_COPY.0 != 0 };
    let target = if copy_allowed
        && surface.file_drop.offered.get()
        && let Some((x, y)) = client_points(surface, place, point)
    {
        // A window of the app's own picks views in its own tree.
        let _root = (place.window != ROOT_ID)
            .then(|| crate::app_window::enter(surface, place.window))
            .flatten();
        input::file_drop_target(surface, x, y)
    } else {
        None
    };
    // SAFETY: checked above; the effect is returned synchronously to OLE.
    unsafe {
        *effect = if target.is_some() {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        }
    };
    set_target(surface, target);
}

/// OLE's drag point (`point`, screen pixels) in the window's client area,
/// in points: the root coordinates pointer input and hit testing use.
fn client_points(surface: &Surface, place: Place, point: &POINTL) -> Option<(f32, f32)> {
    let mut client = POINT {
        x: point.x,
        y: point.y,
    };
    // SAFETY: the surface owns the destination HWND; client is writable.
    unsafe { ScreenToClient(place.hwnd, &mut client) }
        .as_bool()
        .then(|| {
            // As the window's pointer input scales ([`crate::window`]).
            let scale = if place.window == ROOT_ID {
                surface.scale()
            } else {
                crate::window::dpi(place.hwnd) as f32 / 96.0
            };
            (client.x as f32 / scale, client.y as f32 / scale)
        })
}

fn format(clipboard_format: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: clipboard_format,
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
        ..Default::default()
    }
}

fn url_format(name: PCWSTR) -> Option<FORMATETC> {
    // SAFETY: a plain registration of a constant clipboard format name.
    let id = unsafe { RegisterClipboardFormatW(name) };
    u16::try_from(id).ok().filter(|&id| id != 0).map(format)
}

fn has_format(data: &IDataObject, format: &FORMATETC) -> bool {
    // SAFETY: QueryGetData checks availability without reading data.
    unsafe { data.QueryGetData(format) }.is_ok()
}

fn has_url(data: &IDataObject) -> bool {
    [CFSTR_INETURLW, CFSTR_INETURLA]
        .into_iter()
        .any(|name| url_format(name).is_some_and(|f| has_format(data, &f)))
}

const MAX_URL_CHARS: usize = nsh_core::open_url::MAX_URL_LEN + 1;
const MAX_WIDE_URL_BYTES: usize = MAX_URL_CHARS * 2;
const MAX_ANSI_URL_BYTES: usize = MAX_URL_CHARS;

/// Releases an `IDataObject::GetData` medium on every exit path; `DragFinish`
/// must not be called on `CF_HDROP` mediums because `ReleaseStgMedium` owns
/// the handle.
struct OwnedMedium(STGMEDIUM);

impl Drop for OwnedMedium {
    fn drop(&mut self) {
        // SAFETY: this medium was obtained from IDataObject::GetData and is
        // released exactly once.
        unsafe { ReleaseStgMedium(&mut self.0) };
    }
}

struct LockedGlobal {
    handle: HGLOBAL,
    ptr: *const u8,
}

impl LockedGlobal {
    fn lock(handle: HGLOBAL) -> Option<Self> {
        if handle.is_invalid() {
            return None;
        }
        // SAFETY: `handle` is a valid HGLOBAL owned by the live STGMEDIUM.
        let ptr = unsafe { GlobalLock(handle) } as *const u8;
        (!ptr.is_null()).then_some(Self { handle, ptr })
    }

    fn bytes(&self, max_bytes: usize) -> &[u8] {
        // SAFETY: GlobalSize bounds the locked HGLOBAL allocation; cap to `max_bytes`.
        let size = unsafe { GlobalSize(self.handle) }.min(max_bytes);
        // SAFETY: `ptr` is non-null and valid for `size` bytes while locked.
        unsafe { std::slice::from_raw_parts(self.ptr, size) }
    }
}

impl Drop for LockedGlobal {
    fn drop(&mut self) {
        // GlobalUnlock returns 0 on success when the lock count reaches 0.
        // SAFETY: matches the GlobalLock call in `lock`.
        let _ = unsafe { GlobalUnlock(self.handle) };
    }
}

fn files(data: &IDataObject) -> Vec<String> {
    // SAFETY: a typed CF_HDROP request; `OwnedMedium` releases it on drop.
    let Ok(medium) = (unsafe { data.GetData(&format(CF_HDROP.0)) }) else {
        return Vec::new();
    };
    let medium = OwnedMedium(medium);
    let mut uris = Vec::new();
    if medium.0.tymed == TYMED_HGLOBAL.0 as u32 {
        // SAFETY: HGLOBAL is the active union member for this medium. Shell
        // reads the HDROP handle directly; ownership stays with STGMEDIUM.
        let drop = HDROP(unsafe { medium.0.u.hGlobal }.0);
        let count = unsafe { DragQueryFileW(drop, u32::MAX, None) };
        for index in 0..count {
            // SAFETY: querying a file from the returned CF_HDROP list.
            let length = unsafe { DragQueryFileW(drop, index, None) };
            let Some(capacity) = length.checked_add(1) else {
                continue;
            };
            let mut name = vec![0; capacity as usize];
            // SAFETY: the buffer includes room for the trailing NUL.
            let copied = unsafe { DragQueryFileW(drop, index, Some(&mut name)) };
            if copied != length || copied == 0 {
                continue;
            }
            let path = PathBuf::from(OsString::from_wide(&name[..copied as usize]));
            if path.is_absolute()
                && let Ok(uri) = url::Url::from_file_path(path)
                && uri
                    .host_str()
                    .is_none_or(|host| host.is_empty() || host.eq_ignore_ascii_case("localhost"))
            {
                uris.push(uri.into());
            }
        }
    }
    uris
}

fn decode_wide(bytes: &[u8]) -> Option<String> {
    let bounded = &bytes[..bytes.len().min(MAX_WIDE_URL_BYTES)];
    let mut units = Vec::new();
    for pair in bounded.as_chunks::<2>().0 {
        let unit = u16::from_le_bytes(*pair);
        if unit == 0 {
            if units.is_empty() {
                return None;
            }
            return String::from_utf16(&units).ok();
        }
        units.push(unit);
    }
    None
}

fn decode_ansi(bytes: &[u8]) -> Option<String> {
    let bounded = &bytes[..bytes.len().min(MAX_ANSI_URL_BYTES)];
    let end = bounded.iter().position(|&b| b == 0)?;
    let slice = &bounded[..end];
    if slice.is_empty() {
        return None;
    }
    // SAFETY: `slice` is non-empty and bounded by MAX_URL_LEN (< i32::MAX).
    let needed =
        unsafe { MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), slice, None) };
    if needed <= 0 {
        return None;
    }
    let mut wide = vec![0u16; needed as usize];
    // SAFETY: `wide` has the length returned by the sizing call above.
    let written = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
            slice,
            Some(&mut wide),
        )
    };
    if written <= 0 {
        return None;
    }
    String::from_utf16(&wide[..written as usize]).ok()
}

fn read_hglobal<T>(
    data: &IDataObject,
    format: &FORMATETC,
    max_bytes: usize,
    read: impl FnOnce(&[u8]) -> Option<T>,
) -> Option<T> {
    // SAFETY: a typed HGLOBAL request; `OwnedMedium` releases it on drop.
    let medium = OwnedMedium(unsafe { data.GetData(format) }.ok()?);
    if medium.0.tymed != TYMED_HGLOBAL.0 as u32 {
        return None;
    }
    // SAFETY: HGLOBAL is the active union member for this medium.
    let locked = LockedGlobal::lock(unsafe { medium.0.u.hGlobal })?;
    read(locked.bytes(max_bytes))
}

fn url_text(data: &IDataObject) -> Option<String> {
    url_format(CFSTR_INETURLW)
        .and_then(|f| read_hglobal(data, &f, MAX_WIDE_URL_BYTES, decode_wide))
        .or_else(|| {
            url_format(CFSTR_INETURLA)
                .and_then(|f| read_hglobal(data, &f, MAX_ANSI_URL_BYTES, decode_ansi))
        })
}

/// Classifies a drag's local file URLs and optional URL format string.
///
/// When `CF_HDROP` yields files, the drag's URL format usually names the same
/// item (such as an image dragged out of a browser), so only the files are
/// delivered (#3555).
fn classify(uris: Vec<String>, url: Option<&str>) -> Offered {
    if !uris.is_empty() {
        return Offered {
            uris,
            links: Vec::new(),
        };
    }
    let links = url
        .and_then(nsh_core::platform::web_link)
        .into_iter()
        .collect();
    Offered { uris, links }
}

fn classify_enter(offered_files: bool, uris: Vec<String>, url: Option<&str>) -> (bool, Offered) {
    if offered_files {
        (
            true,
            Offered {
                uris,
                links: Vec::new(),
            },
        )
    } else {
        let payload = classify(Vec::new(), url);
        (!payload.is_empty(), payload)
    }
}

fn read_enter(data: &IDataObject) -> (bool, Offered) {
    // Eligibility for CF_HDROP stays with QueryGetData; the filenames are
    // best effort, so a source whose CF_HDROP fails to render at entry is
    // still accepted, and no URL is reported while CF_HDROP is offered.
    // Keep the offer for target changes during DragOver, which receives no
    // IDataObject.
    if has_format(data, &format(CF_HDROP.0)) {
        classify_enter(true, files(data), None)
    } else if has_url(data) {
        let url = url_text(data);
        classify_enter(false, Vec::new(), url.as_deref())
    } else {
        (false, Offered::default())
    }
}

fn read_drop(data: &IDataObject) -> Offered {
    let uris = files(data);
    let url = if uris.is_empty() {
        url_text(data)
    } else {
        None
    };
    classify(uris, url.as_deref())
}

#[cfg(any(feature = "dev", test))]
fn split_dropped(uris: Vec<String>) -> std::result::Result<Offered, String> {
    let (uris, links) = nsh_core::platform::split_dropped_urls(uris)?;
    Ok(Offered { uris, links })
}

#[cfg(feature = "dev")]
pub(crate) fn drop_uris(
    surface: &Surface,
    x: f32,
    y: f32,
    uris: Vec<String>,
) -> std::result::Result<(), String> {
    let Some(destination) = input::file_drop_target(surface, x, y) else {
        return Err("no view there listens to `onFileDrop`".into());
    };
    let offered = split_dropped(uris)?;
    if offered.is_empty() {
        return Err("no files or web links to drop".into());
    }
    *surface.file_drop.payload.borrow_mut() = offered.clone();
    set_target(surface, Some(destination.clone()));
    let page_position = nsh_core::prelude::point(Points(x), Points(y));
    surface.event(
        destination.id(),
        EventKind::FileDrop,
        offered.drop_payload(page_position),
    );
    surface.file_drop.payload.borrow_mut().clear();
    set_target(surface, None);
    Ok(())
}

/// The window a destination takes drops for.
#[derive(Clone, Copy)]
struct Place {
    /// Its tree's root: `ROOT_ID` for the main window, else the dialog
    /// root of a window of the app's own.
    window: NodeId,
    hwnd: HWND,
}

#[implement(IDropTarget)]
struct Destination {
    surface: Weak<Surface>,
    window: NodeId,
    hwnd: HWND,
}

impl Destination {
    fn place(&self) -> Place {
        Place {
            window: self.window,
            hwnd: self.hwnd,
        }
    }
}

impl IDropTarget_Impl for Destination_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        if let Some(surface) = self.surface.upgrade() {
            if surface.input_paused.get() {
                if !effect.is_null() {
                    // SAFETY: OLE's callback output pointer.
                    unsafe { *effect = DROPEFFECT_NONE };
                }
                return Ok(());
            }
            let (offered, payload) = data.as_ref().map(read_enter).unwrap_or_default();
            surface.file_drop.offered.set(offered);
            *surface.file_drop.payload.borrow_mut() = payload;
            update(&surface, self.place(), point, effect);
        } else if !effect.is_null() {
            // SAFETY: OLE's callback output pointer.
            unsafe { *effect = DROPEFFECT_NONE };
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        if let Some(surface) = self.surface.upgrade() {
            if surface.input_paused.get() {
                set_target(&surface, None);
                if !effect.is_null() {
                    // SAFETY: OLE's callback output pointer.
                    unsafe { *effect = DROPEFFECT_NONE };
                }
                return Ok(());
            }
            update(&surface, self.place(), point, effect);
        } else if !effect.is_null() {
            // SAFETY: OLE's callback output pointer.
            unsafe { *effect = DROPEFFECT_NONE };
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        if let Some(surface) = self.surface.upgrade() {
            surface.file_drop.offered.set(false);
            surface.file_drop.payload.borrow_mut().clear();
            set_target(&surface, None);
        }
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        if let Some(surface) = self.surface.upgrade() {
            if surface.input_paused.get() {
                clear(&surface);
                if !effect.is_null() {
                    // SAFETY: OLE's callback output pointer.
                    unsafe { *effect = DROPEFFECT_NONE };
                }
                return Ok(());
            }
            update(&surface, self.place(), point, effect);
            let target = surface.file_drop.target.borrow().clone();
            let dropped = if target.is_some() {
                data.as_ref().map(read_drop).unwrap_or_default()
            } else {
                Offered::default()
            };
            if let Some(target) = target
                && !dropped.is_empty()
                && let Some((x, y)) = client_points(&surface, self.place(), point)
            {
                let page_position = nsh_core::prelude::point(Points(x), Points(y));
                surface.event(
                    target.id(),
                    EventKind::FileDrop,
                    dropped.drop_payload(page_position),
                );
            } else if !effect.is_null() {
                // SAFETY: OLE's callback output pointer.
                unsafe { *effect = DROPEFFECT_NONE };
            }
            surface.file_drop.offered.set(false);
            surface.file_drop.payload.borrow_mut().clear();
            set_target(&surface, None);
        } else if !effect.is_null() {
            // SAFETY: OLE's callback output pointer.
            unsafe { *effect = DROPEFFECT_NONE };
        }
        Ok(())
    }
}

/// Terminal file transport uses the same native hit target and enter/drop/leave events.
#[cfg(feature = "terminal")]
pub(crate) fn terminal_drop(
    surface: &Surface,
    paths: Vec<std::path::PathBuf>,
    position: nsh_core::Point<nsh_core::Points>,
) {
    let target = input::file_drop_target(surface, position.x.0, position.y.0);
    set_target(surface, target.clone());
    let uris: Vec<_> = paths
        .into_iter()
        .filter_map(|p| url::Url::from_file_path(p).ok().map(String::from))
        .collect();
    if let Some(target) = target
        && !uris.is_empty()
    {
        surface.event(
            target.id(),
            EventKind::FileDrop,
            EventPayload::FileDrop(uris),
        );
    }
    set_target(surface, None);
}

#[cfg(test)]
mod tests {
    use nsh_core::ViewKind;

    use super::*;

    #[test]
    fn removing_subtree_clears_active_drop_target_without_dropping_offer() {
        let surface = Surface::new(Default::default());
        let container = NshView::new(2, ViewKind::View);
        container.insert_before(&surface.root, None);
        let child = NshView::new(3, ViewKind::View);
        child.insert_before(&container, None);
        let sibling = NshView::new(4, ViewKind::View);
        sibling.insert_before(&surface.root, None);

        {
            let mut destinations = surface.file_drop.destinations.borrow_mut();
            destinations.set(child.id(), true);
            destinations.set(sibling.id(), true);
        }
        surface.file_drop.offered.set(true);
        set_target(&surface, Some(child));
        assert!(surface.file_drop.target.borrow().is_some());

        crate::input::removed(&surface, &container);
        assert!(surface.file_drop.target.borrow().is_none());
        assert!(surface.file_drop.offered.get());
        assert_eq!(surface.file_drop.destinations.borrow().count(), 2);
    }

    #[test]
    fn classify_prefers_files_over_links_and_filters_web_links() {
        let at = nsh_core::prelude::point(Points(12.0), Points(34.0));

        let files = vec![
            "file:///C:/docs/report.pdf".to_owned(),
            "file:///C:/images/cat.png".to_owned(),
        ];
        let with_files = classify(files.clone(), Some("https://example.com/cat.png"));
        assert_eq!(with_files.uris, files);
        assert!(with_files.links.is_empty());
        assert_eq!(
            with_files.drag_payload(),
            EventPayload::FileDrop(files.clone())
        );
        assert_eq!(
            with_files.drop_payload(at),
            EventPayload::FileDropAt {
                uris: files.clone(),
                page_position: at,
            }
        );

        let https_only = classify(Vec::new(), Some("https://Example.COM/a%20b.png?w=80"));
        assert!(https_only.uris.is_empty());
        assert_eq!(https_only.links, ["https://example.com/a%20b.png?w=80"]);
        assert_eq!(
            https_only.drag_payload(),
            EventPayload::FileContents(Box::new(
                FileContents::new(Vec::new(), Vec::new(), None)
                    .with_links(vec!["https://example.com/a%20b.png?w=80".to_owned()]),
            ))
        );

        let http_only = classify(Vec::new(), Some("http://example.org/docs"));
        assert!(http_only.uris.is_empty());
        assert_eq!(http_only.links, ["http://example.org/docs"]);
        assert_eq!(
            http_only.drop_payload(at),
            EventPayload::FileContents(Box::new(
                FileContents::new(Vec::new(), Vec::new(), Some(at))
                    .with_links(vec!["http://example.org/docs".to_owned()]),
            ))
        );

        assert!(classify(Vec::new(), Some("javascript:alert(1)")).is_empty());
        assert!(classify(Vec::new(), Some("ftp://example.com/archive.zip")).is_empty());
        assert!(classify(Vec::new(), None).is_empty());

        let (accepted_files, files_payload) =
            classify_enter(true, files.clone(), Some("https://example.com/cat.png"));
        assert!(accepted_files);
        assert_eq!(files_payload.uris, files);
        assert!(files_payload.links.is_empty());

        let (accepted_delayed_files, delayed_files_payload) =
            classify_enter(true, Vec::new(), Some("https://example.com/cat.png"));
        assert!(accepted_delayed_files);
        assert!(delayed_files_payload.is_empty());

        let (accepted_link, link_payload) =
            classify_enter(false, Vec::new(), Some("https://example.com/page"));
        assert!(accepted_link);
        assert_eq!(link_payload.links, ["https://example.com/page"]);

        let (accepted_unread_url, unread_payload) = classify_enter(false, Vec::new(), None);
        assert!(!accepted_unread_url);
        assert!(unread_payload.is_empty());

        let (accepted_js, js_payload) =
            classify_enter(false, Vec::new(), Some("javascript:alert(1)"));
        assert!(!accepted_js);
        assert!(js_payload.is_empty());
    }

    #[test]
    fn decode_url_buffers_handles_wide_and_ansi() {
        let wide: Vec<u8> = "https://example.com/cat.png\0ignored"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(
            decode_wide(&wide).as_deref(),
            Some("https://example.com/cat.png")
        );
        let unterminated_wide: Vec<u8> = "https://example.com/cat.png"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decode_wide(&unterminated_wide), None);
        assert_eq!(decode_wide(&[0, 0]), None);
        assert_eq!(decode_wide(&[0x00, 0xD8, 0x00, 0x00]), None);

        let max_wide: Vec<u8> = "a"
            .repeat(nsh_core::open_url::MAX_URL_LEN)
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(
            decode_wide(&max_wide).as_deref().map(str::len),
            Some(nsh_core::open_url::MAX_URL_LEN)
        );
        let over_wide: Vec<u8> = "a"
            .repeat(nsh_core::open_url::MAX_URL_LEN + 1)
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decode_wide(&over_wide), None);

        assert_eq!(
            decode_ansi(b"http://example.org/page\0ignored").as_deref(),
            Some("http://example.org/page")
        );
        assert_eq!(decode_ansi(b"http://example.org/page"), None);
        assert_eq!(decode_ansi(b"\0"), None);

        let mut max_ansi = vec![b'a'; nsh_core::open_url::MAX_URL_LEN];
        max_ansi.push(0);
        assert_eq!(
            decode_ansi(&max_ansi).as_deref().map(str::len),
            Some(nsh_core::open_url::MAX_URL_LEN)
        );
        let mut over_ansi = vec![b'a'; nsh_core::open_url::MAX_URL_LEN + 1];
        over_ansi.push(0);
        assert_eq!(decode_ansi(&over_ansi), None);
    }

    #[test]
    fn split_dropped_separates_local_files_and_web_links() {
        let mixed = split_dropped(vec![
            "https://Example.COM/cat.png".to_owned(),
            "file:///C:/tmp/notes.pdf".to_owned(),
            "http://example.org/page".to_owned(),
            "file:///C:/tmp/photo.jpg".to_owned(),
        ])
        .unwrap();
        assert_eq!(
            mixed.uris,
            ["file:///C:/tmp/notes.pdf", "file:///C:/tmp/photo.jpg"]
        );
        assert_eq!(
            mixed.links,
            ["https://example.com/cat.png", "http://example.org/page"]
        );

        let err = split_dropped(vec!["javascript:alert(1)".to_owned()]).unwrap_err();
        assert!(err.contains("neither a local file"), "{err}");
        let err = split_dropped(vec!["ftp://example.com/file.zip".to_owned()]).unwrap_err();
        assert!(err.contains("neither a local file"), "{err}");
    }

    #[test]
    fn drag_enter_delivers_link_and_file_payloads() {
        let surface = Surface::new(Default::default());
        surface.record_events();
        let link_target = NshView::new(2, ViewKind::View);
        link_target
            .state_mut()
            .events
            .set(EventKind::FileDragEnter, true);
        let file_target = NshView::new(3, ViewKind::View);
        file_target
            .state_mut()
            .events
            .set(EventKind::FileDragEnter, true);

        *surface.file_drop.payload.borrow_mut() =
            classify(Vec::new(), Some("https://example.com/article"));
        set_target(&surface, Some(link_target));
        assert_eq!(
            surface.take_events(),
            vec![(
                2,
                EventKind::FileDragEnter,
                EventPayload::FileContents(Box::new(
                    FileContents::new(Vec::new(), Vec::new(), None)
                        .with_links(vec!["https://example.com/article".to_owned()]),
                )),
            )]
        );

        let uris = vec![
            "file:///C:/tmp/a.txt".to_owned(),
            "file:///C:/tmp/b.png".to_owned(),
        ];
        *surface.file_drop.payload.borrow_mut() = classify(uris.clone(), None);
        set_target(&surface, Some(file_target));
        assert_eq!(
            surface.take_events(),
            vec![(3, EventKind::FileDragEnter, EventPayload::FileDrop(uris))]
        );
    }

    #[cfg(feature = "dev")]
    #[test]
    fn drop_uris_delivers_links_and_rejects_non_web_urls() {
        let surface = Surface::new(Default::default());
        surface.record_events();
        let area = nsh_core::Bounds::new(
            Point::new(Points(0.0), Points(0.0)),
            nsh_core::Size::new(Points(200.0), Points(100.0)),
        );
        surface.root.state_mut().frame = area;
        let target = NshView::new(2, ViewKind::View);
        target.insert_before(&surface.root, None);
        {
            let mut state = target.state_mut();
            state.frame = area;
            state.events.set(EventKind::FileDragEnter, true);
            state.events.set(EventKind::FileDragLeave, true);
            state.events.set(EventKind::FileDrop, true);
        }

        drop_uris(
            &surface,
            50.0,
            25.0,
            vec![
                "https://example.com/cat.png".to_owned(),
                "file:///C:/tmp/notes.pdf".to_owned(),
            ],
        )
        .unwrap();
        let at = nsh_core::prelude::point(Points(50.0), Points(25.0));
        let uris = vec!["file:///C:/tmp/notes.pdf".to_owned()];
        let links = vec!["https://example.com/cat.png".to_owned()];
        assert_eq!(
            surface.take_events(),
            vec![
                (
                    2,
                    EventKind::FileDragEnter,
                    EventPayload::FileContents(Box::new(
                        FileContents::new(Vec::new(), Vec::new(), None)
                            .with_uris(uris.clone())
                            .with_links(links.clone()),
                    )),
                ),
                (
                    2,
                    EventKind::FileDrop,
                    EventPayload::FileContents(Box::new(
                        FileContents::new(Vec::new(), Vec::new(), Some(at))
                            .with_uris(uris)
                            .with_links(links),
                    )),
                ),
                (2, EventKind::FileDragLeave, EventPayload::None),
            ]
        );

        let err =
            drop_uris(&surface, 50.0, 25.0, vec!["javascript:alert(1)".to_owned()]).unwrap_err();
        assert!(err.contains("neither a local file"), "{err}");
        assert!(surface.take_events().is_empty());
    }
}
