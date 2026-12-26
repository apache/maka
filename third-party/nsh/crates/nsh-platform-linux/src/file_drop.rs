//! GTK file-list drops, routed through the surface's existing hit testing.
use std::{cell::RefCell, rc::Rc, sync::Once};

use gtk4::{self as gtk, gdk, glib, prelude::*};
use nsh_core::{EventKind, EventPayload, FileContents, NodeId};

use crate::{input, surface::Surface, view::NshView};

const MOZ_URL_MIME: &str = "text/x-moz-url";
/// Enough UTF-16 bytes for a [`nsh_core::open_url::MAX_URL_LEN`] URL plus BOM
/// and line break without reading an unbounded title line.
const MOZ_URL_MAX_BYTES: usize = 2 * nsh_core::open_url::MAX_URL_LEN + 64;

#[derive(Clone, Debug, PartialEq, Eq, glib::Boxed)]
#[boxed_type(name = "NshMozUrl")]
struct MozUrl(String);

fn register_moz_url() {
    static REGISTERED: Once = Once::new();
    REGISTERED.call_once(|| {
        gdk::content_register_deserializer(
            MOZ_URL_MIME,
            MozUrl::static_type(),
            |deserializer, _: &mut Option<()>| deserialize_moz_url(deserializer),
        );
    });
}

fn deserialize_moz_url(deserializer: &gdk::ContentDeserializer) {
    let deserializer = deserializer.clone();
    let stream = deserializer.input_stream();
    let priority = deserializer.priority();
    let cancellable = deserializer.cancellable();
    stream.read_all_async(
        vec![0u8; MOZ_URL_MAX_BYTES],
        priority,
        cancellable.as_ref(),
        move |result| {
            // gdk4-rs adopts the deserializer with transfer full, while
            // `gdk_content_deserializer_return_*` hands GTK's own reference
            // to the idle that reports the result; give it one to release.
            let returned = deserializer.clone();
            match result {
                Ok((buf, len, None)) => {
                    let url = decode_moz_url(&buf[..len]).unwrap_or_default();
                    returned.set_value(MozUrl(url).to_value());
                    returned.return_success();
                }
                Ok((_, _, Some(err))) | Err((_, err)) => returned.return_error(err),
            }
            std::mem::forget(returned);
        },
    );
}

fn decode_moz_url(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    let (le, body) = match bytes {
        [0xFF, 0xFE, rest @ ..] => (true, rest),
        [0xFE, 0xFF, rest @ ..] => (false, rest),
        _ => (true, bytes),
    };
    let (pairs, remainder) = body.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let first_line: Vec<u16> = pairs
        .iter()
        .map(|&pair| {
            if le {
                u16::from_le_bytes(pair)
            } else {
                u16::from_be_bytes(pair)
            }
        })
        .take_while(|&unit| unit != u16::from(b'\n') && unit != u16::from(b'\r') && unit != 0)
        .collect();
    let url = String::from_utf16(&first_line).ok()?;
    // A browser drags a local file link as `text/x-moz-url` too; keep it
    // for `split_value`, which sends it to the file list as a file manager
    // drop would.
    if is_file_url(&url) {
        return Some(url);
    }
    nsh_core::platform::web_link(&url)
}

fn is_file_url(url: &str) -> bool {
    url.get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file://"))
}

#[derive(Default)]
pub(crate) struct State {
    target: RefCell<Option<NshView>>,
    position: RefCell<Option<(glib::WeakRef<NshView>, f64, f64)>>,
    dropped: RefCell<Option<Dropped>>,
    controllers: RefCell<Vec<(glib::WeakRef<NshView>, gtk::DropTarget)>>,
    destinations: RefCell<Destinations>,
    #[cfg(test)]
    sent: RefCell<Vec<(NodeId, EventKind, EventPayload)>>,
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
struct Dropped {
    uris: Vec<String>,
    links: Vec<String>,
}

impl Dropped {
    fn is_empty(&self) -> bool {
        self.uris.is_empty() && self.links.is_empty()
    }

    fn enter_payload(&self) -> EventPayload {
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

    fn drop_payload(self, x: f32, y: f32) -> EventPayload {
        let page_position = nsh_core::prelude::point(nsh_core::Points(x), nsh_core::Points(y));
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
struct Destinations {
    /// The views that take drops, by id (a table that follows the views
    /// alive, not every id made).
    enabled: nsh_core::id_table::IdTable<()>,
}
impl Destinations {
    fn set(&mut self, id: NodeId, enabled: bool) -> Option<bool> {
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

pub(crate) fn events_changed(surface: &Rc<Surface>, view: &NshView) {
    destination_changed(
        surface,
        view.id(),
        view.state().events.contains(EventKind::FileDrop),
    );
}

pub(crate) fn deleted(surface: &Rc<Surface>, id: NodeId) {
    destination_changed(surface, id, false);
}

fn destination_changed(surface: &Rc<Surface>, id: NodeId, enabled: bool) {
    let registration = surface.file_drop.destinations.borrow_mut().set(id, enabled);
    match registration {
        Some(true) => install(surface),
        Some(false) => remove_controllers(surface),
        None => {}
    }
    if !enabled {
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
}

/// Attaches a file-drop controller to a window's root view when any view in the
/// surface listens to `onFileDrop`.
pub(crate) fn attach(surface: &Rc<Surface>, root: &NshView) {
    if surface.file_drop.destinations.borrow().count() == 0 {
        return;
    }
    attach_to(surface, root);
}

fn install(surface: &Rc<Surface>) {
    attach_to(surface, &surface.root);
    for (_, root) in crate::window::roots(surface) {
        attach_to(surface, &root);
    }
}

fn attach_to(surface: &Rc<Surface>, root: &NshView) {
    let mut controllers = surface.file_drop.controllers.borrow_mut();
    controllers.retain(|(r, _)| r.upgrade().is_some());
    if controllers
        .iter()
        .any(|(r, _)| r.upgrade().as_ref() == Some(root))
    {
        return;
    }
    register_moz_url();
    // Wayland compositors may pre-select Move for a file-manager drag before
    // we answer; a Copy-only target then never matches and GTK rejects the
    // whole drag. Take both and prefer Copy (see `action`).
    // FileList comes first so drags offering both `text/uri-list` and
    // `text/x-moz-url` keep using FileList; Chromium anchor drags offer only
    // `text/x-moz-url` (never `text/plain`).
    let controller = gtk::DropTarget::new(
        glib::Type::INVALID,
        gdk::DragAction::COPY | gdk::DragAction::MOVE,
    );
    controller.set_types(&[gdk::FileList::static_type(), MozUrl::static_type()]);
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    controller.set_preload(true);
    let weak = Rc::downgrade(surface);
    let weak_root = root.downgrade();
    controller.connect_enter(move |controller, x, y| {
        let (Some(surface), Some(root)) = (weak.upgrade(), weak_root.upgrade()) else {
            return gdk::DragAction::empty();
        };
        *surface.file_drop.dropped.borrow_mut() = controller.value().as_ref().map(split_value);
        action(update(&surface, &root, x, y), offered(controller))
    });
    // Preloading is asynchronous: report a stationary drag as soon as its
    // list arrives. Leave/reset clears position; an old controller must
    // also not deliver into a replacement app's new drag.
    let weak = Rc::downgrade(surface);
    controller.connect_value_notify(move |controller| {
        if let Some(surface) = weak.upgrade() {
            preloaded(&surface, controller, controller.value());
        }
    });
    let weak = Rc::downgrade(surface);
    let weak_root = root.downgrade();
    controller.connect_motion(move |controller, x, y| {
        let (Some(surface), Some(root)) = (weak.upgrade(), weak_root.upgrade()) else {
            return gdk::DragAction::empty();
        };
        action(update(&surface, &root, x, y), offered(controller))
    });
    let weak = Rc::downgrade(surface);
    controller.connect_leave(move |_| {
        if let Some(surface) = weak.upgrade() {
            clear(&surface);
        }
    });
    let weak = Rc::downgrade(surface);
    let weak_root = root.downgrade();
    controller.connect_drop(move |_, value, x, y| {
        let (Some(surface), Some(root)) = (weak.upgrade(), weak_root.upgrade()) else {
            return false;
        };
        let dropped = split_value(value);
        drop_in(&surface, &root, x as f32, y as f32, dropped)
    });
    root.add_controller(controller.clone());
    controllers.push((root.downgrade(), controller));
}

/// Moves the drag to `x`, `y` in `root`: whether a view there takes drops.
/// Negotiation accepts while the list is loading and refuses once a preloaded
/// list has neither local files nor web links; entry always carries items.
fn update(surface: &Surface, root: &NshView, x: f64, y: f64) -> bool {
    if surface.input_paused.get() {
        set_target(surface, None);
        return false;
    }
    *surface.file_drop.position.borrow_mut() = Some((root.downgrade(), x, y));
    let target = input::file_drop_target_in(root, x as f32, y as f32);
    let (accepts, ready) = match surface.file_drop.dropped.borrow().as_ref() {
        None => (target.is_some(), false),
        Some(dropped) => {
            let has_items = !dropped.is_empty();
            (target.is_some() && has_items, has_items)
        }
    };
    set_target(surface, if ready { target } else { None });
    accepts
}

fn offered(controller: &gtk::DropTarget) -> gdk::DragAction {
    controller
        .current_drop()
        .map_or(gdk::DragAction::COPY, |drop| drop.actions())
}

/// The action to answer with: Copy whenever the drag allows it, so the source
/// keeps its files. Move only when the compositor already chose it; answering
/// Copy and Move then lets it renegotiate to Copy.
fn action(accepts: bool, offered: gdk::DragAction) -> gdk::DragAction {
    if !accepts {
        gdk::DragAction::empty()
    } else if offered.contains(gdk::DragAction::COPY) {
        gdk::DragAction::COPY
    } else if offered.contains(gdk::DragAction::MOVE) {
        gdk::DragAction::MOVE
    } else {
        gdk::DragAction::empty()
    }
}

fn emit(surface: &Surface, id: NodeId, kind: EventKind, payload: EventPayload) {
    #[cfg(test)]
    surface
        .file_drop
        .sent
        .borrow_mut()
        .push((id, kind, payload.clone()));
    surface.event(id, kind, payload);
}

fn set_target(surface: &Surface, target: Option<NshView>) {
    let mut current = surface.file_drop.target.borrow_mut();
    if current.as_ref().map(NshView::id) == target.as_ref().map(NshView::id) {
        return;
    }
    if let Some(previous) = current.take()
        && previous.state().events.contains(EventKind::FileDragLeave)
    {
        emit(
            surface,
            previous.id(),
            EventKind::FileDragLeave,
            EventPayload::None,
        );
    }
    if let Some(next) = &target
        && next.state().events.contains(EventKind::FileDragEnter)
        && let Some(payload) = surface
            .file_drop
            .dropped
            .borrow()
            .as_ref()
            .filter(|dropped| !dropped.is_empty())
            .map(Dropped::enter_payload)
    {
        emit(surface, next.id(), EventKind::FileDragEnter, payload);
    }
    *current = target;
}

fn preloaded(surface: &Surface, controller: &gtk::DropTarget, value: Option<gtk::glib::Value>) {
    let active = surface
        .file_drop
        .controllers
        .borrow()
        .iter()
        .any(|(_, c)| c == controller);
    let pos = surface.file_drop.position.borrow().clone();
    if active
        && let Some((weak_root, x, y)) = pos
        && let Some(root) = weak_root.upgrade()
    {
        *surface.file_drop.dropped.borrow_mut() = value.as_ref().map(split_value);
        update(surface, &root, x, y);
    }
}

fn split_value(value: &gtk::glib::Value) -> Dropped {
    let mut dropped = Dropped::default();
    if let Ok(files) = value.get::<gdk::FileList>() {
        for file in files.files() {
            classify_file_entry(
                file.uri().to_string(),
                file.path().is_some_and(|path| path.is_absolute()),
                &mut dropped,
            );
        }
    } else if let Ok(moz) = value.get::<&MozUrl>() {
        let local = is_file_url(&moz.0)
            && gtk::gio::File::for_uri(&moz.0)
                .path()
                .is_some_and(|path| path.is_absolute());
        classify_file_entry(moz.0.clone(), local, &mut dropped);
    }
    dropped
}

fn classify_file_entry(uri: String, has_absolute_path: bool, dropped: &mut Dropped) {
    if let Some(link) = nsh_core::platform::web_link(&uri) {
        dropped.links.push(link);
    } else if has_absolute_path {
        dropped.uris.push(uri);
    }
}

fn clear(surface: &Surface) {
    *surface.file_drop.position.borrow_mut() = None;
    *surface.file_drop.dropped.borrow_mut() = None;
    set_target(surface, None);
}

fn remove_controllers(surface: &Surface) {
    clear(surface);
    for (root, controller) in surface.file_drop.controllers.borrow_mut().drain(..) {
        if let Some(root) = root.upgrade() {
            root.remove_controller(&controller);
        }
    }
    set_target(surface, None);
}

pub(crate) fn reset(surface: &Surface) {
    remove_controllers(surface);
    *surface.file_drop.destinations.borrow_mut() = Destinations::default();
}

#[cfg(any(feature = "dev", test))]
pub(crate) fn drop_uris(
    surface: &Surface,
    x: f32,
    y: f32,
    uris: Vec<String>,
) -> Result<(), String> {
    let dropped = split_dropped(uris)?;
    if drop_in(surface, &input::event_root(surface), x, y, dropped) {
        Ok(())
    } else {
        Err("no view there listens to `onFileDrop`".into())
    }
}

#[cfg(any(feature = "dev", test))]
fn split_dropped(uris: Vec<String>) -> Result<Dropped, String> {
    let (uris, links) = nsh_core::platform::split_dropped_urls(uris)?;
    Ok(Dropped { uris, links })
}

fn drop_in(surface: &Surface, root: &NshView, x: f32, y: f32, dropped: Dropped) -> bool {
    if surface.input_paused.get() {
        set_target(surface, None);
        return false;
    }
    let Some(destination) = input::file_drop_target_in(root, x, y) else {
        clear(surface);
        return false;
    };
    if dropped.is_empty() {
        clear(surface);
        return false;
    }
    *surface.file_drop.dropped.borrow_mut() = Some(dropped.clone());
    set_target(surface, Some(destination.clone()));
    emit(
        surface,
        destination.id(),
        EventKind::FileDrop,
        dropped.drop_payload(x, y),
    );
    clear(surface);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gtk_test;

    fn listening_surface() -> (Rc<Surface>, gtk::DropTarget) {
        let surface = gtk_test::surface();
        surface.root.state_mut().frame = gtk_test::frame(0.0, 0.0, 100.0, 100.0);
        surface
            .root
            .state_mut()
            .events
            .set(EventKind::FileDrop, true);
        surface
            .root
            .state_mut()
            .events
            .set(EventKind::FileDragEnter, true);
        install(&surface);
        let controller = surface.file_drop.controllers.borrow()[0].1.clone();
        (surface, controller)
    }

    #[test]
    fn preload_finishes_a_stationary_drag_but_not_a_left_or_reset_drag() {
        gtk_test::run(|| {
            let (surface, controller) = listening_surface();
            let files = gdk::FileList::from_array(&[
                gtk::gio::File::for_path("/tmp/a b.png"),
                gtk::gio::File::for_uri("https://example.com/remote.png"),
            ])
            .to_value();
            assert!(update(&surface, &surface.root, 10.0, 10.0));
            assert!(surface.file_drop.target.borrow().is_none());
            preloaded(&surface, &controller, Some(files.clone()));
            assert_eq!(
                surface.file_drop.target.borrow().as_ref().map(NshView::id),
                Some(nsh_core::ROOT_ID)
            );
            assert_eq!(
                surface.file_drop.dropped.borrow().as_ref(),
                Some(&Dropped {
                    uris: vec!["file:///tmp/a%20b.png".into()],
                    links: vec!["https://example.com/remote.png".into()],
                })
            );
            assert_eq!(
                *surface.file_drop.sent.borrow(),
                [(
                    nsh_core::ROOT_ID,
                    EventKind::FileDragEnter,
                    EventPayload::FileContents(Box::new(
                        FileContents::new(Vec::new(), Vec::new(), None)
                            .with_uris(vec!["file:///tmp/a%20b.png".into()])
                            .with_links(vec!["https://example.com/remote.png".into()]),
                    )),
                )]
            );
            clear(&surface);
            preloaded(&surface, &controller, Some(files.clone()));
            assert!(surface.file_drop.target.borrow().is_none());
            assert!(surface.file_drop.dropped.borrow().is_none());
            update(&surface, &surface.root, 10.0, 10.0);
            reset(&surface);
            preloaded(&surface, &controller, Some(files.clone()));
            assert!(surface.file_drop.dropped.borrow().is_none());
            // A new app may already be dragging when the old controller notifies.
            install(&surface);
            update(&surface, &surface.root, 10.0, 10.0);
            preloaded(&surface, &controller, Some(files));
            assert!(surface.file_drop.target.borrow().is_none());
            assert!(surface.file_drop.dropped.borrow().is_none());
            reset(&surface);
        });
    }

    #[test]
    fn link_only_drag_is_accepted_and_delivered_as_file_contents() {
        gtk_test::run(|| {
            let (surface, controller) = listening_surface();
            surface
                .root
                .state_mut()
                .events
                .set(EventKind::FileDragLeave, true);
            let files = gdk::FileList::from_array(&[gtk::gio::File::for_uri(
                "https://Example.COM/article",
            )])
            .to_value();

            assert!(update(&surface, &surface.root, 20.0, 30.0));
            assert!(surface.file_drop.target.borrow().is_none());
            preloaded(&surface, &controller, Some(files.clone()));
            assert_eq!(
                surface.file_drop.target.borrow().as_ref().map(NshView::id),
                Some(nsh_core::ROOT_ID)
            );
            assert!(update(&surface, &surface.root, 20.0, 30.0));
            assert_eq!(
                action(true, gdk::DragAction::COPY | gdk::DragAction::LINK),
                gdk::DragAction::COPY
            );
            assert!(drop_in(
                &surface,
                &surface.root,
                20.0,
                30.0,
                split_value(&files),
            ));
            assert_eq!(
                *surface.file_drop.sent.borrow(),
                [
                    (
                        nsh_core::ROOT_ID,
                        EventKind::FileDragEnter,
                        EventPayload::FileContents(Box::new(
                            FileContents::new(Vec::new(), Vec::new(), None)
                                .with_links(vec!["https://example.com/article".into()]),
                        )),
                    ),
                    (
                        nsh_core::ROOT_ID,
                        EventKind::FileDrop,
                        EventPayload::FileContents(Box::new(
                            FileContents::new(
                                Vec::new(),
                                Vec::new(),
                                Some(nsh_core::prelude::point(
                                    nsh_core::Points(20.0),
                                    nsh_core::Points(30.0),
                                )),
                            )
                            .with_links(vec!["https://example.com/article".into()]),
                        )),
                    ),
                    (
                        nsh_core::ROOT_ID,
                        EventKind::FileDragLeave,
                        EventPayload::None,
                    ),
                ]
            );
            assert!(surface.file_drop.target.borrow().is_none());
            assert!(surface.file_drop.dropped.borrow().is_none());
            reset(&surface);
        });
    }

    #[test]
    fn mixed_files_and_links_keep_each_fields_order_and_drop_other_schemes() {
        gtk_test::run(|| {
            let (surface, controller) = listening_surface();
            let files = gdk::FileList::from_array(&[
                gtk::gio::File::for_path("/tmp/report.pdf"),
                gtk::gio::File::for_uri("https://alpha.example/one"),
                gtk::gio::File::for_uri("ftp://files.example/archive.tar.gz"),
                gtk::gio::File::for_path("/tmp/photo.jpg"),
                gtk::gio::File::for_uri("javascript:alert(1)"),
                gtk::gio::File::for_uri("http://beta.example/two"),
            ])
            .to_value();

            let expected_uris = vec![
                "file:///tmp/report.pdf".to_owned(),
                "file:///tmp/photo.jpg".to_owned(),
            ];
            let expected_links = vec![
                "https://alpha.example/one".to_owned(),
                "http://beta.example/two".to_owned(),
            ];

            assert!(update(&surface, &surface.root, 12.0, 34.0));
            preloaded(&surface, &controller, Some(files.clone()));
            assert_eq!(
                surface.file_drop.dropped.borrow().as_ref(),
                Some(&Dropped {
                    uris: expected_uris.clone(),
                    links: expected_links.clone(),
                })
            );
            assert!(drop_in(
                &surface,
                &surface.root,
                12.0,
                34.0,
                split_value(&files),
            ));
            assert_eq!(
                *surface.file_drop.sent.borrow(),
                [
                    (
                        nsh_core::ROOT_ID,
                        EventKind::FileDragEnter,
                        EventPayload::FileContents(Box::new(
                            FileContents::new(Vec::new(), Vec::new(), None)
                                .with_uris(expected_uris.clone())
                                .with_links(expected_links.clone()),
                        )),
                    ),
                    (
                        nsh_core::ROOT_ID,
                        EventKind::FileDrop,
                        EventPayload::FileContents(Box::new(
                            FileContents::new(
                                Vec::new(),
                                Vec::new(),
                                Some(nsh_core::prelude::point(
                                    nsh_core::Points(12.0),
                                    nsh_core::Points(34.0),
                                )),
                            )
                            .with_uris(expected_uris)
                            .with_links(expected_links),
                        )),
                    ),
                ]
            );
            reset(&surface);
        });
    }

    #[test]
    fn drag_with_only_unacceptable_schemes_is_refused() {
        gtk_test::run(|| {
            let (surface, controller) = listening_surface();
            let files = gdk::FileList::from_array(&[
                gtk::gio::File::for_uri("ftp://example.com/archive.zip"),
                gtk::gio::File::for_uri("javascript:alert(1)"),
            ])
            .to_value();

            assert!(update(&surface, &surface.root, 10.0, 10.0));
            preloaded(&surface, &controller, Some(files.clone()));
            assert!(surface.file_drop.target.borrow().is_none());
            assert!(!update(&surface, &surface.root, 10.0, 10.0));
            assert!(!drop_in(
                &surface,
                &surface.root,
                10.0,
                10.0,
                split_value(&files),
            ));
            assert!(surface.file_drop.sent.borrow().is_empty());
            reset(&surface);
        });
    }

    #[test]
    fn decode_moz_url_handles_utf16_with_and_without_bom_title_and_rejects_other_schemes() {
        let utf16le =
            |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let utf16be =
            |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_be_bytes).collect() };

        assert_eq!(
            decode_moz_url(&utf16le("https://Example.COM/page?a=1\nExample Page")).as_deref(),
            Some("https://example.com/page?a=1")
        );

        let mut with_le_bom = vec![0xFF, 0xFE];
        with_le_bom.extend(utf16le("http://example.org/docs\r\nDocs"));
        assert_eq!(
            decode_moz_url(&with_le_bom).as_deref(),
            Some("http://example.org/docs")
        );

        let mut with_be_bom = vec![0xFE, 0xFF];
        with_be_bom.extend(utf16be("https://example.com/be\nTitle"));
        assert_eq!(
            decode_moz_url(&with_be_bom).as_deref(),
            Some("https://example.com/be")
        );

        assert_eq!(
            decode_moz_url(&utf16le("https://example.com/nul\0")).as_deref(),
            Some("https://example.com/nul")
        );

        assert_eq!(
            decode_moz_url(&utf16le("file:///tmp/a%20b.obj\nLocal")).as_deref(),
            Some("file:///tmp/a%20b.obj")
        );

        for rejected in [
            "javascript:alert(1)\nBookmarklet",
            "ftp://example.com/a.zip\nArchive",
        ] {
            assert_eq!(decode_moz_url(&utf16le(rejected)), None, "{rejected}");
        }

        assert_eq!(decode_moz_url(&[]), None);
        assert_eq!(decode_moz_url(b"https://example.com"), None);
        assert_eq!(decode_moz_url(&[0x00, 0xD8]), None);
    }

    #[test]
    fn moz_url_boxed_value_and_drop_target_formats_follow_priority_and_reject_plain_text() {
        gtk_test::run(|| {
            let (surface, controller) = listening_surface();

            assert_eq!(
                controller.types().as_slice(),
                [gdk::FileList::static_type(), MozUrl::static_type()]
            );
            let target_formats = controller.formats().expect("drop target formats");
            let match_for = |mimes: &[&str]| {
                let offered = gdk::ContentFormats::new(mimes).union_deserialize_types();
                target_formats.match_type(&offered)
            };
            assert_eq!(
                match_for(&["text/uri-list", MOZ_URL_MIME, "text/plain"]),
                gdk::FileList::static_type()
            );
            assert_eq!(
                match_for(&[MOZ_URL_MIME, "text/plain", "text/html"]),
                MozUrl::static_type()
            );
            assert_eq!(match_for(&["text/plain", "text/html"]), glib::Type::INVALID);

            let local = MozUrl("file:///tmp/a%20b.obj".into()).to_value();
            assert_eq!(
                split_value(&local),
                Dropped {
                    uris: vec!["file:///tmp/a%20b.obj".into()],
                    links: Vec::new(),
                }
            );

            let valid = MozUrl("https://Example.COM/chrome-link".into()).to_value();
            assert_eq!(
                split_value(&valid),
                Dropped {
                    uris: Vec::new(),
                    links: vec!["https://example.com/chrome-link".into()],
                }
            );
            assert!(update(&surface, &surface.root, 14.0, 28.0));
            preloaded(&surface, &controller, Some(valid.clone()));
            assert_eq!(
                surface.file_drop.target.borrow().as_ref().map(NshView::id),
                Some(nsh_core::ROOT_ID)
            );
            assert!(update(&surface, &surface.root, 14.0, 28.0));
            assert!(drop_in(
                &surface,
                &surface.root,
                14.0,
                28.0,
                split_value(&valid),
            ));
            assert_eq!(
                surface.file_drop.sent.take(),
                [
                    (
                        nsh_core::ROOT_ID,
                        EventKind::FileDragEnter,
                        EventPayload::FileContents(Box::new(
                            FileContents::new(Vec::new(), Vec::new(), None)
                                .with_links(vec!["https://example.com/chrome-link".into()]),
                        )),
                    ),
                    (
                        nsh_core::ROOT_ID,
                        EventKind::FileDrop,
                        EventPayload::FileContents(Box::new(
                            FileContents::new(
                                Vec::new(),
                                Vec::new(),
                                Some(nsh_core::prelude::point(
                                    nsh_core::Points(14.0),
                                    nsh_core::Points(28.0),
                                )),
                            )
                            .with_links(vec!["https://example.com/chrome-link".into()]),
                        )),
                    ),
                ]
            );

            let rejected = MozUrl("javascript:alert(1)".into()).to_value();
            assert!(update(&surface, &surface.root, 14.0, 28.0));
            preloaded(&surface, &controller, Some(rejected.clone()));
            assert!(surface.file_drop.target.borrow().is_none());
            assert!(!update(&surface, &surface.root, 14.0, 28.0));
            assert!(!drop_in(
                &surface,
                &surface.root,
                14.0,
                28.0,
                split_value(&rejected),
            ));
            assert!(surface.file_drop.sent.borrow().is_empty());
            reset(&surface);
        });
    }

    #[test]
    fn registered_moz_url_deserializer_reads_utf16_stream_into_boxed_value() {
        gtk_test::run(|| {
            register_moz_url();

            let deserialize = |payload: Vec<u8>| -> glib::Value {
                let stream =
                    gtk::gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(payload));
                let result = Rc::new(RefCell::new(None));
                let slot = result.clone();
                gdk::content_deserialize_async(
                    &stream,
                    MOZ_URL_MIME,
                    MozUrl::static_type(),
                    glib::Priority::DEFAULT,
                    gtk::gio::Cancellable::NONE,
                    move |res| {
                        *slot.borrow_mut() = Some(res);
                    },
                );
                assert!(
                    gtk_test::wait_until(|| result.borrow().is_some()),
                    "moz-url deserializer never finished"
                );
                result
                    .borrow_mut()
                    .take()
                    .unwrap()
                    .expect("moz-url deserialization succeeds")
            };

            let mut bytes = vec![0xFF, 0xFE];
            bytes.extend(
                "https://Example.COM/from-stream\nStream Title"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes),
            );
            let value = deserialize(bytes);
            assert_eq!(
                split_value(&value),
                Dropped {
                    uris: Vec::new(),
                    links: vec!["https://example.com/from-stream".into()],
                }
            );

            let bad_bytes: Vec<u8> = "javascript:alert(1)\nBad"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            let bad_value = deserialize(bad_bytes);
            assert!(split_value(&bad_value).is_empty());
        });
    }

    #[test]
    fn gvfs_entries_with_absolute_paths_keep_their_uri_while_web_links_go_to_links() {
        let mut dropped = Dropped::default();
        classify_file_entry("file:///tmp/local.txt".into(), true, &mut dropped);
        classify_file_entry("smb://server/share/doc.pdf".into(), true, &mut dropped);
        classify_file_entry("sftp://host/home/notes.md".into(), true, &mut dropped);
        classify_file_entry(
            "https://example.com/dav/photo.png".into(),
            true,
            &mut dropped,
        );
        classify_file_entry(
            "ftp://example.com/unmounted.zip".into(),
            false,
            &mut dropped,
        );
        classify_file_entry("file://remote/a.txt".into(), false, &mut dropped);
        assert_eq!(
            dropped,
            Dropped {
                uris: vec![
                    "file:///tmp/local.txt".into(),
                    "smb://server/share/doc.pdf".into(),
                    "sftp://host/home/notes.md".into(),
                ],
                links: vec!["https://example.com/dav/photo.png".into()],
            }
        );
    }

    #[test]
    fn drop_uris_routes_files_and_links_and_rejects_other_schemes() {
        gtk_test::run(|| {
            let (surface, _) = listening_surface();

            assert_eq!(
                drop_uris(
                    &surface,
                    15.0,
                    25.0,
                    vec![
                        "https://Example.COM/cat.png?w=80#top".into(),
                        "file:///tmp/notes.pdf".into(),
                        "http://example.org/page".into(),
                        "file:///tmp/img.png".into(),
                    ],
                ),
                Ok(())
            );
            let expected_uris = vec![
                "file:///tmp/notes.pdf".to_owned(),
                "file:///tmp/img.png".to_owned(),
            ];
            let expected_links = vec![
                "https://example.com/cat.png?w=80#top".to_owned(),
                "http://example.org/page".to_owned(),
            ];
            assert_eq!(
                surface.file_drop.sent.take(),
                [
                    (
                        nsh_core::ROOT_ID,
                        EventKind::FileDragEnter,
                        EventPayload::FileContents(Box::new(
                            FileContents::new(Vec::new(), Vec::new(), None)
                                .with_uris(expected_uris.clone())
                                .with_links(expected_links.clone()),
                        )),
                    ),
                    (
                        nsh_core::ROOT_ID,
                        EventKind::FileDrop,
                        EventPayload::FileContents(Box::new(
                            FileContents::new(
                                Vec::new(),
                                Vec::new(),
                                Some(nsh_core::prelude::point(
                                    nsh_core::Points(15.0),
                                    nsh_core::Points(25.0),
                                )),
                            )
                            .with_uris(expected_uris)
                            .with_links(expected_links),
                        )),
                    ),
                ]
            );

            assert_eq!(
                drop_uris(&surface, 5.0, 6.0, vec!["file:///tmp/local.txt".into()]),
                Ok(())
            );
            assert_eq!(
                surface.file_drop.sent.take(),
                [
                    (
                        nsh_core::ROOT_ID,
                        EventKind::FileDragEnter,
                        EventPayload::FileDrop(vec!["file:///tmp/local.txt".into()]),
                    ),
                    (
                        nsh_core::ROOT_ID,
                        EventKind::FileDrop,
                        EventPayload::FileDropAt {
                            uris: vec!["file:///tmp/local.txt".into()],
                            page_position: nsh_core::prelude::point(
                                nsh_core::Points(5.0),
                                nsh_core::Points(6.0),
                            ),
                        },
                    ),
                ]
            );

            assert_eq!(
                drop_uris(&surface, 7.0, 8.0, vec!["https://example.com/only".into()]),
                Ok(())
            );
            assert_eq!(
                surface.file_drop.sent.take(),
                [
                    (
                        nsh_core::ROOT_ID,
                        EventKind::FileDragEnter,
                        EventPayload::FileContents(Box::new(
                            FileContents::new(Vec::new(), Vec::new(), None)
                                .with_links(vec!["https://example.com/only".into()]),
                        )),
                    ),
                    (
                        nsh_core::ROOT_ID,
                        EventKind::FileDrop,
                        EventPayload::FileContents(Box::new(
                            FileContents::new(
                                Vec::new(),
                                Vec::new(),
                                Some(nsh_core::prelude::point(
                                    nsh_core::Points(7.0),
                                    nsh_core::Points(8.0),
                                )),
                            )
                            .with_links(vec!["https://example.com/only".into()]),
                        )),
                    ),
                ]
            );

            for rejected in ["javascript:alert(1)", "ftp://example.com/a.bin"] {
                let err = drop_uris(&surface, 10.0, 10.0, vec![rejected.into()]).unwrap_err();
                assert!(err.contains("neither a local file"), "{err}");
            }
            assert!(surface.file_drop.sent.borrow().is_empty());
            reset(&surface);
        });
    }

    #[test]
    fn answers_copy_when_offered_and_move_only_when_preselected() {
        use gdk::DragAction as A;
        assert_eq!(action(true, A::COPY | A::MOVE | A::ASK), A::COPY);
        assert_eq!(action(true, A::COPY), A::COPY);
        // Wayland: the compositor pre-selected Move before we answered.
        assert_eq!(action(true, A::MOVE), A::MOVE);
        assert_eq!(action(true, A::LINK), A::empty());
        assert_eq!(action(false, A::COPY | A::MOVE), A::empty());
    }

    #[test]
    fn attaches_and_hit_tests_in_a_secondary_window_root() {
        gtk_test::run(|| {
            let surface = gtk_test::surface();
            let window_root = NshView::new(2, nsh_core::ViewKind::View);
            window_root.state_mut().frame = gtk_test::frame(0.0, 0.0, 100.0, 100.0);
            window_root
                .state_mut()
                .events
                .set(EventKind::FileDrop, true);
            window_root
                .state_mut()
                .events
                .set(EventKind::FileDragEnter, true);

            // No listeners registered yet: `attach` does nothing.
            attach(&surface, &window_root);
            assert!(surface.file_drop.controllers.borrow().is_empty());

            // Registering a listener installs on `surface.root`, and `attach`
            // adds a controller to the secondary `<Window>` root without duplicating.
            events_changed(&surface, &window_root);
            attach(&surface, &window_root);
            attach(&surface, &window_root);
            assert_eq!(surface.file_drop.controllers.borrow().len(), 2);

            let window_controller = surface.file_drop.controllers.borrow()[1].1.clone();
            let files =
                gdk::FileList::from_array(&[gtk::gio::File::for_path("/tmp/doc.txt")]).to_value();

            // `surface.root` itself does not accept drops, but `window_root` does.
            assert!(!update(&surface, &surface.root, 10.0, 10.0));
            assert!(update(&surface, &window_root, 10.0, 10.0));
            preloaded(&surface, &window_controller, Some(files));
            assert_eq!(
                surface.file_drop.target.borrow().as_ref().map(NshView::id),
                Some(2)
            );
            assert!(drop_in(
                &surface,
                &window_root,
                10.0,
                10.0,
                Dropped {
                    uris: vec!["file:///tmp/doc.txt".into()],
                    links: Vec::new(),
                },
            ));
            assert_eq!(
                *surface.file_drop.sent.borrow(),
                [
                    (
                        2,
                        EventKind::FileDragEnter,
                        EventPayload::FileDrop(vec!["file:///tmp/doc.txt".into()]),
                    ),
                    (
                        2,
                        EventKind::FileDrop,
                        EventPayload::FileDropAt {
                            uris: vec!["file:///tmp/doc.txt".into()],
                            page_position: nsh_core::prelude::point(
                                nsh_core::Points(10.0),
                                nsh_core::Points(10.0),
                            ),
                        },
                    ),
                ]
            );

            reset(&surface);
            assert!(surface.file_drop.controllers.borrow().is_empty());
        });
    }
}
