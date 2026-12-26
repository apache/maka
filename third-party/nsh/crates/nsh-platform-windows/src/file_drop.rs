//! OLE file and web-link drop destinations, using the surface's retained
//! hit-test tree.
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    rc::{Rc, Weak},
};

use nsh_core::{
    EventKind, EventPayload, FileContents, NodeId, Point, Points, ROOT_ID,
    image::ImageData,
    picker::{FilePickRequest, MAX_PICKED_FILE_BYTES, PickedFile, finish_files},
};
use windows::{
    Win32::{
        Foundation::{HGLOBAL, HWND, POINT, POINTL, S_FALSE},
        Globalization::{CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar},
        Graphics::Gdi::ScreenToClient,
        System::{
            Com::{
                DVASPECT_CONTENT, FORMATETC, IDataObject, IStream, STATFLAG_NONAME, STATSTG,
                STGMEDIUM, STREAM_SEEK_SET, TYMED, TYMED_HGLOBAL, TYMED_ISTREAM,
            },
            DataExchange::RegisterClipboardFormatW,
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{
                CF_DIB, CF_DIBV5, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE,
                IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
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
    mime_types: Vec<String>,
    links: Vec<String>,
}

impl Offered {
    fn is_empty(&self) -> bool {
        self.uris.is_empty() && self.mime_types.is_empty() && self.links.is_empty()
    }

    fn clear(&mut self) {
        self.uris.clear();
        self.mime_types.clear();
        self.links.clear();
    }

    fn drag_payload(&self) -> EventPayload {
        if self.links.is_empty() && self.mime_types.is_empty() {
            EventPayload::FileDrop(self.uris.clone())
        } else {
            EventPayload::FileContents(Box::new(
                FileContents::new(Vec::new(), self.mime_types.clone(), None)
                    .with_uris(self.uris.clone())
                    .with_links(self.links.clone()),
            ))
        }
    }

    fn drop_payload(self, page_position: Point<Points>) -> EventPayload {
        if self.links.is_empty() && self.mime_types.is_empty() {
            EventPayload::FileDropAt {
                uris: self.uris,
                page_position,
            }
        } else {
            EventPayload::FileContents(Box::new(
                FileContents::new(Vec::new(), self.mime_types, Some(page_position))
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

fn format_with_tymed(clipboard_format: u16, tymed: TYMED) -> FORMATETC {
    FORMATETC {
        cfFormat: clipboard_format,
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: tymed.0 as u32,
        ..Default::default()
    }
}

fn format(clipboard_format: u16) -> FORMATETC {
    format_with_tymed(clipboard_format, TYMED_HGLOBAL)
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

/// Queries whether the drag offers an inline image format without calling
/// `GetData`, returning the MIME type that the drop will deliver.
fn offered_image_mime(data: &IDataObject) -> Option<&'static str> {
    for (cf, mime) in crate::system::image_drop_formats() {
        let Ok(cf) = u16::try_from(cf) else {
            continue;
        };
        if cf == 0 {
            continue;
        }
        // Query HGLOBAL and IStream separately: some drag sources compare
        // `FORMATETC.tymed` for equality rather than masking bits.
        if has_format(data, &format_with_tymed(cf, TYMED_HGLOBAL))
            || has_format(data, &format_with_tymed(cf, TYMED_ISTREAM))
        {
            return Some(mime);
        }
    }
    if has_format(data, &format(CF_DIBV5.0)) || has_format(data, &format(CF_DIB.0)) {
        return Some("image/png");
    }
    None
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

    fn size(&self) -> usize {
        // SAFETY: `handle` is locked and owned by the live STGMEDIUM.
        unsafe { GlobalSize(self.handle) }
    }

    fn bytes(&self, max_bytes: usize) -> &[u8] {
        let size = self.size().min(max_bytes);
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

enum ReadMedium {
    Missing,
    TooLarge(u64),
    Bytes(Vec<u8>),
}

fn max_drop_bytes() -> usize {
    usize::try_from(MAX_PICKED_FILE_BYTES).unwrap_or(usize::MAX)
}

fn read_stream_bytes(stream: &IStream, max_bytes: usize) -> ReadMedium {
    // Best-effort rewind in case the drag source leaves the cursor past 0.
    // SAFETY: `stream` is a live COM interface borrowed from the STGMEDIUM.
    let _ = unsafe { stream.Seek(0, STREAM_SEEK_SET, None) };
    let mut stat = STATSTG::default();
    // SAFETY: `stat` is writable; `STATFLAG_NONAME` allocates no name string.
    if unsafe { stream.Stat(&mut stat, STATFLAG_NONAME) }.is_ok() && stat.cbSize > max_bytes as u64
    {
        return ReadMedium::TooLarge(stat.cbSize);
    }
    let mut out = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let mut read = 0u32;
        // SAFETY: `buf` is writable for `buf.len()` bytes and `read` is writable.
        let hr = unsafe { stream.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut read)) };
        if hr.is_err() {
            return ReadMedium::Missing;
        }
        if read == 0 {
            break;
        }
        let chunk = read as usize;
        let Some(next) = out.len().checked_add(chunk) else {
            return ReadMedium::TooLarge(u64::MAX);
        };
        if next > max_bytes {
            return ReadMedium::TooLarge(next as u64);
        }
        out.extend_from_slice(&buf[..chunk]);
        if hr == S_FALSE {
            break;
        }
    }
    if out.is_empty() {
        ReadMedium::Missing
    } else {
        ReadMedium::Bytes(out)
    }
}

fn read_medium_bytes(
    data: &IDataObject,
    cf: u16,
    allow_stream: bool,
    max_bytes: usize,
) -> ReadMedium {
    let tymeds: &[TYMED] = if allow_stream {
        &[TYMED_HGLOBAL, TYMED_ISTREAM]
    } else {
        &[TYMED_HGLOBAL]
    };
    for &tymed in tymeds {
        let fmt = format_with_tymed(cf, tymed);
        // SAFETY: request one medium type at a time; `OwnedMedium` releases it.
        let Ok(medium) = (unsafe { data.GetData(&fmt) }) else {
            continue;
        };
        let medium = OwnedMedium(medium);
        if medium.0.tymed == TYMED_HGLOBAL.0 as u32 {
            // SAFETY: `hGlobal` is the active union member for `TYMED_HGLOBAL`.
            let handle = unsafe { medium.0.u.hGlobal };
            if handle.is_invalid() {
                continue;
            }
            // Check size before locking or copying so oversized drags do not allocate.
            // SAFETY: `handle` is valid and owned by the live `STGMEDIUM`.
            let size = unsafe { GlobalSize(handle) };
            if size == 0 {
                continue;
            }
            if size > max_bytes {
                return ReadMedium::TooLarge(size as u64);
            }
            let Some(locked) = LockedGlobal::lock(handle) else {
                continue;
            };
            let len = locked.size();
            if len == 0 {
                continue;
            }
            if len > max_bytes {
                return ReadMedium::TooLarge(len as u64);
            }
            return ReadMedium::Bytes(locked.bytes(len).to_vec());
        } else if allow_stream && medium.0.tymed == TYMED_ISTREAM.0 as u32 {
            // SAFETY: `pstm` is the active union member for `TYMED_ISTREAM`.
            // Borrow inside `ManuallyDrop` so `ReleaseStgMedium` releases it.
            let Some(stream) = (unsafe { &*medium.0.u.pstm }).as_ref() else {
                continue;
            };
            match read_stream_bytes(stream, max_bytes) {
                ReadMedium::Missing => continue,
                other => return other,
            }
        }
    }
    ReadMedium::Missing
}

fn local_file_url(raw: &str) -> Option<String> {
    if raw.len() > nsh_core::open_url::MAX_URL_LEN {
        return None;
    }
    let parsed = url::Url::parse(raw).ok()?;
    if parsed.scheme() != "file" {
        return None;
    }
    if !parsed
        .host_str()
        .is_none_or(|host| host.is_empty() || host.eq_ignore_ascii_case("localhost"))
    {
        return None;
    }
    let path = parsed.to_file_path().ok()?;
    if !path.is_absolute() {
        return None;
    }
    let uri: String = url::Url::from_file_path(path).ok()?.into();
    (uri.len() <= nsh_core::open_url::MAX_URL_LEN).then_some(uri)
}

fn is_readable_uri(uri: &str) -> bool {
    let Some(path) = nsh_core::access::file_url_path(uri) else {
        return false;
    };
    path.metadata().is_ok_and(|meta| !meta.is_file()) || std::fs::File::open(&path).is_ok()
}

fn fallback_stem(uris: &[String]) -> String {
    if uris.len() == 1
        && let Some(stem) = nsh_core::access::file_url_path(&uris[0]).and_then(|path| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        && !stem.is_empty()
    {
        return stem;
    }
    "image-1".to_owned()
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
/// delivered (#3555). A browser dragging a local `file:` link delivers it in
/// `uris`, matching file manager drops.
fn classify(uris: Vec<String>, url: Option<&str>) -> Offered {
    if !uris.is_empty() {
        return Offered {
            uris,
            mime_types: Vec::new(),
            links: Vec::new(),
        };
    }
    if let Some(file_uri) = url.and_then(local_file_url) {
        return Offered {
            uris: vec![file_uri],
            mime_types: Vec::new(),
            links: Vec::new(),
        };
    }
    let links = url
        .and_then(nsh_core::platform::web_link)
        .into_iter()
        .collect();
    Offered {
        uris,
        mime_types: Vec::new(),
        links,
    }
}

fn classify_enter(offered_files: bool, uris: Vec<String>, url: Option<&str>) -> (bool, Offered) {
    if offered_files {
        (
            true,
            Offered {
                uris,
                mime_types: Vec::new(),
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
    // still accepted. Only probe disk when an inline image format is also
    // offered, so regular Explorer drags do zero filesystem checks.
    if has_format(data, &format(CF_HDROP.0)) {
        let uris = files(data);
        let image_mime = offered_image_mime(data);
        if !uris.is_empty() {
            if image_mime.is_none() || uris.iter().any(|uri| is_readable_uri(uri)) {
                return (
                    true,
                    Offered {
                        uris,
                        mime_types: Vec::new(),
                        links: Vec::new(),
                    },
                );
            }
            return (
                true,
                Offered {
                    uris: Vec::new(),
                    mime_types: vec![image_mime.unwrap_or_default().to_owned()],
                    links: Vec::new(),
                },
            );
        }
        return if let Some(mime) = image_mime {
            (
                true,
                Offered {
                    uris: Vec::new(),
                    mime_types: vec![mime.to_owned()],
                    links: Vec::new(),
                },
            )
        } else {
            (true, Offered::default())
        };
    }

    let url = has_url(data).then(|| url_text(data)).flatten();
    let image_mime = offered_image_mime(data);
    if let Some(file_uri) = url.as_deref().and_then(local_file_url) {
        if image_mime.is_none() || is_readable_uri(&file_uri) {
            return (
                true,
                Offered {
                    uris: vec![file_uri],
                    mime_types: Vec::new(),
                    links: Vec::new(),
                },
            );
        }
        return (
            true,
            Offered {
                uris: Vec::new(),
                mime_types: vec![image_mime.unwrap_or_default().to_owned()],
                links: Vec::new(),
            },
        );
    }
    if let Some(mime) = image_mime {
        return (
            true,
            Offered {
                uris: Vec::new(),
                mime_types: vec![mime.to_owned()],
                links: Vec::new(),
            },
        );
    }
    classify_enter(false, Vec::new(), url.as_deref())
}

enum TakenImage {
    Ready {
        stem: String,
        mime: &'static str,
        bytes: Vec<u8>,
    },
    NeedsPng {
        stem: String,
        bmp_or_tiff: Vec<u8>,
    },
    TooLarge {
        stem: String,
        mime: &'static str,
        len: u64,
    },
}

enum DropData {
    Empty,
    Urls(Offered),
    Image {
        image: TakenImage,
        fallback_link: Option<String>,
    },
}

fn read_image(data: &IDataObject, stem: &str, max_bytes: usize) -> Option<TakenImage> {
    for (cf, advertised_mime) in crate::system::image_drop_formats() {
        let Ok(cf) = u16::try_from(cf) else {
            continue;
        };
        if cf == 0 {
            continue;
        }
        match read_medium_bytes(data, cf, true, max_bytes) {
            ReadMedium::Missing => {}
            ReadMedium::TooLarge(len) => {
                return Some(TakenImage::TooLarge {
                    stem: stem.to_owned(),
                    mime: advertised_mime,
                    len,
                });
            }
            ReadMedium::Bytes(bytes) => match nsh_core::picker::sniff(&bytes) {
                Some("image/bmp" | "image/tiff") => {
                    return Some(TakenImage::NeedsPng {
                        stem: stem.to_owned(),
                        bmp_or_tiff: bytes,
                    });
                }
                Some(mime) => {
                    return Some(TakenImage::Ready {
                        stem: stem.to_owned(),
                        mime,
                        bytes,
                    });
                }
                None => {}
            },
        }
    }
    for dib_cf in [CF_DIBV5.0, CF_DIB.0] {
        match read_medium_bytes(data, dib_cf, false, max_bytes) {
            ReadMedium::Missing => {}
            ReadMedium::TooLarge(len) => {
                return Some(TakenImage::TooLarge {
                    stem: stem.to_owned(),
                    mime: "image/png",
                    len,
                });
            }
            ReadMedium::Bytes(dib) => {
                if let Some(bmp) = crate::system::bmp_file(&dib) {
                    return Some(TakenImage::NeedsPng {
                        stem: stem.to_owned(),
                        bmp_or_tiff: bmp,
                    });
                }
            }
        }
    }
    None
}

fn read_drop(data: &IDataObject) -> DropData {
    read_drop_limited(data, max_drop_bytes())
}

fn read_drop_limited(data: &IDataObject, max_bytes: usize) -> DropData {
    let hdrop_uris = files(data);
    let image_offered = offered_image_mime(data).is_some();
    if !hdrop_uris.is_empty()
        && (!image_offered || hdrop_uris.iter().any(|uri| is_readable_uri(uri)))
    {
        return DropData::Urls(Offered {
            uris: hdrop_uris,
            mime_types: Vec::new(),
            links: Vec::new(),
        });
    }

    let url = url_text(data);
    let file_uri = if hdrop_uris.is_empty() {
        url.as_deref().and_then(local_file_url)
    } else {
        None
    };
    if let Some(file_uri) = &file_uri
        && (!image_offered || is_readable_uri(file_uri))
    {
        return DropData::Urls(Offered {
            uris: vec![file_uri.clone()],
            mime_types: Vec::new(),
            links: Vec::new(),
        });
    }

    let stem = if !hdrop_uris.is_empty() {
        fallback_stem(&hdrop_uris)
    } else if let Some(file_uri) = &file_uri {
        fallback_stem(std::slice::from_ref(file_uri))
    } else {
        "image-1".to_owned()
    };

    if image_offered && let Some(image) = read_image(data, &stem, max_bytes) {
        let fallback_link = url.as_deref().and_then(nsh_core::platform::web_link);
        return DropData::Image {
            image,
            fallback_link,
        };
    }

    if !hdrop_uris.is_empty() {
        return DropData::Urls(Offered {
            uris: hdrop_uris,
            mime_types: Vec::new(),
            links: Vec::new(),
        });
    }
    if let Some(file_uri) = file_uri {
        return DropData::Urls(Offered {
            uris: vec![file_uri],
            mime_types: Vec::new(),
            links: Vec::new(),
        });
    }
    if let Some(link) = url.as_deref().and_then(nsh_core::platform::web_link) {
        return DropData::Urls(Offered {
            uris: Vec::new(),
            mime_types: Vec::new(),
            links: vec![link],
        });
    }

    DropData::Empty
}

fn build_image_payload(
    image: TakenImage,
    fallback_link: Option<String>,
    page_position: Point<Points>,
) -> Option<EventPayload> {
    let request = FilePickRequest::new(true, 0);
    let file = match image {
        TakenImage::Ready { stem, mime, bytes } => {
            let ext = nsh_core::picker::extension(mime).unwrap_or("bin");
            PickedFile::new(format!("{stem}.{ext}"), mime, ImageData::from(bytes))
        }
        TakenImage::TooLarge { stem, mime, len } => {
            let ext = nsh_core::picker::extension(mime).unwrap_or("bin");
            PickedFile::too_large(format!("{stem}.{ext}"), mime, len)
        }
        TakenImage::NeedsPng { stem, bmp_or_tiff } => {
            let Some(png) = crate::system::image_to_png(&bmp_or_tiff) else {
                log::warn!("windows: dropped image could not be converted to PNG");
                return fallback_link.map(|link| {
                    Offered {
                        uris: Vec::new(),
                        mime_types: Vec::new(),
                        links: vec![link],
                    }
                    .drop_payload(page_position)
                });
            };
            PickedFile::new(format!("{stem}.png"), "image/png", ImageData::from(png))
        }
    };
    let files = finish_files(&request, vec![file]);
    let mime_types = files.iter().map(|file| file.mime.clone()).collect();
    Some(EventPayload::FileContents(Box::new(FileContents::new(
        files,
        mime_types,
        Some(page_position),
    ))))
}

#[cfg(any(feature = "dev", test))]
fn split_dropped(uris: Vec<String>) -> std::result::Result<Offered, String> {
    let (uris, links) = nsh_core::platform::split_dropped_urls(uris)?;
    Ok(Offered {
        uris,
        mime_types: Vec::new(),
        links,
    })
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
                data.as_ref().map(read_drop).unwrap_or(DropData::Empty)
            } else {
                DropData::Empty
            };
            let position = client_points(&surface, self.place(), point)
                .map(|(x, y)| nsh_core::prelude::point(Points(x), Points(y)));
            let mut accepted = false;
            if let Some(target) = target
                && let Some(page_position) = position
            {
                match dropped {
                    DropData::Urls(offered) if !offered.is_empty() => {
                        accepted = true;
                        surface.event(
                            target.id(),
                            EventKind::FileDrop,
                            offered.drop_payload(page_position),
                        );
                    }
                    DropData::Image {
                        image: image @ TakenImage::NeedsPng { .. },
                        fallback_link,
                    } => {
                        let mut control = None;
                        surface.control(|c| control = Some(c.clone()));
                        if let Some(control) = control {
                            let target_id = target.id();
                            let spawned = std::thread::Builder::new()
                                .name("nsh-file-drop".into())
                                .spawn(move || {
                                    let _cover = crate::headless::cover_thread();
                                    if let Some(payload) =
                                        build_image_payload(image, fallback_link, page_position)
                                    {
                                        control.dispatch_event(
                                            target_id,
                                            EventKind::FileDrop,
                                            payload,
                                        );
                                    }
                                });
                            match spawned {
                                Ok(_) => accepted = true,
                                Err(error) => {
                                    log::warn!(
                                        "cannot convert dropped image off UI thread: {error}"
                                    )
                                }
                            }
                        } else if let Some(payload) =
                            build_image_payload(image, fallback_link, page_position)
                        {
                            accepted = true;
                            surface.event(target.id(), EventKind::FileDrop, payload);
                        }
                    }
                    DropData::Image {
                        image,
                        fallback_link,
                    } => {
                        if let Some(payload) =
                            build_image_payload(image, fallback_link, page_position)
                        {
                            accepted = true;
                            surface.event(target.id(), EventKind::FileDrop, payload);
                        }
                    }
                    DropData::Urls(_) | DropData::Empty => {}
                }
            }
            if !accepted && !effect.is_null() {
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

    const RED_1X1_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    const WHITE_1X1_JPEG: &[u8] = &[
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x03, 0x02, 0x02, 0x02, 0x02,
        0x02, 0x03, 0x02, 0x02, 0x02, 0x03, 0x03, 0x03, 0x03, 0x04, 0x06, 0x04, 0x04, 0x04, 0x04,
        0x04, 0x08, 0x06, 0x06, 0x05, 0x06, 0x09, 0x08, 0x0A, 0x0A, 0x09, 0x08, 0x09, 0x09, 0x0A,
        0x0C, 0x0F, 0x0C, 0x0A, 0x0B, 0x0E, 0x0B, 0x09, 0x09, 0x0D, 0x11, 0x0D, 0x0E, 0x0F, 0x10,
        0x10, 0x11, 0x10, 0x0A, 0x0C, 0x12, 0x13, 0x12, 0x10, 0x13, 0x0F, 0x10, 0x10, 0x10, 0xFF,
        0xC0, 0x00, 0x0B, 0x08, 0x00, 0x01, 0x00, 0x01, 0x01, 0x01, 0x11, 0x00, 0xFF, 0xC4, 0x00,
        0x14, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x09, 0xFF, 0xC4, 0x00, 0x14, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xDA, 0x00, 0x08,
        0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0xD2, 0xCF, 0x20, 0xFF, 0xD9,
    ];

    fn wide_nul(s: &str) -> Vec<u8> {
        s.encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    fn hdrop_bytes(paths: &[&str]) -> Vec<u8> {
        // DROPFILES header: pFiles (20), pt (0, 0), fNC (0), fWide (1).
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&20u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 12]);
        bytes.extend_from_slice(&1u32.to_le_bytes());
        for path in paths {
            bytes.extend_from_slice(&wide_nul(path));
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes
    }

    fn hglobal_medium(bytes: &[u8]) -> Result<STGMEDIUM> {
        use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc};
        // SAFETY: allocates a moveable HGLOBAL owned by the returned STGMEDIUM.
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) }?;
        let ptr = unsafe { GlobalLock(handle) } as *mut u8;
        if !ptr.is_null() {
            // SAFETY: `handle` has room for `bytes.len()` bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
                let _ = GlobalUnlock(handle);
            }
        }
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: windows::Win32::System::Com::STGMEDIUM_0 { hGlobal: handle },
            pUnkForRelease: std::mem::ManuallyDrop::new(None),
        })
    }

    fn stream_medium(bytes: &[u8]) -> Result<STGMEDIUM> {
        use windows::Win32::UI::Shell::SHCreateMemStream;
        // SAFETY: `SHCreateMemStream` copies `bytes` into an owned COM stream.
        let stream = unsafe { SHCreateMemStream(Some(bytes)) }.ok_or_else(|| {
            windows::core::Error::from_hresult(windows::Win32::Foundation::E_OUTOFMEMORY)
        })?;
        Ok(STGMEDIUM {
            tymed: TYMED_ISTREAM.0 as u32,
            u: windows::Win32::System::Com::STGMEDIUM_0 {
                pstm: std::mem::ManuallyDrop::new(Some(stream)),
            },
            pUnkForRelease: std::mem::ManuallyDrop::new(None),
        })
    }

    fn reg_cf(name: PCWSTR) -> u16 {
        // SAFETY: registers a constant clipboard format name.
        u16::try_from(unsafe { RegisterClipboardFormatW(name) }).unwrap()
    }

    #[derive(Clone)]
    struct MockEntry {
        cf: u16,
        tymed: TYMED,
        bytes: Vec<u8>,
    }

    #[implement(IDataObject)]
    struct MockDataObject {
        entries: Vec<MockEntry>,
        get_data_calls: Rc<RefCell<Vec<u16>>>,
    }

    impl MockDataObject {
        fn object(entries: Vec<MockEntry>) -> (IDataObject, Rc<RefCell<Vec<u16>>>) {
            let calls = Rc::new(RefCell::new(Vec::new()));
            let obj = Self {
                entries,
                get_data_calls: calls.clone(),
            };
            (obj.into(), calls)
        }

        fn find(&self, fmt: *const FORMATETC) -> Option<&MockEntry> {
            // SAFETY: caller supplies a valid FORMATETC pointer.
            let fmt = unsafe { fmt.as_ref()? };
            self.entries
                .iter()
                .find(|entry| entry.cf == fmt.cfFormat && entry.tymed.0 as u32 == fmt.tymed)
        }
    }

    impl windows::Win32::System::Com::IDataObject_Impl for MockDataObject_Impl {
        fn GetData(&self, pformatetcin: *const FORMATETC) -> Result<STGMEDIUM> {
            let Some(entry) = self.find(pformatetcin) else {
                return Err(windows::core::Error::from_hresult(
                    windows::Win32::Foundation::DV_E_FORMATETC,
                ));
            };
            self.get_data_calls.borrow_mut().push(entry.cf);
            if entry.tymed == TYMED_ISTREAM {
                stream_medium(&entry.bytes)
            } else {
                hglobal_medium(&entry.bytes)
            }
        }

        fn GetDataHere(
            &self,
            _pformatetc: *const FORMATETC,
            _pmedium: *mut STGMEDIUM,
        ) -> Result<()> {
            Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::E_NOTIMPL,
            ))
        }

        fn QueryGetData(&self, pformatetc: *const FORMATETC) -> windows::core::HRESULT {
            if self.find(pformatetc).is_some() {
                windows::Win32::Foundation::S_OK
            } else {
                windows::Win32::Foundation::DV_E_FORMATETC
            }
        }

        fn GetCanonicalFormatEtc(
            &self,
            _pformatectin: *const FORMATETC,
            _pformatetcout: *mut FORMATETC,
        ) -> windows::core::HRESULT {
            windows::Win32::Foundation::DATA_S_SAMEFORMATETC
        }

        fn SetData(
            &self,
            _pformatetc: *const FORMATETC,
            _pmedium: *const STGMEDIUM,
            _frelease: windows::core::BOOL,
        ) -> Result<()> {
            Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::E_NOTIMPL,
            ))
        }

        fn EnumFormatEtc(
            &self,
            _dwdirection: u32,
        ) -> Result<windows::Win32::System::Com::IEnumFORMATETC> {
            Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::E_NOTIMPL,
            ))
        }

        fn DAdvise(
            &self,
            _pformatetc: *const FORMATETC,
            _advf: u32,
            _padvsink: Ref<windows::Win32::System::Com::IAdviseSink>,
        ) -> Result<u32> {
            Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::OLE_E_ADVISENOTSUPPORTED,
            ))
        }

        fn DUnadvise(&self, _dwconnection: u32) -> Result<()> {
            Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::OLE_E_ADVISENOTSUPPORTED,
            ))
        }

        fn EnumDAdvise(&self) -> Result<windows::Win32::System::Com::IEnumSTATDATA> {
            Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::OLE_E_ADVISENOTSUPPORTED,
            ))
        }
    }

    fn dib_rgb_1x1() -> Vec<u8> {
        let mut dib = vec![0u8; 44];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1i32.to_le_bytes());
        dib[8..12].copy_from_slice(&1i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib[20..24].copy_from_slice(&4u32.to_le_bytes());
        dib[40..44].copy_from_slice(&[0x00, 0x00, 0xFF, 0x00]); // red, zero alpha byte
        dib
    }

    fn dibv5_1x1_alpha() -> Vec<u8> {
        let mut dib = vec![0u8; 124 + 4];
        dib[0..4].copy_from_slice(&124u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1i32.to_le_bytes());
        dib[8..12].copy_from_slice(&1i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib[16..20].copy_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        dib[20..24].copy_from_slice(&4u32.to_le_bytes());
        dib[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        dib[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        dib[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes());
        dib[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes());
        dib[56..60].copy_from_slice(&0x7352_4742u32.to_le_bytes()); // LCS_sRGB
        dib[124..128].copy_from_slice(&[0x10, 0x40, 0xC0, 0x80]);
        dib
    }

    #[test]
    fn local_file_url_canonicalizes_and_rejects_remote_hosts() {
        assert_eq!(
            local_file_url("file:///C:/tmp/a%20b.obj").as_deref(),
            Some("file:///C:/tmp/a%20b.obj")
        );
        assert_eq!(
            local_file_url("FILE:///C:/tmp/notes.pdf#page=2").as_deref(),
            Some("file:///C:/tmp/notes.pdf")
        );
        assert_eq!(
            local_file_url("file://localhost/C:/tmp/notes.pdf").as_deref(),
            Some("file:///C:/tmp/notes.pdf")
        );
        for rejected in [
            "file://attacker.com/share/evil.exe",
            "file:///relative",
            "javascript:alert(1)",
            "ftp://example.com/a.zip",
            "data:text/plain,hi",
        ] {
            assert_eq!(local_file_url(rejected), None, "{rejected}");
        }
        let too_long = format!(
            "file:///C:/{}.txt",
            "a".repeat(nsh_core::open_url::MAX_URL_LEN)
        );
        assert_eq!(local_file_url(&too_long), None);

        let local = classify(Vec::new(), Some("file:///C:/tmp/a%20b.obj"));
        assert_eq!(local.uris, ["file:///C:/tmp/a%20b.obj"]);
        assert!(local.links.is_empty());
        assert_eq!(
            local.drag_payload(),
            EventPayload::FileDrop(vec!["file:///C:/tmp/a%20b.obj".to_owned()])
        );
        assert!(classify(Vec::new(), Some("file://attacker.com/share/a.txt")).is_empty());
    }

    #[test]
    fn browser_file_url_drops_as_file_drop() {
        let cf_url_w = reg_cf(CFSTR_INETURLW);
        let (data, _) = MockDataObject::object(vec![MockEntry {
            cf: cf_url_w,
            tymed: TYMED_HGLOBAL,
            bytes: wide_nul("file:///C:/tmp/a%20b.obj"),
        }]);
        let (accepted, entered) = read_enter(&data);
        assert!(accepted);
        assert_eq!(entered.uris, ["file:///C:/tmp/a%20b.obj"]);
        assert!(entered.links.is_empty());
        assert_eq!(
            entered.drag_payload(),
            EventPayload::FileDrop(vec!["file:///C:/tmp/a%20b.obj".to_owned()])
        );

        let at = nsh_core::prelude::point(Points(10.0), Points(20.0));
        match read_drop(&data) {
            DropData::Urls(offered) => assert_eq!(
                offered.drop_payload(at),
                EventPayload::FileDropAt {
                    uris: vec!["file:///C:/tmp/a%20b.obj".to_owned()],
                    page_position: at,
                }
            ),
            _ => panic!("expected file URLs drop"),
        }
    }

    #[test]
    fn inline_png_hglobal_and_istream_skip_getdata_on_enter_and_deliver_file() {
        let cf_png = reg_cf(windows::core::w!("PNG"));
        let at = nsh_core::prelude::point(Points(5.0), Points(6.0));
        for tymed in [TYMED_HGLOBAL, TYMED_ISTREAM] {
            let (data, calls) = MockDataObject::object(vec![MockEntry {
                cf: cf_png,
                tymed,
                bytes: RED_1X1_PNG.to_vec(),
            }]);
            let (accepted, entered) = read_enter(&data);
            assert!(accepted);
            assert!(entered.uris.is_empty());
            assert_eq!(entered.mime_types, ["image/png"]);
            assert!(calls.borrow().is_empty(), "DragEnter must not call GetData");

            let DropData::Image {
                image,
                fallback_link,
            } = read_drop(&data)
            else {
                panic!("expected inline image drop");
            };
            assert!(fallback_link.is_none());
            let Some(EventPayload::FileContents(contents)) =
                build_image_payload(image, fallback_link, at)
            else {
                panic!("expected FileContents payload");
            };
            assert!(contents.uris.is_empty());
            assert!(contents.links.is_empty());
            assert_eq!(contents.mime_types, ["image/png"]);
            assert_eq!(contents.page_position, Some(at));
            assert_eq!(contents.files.len(), 1);
            let file = &contents.files[0];
            assert_eq!(file.name, "image-1.png");
            assert_eq!(file.mime, "image/png");
            assert_eq!(&*file.data, RED_1X1_PNG);
            assert_eq!(file.size.width.0, 1);
            assert_eq!(file.size.height.0, 1);
        }
    }

    #[test]
    fn inline_image_beats_web_link_and_invalid_bytes_fall_back_to_link() {
        let cf_jpeg = reg_cf(windows::core::w!("JPEG"));
        let cf_png = reg_cf(windows::core::w!("PNG"));
        let cf_url_w = reg_cf(CFSTR_INETURLW);
        let at = nsh_core::prelude::point(Points(1.0), Points(2.0));

        let (data, _) = MockDataObject::object(vec![
            MockEntry {
                cf: cf_jpeg,
                tymed: TYMED_HGLOBAL,
                bytes: WHITE_1X1_JPEG.to_vec(),
            },
            MockEntry {
                cf: cf_url_w,
                tymed: TYMED_HGLOBAL,
                bytes: wide_nul("https://example.com/photo.jpg"),
            },
        ]);
        let (accepted, entered) = read_enter(&data);
        assert!(accepted);
        assert_eq!(entered.mime_types, ["image/jpeg"]);
        assert!(entered.links.is_empty());

        let DropData::Image {
            image,
            fallback_link,
        } = read_drop(&data)
        else {
            panic!("expected inline JPEG");
        };
        let Some(EventPayload::FileContents(contents)) =
            build_image_payload(image, fallback_link, at)
        else {
            panic!("expected FileContents");
        };
        assert!(contents.links.is_empty());
        assert_eq!(contents.files[0].name, "image-1.jpg");
        assert_eq!(contents.files[0].mime, "image/jpeg");

        // Invalid PNG bytes beside a valid web link fall back to the link on drop.
        let (corrupt, _) = MockDataObject::object(vec![
            MockEntry {
                cf: cf_png,
                tymed: TYMED_HGLOBAL,
                bytes: b"not really a png".to_vec(),
            },
            MockEntry {
                cf: cf_url_w,
                tymed: TYMED_HGLOBAL,
                bytes: wide_nul("https://example.com/page"),
            },
        ]);
        match read_drop(&corrupt) {
            DropData::Urls(offered) => {
                assert!(offered.uris.is_empty());
                assert_eq!(offered.links, ["https://example.com/page"]);
            }
            _ => panic!("expected link fallback"),
        }
    }

    #[test]
    fn dib_and_dibv5_convert_to_png_preserving_v5_alpha() {
        let at = nsh_core::prelude::point(Points(3.0), Points(4.0));
        let cases = [
            (CF_DIB.0, dib_rgb_1x1(), [255, 0, 0, 255]),
            (CF_DIBV5.0, dibv5_1x1_alpha(), [0xC0, 0x40, 0x10, 0x80]),
        ];
        for (cf, bytes, expected_rgba) in cases {
            let (data, calls) = MockDataObject::object(vec![MockEntry {
                cf,
                tymed: TYMED_HGLOBAL,
                bytes,
            }]);
            let (accepted, entered) = read_enter(&data);
            assert!(accepted);
            assert_eq!(entered.mime_types, ["image/png"]);
            assert!(calls.borrow().is_empty());

            let DropData::Image {
                image,
                fallback_link,
            } = read_drop(&data)
            else {
                panic!("expected DIB image drop");
            };
            let Some(EventPayload::FileContents(contents)) =
                build_image_payload(image, fallback_link, at)
            else {
                panic!("expected FileContents");
            };
            let file = &contents.files[0];
            assert_eq!(file.name, "image-1.png");
            assert_eq!(file.mime, "image/png");
            assert!(file.data.starts_with(b"\x89PNG\r\n\x1a\n"));
            let decoded = image::load_from_memory(&file.data).unwrap().into_rgba8();
            assert_eq!(decoded.get_pixel(0, 0).0, expected_rgba);
        }
    }

    #[test]
    fn unreadable_hdrop_falls_back_to_image_with_stem_while_readable_keeps_uris() {
        let cf_png = reg_cf(windows::core::w!("PNG"));
        let at = nsh_core::prelude::point(Points(2.0), Points(2.0));

        let (unreadable, _) = MockDataObject::object(vec![
            MockEntry {
                cf: CF_HDROP.0,
                tymed: TYMED_HGLOBAL,
                bytes: hdrop_bytes(&[r"C:\nonexistent-nsh-drop\chat photo.bmp"]),
            },
            MockEntry {
                cf: cf_png,
                tymed: TYMED_HGLOBAL,
                bytes: RED_1X1_PNG.to_vec(),
            },
        ]);
        let (accepted, entered) = read_enter(&unreadable);
        assert!(accepted);
        assert!(entered.uris.is_empty());
        assert_eq!(entered.mime_types, ["image/png"]);
        let DropData::Image {
            image,
            fallback_link,
        } = read_drop(&unreadable)
        else {
            panic!("expected inline image fallback");
        };
        let Some(EventPayload::FileContents(contents)) =
            build_image_payload(image, fallback_link, at)
        else {
            panic!("expected FileContents");
        };
        assert_eq!(contents.files[0].name, "chat photo.png");

        // Unreadable CF_HDROP beside corrupt inline image bytes preserves the URI.
        let (unreadable_corrupt, _) = MockDataObject::object(vec![
            MockEntry {
                cf: CF_HDROP.0,
                tymed: TYMED_HGLOBAL,
                bytes: hdrop_bytes(&[r"C:\nonexistent-nsh-drop\chat photo.bmp"]),
            },
            MockEntry {
                cf: cf_png,
                tymed: TYMED_HGLOBAL,
                bytes: b"not a valid png".to_vec(),
            },
        ]);
        match read_drop(&unreadable_corrupt) {
            DropData::Urls(offered) => {
                assert_eq!(
                    offered.uris,
                    ["file:///C:/nonexistent-nsh-drop/chat%20photo.bmp"]
                );
                assert!(offered.mime_types.is_empty());
                assert!(offered.links.is_empty());
            }
            _ => panic!("expected unreadable CF_HDROP URI fallback"),
        }

        let temp_path =
            std::env::temp_dir().join(format!("nsh-file-drop-readable-{}.png", std::process::id()));
        std::fs::write(&temp_path, RED_1X1_PNG).unwrap();
        let expected_uri: String = url::Url::from_file_path(&temp_path).unwrap().into();
        let (readable, _) = MockDataObject::object(vec![
            MockEntry {
                cf: CF_HDROP.0,
                tymed: TYMED_HGLOBAL,
                bytes: hdrop_bytes(&[&temp_path.to_string_lossy()]),
            },
            MockEntry {
                cf: cf_png,
                tymed: TYMED_HGLOBAL,
                bytes: RED_1X1_PNG.to_vec(),
            },
        ]);
        let (accepted, entered) = read_enter(&readable);
        assert!(accepted);
        assert_eq!(entered.uris, [expected_uri.as_str()]);
        assert!(entered.mime_types.is_empty());
        match read_drop(&readable) {
            DropData::Urls(offered) => {
                assert_eq!(offered.uris, [expected_uri]);
                assert!(offered.mime_types.is_empty());
            }
            _ => panic!("expected readable CF_HDROP URIs"),
        }
        let _ = std::fs::remove_file(temp_path);
    }

    #[test]
    fn oversized_image_medium_reports_too_large() {
        let cf_png = reg_cf(windows::core::w!("PNG"));
        let at = nsh_core::prelude::point(Points(0.0), Points(0.0));
        for tymed in [TYMED_HGLOBAL, TYMED_ISTREAM] {
            let (data, _) = MockDataObject::object(vec![MockEntry {
                cf: cf_png,
                tymed,
                bytes: RED_1X1_PNG.to_vec(),
            }]);
            let DropData::Image {
                image,
                fallback_link,
            } = read_drop_limited(&data, 16)
            else {
                panic!("expected TooLarge image");
            };
            let Some(EventPayload::FileContents(contents)) =
                build_image_payload(image, fallback_link, at)
            else {
                panic!("expected FileContents");
            };
            assert_eq!(
                contents.files[0].status,
                nsh_core::picker::PickedStatus::TooLarge
            );
            assert!(contents.files[0].data.is_empty());
            assert!(contents.files[0].len > 16);
        }
    }
}
