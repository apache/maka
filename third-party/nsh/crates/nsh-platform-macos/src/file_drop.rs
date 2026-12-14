//! AppKit file and web-link drops, routed by the same hit testing as pointer input.
//!
//! A drag offers local files (`public.file-url`: Finder, a screenshot's
//! thumbnail), which drop as their URLs, or only promises files
//! (`NSFilePromiseReceiver`: an image dragged out of a page in Safari or
//! Chrome, Mail's attachments), which are written to a folder of their
//! own once dropped and handed over as their contents (`files`), as on the
//! Web. Other sources, chat apps among them, offer a picture as its data
//! alone, or beside the URL of a file this app cannot read (one in the
//! source's own container): the picture drops as its contents (`files`)
//! too, as a paste takes it ([`crate::system::pasted`]). Such sources may
//! offer only the generic operation, not a copy, and a drop takes either.
//! A browser link offered as `public.url` drops in `links` when that
//! pasteboard item offers no file.
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    ptr::NonNull,
    sync::{Arc, Mutex},
};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueGlobalPriority, GlobalQueueIdentifier};
use nsh_core::{
    EventKind, EventPayload, FileContents,
    geometry::{Point, Points, point},
    picker::{FilePickRequest, PickedFile, finish_files, read_picked_files},
    platform::web_link,
};
use objc2::{
    ClassType, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, ProtocolObject},
};
use objc2_app_kit::{
    NSDragOperation, NSDraggingInfo, NSFilePromiseReceiver, NSPasteboard, NSPasteboardItem, NSView,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSOperationQueue, NSString, NSURL};

use crate::{
    input,
    surface::Surface,
    system::{IMAGE_TYPES, prefer_file_url, to_png},
    view::NshView,
};

const FILE_URL: &str = "public.file-url";
const WEB_URL: &str = "public.url";

#[derive(Default)]
pub(crate) struct State {
    target: RefCell<Option<NshView>>,
    metadata: RefCell<DragMetadata>,
    /// The queue promised files are read on, kept while they are written.
    promise_queue: std::cell::OnceCell<Retained<NSOperationQueue>>,
    destinations: RefCell<Destinations>,
}

#[derive(Default)]
struct Destinations {
    /// The views that take drops, by id (a table that follows the views
    /// alive, not every id made).
    enabled: nsh_core::id_table::IdTable<()>,
}
impl Destinations {
    fn set(&mut self, id: nsh_core::NodeId, enabled: bool) -> Option<bool> {
        let index = id as usize;
        if self.enabled.contains(index) == enabled {
            return None;
        }
        let before = self.count() != 0;
        if enabled {
            self.enabled.insert(index, ());
        } else {
            self.enabled.remove(index);
        }
        let after = self.count() != 0;
        (before != after).then_some(after)
    }

    fn count(&self) -> usize {
        self.enabled.len()
    }
}

pub(crate) fn events_changed(surface: &Surface, view: &NshView) {
    let enabled = view.state().events.contains(EventKind::FileDrop);
    destination_changed(surface, view.id(), enabled);
}

pub(crate) fn deleted(surface: &Surface, id: nsh_core::NodeId) {
    destination_changed(surface, id, false);
}

fn destination_changed(surface: &Surface, id: nsh_core::NodeId, enabled: bool) {
    let registration = surface.file_drop.destinations.borrow_mut().set(id, enabled);
    match registration {
        Some(true) => {
            register(surface.root.ns());
            for root in crate::window::roots(surface) {
                register(root.ns());
            }
        }
        Some(false) => {
            surface.root.ns().unregisterDraggedTypes();
            for root in crate::window::roots(surface) {
                root.ns().unregisterDraggedTypes();
            }
        }
        None => {}
    }
    if !enabled {
        invalidate(surface, id);
    }
}

pub(crate) fn reset(surface: &Surface) {
    clear(surface);
    if surface.file_drop.destinations.borrow().count() > 0 {
        surface.root.ns().unregisterDraggedTypes();
    }
    *surface.file_drop.destinations.borrow_mut() = Destinations::default();
}

/// Whether a view of the surface takes file drops: a window's root view
/// made later registers then ([`crate::window`]).
pub(crate) fn accepting(surface: &Surface) -> bool {
    surface.file_drop.destinations.borrow().count() > 0
}

pub(crate) fn register(view: &NSView) {
    let mut kinds = vec![NSString::from_str(FILE_URL), NSString::from_str(WEB_URL)];
    kinds.extend(IMAGE_TYPES.iter().map(|(_, kind)| NSString::from_str(kind)));
    kinds.extend(NSFilePromiseReceiver::readableDraggedTypes().to_vec());
    let kinds = kinds.iter().map(|k| &**k).collect::<Vec<_>>();
    view.registerForDraggedTypes(&NSArray::from_slice(&kinds));
}

#[derive(Clone, Debug, Default, PartialEq)]
struct DropUrls {
    uris: Vec<String>,
    links: Vec<String>,
}

impl DropUrls {
    fn contents(
        self,
        files: Vec<PickedFile>,
        mime_types: Vec<String>,
        at: Option<Point<Points>>,
    ) -> Box<FileContents> {
        Box::new(
            FileContents::new(files, mime_types, at)
                .with_uris(self.uris)
                .with_links(self.links),
        )
    }

    fn drop_payload(self, at: Point<Points>) -> EventPayload {
        if self.links.is_empty() {
            EventPayload::FileDropAt {
                uris: self.uris,
                page_position: at,
            }
        } else {
            EventPayload::FileContents(self.contents(Vec::new(), Vec::new(), Some(at)))
        }
    }
}

#[derive(Default)]
struct DragMetadata {
    urls: DropUrls,
    mime_types: Vec<String>,
}

impl DragMetadata {
    fn offered(&self) -> bool {
        !self.urls.uris.is_empty() || !self.urls.links.is_empty() || !self.mime_types.is_empty()
    }

    fn entered_payload(&self) -> EventPayload {
        if self.urls.links.is_empty() && !self.urls.uris.is_empty() {
            EventPayload::FileDrop(self.urls.uris.clone())
        } else {
            EventPayload::FileContents(self.urls.clone().contents(
                Vec::new(),
                self.mime_types.clone(),
                None,
            ))
        }
    }
}

fn offered(surface: &Surface) -> bool {
    surface.file_drop.metadata.borrow().offered()
}

/// The operation a drop makes when the drag's source allows
/// `mask`: a copy, else the generic operation, all some sources offer;
/// never a move, which has the source remove what it dragged, or a link.
fn drop_operation(mask: NSDragOperation) -> NSDragOperation {
    if mask.contains(NSDragOperation::Copy) {
        NSDragOperation::Copy
    } else if mask.contains(NSDragOperation::Generic) {
        NSDragOperation::Generic
    } else {
        NSDragOperation::None
    }
}

/// [`drop_operation`] for `sender`'s drag.
fn operation(sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
    drop_operation(sender.draggingSourceOperationMask())
}

fn target(surface: &Surface, sender: &ProtocolObject<dyn NSDraggingInfo>) -> Option<NshView> {
    if operation(sender).is_empty() {
        return None;
    }
    let point = input::event_root(surface)
        .ns()
        .convertPoint_fromView(sender.draggingLocation(), None);
    input::file_drop_target(surface, point.x as f32, point.y as f32)
}

fn set_target(surface: &Surface, target: Option<NshView>) {
    let mut current = surface.file_drop.target.borrow_mut();
    if current.as_ref().map(NshView::id) == target.as_ref().map(NshView::id) {
        return;
    }
    if let Some(previous) = current.take()
        && previous.state().events.contains(EventKind::FileDragLeave)
    {
        surface.event(previous.id(), EventKind::FileDragLeave, EventPayload::None);
    }
    if let Some(next) = &target
        && next.state().events.contains(EventKind::FileDragEnter)
    {
        let payload = surface.file_drop.metadata.borrow().entered_payload();
        surface.event(next.id(), EventKind::FileDragEnter, payload);
    }
    *current = target;
}

pub(crate) fn clear(surface: &Surface) {
    *surface.file_drop.metadata.borrow_mut() = DragMetadata::default();
    set_target(surface, None);
}

pub(crate) fn invalidate(surface: &Surface, id: nsh_core::NodeId) {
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

pub(crate) fn begin(
    surface: &Surface,
    sender: &ProtocolObject<dyn NSDraggingInfo>,
) -> NSDragOperation {
    if surface.input_paused.get() {
        return NSDragOperation::None;
    }
    *surface.file_drop.metadata.borrow_mut() = drag_offers(&sender.draggingPasteboard()).metadata();
    update(surface, sender)
}

pub(crate) fn update(
    surface: &Surface,
    sender: &ProtocolObject<dyn NSDraggingInfo>,
) -> NSDragOperation {
    if surface.input_paused.get() {
        set_target(surface, None);
        return NSDragOperation::None;
    }
    let next = if offered(surface) {
        target(surface, sender)
    } else {
        None
    };
    let operation = if next.is_some() {
        operation(sender)
    } else {
        NSDragOperation::None
    };
    set_target(surface, next);
    operation
}

pub(crate) fn perform(surface: &Surface, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
    if surface.input_paused.get() || operation(sender).is_empty() {
        clear(surface);
        return false;
    }
    let point = input::event_root(surface)
        .ns()
        .convertPoint_fromView(sender.draggingLocation(), None);
    let (x, y) = (point.x as f32, point.y as f32);
    perform_board(surface, x, y, &sender.draggingPasteboard())
}

fn perform_board(surface: &Surface, x: f32, y: f32, board: &NSPasteboard) -> bool {
    let drag = drag_offers(board);
    let Some(destination) = input::file_drop_target(surface, x, y) else {
        clear(surface);
        return false;
    };
    let at = point(Points(x), Points(y));
    if drag.contents.is_empty() {
        if drag.urls.uris.is_empty() && drag.urls.links.is_empty() {
            clear(surface);
            return false;
        }
        drop_urls(surface, destination, at, drag.urls);
        return true;
    }
    clear(surface);
    let (pending, receivers) = drag.take_contents(board);
    if receivers.is_empty() {
        drop_contents(surface, destination.id(), at, pending)
    } else {
        drop_promises(surface, destination.id(), at, receivers, pending)
    }
}

/// What one item of a drag drops as.
#[derive(Debug, PartialEq)]
enum Offer {
    /// A local file or directory, by its URL.
    Uri(String),
    Promise(Retained<NSFilePromiseReceiver>),
    /// A picture as its data: that of pasteboard item `item`, of the first
    /// of `kinds` (those of [`IMAGE_TYPES`] it offers, in that order) that
    /// has data, named after the item's file if it names one.
    Picture {
        item: usize,
        kinds: Vec<&'static str>,
        name: Option<String>,
    },
}

/// What the pasteboard item at `item` drops as, from the local file it
/// names (`uri`) and the types it offers (`types`), as a paste takes an
/// item ([`crate::system::pasted`]): its file when `readable` says this app
/// can read it where it is (a directory counts), when the item offers no
/// picture, or when Finder put it there (with the file's icon, no picture
/// of it); else its pictures of [`IMAGE_TYPES`]. `readable` is only
/// asked when the item also offers a picture, which spares probing each
/// file of a Finder drag. An item with neither is left out.
fn offer(
    item: usize,
    uri: Option<String>,
    types: &[String],
    readable: impl FnOnce(&Path) -> bool,
) -> Option<Offer> {
    let offers = |kind: &str| types.iter().any(|offered| offered == kind);
    let kinds = picture_kinds(types).collect::<Vec<_>>();
    if kinds.is_empty() {
        return uri.map(Offer::Uri);
    }
    let path = uri.as_deref().and_then(nsh_core::access::file_url_path);
    if let Some(uri) = uri
        && (offers("com.apple.finder.node")
            || offers("com.apple.finder.noderef")
            || path.as_deref().is_none_or(readable))
    {
        return Some(Offer::Uri(uri));
    }
    let name = path.and_then(|path| {
        path.file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
    });
    Some(Offer::Picture { item, kinds, name })
}

fn picture_kinds(types: &[String]) -> impl Iterator<Item = &'static str> {
    IMAGE_TYPES
        .iter()
        .map(|(_, kind)| *kind)
        .filter(|kind| types.iter().any(|offered| offered == *kind))
}

#[derive(Default)]
struct DragOffers {
    urls: DropUrls,
    contents: Vec<Offer>,
}

impl DragOffers {
    fn metadata(&self) -> DragMetadata {
        DragMetadata {
            urls: self.urls.clone(),
            mime_types: offered_types(&self.contents),
        }
    }

    fn take_contents(
        self,
        board: &NSPasteboard,
    ) -> (ContentsDrop, Vec<(usize, Retained<NSFilePromiseReceiver>)>) {
        let request = FilePickRequest::new(true, 0);
        let pending = ContentsDrop {
            urls: self.urls,
            taken: take(board, &self.contents, request.limit as usize),
            written: Vec::new(),
        };
        let receivers = self
            .contents
            .into_iter()
            .enumerate()
            .filter_map(|(order, offer)| match offer {
                Offer::Promise(receiver) => Some((order, receiver)),
                _ => None,
            })
            .collect();
        (pending, receivers)
    }
}

struct ItemOffer {
    file: Option<Offer>,
    link: Option<String>,
    offers_promise: bool,
    receiver: Option<Retained<NSFilePromiseReceiver>>,
}

fn drag_offers(board: &NSPasteboard) -> DragOffers {
    let file = NSString::from_str(FILE_URL);
    let web_url = NSString::from_str(WEB_URL);
    let promise_types = NSFilePromiseReceiver::readableDraggedTypes();
    let change_count = board.changeCount();
    let items = board.pasteboardItems();
    let items = items
        .as_ref()
        .into_iter()
        .flat_map(|items| items.iter())
        .enumerate()
        .map(|(index, item)| {
            let uri = item
                .stringForType(&file)
                .and_then(|uri| local_file_uri(&uri));
            let types = item
                .types()
                .iter()
                .map(|kind| kind.to_string())
                .collect::<Vec<_>>();
            let file = offer(index, uri, &types, prefer_file_url);
            let link = if file.is_none() && types.iter().any(|kind| kind == WEB_URL) {
                item.stringForType(&web_url)
                    .and_then(|url| web_link(&url.to_string()))
            } else {
                None
            };
            ItemOffer {
                file,
                link,
                offers_promise: item.availableTypeFromArray(&promise_types).is_some(),
                receiver: None,
            }
        })
        .collect();
    select_offers(board, change_count, items)
}

fn select_offers(
    board: &NSPasteboard,
    change_count: isize,
    mut items: Vec<ItemOffer>,
) -> DragOffers {
    if items.iter().any(|item| item.link.is_some()) && items.iter().any(|item| item.offers_promise)
    {
        if let Some(receivers) = indexed_promises(board, change_count, &items) {
            for (index, receiver) in receivers {
                items[index].receiver = Some(receiver);
            }
        } else {
            let contents = promises(board);
            if !contents.is_empty() {
                let links = items
                    .into_iter()
                    .filter(|item| !item.offers_promise)
                    .filter_map(|item| item.link)
                    .collect();
                return DragOffers {
                    urls: DropUrls {
                        links,
                        ..DropUrls::default()
                    },
                    contents,
                };
            }
        }
    }

    if !items
        .iter()
        .any(|item| item.link.is_some() && item.receiver.is_none())
    {
        let offers = items
            .into_iter()
            .filter_map(|item| item.file)
            .collect::<Vec<_>>();
        if let Some(uris) = uris_of(&offers) {
            return DragOffers {
                urls: DropUrls {
                    uris,
                    ..DropUrls::default()
                },
                contents: Vec::new(),
            };
        }
        let promises = promises(board);
        return DragOffers {
            urls: DropUrls::default(),
            contents: if promises.is_empty() {
                offers
            } else {
                promises
            },
        };
    }

    let mut drag = DragOffers::default();
    for item in items {
        match (item.file, item.receiver) {
            (Some(Offer::Uri(uri)), _) => drag.urls.uris.push(uri),
            (_, Some(receiver)) => drag.contents.push(Offer::Promise(receiver)),
            (Some(picture), None) => drag.contents.push(picture),
            (None, None) => drag.urls.links.extend(item.link),
        }
    }
    drag
}

/// The URLs of `offers`, when all are files.
fn uris_of(offers: &[Offer]) -> Option<Vec<String>> {
    let uris = offers
        .iter()
        .map(|offer| match offer {
            Offer::Uri(uri) => Some(uri.clone()),
            Offer::Promise(_) | Offer::Picture { .. } => None,
        })
        .collect::<Option<Vec<_>>>()?;
    (!uris.is_empty()).then_some(uris)
}

/// The MIME types of `offers` before the drop, for `onFileDragEnter`: a
/// file's by its name, a promise's by its advertised type, or a picture's
/// as it drops.
fn offered_types(offers: &[Offer]) -> Vec<String> {
    let mut types = Vec::new();
    for offer in offers {
        match offer {
            Offer::Uri(uri) => types.push(nsh_core::platform::file_mime_type(uri).to_owned()),
            Offer::Promise(receiver) => types.extend(
                receiver
                    .fileTypes()
                    .iter()
                    .map(|kind| mime_type(&kind.to_string())),
            ),
            Offer::Picture { kinds, .. } => types.push(picture_type(kinds[0]).0.to_owned()),
        }
    }
    types
}

/// The MIME type and file extension a picture of pasteboard type `kind`
/// drops as: TIFF (AppKit's own) and BMP as PNG, as a paste takes them.
fn picture_type(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "public.jpeg" => ("image/jpeg", "jpg"),
        "com.compuserve.gif" => ("image/gif", "gif"),
        "org.webmproject.webp" => ("image/webp", "webp"),
        _ => ("image/png", "png"),
    }
}

/// A picture's `bytes`, of pasteboard type `kind`, as [`picture_type`]
/// says it drops: `None` when they are empty or cannot be converted.
fn picture_data(kind: &str, bytes: Vec<u8>) -> Option<Vec<u8>> {
    if bytes.is_empty() {
        return None;
    }
    match kind {
        "public.tiff" | "com.microsoft.bmp" => to_png(&bytes),
        _ => Some(bytes),
    }
}

/// What a drop of contents takes from the drag's pasteboard, on the main
/// thread ([`take`]), to be read and converted off it ([`contents_of`]).
#[derive(Debug, PartialEq)]
enum Taken {
    /// A file, by where it is.
    File(PathBuf),
    /// A picture's `bytes`, of pasteboard type `kind`, and the name it drops
    /// under, without its extension.
    Picture {
        kind: &'static str,
        stem: String,
        bytes: Vec<u8>,
    },
}

/// What `offers` drop from `board`, in their order: each file's path, and
/// each picture's data of the first of its types that has some (copied
/// here: a pasteboard is read on the main thread). Only the first `limit`
/// pictures are copied: no more than `limit` files drop. A picture with no
/// data is left out.
fn take(board: &NSPasteboard, offers: &[Offer], limit: usize) -> Vec<(usize, Taken)> {
    let items = board.pasteboardItems();
    let mut taken = Vec::new();
    let mut pictures = 0;
    for (n, offer) in offers.iter().enumerate() {
        let data = match offer {
            Offer::Uri(uri) => nsh_core::access::file_url_path(uri).map(Taken::File),
            Offer::Promise(_) => None,
            Offer::Picture { .. } if pictures == limit => None,
            Offer::Picture { item, kinds, name } => {
                let item = items.as_ref().and_then(|items| items.iter().nth(*item));
                let data = kinds.iter().find_map(|kind| {
                    let data = item.as_ref()?.dataForType(&NSString::from_str(kind))?;
                    (data.length() > 0).then(|| (*kind, data.to_vec()))
                });
                let Some((kind, bytes)) = data else {
                    log::warn!("a dropped picture ({kinds:?}) has no data to read");
                    continue;
                };
                pictures += 1;
                Some(Taken::Picture {
                    kind,
                    stem: name.clone().unwrap_or_else(|| format!("image-{}", n + 1)),
                    bytes,
                })
            }
        };
        taken.extend(data.map(|data| (n, data)));
    }
    taken
}

/// The contents of what a drop took ([`take`]), in its order, until
/// `request`'s limit is reached: each file read where it is, each picture
/// as [`picture_type`] says it drops. What is not a regular file
/// (a directory, a pipe, a device, whose reading may never end) and what
/// cannot be read or converted are left out. Off the main thread: it reads
/// files and converts pictures.
fn contents_of(
    taken: impl IntoIterator<Item = Taken>,
    request: &FilePickRequest,
) -> Vec<PickedFile> {
    let limit = request.limit.max(1) as usize;
    let mut files = Vec::new();
    for taken in taken {
        if files.len() == limit {
            break;
        }
        match taken {
            Taken::File(path) => {
                if path.metadata().is_ok_and(|meta| meta.is_file()) {
                    files.extend(read_picked_files(&[path], request));
                }
            }
            Taken::Picture { kind, stem, bytes } => {
                let Some(data) = picture_data(kind, bytes) else {
                    log::warn!("a dropped picture ({kind}) cannot be read");
                    continue;
                };
                let (mime, ext) = picture_type(kind);
                files.push(PickedFile::new(
                    format!("{stem}.{ext}"),
                    mime,
                    nsh_core::image::ImageData::from(data),
                ));
            }
        }
    }
    finish_files(request, files)
}

#[derive(Default)]
struct ContentsDrop {
    urls: DropUrls,
    taken: Vec<(usize, Taken)>,
    /// Those written so far (`None`: failed), with their promise's order.
    written: Vec<(usize, Option<PathBuf>)>,
}

impl ContentsDrop {
    fn finish(mut self, at: Point<Points>) -> Option<Box<FileContents>> {
        let files = if self.urls.links.is_empty() && !self.written.is_empty() {
            self.written.sort_by_key(|(order, _)| *order);
            let paths = self
                .written
                .into_iter()
                .filter_map(|(_, path)| path)
                .collect::<Vec<_>>();
            read_promised(&paths)
        } else {
            self.taken.extend(
                self.written
                    .into_iter()
                    .filter_map(|(order, path)| path.map(|path| (order, Taken::File(path)))),
            );
            self.taken.sort_by_key(|(order, _)| *order);
            let request = FilePickRequest::new(true, 0);
            contents_of(self.taken.into_iter().map(|(_, taken)| taken), &request)
        };
        if files.is_empty() && self.urls.links.is_empty() {
            return None;
        }
        let mime_types = files.iter().map(|file| file.mime.clone()).collect();
        Some(self.urls.contents(files, mime_types, Some(at)))
    }
}

fn drop_contents(
    surface: &Surface,
    id: nsh_core::NodeId,
    at: Point<Points>,
    pending: ContentsDrop,
) -> bool {
    if pending.taken.is_empty() && pending.urls.links.is_empty() {
        return false;
    }
    let (key, generation) = (surface.key(), surface.generation());
    surface
        .pending_drops
        .set(surface.pending_drops.get().saturating_add(1));
    DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
        DispatchQueueGlobalPriority::Default,
    ))
    .exec_async(move || {
        let contents = pending.finish(at);
        DispatchQueue::main().exec_async(move || {
            let Some(surface) = Surface::with_key(key).filter(|s| s.generation() == generation)
            else {
                return;
            };
            if let Some(contents) = contents {
                surface.event(
                    id,
                    EventKind::FileDrop,
                    EventPayload::FileContents(contents),
                );
            }
            surface
                .pending_drops
                .set(surface.pending_drops.get().saturating_sub(1));
            surface.wake_drop_waiter();
        });
    });
    true
}

/// Whether the destination took the promises or their fallback contents.
/// The files are written into a temporary folder, read on AppKit's queue
/// and delivered beside the other items after each receiver has reported
/// its advertised files. The folder is removed when AppKit releases the readers.
fn drop_promises(
    surface: &Surface,
    id: nsh_core::NodeId,
    at: Point<Points>,
    receivers: Vec<(usize, Retained<NSFilePromiseReceiver>)>,
    pending: ContentsDrop,
) -> bool {
    let Some(control) = surface.event_control() else {
        return false;
    };
    let (receivers, expected): (Vec<_>, Vec<_>) = receivers
        .into_iter()
        .filter_map(|(order, receiver)| {
            let count = receiver.fileTypes().count();
            (count > 0).then_some((receiver, (order, count)))
        })
        .unzip();
    if receivers.is_empty() {
        return drop_contents(surface, id, at, pending);
    }
    let Some(folder) = promise_folder() else {
        return false;
    };
    let Some(folder_url) = folder
        .to_str()
        .map(|path| NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), true))
    else {
        remove_promise_folder(&folder);
        return false;
    };
    let delivery = Arc::new(PromisedDrop {
        at,
        folder,
        pending: Mutex::new(Some(PendingPromises::new(expected, pending))),
        deliver: Box::new(move |contents| {
            control.dispatch_event(
                id,
                EventKind::FileDrop,
                EventPayload::FileContents(contents),
            );
        }),
    });
    let queue = surface
        .file_drop
        .promise_queue
        .get_or_init(NSOperationQueue::new);
    for (slot, receiver) in receivers.into_iter().enumerate() {
        let delivery = delivery.clone();
        let reader = RcBlock::new(move |url: NonNull<NSURL>, error: *mut NSError| {
            // SAFETY: AppKit hands the reader a valid URL.
            let url = unsafe { url.as_ref() };
            let path = if error.is_null() {
                url.path().map(|path| PathBuf::from(path.to_string()))
            } else {
                // SAFETY: a non-null error is a valid `NSError`.
                let error = unsafe { &*error };
                log::warn!(
                    "a dropped file was not written: {}",
                    error.localizedDescription()
                );
                None
            };
            delivery.written(slot, path);
        });
        // SAFETY: an empty options dictionary; the reader only moves
        // `Send` data between AppKit's queue and the engine.
        unsafe {
            receiver.receivePromisedFilesAtDestination_options_operationQueue_reader(
                &folder_url,
                &NSDictionary::new(),
                queue,
                &reader,
            );
        }
    }
    true
}

struct PendingPromises {
    /// Each receiver's drag order and remaining advertised callbacks.
    receivers: Vec<(usize, usize)>,
    remaining: usize,
    contents: ContentsDrop,
}

impl PendingPromises {
    fn new(receivers: Vec<(usize, usize)>, contents: ContentsDrop) -> Self {
        let remaining = receivers.iter().map(|(_, count)| count).sum();
        Self {
            receivers,
            remaining,
            contents,
        }
    }
}

/// Files promised by a drop, gathered as AppKit writes them.
struct PromisedDrop {
    /// Where they were let go, in the event root's coordinates.
    at: Point<Points>,
    /// The folder they are written to.
    folder: PathBuf,
    pending: Mutex<Option<PendingPromises>>,
    /// Hands the files read to the view they were dropped on.
    deliver: Box<dyn Fn(Box<FileContents>) + Send + Sync>,
}

impl PromisedDrop {
    /// One promised file was written (`Some`) or failed (`None`). Legacy
    /// providers can call back more times than their advertised file count.
    fn written(&self, slot: usize, path: Option<PathBuf>) {
        let contents = {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let Some(drop) = pending.as_mut() else {
                return;
            };
            let (order, remaining) = &mut drop.receivers[slot];
            if *remaining == 0 {
                return;
            }
            *remaining -= 1;
            drop.contents.written.push((*order, path));
            drop.remaining -= 1;
            if drop.remaining != 0 {
                return;
            }
            pending.take().unwrap().contents
        };
        if let Some(contents) = contents.finish(self.at) {
            (self.deliver)(contents);
        }
    }
}

impl Drop for PromisedDrop {
    fn drop(&mut self) {
        // Legacy sources can still be writing when the advertised count is met.
        remove_promise_folder(&self.folder);
    }
}

fn remove_promise_folder(folder: &Path) {
    if let Err(e) = std::fs::remove_dir_all(folder) {
        log::warn!("cannot remove {}: {e}", folder.display());
    }
}

/// The files at `paths`, as a pick of up to as many files as one takes
/// reads them (too large ones keep only their names and sizes).
fn read_promised(paths: &[PathBuf]) -> Vec<PickedFile> {
    let request = FilePickRequest::new(true, 0);
    finish_files(&request, read_picked_files(paths, &request))
}

/// A new folder for the files of one drop.
fn promise_folder() -> Option<PathBuf> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let folder = std::env::temp_dir().join(format!(
        "nsh-drop-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&folder)
        .inspect_err(|e| log::warn!("cannot make {}: {e}", folder.display()))
        .ok()?;
    Some(folder)
}

fn promises(board: &NSPasteboard) -> Vec<Offer> {
    read_objects(board, &[NSFilePromiseReceiver::class()])
        .iter()
        .flat_map(|objects| objects.iter())
        .filter_map(|object| object.downcast::<NSFilePromiseReceiver>().ok())
        .filter(|receiver| receiver.fileTypes().count() > 0)
        .map(Offer::Promise)
        .collect()
}

/// AppKit reads items in pasteboard order and can return the original item
/// when no receiver can be read. Use positions only after checking the
/// board version, object count and indices of the returned original items.
fn indexed_promises(
    board: &NSPasteboard,
    change_count: isize,
    items: &[ItemOffer],
) -> Option<Vec<(usize, Retained<NSFilePromiseReceiver>)>> {
    let objects = read_objects(
        board,
        &[NSFilePromiseReceiver::class(), NSPasteboardItem::class()],
    )?;
    if objects.count() != items.len() {
        return None;
    }
    let mut receivers = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        match object.downcast::<NSFilePromiseReceiver>() {
            Ok(receiver) => {
                if !items[index].offers_promise {
                    return None;
                }
                if receiver.fileTypes().count() > 0 {
                    receivers.push((index, receiver));
                }
            }
            Err(object) => {
                let item = object.downcast::<NSPasteboardItem>().ok()?;
                if board.indexOfPasteboardItem(&item) != index {
                    return None;
                }
            }
        }
    }
    (board.changeCount() == change_count).then_some(receivers)
}

fn read_objects(board: &NSPasteboard, classes: &[&AnyClass]) -> Option<Retained<NSArray>> {
    let classes = NSArray::from_slice(classes);
    // SAFETY: callers pass classes implementing NSPasteboardReading; no options.
    unsafe { board.readObjectsForClasses_options(&classes, None) }
}

/// The MIME type of uniform type `identifier` (`public.png`:
/// `image/png`), `""` when it has none.
fn mime_type(identifier: &str) -> String {
    let Some(class) = AnyClass::get(c"UTType") else {
        return String::new();
    };
    let identifier = NSString::from_str(identifier);
    // SAFETY: `+[UTType typeWithIdentifier:]` takes a string and returns
    // a type or nil; `preferredMIMEType` a string or nil.
    let kind: Option<Retained<AnyObject>> =
        unsafe { msg_send![class, typeWithIdentifier: &*identifier] };
    kind.and_then(|kind| {
        let mime: Option<Retained<NSString>> = unsafe { msg_send![&*kind, preferredMIMEType] };
        mime
    })
    .map(|mime| mime.to_string())
    .unwrap_or_default()
}

fn drop_urls(surface: &Surface, destination: NshView, at: Point<Points>, urls: DropUrls) {
    *surface.file_drop.metadata.borrow_mut() = DragMetadata {
        urls: urls.clone(),
        mime_types: Vec::new(),
    };
    let id = destination.id();
    set_target(surface, Some(destination));
    surface.event(id, EventKind::FileDrop, urls.drop_payload(at));
    clear(surface);
}

#[cfg(test)]
struct Board(Retained<NSPasteboard>);

#[cfg(test)]
impl Drop for Board {
    fn drop(&mut self) {
        // SAFETY: NSPasteboard's method; the pasteboard is not used again.
        let _: () = unsafe { msg_send![&*self.0, releaseGlobally] };
    }
}

#[cfg(any(feature = "dev", test))]
fn split_test_urls(uris: Vec<String>) -> Result<DropUrls, String> {
    let (uris, links) = nsh_core::platform::split_dropped_urls(uris)?;
    Ok(DropUrls { uris, links })
}

#[cfg(feature = "dev")]
pub(crate) fn drop_test_urls(
    surface: &Surface,
    at: Point<Points>,
    uris: Vec<String>,
) -> Result<bool, String> {
    let Some(destination) = input::file_drop_target(surface, at.x.0, at.y.0) else {
        clear(surface);
        return Ok(false);
    };
    drop_urls(surface, destination, at, split_test_urls(uris)?);
    Ok(true)
}

/// A drag entering an input's text view (a text area, a field's editor).
/// AppKit offers a drag to the deepest view registered for one of its
/// types, and a text view can register for types a file or link drag
/// carries. Files and links over an input inside a file drop target go
/// to that target, as anywhere else in it (`Some`, with the operation a drop
/// makes, a copy or the generic one); any other drag stays the text view's
/// (`None`), text drags included.
pub(crate) fn text_entered(
    surface: &Surface,
    sender: &ProtocolObject<dyn NSDraggingInfo>,
) -> Option<NSDragOperation> {
    if surface.input_paused.get() {
        return Some(NSDragOperation::None);
    }
    Some(begin(surface, sender)).filter(|operation| !operation.is_empty())
}

/// A drag moving over an input's text view: [`text_entered`].
pub(crate) fn text_updated(
    surface: &Surface,
    sender: &ProtocolObject<dyn NSDraggingInfo>,
) -> Option<NSDragOperation> {
    if surface.input_paused.get() {
        set_target(surface, None);
        return Some(NSDragOperation::None);
    }
    if !offered(surface) {
        return None;
    }
    Some(update(surface, sender)).filter(|operation| !operation.is_empty())
}

/// A drop on an input's text view: whether the target around it took the
/// files or links (`Some`), or `None` for the text view to handle ([`text_entered`]).
pub(crate) fn text_performed(
    surface: &Surface,
    sender: &ProtocolObject<dyn NSDraggingInfo>,
) -> Option<bool> {
    if surface.input_paused.get() {
        clear(surface);
        return Some(false);
    }
    (offered(surface) && target(surface, sender).is_some()).then(|| perform(surface, sender))
}

/// The `file:` URL with the path of the local file or directory `uri`
/// names, if it names one. Finder puts file reference URLs
/// (`file:///.file/id=…`) on drag and copy pasteboards: they become the
/// path's URL, which apps can turn into a path.
pub(crate) fn local_file_path_and_uri(uri: &NSString) -> Option<(std::path::PathBuf, String)> {
    let url = NSURL::URLWithString(uri)?.filePathURL()?;
    if !url.isFileURL() {
        return None;
    }
    let path = url.path()?.to_string();
    if !path.starts_with('/') {
        return None;
    }
    let local_host = url.host().is_none_or(|host| {
        let host = host.to_string();
        host.is_empty() || host.eq_ignore_ascii_case("localhost")
    });
    if !local_host {
        return None;
    }
    let resolved = url.absoluteString()?.to_string();
    Some((std::path::PathBuf::from(path), resolved))
}

pub(crate) fn local_file_uri(uri: &NSString) -> Option<String> {
    local_file_path_and_uri(uri).map(|(_, uri)| uri)
}

#[cfg(test)]
mod tests {
    use nsh_core::picker::PickedStatus;

    use super::*;

    #[test]
    fn promised_files_drop_in_order_once_all_are_written() {
        let folder = promise_folder().unwrap();
        std::fs::write(folder.join("a.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        std::fs::write(folder.join("b.txt"), b"hello").unwrap();
        let dropped = Arc::new(Mutex::new(Vec::new()));
        let seen = dropped.clone();
        let delivery = PromisedDrop {
            at: point(Points(40.), Points(50.)),
            folder: folder.clone(),
            pending: Mutex::new(Some(PendingPromises::new(
                vec![(0, 1), (1, 1), (2, 1)],
                ContentsDrop::default(),
            ))),
            deliver: Box::new(move |contents| seen.lock().unwrap().push(contents)),
        };
        // AppKit may finish the promises in any order; one failed.
        delivery.written(2, Some(folder.join("b.txt")));
        delivery.written(1, None);
        assert!(
            dropped.lock().unwrap().is_empty(),
            "nothing before the last file"
        );
        delivery.written(0, Some(folder.join("a.png")));
        let dropped = dropped.lock().unwrap();
        assert_eq!(dropped.len(), 1);
        let contents = &dropped[0];
        let names = contents
            .files
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["a.png", "b.txt"]);
        assert_eq!(contents.mime_types, ["image/png", "text/plain"]);
        assert_eq!(&*contents.files[1].data, b"hello");
        assert_eq!(
            contents.page_position,
            Some(point(Points(40.), Points(50.)))
        );
        drop(delivery);
        assert!(!folder.exists(), "the drop's folder is removed");
    }

    #[test]
    fn surplus_promise_callbacks_do_not_complete_another_receivers_work_or_redeliver() {
        let folder = promise_folder().unwrap();
        let first = folder.join("first.txt");
        let second = folder.join("second.txt");
        std::fs::write(&first, b"first").unwrap();
        std::fs::write(&second, b"second").unwrap();
        let dropped = Arc::new(Mutex::new(Vec::new()));
        let seen = dropped.clone();
        let readers = Arc::new(PromisedDrop {
            at: DROP_AT,
            folder: folder.clone(),
            pending: Mutex::new(Some(PendingPromises::new(
                vec![(0, 1), (1, 1)],
                ContentsDrop::default(),
            ))),
            deliver: Box::new(move |contents| seen.lock().unwrap().push(contents)),
        });
        let second_reader = readers.clone();
        readers.written(0, Some(first.clone()));
        readers.written(0, None);
        assert!(dropped.lock().unwrap().is_empty());
        assert!(folder.exists());
        second_reader.written(1, Some(second.clone()));
        readers.written(0, Some(first));
        second_reader.written(1, None);
        second_reader.written(1, Some(second));
        {
            let dropped = dropped.lock().unwrap();
            assert_eq!(dropped.len(), 1);
            assert_eq!(file_names(&dropped[0]), ["first.txt", "second.txt"]);
        }
        drop(readers);
        assert!(folder.exists(), "the second reader still holds the folder");
        drop(second_reader);
        assert!(!folder.exists());
    }

    #[test]
    fn a_drop_copies_else_makes_the_generic_operation() {
        use NSDragOperation as Op;
        for (mask, expected) in [
            (Op::Copy | Op::Generic | Op::Move, Op::Copy),
            (Op::Copy, Op::Copy),
            (Op::Every, Op::Copy),
            // Sources that offer nothing else, chat apps among them.
            (Op::Generic, Op::Generic),
            (Op::Generic | Op::Move, Op::Generic),
            (Op::Move, Op::None),
            (Op::Link, Op::None),
            (Op::Move | Op::Link | Op::Delete, Op::None),
            (Op::None, Op::None),
        ] {
            assert_eq!(drop_operation(mask), expected, "{mask:?}");
        }
    }

    fn types(kinds: &[&str]) -> Vec<String> {
        kinds.iter().map(|kind| (*kind).to_owned()).collect()
    }

    /// A `readable` for [`offer`] that must not be asked.
    fn unasked(path: &Path) -> bool {
        panic!("{} was probed", path.display())
    }

    #[test]
    fn an_item_drops_its_readable_file_else_its_picture() {
        let uri = || Some("file:///tmp/chat%20app/a%20b.png".to_owned());
        let file = || Some(Offer::Uri(uri().unwrap()));
        let picture = |kinds: &[&'static str], name: Option<&str>| {
            Some(Offer::Picture {
                item: 3,
                kinds: kinds.to_vec(),
                name: name.map(str::to_owned),
            })
        };
        // A file this app can read drops as its URL, picture or not.
        let readable = |path: &Path| {
            assert_eq!(path, Path::new("/tmp/chat app/a b.png"));
            true
        };
        assert_eq!(offer(3, uri(), &types(&["public.png"]), readable), file());
        // One it cannot read drops the picture beside it, named after it,
        // of the types of `IMAGE_TYPES` the item offers, in that order.
        let unreadable = |_: &Path| false;
        let offered = types(&["public.file-url", "public.tiff", "public.png"]);
        assert_eq!(
            offer(3, uri(), &offered, unreadable),
            picture(&["public.png", "public.tiff"], Some("a b"))
        );
        let offered = types(&["public.tiff", "public.jpeg"]);
        assert_eq!(
            offer(3, uri(), &offered, unreadable),
            picture(&["public.jpeg", "public.tiff"], Some("a b"))
        );
        // Finder's icon of a file is no picture of it.
        let offered = types(&["com.apple.finder.node", "public.tiff"]);
        assert_eq!(offer(3, uri(), &offered, unreadable), file());
        // Without a picture the file is kept, and not probed.
        assert_eq!(
            offer(3, uri(), &types(&["public.file-url"]), unasked),
            file()
        );
        // A picture with no file, under no name.
        let offered = types(&["com.compuserve.gif", "public.utf8-plain-text"]);
        assert_eq!(
            offer(3, None, &offered, unasked),
            picture(&["com.compuserve.gif"], None)
        );
        // Neither: left out.
        let offered = types(&["public.utf8-plain-text", "public.url"]);
        assert_eq!(offer(3, None, &offered, unasked), None);
        // A directory drops as its URL even beside a picture.
        let dir = std::env::temp_dir();
        let dir_uri = NSURL::fileURLWithPath(&NSString::from_str(dir.to_str().unwrap()))
            .absoluteString()
            .unwrap()
            .to_string();
        assert_eq!(
            offer(
                0,
                Some(dir_uri.clone()),
                &types(&["public.tiff"]),
                prefer_file_url
            ),
            Some(Offer::Uri(dir_uri))
        );
    }

    #[test]
    fn offers_drop_as_urls_only_when_all_are_files() {
        let file = |name: &str| Offer::Uri(format!("file:///tmp/{name}"));
        let picture = |kind| Offer::Picture {
            item: 1,
            kinds: vec![kind],
            name: None,
        };
        let files = [file("a.txt"), file("dir/")];
        assert_eq!(
            uris_of(&files),
            Some(vec![
                "file:///tmp/a.txt".to_owned(),
                "file:///tmp/dir/".to_owned()
            ])
        );
        assert_eq!(uris_of(&[]), None);
        let mixed = [
            file("a.txt"),
            picture("public.tiff"),
            picture("public.jpeg"),
            picture("com.compuserve.gif"),
            picture("org.webmproject.webp"),
            picture("com.microsoft.bmp"),
            file("dir/"),
        ];
        assert_eq!(uris_of(&mixed), None);
        // Before the drop: files by their names, pictures as they drop.
        assert_eq!(
            offered_types(&mixed),
            [
                "text/plain",
                "image/png",
                "image/jpeg",
                "image/gif",
                "image/webp",
                "image/png",
                ""
            ]
        );
    }

    const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

    /// A 1×1 picture as AppKit puts pictures on pasteboards: TIFF.
    fn tiff() -> Vec<u8> {
        use objc2_app_kit::{NSBitmapImageRep, NSDeviceRGBColorSpace};
        // SAFETY: null planes have the image representation allocate its
        // own; an immutable AppKit constant.
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                <NSBitmapImageRep as objc2::AnyThread>::alloc(),
                std::ptr::null_mut(),
                1,
                1,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                0,
                0,
            )
        }
        .unwrap();
        let tiff = rep.TIFFRepresentation().unwrap().to_vec();
        assert!(tiff.starts_with(b"II*\0") || tiff.starts_with(b"MM\0*"));
        tiff
    }

    #[test]
    fn a_tiff_picture_drops_as_png() {
        let png = picture_data("public.tiff", tiff()).unwrap();
        assert!(png.starts_with(PNG_SIGNATURE));
        assert_eq!(picture_type("public.tiff"), ("image/png", "png"));
        // Other types drop as they are.
        assert_eq!(picture_data("public.png", png.clone()), Some(png));
        assert_eq!(
            picture_data("public.jpeg", vec![0xff, 0xd8]),
            Some(vec![0xff, 0xd8])
        );
        assert_eq!(picture_data("public.tiff", b"no picture".to_vec()), None);
        assert_eq!(picture_data("public.png", Vec::new()), None);
    }

    #[test]
    fn a_drag_pasteboard_drops_files_and_pictures_in_order() {
        use std::os::unix::fs::OpenOptionsExt;

        use objc2_app_kit::{NSPasteboardItem, NSPasteboardWriting};
        use objc2_foundation::NSData;

        let folder = std::env::temp_dir().join(format!("nsh-drop-data-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("dir")).unwrap();
        std::fs::write(folder.join("a.txt"), b"hello").unwrap();
        let denied = folder.join("denied.png");
        std::fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o000)
            .open(&denied)
            .unwrap();
        let can_read_denied = std::fs::File::open(&denied).is_ok();
        let url = |path: &Path| {
            NSURL::fileURLWithPath(&NSString::from_str(path.to_str().unwrap()))
                .absoluteString()
                .unwrap()
        };
        let png = picture_data("public.tiff", tiff()).unwrap();
        let jpeg = [0xff, 0xd8, 0xff, 0xe0];
        let file_url = NSString::from_str("public.file-url");

        let board = Board(NSPasteboard::pasteboardWithUniqueName());
        board.0.clearContents();
        let item = |uri: Option<&Path>, data: &[(&str, &[u8])]| {
            let item = NSPasteboardItem::new();
            if let Some(path) = uri {
                item.setString_forType(&url(path), &file_url);
            }
            for (kind, bytes) in data {
                item.setData_forType(&NSData::with_bytes(bytes), &NSString::from_str(kind));
            }
            ProtocolObject::<dyn NSPasteboardWriting>::from_retained(item)
        };
        let tiff = tiff();
        let items = [
            // 0: a file this app reads.
            item(Some(&folder.join("a.txt")), &[]),
            // 1: a picture alone.
            item(None, &[("public.png", &png)]),
            // 2: a file in another app's container, beside its picture.
            item(
                Some(&folder.join("gone/chat photo.jpg")),
                &[("public.tiff", &tiff), ("public.jpeg", &jpeg)],
            ),
            // 3: AppKit's own picture.
            item(None, &[("public.tiff", &tiff)]),
            // 4: a directory, beside a picture.
            item(Some(&folder.join("dir")), &[("public.tiff", &tiff)]),
            // 5: text, no file.
            item(None, &[("public.utf8-plain-text", b"text")]),
            // 6: a file this app may not read, beside its picture.
            item(Some(&denied), &[("public.png", &png)]),
        ];
        assert!(board.0.writeObjects(&NSArray::from_retained_slice(&items)));

        let local = |path: &Path| local_file_uri(&url(path)).unwrap();
        let mut expected = vec![
            Offer::Uri(local(&folder.join("a.txt"))),
            Offer::Picture {
                item: 1,
                kinds: vec!["public.png"],
                name: None,
            },
            Offer::Picture {
                item: 2,
                kinds: vec!["public.jpeg", "public.tiff"],
                name: Some("chat photo".to_owned()),
            },
            Offer::Picture {
                item: 3,
                kinds: vec!["public.tiff"],
                name: None,
            },
            Offer::Uri(local(&folder.join("dir"))),
        ];
        expected.push(if can_read_denied {
            Offer::Uri(local(&denied))
        } else {
            Offer::Picture {
                item: 6,
                kinds: vec!["public.png"],
                name: Some("denied".to_owned()),
            }
        });
        let offers = drag_offers(&board.0).contents;
        assert_eq!(offers, expected);
        assert_eq!(uris_of(&offers), None);
        assert_eq!(
            offered_types(&offers),
            [
                "text/plain",
                "image/png",
                "image/jpeg",
                "image/png",
                "",
                "image/png"
            ]
        );

        let request = FilePickRequest::new(true, 0);
        let files = contents_of(
            take(&board.0, &offers, 100)
                .into_iter()
                .map(|(_, taken)| taken),
            &request,
        );
        let named = files
            .iter()
            .map(|file| (file.name.as_str(), file.mime.as_str()))
            .collect::<Vec<_>>();
        let mut expected = vec![
            ("a.txt", "text/plain"),
            ("image-2.png", "image/png"),
            ("chat photo.jpg", "image/jpeg"),
            ("image-4.png", "image/png"),
        ];
        if !can_read_denied {
            expected.push(("denied.png", "image/png"));
        }
        assert_eq!(named, expected, "the directory is left out");
        assert_eq!(&*files[0].data, b"hello");
        assert_eq!(&*files[1].data, &*png);
        assert_eq!(&*files[2].data, &jpeg);
        assert!(
            files[3].data.starts_with(PNG_SIGNATURE),
            "TIFF drops as PNG"
        );
        assert!(files.iter().all(|file| file.status == PickedStatus::Read));

        drop(board);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// A pasteboard of `items`, each its types and data.
    fn board_of(items: &[&[(&str, &[u8])]]) -> Board {
        board_with_items(items.iter().map(|data| pasteboard_item(data)))
    }

    fn pasteboard_item(data: &[(&str, &[u8])]) -> Retained<NSPasteboardItem> {
        use objc2_foundation::NSData;

        let item = NSPasteboardItem::new();
        for (kind, bytes) in data {
            assert!(item.setData_forType(&NSData::with_bytes(bytes), &NSString::from_str(kind)));
        }
        item
    }

    fn board_with_items(items: impl IntoIterator<Item = Retained<NSPasteboardItem>>) -> Board {
        use objc2_app_kit::NSPasteboardWriting;

        let board = Board(NSPasteboard::pasteboardWithUniqueName());
        board.0.clearContents();
        let items = items
            .into_iter()
            .map(ProtocolObject::<dyn NSPasteboardWriting>::from_retained)
            .collect::<Vec<_>>();
        assert!(board.0.writeObjects(&NSArray::from_retained_slice(&items)));
        board
    }

    #[test]
    fn a_picture_with_no_data_of_its_first_type_drops_its_next() {
        let tiff = tiff();
        let board = board_of(&[
            &[("public.png", b""), ("public.tiff", &tiff)],
            &[("public.png", b"")],
        ]);
        let offers = drag_offers(&board.0).contents;
        assert_eq!(
            offers[0],
            Offer::Picture {
                item: 0,
                kinds: vec!["public.png", "public.tiff"],
                name: None,
            }
        );
        // The second has no data at all: left out.
        assert_eq!(
            take(&board.0, &offers, 100),
            [(
                0,
                Taken::Picture {
                    kind: "public.tiff",
                    stem: "image-1".to_owned(),
                    bytes: tiff,
                }
            )]
        );
    }

    #[test]
    fn no_more_pictures_than_drop_are_copied() {
        let png: &[u8] = b"\x89PNG";
        let picture: &[(&str, &[u8])] = &[("public.png", png)];
        let board = board_of(&[picture; 3]);
        let offers = drag_offers(&board.0).contents;
        let mut offers_and_file = offers;
        offers_and_file.push(Offer::Uri("file:///tmp/a.txt".to_owned()));
        let taken = take(&board.0, &offers_and_file, 2);
        assert_eq!(
            taken
                .iter()
                .map(|(_, taken)| match taken {
                    Taken::File(path) => path.display().to_string(),
                    Taken::Picture { stem, .. } => stem.clone(),
                })
                .collect::<Vec<_>>(),
            ["image-1", "image-2", "/tmp/a.txt"]
        );
    }

    #[test]
    fn only_regular_files_are_read_and_no_more_than_drop() {
        let folder = std::env::temp_dir().join(format!("nsh-drop-regular-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("dir")).unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(folder.join(name), name).unwrap();
        }
        // A pipe with no writer: reading it would never end.
        let fifo = folder.join("pipe");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let taken = |names: &[&str]| {
            names
                .iter()
                .map(|name| Taken::File(folder.join(name)))
                .collect::<Vec<_>>()
        };
        let read = |taken: Vec<Taken>, limit| {
            let (send, receive) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let files = contents_of(taken, &FilePickRequest::new(true, limit));
                let _ = send.send(files.into_iter().map(|file| file.name).collect::<Vec<_>>());
            });
            receive
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("a drop read a file that never ends")
        };
        assert_eq!(read(taken(&["pipe", "dir", "a.txt"]), 0), ["a.txt"]);
        assert_eq!(
            read(taken(&["a.txt", "b.txt", "c.txt"]), 2),
            ["a.txt", "b.txt"]
        );
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn promised_types_are_mime_types() {
        assert_eq!(mime_type("public.png"), "image/png");
        assert_eq!(mime_type("public.tiff"), "image/tiff");
        assert_eq!(mime_type("com.example.nothing"), "");
    }

    #[test]
    fn finder_references_expose_the_filename_before_drop() {
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("nsh-drag-{}-a b.png", std::process::id()));
        std::fs::write(&path, b"metadata only").unwrap();
        let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str().unwrap()));
        let reference = url.fileReferenceURL().unwrap().absoluteString().unwrap();
        assert!(reference.to_string().contains("/.file/id="));
        assert_eq!(
            local_file_uri(&reference),
            url.absoluteString().map(|s| s.to_string())
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn registration_lasts_until_the_final_destination_is_removed() {
        let mut destinations = Destinations::default();
        assert_eq!(destinations.set(1, false), None);
        assert_eq!(destinations.set(2, true), Some(true));
        assert_eq!(destinations.set(5, true), None);
        assert_eq!(destinations.set(2, false), None);
        assert_eq!(destinations.set(2, false), None);
        assert_eq!(destinations.set(5, false), Some(false));
        assert_eq!(destinations.set(5, true), Some(true));
    }

    #[test]
    fn file_urls_are_local_and_absolute() {
        for uri in [
            "file:///tmp/a%20b",
            "file:///tmp/%E4%B8%AD/",
            "file://localhost/tmp/a",
        ] {
            assert!(local_file_uri(&NSString::from_str(uri)).is_some(), "{uri}");
        }
        for uri in [
            "https://example.com/file",
            "file://server/tmp/a",
            "file:relative",
            "plain text",
        ] {
            assert_eq!(local_file_uri(&NSString::from_str(uri)), None, "{uri}");
        }
    }

    #[test]
    fn file_reference_urls_become_the_paths_urls() {
        let dir = std::env::temp_dir().join("nsh file drop 中");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a b.txt");
        std::fs::write(&file, "x").unwrap();
        let path = NSString::from_str(&file.to_string_lossy());
        let path_url = NSURL::fileURLWithPath(&path);
        let reference = path_url
            .fileReferenceURL()
            .unwrap()
            .absoluteString()
            .unwrap();
        assert!(
            reference.to_string().starts_with("file:///.file/id="),
            "{reference}"
        );
        // The reference resolves to the file's real path (`/var` is `/private/var`).
        let real = std::fs::canonicalize(&file).unwrap();
        let expected = NSURL::fileURLWithPath(&NSString::from_str(&real.to_string_lossy()))
            .absoluteString()
            .unwrap()
            .to_string();
        assert_eq!(
            local_file_uri(&reference).as_deref(),
            Some(expected.as_str())
        );
        // A reference to nothing (the file is gone) is no file.
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(local_file_uri(&reference), None);
    }

    const LINK_A: &str = "https://example.test/a%20b?q=1";
    const LINK_B: &str = "http://other.example/page";
    const FILE_A: &str = "file:///tmp/nsh-link-a.txt";
    const FILE_B: &str = "file:///tmp/nsh-link-b.pdf";
    const PROMISED_TYPE: &str = "com.apple.pasteboard.promised-file-content-type";
    const DROP_AT: Point<Points> = point(Points(40.), Points(50.));

    const LINK_ITEMS: [&[(&str, &[u8])]; 2] = [
        &[("public.url", b"https://Example.TEST/a%20b?q=1")],
        &[("public.url", LINK_B.as_bytes())],
    ];

    fn file_contents(payload: EventPayload) -> Box<FileContents> {
        let EventPayload::FileContents(contents) = payload else {
            panic!("expected FileContents, got {payload:?}");
        };
        contents
    }

    fn check_url_payloads(board: &NSPasteboard, expected_uris: &[&str]) {
        let entry = drag_offers(board).metadata();
        assert!(entry.offered());
        let entered = file_contents(entry.entered_payload());
        assert_eq!(entered.uris, expected_uris);
        assert_eq!(entered.links, [LINK_A, LINK_B]);
        assert!(entered.files.is_empty());
        assert!(entered.mime_types.is_empty());
        assert_eq!(entered.page_position, None);

        let drop = drag_offers(board);
        assert!(drop.contents.is_empty());
        let dropped = file_contents(drop.urls.drop_payload(DROP_AT));
        assert_eq!(dropped.uris, entered.uris);
        assert_eq!(dropped.links, entered.links);
        assert!(dropped.files.is_empty());
        assert!(dropped.mime_types.is_empty());
        assert_eq!(dropped.page_position, Some(DROP_AT));
    }

    #[test]
    fn link_only_pasteboard_uses_file_contents() {
        let board = board_of(&LINK_ITEMS);
        check_url_payloads(&board.0, &[]);
    }

    #[test]
    fn files_and_links_keep_their_order_in_both_drag_orders() {
        let [link_a, link_b] = LINK_ITEMS;
        let file_a: &[(&str, &[u8])] = &[
            ("public.file-url", FILE_A.as_bytes()),
            ("public.url", b"https://example.test/a.txt"),
        ];
        let file_b: &[(&str, &[u8])] = &[
            ("public.file-url", FILE_B.as_bytes()),
            ("public.url", b"https://example.test/b.pdf"),
        ];
        for items in [
            [file_a, file_b, link_a, link_b],
            [link_a, link_b, file_a, file_b],
        ] {
            let board = board_of(&items);
            check_url_payloads(&board.0, &[FILE_A, FILE_B]);
        }
    }

    #[test]
    fn file_only_pasteboard_keeps_legacy_payloads() {
        let board = board_of(&[
            &[("public.file-url", FILE_A.as_bytes())],
            &[("public.file-url", FILE_B.as_bytes())],
        ]);
        let entered = drag_offers(&board.0).metadata().entered_payload();
        assert!(matches!(entered, EventPayload::FileDrop(uris) if uris == [FILE_A, FILE_B]));
        let drop = drag_offers(&board.0);
        assert!(drop.contents.is_empty());
        assert!(matches!(
            drop.urls.drop_payload(DROP_AT),
            EventPayload::FileDropAt { uris, page_position }
                if uris == [FILE_A, FILE_B] && page_position == DROP_AT
        ));
    }

    fn file_names(contents: &FileContents) -> Vec<&str> {
        contents
            .files
            .iter()
            .map(|file| file.name.as_str())
            .collect()
    }

    #[test]
    fn promised_files_win_over_their_web_links() {
        let board = board_of(&[
            &[
                (PROMISED_TYPE, b"public.png"),
                ("public.url", LINK_A.as_bytes()),
            ],
            &[
                (PROMISED_TYPE, b"public.jpeg"),
                ("public.url", LINK_B.as_bytes()),
            ],
        ]);
        let entry = drag_offers(&board.0).metadata();
        assert!(entry.offered());
        let entered = file_contents(entry.entered_payload());
        assert_eq!(entered.mime_types, ["image/png", "image/jpeg"]);
        assert!(entered.uris.is_empty());
        assert!(entered.links.is_empty());
        assert!(entered.files.is_empty());

        let (mut pending, receivers) = drag_offers(&board.0).take_contents(&board.0);
        assert_eq!(
            receivers
                .iter()
                .map(|(order, _)| *order)
                .collect::<Vec<_>>(),
            [0, 1]
        );
        assert!(pending.taken.is_empty());
        let folder = promise_folder().unwrap();
        let png = folder.join("promised.png");
        let jpeg = folder.join("promised.jpg");
        std::fs::write(&png, PNG_SIGNATURE).unwrap();
        std::fs::write(&jpeg, b"\xff\xd8").unwrap();
        pending.written = vec![(1, Some(jpeg)), (0, Some(png))];
        let dropped = pending.finish(DROP_AT).unwrap();
        std::fs::remove_dir_all(folder).unwrap();
        assert_eq!(dropped.mime_types, entered.mime_types);
        assert_eq!(file_names(&dropped), ["promised.png", "promised.jpg"]);
        assert!(dropped.uris.is_empty());
        assert!(dropped.links.is_empty());
        assert_eq!(dropped.page_position, Some(DROP_AT));
    }

    #[test]
    fn inline_pictures_win_over_their_web_links() {
        let jpeg = b"\xff\xd8\xff\xe0";
        let board = board_of(&[
            &[
                ("public.png", PNG_SIGNATURE),
                ("public.url", LINK_A.as_bytes()),
            ],
            &[("public.jpeg", jpeg), ("public.url", LINK_B.as_bytes())],
        ]);
        let entered = file_contents(drag_offers(&board.0).metadata().entered_payload());
        assert_eq!(entered.mime_types, ["image/png", "image/jpeg"]);
        assert!(entered.uris.is_empty());
        assert!(entered.links.is_empty());
        let (pending, receivers) = drag_offers(&board.0).take_contents(&board.0);
        assert!(receivers.is_empty());
        let dropped = pending.finish(DROP_AT).unwrap();
        assert_eq!(file_names(&dropped), ["image-1.png", "image-2.jpg"]);
        assert_eq!(dropped.mime_types, entered.mime_types);
        assert_eq!(&*dropped.files[0].data, PNG_SIGNATURE);
        assert_eq!(&*dropped.files[1].data, jpeg);
        assert!(dropped.uris.is_empty());
        assert!(dropped.links.is_empty());
        assert_eq!(dropped.page_position, Some(DROP_AT));
    }

    #[test]
    fn unacceptable_urls_and_plain_text_offer_no_drop() {
        for (kind, a, b) in [
            ("public.utf8-plain-text", LINK_A, LINK_B),
            ("public.url", "javascript:alert(1)", "javascript:void(0)"),
            (
                "public.url",
                "ftp://example.test/a",
                "ftp://other.example/b",
            ),
            ("public.url", FILE_A, "relative.png"),
        ] {
            let board = board_of(&[&[(kind, a.as_bytes())], &[(kind, b.as_bytes())]]);
            let entry = drag_offers(&board.0).metadata();
            assert!(!entry.offered(), "{kind}: {a}, {b}");
            let drop = drag_offers(&board.0);
            assert_eq!(drop.urls, DropUrls::default());
            assert!(drop.contents.is_empty());
        }
    }

    #[test]
    fn enter_and_drop_agree_on_mixed_item_representations() {
        let [link_a, link_b] = LINK_ITEMS;
        let board = board_of(&[
            link_a,
            &[
                ("public.png", PNG_SIGNATURE),
                ("public.url", b"https://example.test/picture-a"),
            ],
            &[
                ("public.file-url", FILE_A.as_bytes()),
                (PROMISED_TYPE, b"public.tiff"),
                ("public.url", b"https://example.test/file-a"),
            ],
            &[
                (PROMISED_TYPE, b"public.jpeg"),
                ("public.png", PNG_SIGNATURE),
                ("public.url", b"https://example.test/promise-a"),
            ],
            link_b,
            &[
                (PROMISED_TYPE, b"com.compuserve.gif"),
                ("public.png", PNG_SIGNATURE),
                ("public.url", b"https://example.test/promise-b"),
            ],
            &[
                ("public.png", PNG_SIGNATURE),
                ("public.url", b"https://example.test/picture-b"),
            ],
            &[
                ("public.file-url", FILE_B.as_bytes()),
                (PROMISED_TYPE, b"public.tiff"),
                ("public.url", b"https://example.test/file-b"),
            ],
        ]);
        let entered = file_contents(drag_offers(&board.0).metadata().entered_payload());
        assert_eq!(entered.uris, [FILE_A, FILE_B]);
        assert_eq!(entered.links, [LINK_A, LINK_B]);
        assert_eq!(
            entered.mime_types,
            ["image/png", "image/jpeg", "image/gif", "image/png"]
        );
        assert!(entered.files.is_empty());
        assert_eq!(entered.page_position, None);

        let (mut pending, receivers) = drag_offers(&board.0).take_contents(&board.0);
        assert_eq!(
            receivers
                .iter()
                .map(|(order, _)| *order)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        let folder = promise_folder().unwrap();
        let jpeg = folder.join("promised.jpg");
        let gif = folder.join("promised.gif");
        std::fs::write(&jpeg, b"\xff\xd8").unwrap();
        std::fs::write(&gif, b"GIF89a").unwrap();
        pending.written = vec![(receivers[1].0, Some(gif)), (receivers[0].0, Some(jpeg))];
        let dropped = pending.finish(DROP_AT).unwrap();
        std::fs::remove_dir_all(folder).unwrap();
        assert_eq!(dropped.uris, entered.uris);
        assert_eq!(dropped.links, entered.links);
        assert_eq!(dropped.mime_types, entered.mime_types);
        assert_eq!(
            file_names(&dropped),
            ["image-1.png", "promised.jpg", "promised.gif", "image-4.png"]
        );
        assert_eq!(dropped.page_position, Some(DROP_AT));
    }

    #[test]
    fn test_agent_preserves_file_url_spelling_and_refuses_other_schemes() {
        let files = ["file:///tmp/a b.txt", "file://server/x"];
        let urls = split_test_urls(types(&[
            "https://Example.TEST/a%20b?q=1",
            files[0],
            LINK_B,
            files[1],
        ]))
        .unwrap();
        let dropped = file_contents(urls.drop_payload(DROP_AT));
        assert_eq!(dropped.uris, files);
        assert_eq!(dropped.links, [LINK_A, LINK_B]);
        for rejected in ["javascript:alert(1)", "ftp://example.test/a"] {
            let result = split_test_urls(types(&[LINK_A, files[0], rejected, LINK_B, files[1]]));
            assert!(matches!(result, Err(error) if error.contains("neither a local file")));
        }
    }

    #[test]
    fn empty_promise_receivers_leave_their_pictures_beside_links() {
        let [link_a, link_b] = LINK_ITEMS;
        let jpeg = b"\xff\xd8\xff\xe0";
        let empty_promise = |kind, data| {
            let item = pasteboard_item(&[(kind, data)]);
            let file_types = NSArray::<NSString>::new();
            // SAFETY: the legacy promise flavor takes a property-list array of UTIs.
            assert!(unsafe {
                item.setPropertyList_forType(&file_types, &NSString::from_str(PROMISED_TYPE))
            });
            item
        };
        let board = board_with_items([
            pasteboard_item(link_a),
            empty_promise("public.png", PNG_SIGNATURE),
            pasteboard_item(link_b),
            empty_promise("public.jpeg", jpeg),
        ]);
        let objects = read_objects(&board.0, &[NSFilePromiseReceiver::class()]).unwrap();
        assert_eq!(objects.count(), 2);
        for object in objects.iter() {
            let receiver = object.downcast::<NSFilePromiseReceiver>().unwrap();
            assert_eq!(receiver.fileTypes().count(), 0);
        }
        assert_mixed_pictures_and_links(&board.0, ["image-1.png", "image-2.jpg"], jpeg);
    }

    #[test]
    fn unreadable_file_urls_fall_back_to_pictures_beside_links() {
        let [link_a, link_b] = LINK_ITEMS;
        let folder = promise_folder().unwrap();
        let uri = |name| {
            let path = folder.join(name);
            NSURL::fileURLWithPath(&NSString::from_str(path.to_str().unwrap()))
                .absoluteString()
                .unwrap()
                .to_string()
        };
        let first = uri("chat photo.png");
        let second = uri("another photo.jpg");
        let jpeg = b"\xff\xd8\xff\xe0";
        let board = board_of(&[
            &[
                ("public.file-url", first.as_bytes()),
                ("public.png", PNG_SIGNATURE),
            ],
            link_a,
            &[
                ("public.file-url", second.as_bytes()),
                ("public.jpeg", jpeg),
            ],
            link_b,
        ]);
        std::fs::remove_dir_all(folder).unwrap();
        assert_mixed_pictures_and_links(&board.0, ["chat photo.png", "another photo.jpg"], jpeg);
    }

    fn assert_mixed_pictures_and_links(board: &NSPasteboard, names: [&str; 2], jpeg: &[u8]) {
        let entered = file_contents(drag_offers(board).metadata().entered_payload());
        assert_eq!(entered.links, [LINK_A, LINK_B]);
        assert_eq!(entered.mime_types, ["image/png", "image/jpeg"]);
        assert!(entered.uris.is_empty());

        let (pending, receivers) = drag_offers(board).take_contents(board);
        assert!(receivers.is_empty());
        let dropped = pending.finish(DROP_AT).unwrap();
        assert_eq!(dropped.links, entered.links);
        assert_eq!(dropped.mime_types, entered.mime_types);
        assert!(dropped.uris.is_empty());
        assert_eq!(file_names(&dropped), names);
        assert_eq!(&*dropped.files[0].data, PNG_SIGNATURE);
        assert_eq!(&*dropped.files[1].data, jpeg);
    }

    #[test]
    fn unpaired_receivers_use_drag_wide_promises_beside_independent_links() {
        let [link_a, link_b] = LINK_ITEMS;
        let board = board_of(&[
            link_a,
            &[
                (PROMISED_TYPE, b"public.jpeg"),
                ("public.url", b"https://example.test/promise-a"),
            ],
            &[("public.png", PNG_SIGNATURE)],
            link_b,
            &[
                (PROMISED_TYPE, b"com.compuserve.gif"),
                ("public.url", b"https://example.test/promise-b"),
            ],
            &[("public.png", PNG_SIGNATURE)],
        ]);
        let link = |url: &str, offers_promise| ItemOffer {
            file: None,
            link: Some(url.into()),
            offers_promise,
            receiver: None,
        };
        let picture = |item| ItemOffer {
            file: Some(Offer::Picture {
                item,
                kinds: vec!["public.png"],
                name: None,
            }),
            link: None,
            offers_promise: false,
            receiver: None,
        };
        let items = vec![
            link(LINK_A, false),
            link("https://example.test/promise-a", true),
            picture(2),
            link(LINK_B, false),
            link("https://example.test/promise-b", true),
            picture(5),
        ];
        let drag = select_offers(&board.0, board.0.changeCount() - 1, items);
        let entered = file_contents(drag.metadata().entered_payload());
        assert_eq!(entered.links, [LINK_A, LINK_B]);
        assert_eq!(entered.mime_types, ["image/jpeg", "image/gif"]);
        let (pending, receivers) = drag.take_contents(&board.0);
        assert_eq!(receivers.len(), 2);
        assert!(pending.taken.is_empty());
    }
}

/// Routes host-supplied files through the same native hit testing and enter/leave lifecycle.
#[cfg(feature = "terminal")]
pub(crate) fn paths(
    surface: &Surface,
    paths: Vec<std::path::PathBuf>,
    position: nsh_core::Point<nsh_core::Points>,
) {
    let uris: Vec<String> = paths
        .into_iter()
        .filter(|path| path.is_absolute())
        .filter_map(|path| {
            let path = path.to_str()?;
            NSURL::fileURLWithPath(&NSString::from_str(path))
                .absoluteString()
                .map(|url| url.to_string())
        })
        .collect();
    let destination = input::file_drop_target(surface, position.x.0, position.y.0);
    if uris.is_empty() {
        clear(surface);
        return;
    }
    set_target(surface, destination.clone());
    if let Some(destination) = destination {
        surface.event(
            destination.id(),
            EventKind::FileDrop,
            EventPayload::FileDrop(uris),
        );
    }
    clear(surface);
}
