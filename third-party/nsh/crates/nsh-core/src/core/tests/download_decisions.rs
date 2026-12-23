use std::{
    cell::RefCell,
    future::Future,
    path::{Path, PathBuf},
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use super::*;
use crate::{
    prelude::*,
    webview::{
        CancelReason, DownloadDestination, DownloadEnd, DownloadOffer, DownloadOutcome,
        DownloadProgress, WebDownload, WebDownloadPending, WebDownloadSource, WebDownloadState,
        download_end, download_offer, download_progress, reply,
    },
};

thread_local! {
    static PENDING: RefCell<Option<WebDownloadPending>> = const { RefCell::new(None) };
    static DOWNLOADS: RefCell<Vec<WebDownload>> = const { RefCell::new(Vec::new()) };
}

fn reset() {
    PENDING.with(|slot| *slot.borrow_mut() = None);
    DOWNLOADS.with(|list| list.borrow_mut().clear());
}

fn pending() -> Option<WebDownloadPending> {
    PENDING.with(|slot| slot.borrow().clone())
}

fn downloads() -> Vec<WebDownload> {
    DOWNLOADS.with(|list| list.borrow().clone())
}

/// The download events the core queued for JS: `(node, state, reason)`.
fn queued_downloads(c: &mut Core<FakeEngine>) -> Vec<(NodeId, String, Option<String>)> {
    let mut events = Vec::new();
    c.take_events(&mut events);
    events
        .into_iter()
        .filter_map(|event| match event {
            crate::element::JsEvent::Event(
                node,
                EventKind::Download,
                EventPayload::Map(entries),
            ) => {
                let field = |name: &str| {
                    entries.iter().find_map(|(k, v)| match v {
                        crate::PayloadValue::Str(value) if *k == name => Some(value.clone()),
                        _ => None,
                    })
                };
                Some((node, field("state").unwrap_or_default(), field("reason")))
            }
            _ => None,
        })
        .collect()
}

/// A web view JS made (no component expands it), listening to both
/// download events.
fn js_web_view(c: &mut Core<FakeEngine>) -> NodeId {
    apply(
        c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::WebView,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Listen {
                id: 2,
                event: EventKind::DownloadPending,
                enabled: true,
            },
            Op::Listen {
                id: 2,
                event: EventKind::Download,
                enabled: true,
            },
        ],
    );
    c.commit().expect("the web view");
    2
}

/// Node `id` listens (`enabled`) or stops listening to a download event.
fn listen(c: &mut Core<FakeEngine>, id: NodeId, event: EventKind, enabled: bool) {
    apply(c, vec![Op::Listen { id, event, enabled }]);
}

#[component]
fn ManualDownloads() -> impl IntoElement {
    web_view("https://example.com/")
        .on_download_pending(|pending: &WebDownloadPending| {
            PENDING.with(|slot| *slot.borrow_mut() = Some(pending.clone()));
        })
        .on_download(|download: &WebDownload| {
            DOWNLOADS.with(|list| list.borrow_mut().push(download.clone()));
        })
        .into_element()
}

#[component]
fn AutomaticDownloads() -> impl IntoElement {
    web_view("https://example.com/")
        .on_download(|download: &WebDownload| {
            DOWNLOADS.with(|list| list.borrow_mut().push(download.clone()));
        })
        .into_element()
}

#[component]
fn ToggleDownloads() -> impl IntoElement {
    let shown = signal(true);
    view()
        .child(dynamic(move || {
            if shown.get() {
                web_view("https://example.com/")
                    .on_download_pending(|pending: &WebDownloadPending| {
                        PENDING.with(|slot| *slot.borrow_mut() = Some(pending.clone()));
                    })
                    .on_download(|download: &WebDownload| {
                        DOWNLOADS.with(|list| list.borrow_mut().push(download.clone()));
                    })
                    .into_element()
            } else {
                view().into_element()
            }
        }))
        .child(
            view()
                .w(px(5.0))
                .h(px(5.0))
                .on_press(move |_: &()| shown.set(false)),
        )
        .into_element()
}

fn web_node(batch: &MountBatch) -> NodeId {
    batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Create { id, kind } if *kind == ViewKind::WebView => Some(*id),
            _ => None,
        })
        .expect("a web view")
}

fn press_nodes(batch: &MountBatch) -> Vec<NodeId> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .collect()
}

fn requests(items: &[MountItem]) -> Vec<(NodeId, u64, crate::webview::WebViewOperation)> {
    items
        .iter()
        .filter_map(|i| match i {
            MountItem::Command {
                id,
                command: Command::WebViewRequest(request),
            } => Some((*id, request.id, request.operation.clone())),
            _ => None,
        })
        .collect()
}

fn offer(id: &str, filename: &str, bytes: Option<u64>) -> EventPayload {
    download_offer(&DownloadOffer {
        id: id.into(),
        url: format!("https://example.com/{filename}"),
        filename: filename.into(),
        mime_type: Some("application/octet-stream".into()),
        bytes,
        method: Some("GET".into()),
        source: WebDownloadSource::Transfer,
    })
}

fn end(id: &str, outcome: DownloadOutcome) -> EventPayload {
    download_end(&DownloadEnd {
        id: id.into(),
        outcome,
    })
}

fn reply_ok(c: &mut Core<FakeEngine>, web: NodeId, request: u64) {
    assert!(c.component_event(
        web,
        EventKind::WebViewReply,
        &reply(request, Ok(serde_json::Value::Null))
    ));
}

/// The engine's loop: commit (and poll the downloads' file work), then
/// hand the core's events to the listeners.
fn pump(c: &mut Core<FakeEngine>) -> Option<MountBatch> {
    let batch = c.commit();
    let mut events = Vec::new();
    c.take_events(&mut events);
    for event in events {
        if let crate::element::JsEvent::Event(id, kind, payload) = event {
            c.component_event(id, kind, &payload);
        }
    }
    batch
}

fn until<T>(what: &str, mut step: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = step() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Pumps until the core sent a platform request; returns it.
fn wait_request(c: &mut Core<FakeEngine>) -> (NodeId, u64, crate::webview::WebViewOperation) {
    until("a platform request", || {
        pump(c).and_then(|batch| requests(&batch.items).into_iter().next())
    })
}

/// Pumps until `count` lifecycle events were reported.
fn wait_downloads(c: &mut Core<FakeEngine>, count: usize) -> Vec<WebDownload> {
    until("the download's events", || {
        pump(c);
        let events = downloads();
        (events.len() >= count).then_some(events)
    })
}

fn settled<T>(answer: impl Future<Output = T>) -> Option<T> {
    let mut answer = std::pin::pin!(answer);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    match answer.as_mut().poll(&mut cx) {
        Poll::Ready(value) => Some(value),
        Poll::Pending => None,
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nsh-core-download-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn staging_in(parent: &Path) -> Option<PathBuf> {
    std::fs::read_dir(parent)
        .ok()?
        .filter_map(Result::ok)
        .find(|entry| {
            entry.file_type().is_ok_and(|t| t.is_dir())
                && entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".nsh-download-")
        })
        .map(|entry| entry.path())
}

#[test]
fn a_manual_download_is_staged_on_accept_and_published_on_finish() {
    reset();
    let dir = scratch("manual");
    let destination = dir.join("out.bin");
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);

    assert!(c.component_event(
        web,
        EventKind::DownloadOffer,
        &offer("d1", "out.bin", Some(3))
    ));
    pump(&mut c);
    let held = pending().expect("the pending download");
    assert_eq!(held.source, WebDownloadSource::Transfer);
    assert_eq!(held.bytes, Some(3));
    assert_eq!(held.method.as_deref(), Some("GET"));
    assert!(!destination.exists());
    assert!(staging_in(&dir).is_none());

    // Accepting stages a private directory whose leaf does not exist.
    // The destination is not accepted until the platform took it.
    let answer = held.accept(destination.clone());
    c.apply_actions();
    let (_, request, operation) = wait_request(&mut c);
    let crate::webview::WebViewOperation::StartDownload { id, staging } = operation else {
        panic!("StartDownload: {operation:?}");
    };
    assert_eq!(id, "d1");
    assert!(!staging.exists(), "the staging leaf must not exist");
    assert!(staging.parent().is_some_and(Path::exists));
    assert!(!destination.exists());
    assert_eq!(settled(answer), None, "accept waits for the platform");

    // Start accepted: the destination is accepted and the platform is
    // writing.
    reply_ok(&mut c, web, request);
    let events = wait_downloads(&mut c, 1);
    assert_eq!(events[0].state, WebDownloadState::Started);
    assert_eq!(events[0].source, WebDownloadSource::Transfer);

    // The transfer finishes: the file is published atomically.
    std::fs::write(&staging, b"abc").unwrap();
    assert!(c.component_event(
        web,
        EventKind::DownloadEnd,
        &end("d1", DownloadOutcome::Finished { bytes: 3 })
    ));
    let events = wait_downloads(&mut c, 2);
    assert_eq!(events[1].state, WebDownloadState::Finished);
    assert_eq!(std::fs::read(&destination).unwrap(), b"abc");
    assert!(staging_in(&dir).is_none(), "the staging directory stays");

    // A late end or cancel never touches the published file.
    assert!(c.component_event(
        web,
        EventKind::DownloadEnd,
        &end(
            "d1",
            DownloadOutcome::Failed {
                code: None,
                message: "late".into()
            }
        )
    ));
    let late = held.cancel();
    c.apply_actions();
    pump(&mut c);
    assert_eq!(
        settled(late),
        Some(Err(crate::element::codes::DOWNLOAD_STATE.into()))
    );
    assert_eq!(std::fs::read(&destination).unwrap(), b"abc");
    assert_eq!(downloads().len(), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancel_waits_for_the_stop_and_the_cleanup() {
    reset();
    let dir = scratch("cancel-pending");
    let destination = dir.join("out.bin");
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);

    assert!(c.component_event(web, EventKind::DownloadOffer, &offer("d2", "out.bin", None)));
    pump(&mut c);
    let held = pending().expect("the pending download");
    let mut cancel = held.cancel();
    c.apply_actions();
    let (_, request, operation) = wait_request(&mut c);
    assert!(matches!(
        operation,
        crate::webview::WebViewOperation::CancelDownload { ref id } if id == "d2"
    ));
    // Not answered, and not reported, until the platform stopped.
    assert_eq!(settled(&mut cancel), None);
    assert!(downloads().is_empty());

    reply_ok(&mut c, web, request);
    let events = wait_downloads(&mut c, 1);
    assert_eq!(events[0].state, WebDownloadState::Cancelled);
    assert_eq!(events[0].reason, Some(CancelReason::App));
    assert_eq!(settled(cancel), Some(Ok(())));
    assert!(!destination.exists());
    assert!(staging_in(&dir).is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unanswered_offer_times_out_after_the_stop() {
    use std::time::SystemTime;

    reset();
    let dir = scratch("timeout");
    let destination = dir.join("out.bin");
    let clock = crate::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);

    assert!(c.component_event(web, EventKind::DownloadOffer, &offer("d3", "out.bin", None)));
    pump(&mut c);
    clock.advance_to(
        crate::time::now() + crate::webview::downloads::OFFER_TIMEOUT + Duration::from_secs(1),
    );
    let (_, request, operation) = wait_request(&mut c);
    assert!(matches!(
        operation,
        crate::webview::WebViewOperation::CancelDownload { ref id } if id == "d3"
    ));
    assert!(downloads().is_empty());
    reply_ok(&mut c, web, request);
    let events = wait_downloads(&mut c, 1);
    assert_eq!(events[0].state, WebDownloadState::Cancelled);
    assert_eq!(events[0].reason, Some(CancelReason::Timeout));
    assert!(!destination.exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn publish_refuses_a_destination_that_appeared_and_keeps_it() {
    reset();
    let dir = scratch("appeared");
    let destination = dir.join("out.bin");
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);

    assert!(c.component_event(
        web,
        EventKind::DownloadOffer,
        &offer("d4", "out.bin", Some(3))
    ));
    pump(&mut c);
    let held = pending().expect("the pending download");
    let answer = held.accept(destination.clone());
    c.apply_actions();
    let (_, request, operation) = wait_request(&mut c);
    assert!(matches!(
        operation,
        crate::webview::WebViewOperation::StartDownload { .. }
    ));
    reply_ok(&mut c, web, request);
    let _ = wait_downloads(&mut c, 1);
    assert_eq!(settled(answer), Some(Ok(())));

    let staging = staging_in(&dir).expect("the staging directory");
    let staging = staging.join("out.bin");
    std::fs::write(&destination, b"the app's").unwrap();
    std::fs::write(&staging, b"abc").unwrap();
    assert!(c.component_event(
        web,
        EventKind::DownloadEnd,
        &end("d4", DownloadOutcome::Finished { bytes: 3 })
    ));
    let events = wait_downloads(&mut c, 2);
    assert_eq!(std::fs::read(&destination).unwrap(), b"the app's");
    assert!(matches!(events[1].state, WebDownloadState::Failed));
    assert_eq!(
        events[1].code.as_deref(),
        Some(crate::element::codes::DOWNLOAD_DESTINATION)
    );
    assert!(staging_in(&dir).is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn overwrite_replaces_the_destination_and_a_size_mismatch_fails() {
    reset();
    let dir = scratch("overwrite");
    let destination = dir.join("out.bin");
    std::fs::write(&destination, b"old").unwrap();
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);

    assert!(c.component_event(
        web,
        EventKind::DownloadOffer,
        &offer("d5", "out.bin", Some(3))
    ));
    pump(&mut c);
    let held = pending().expect("the pending download");
    let answer = held.accept(DownloadDestination::new(destination.clone()).overwrite(true));
    c.apply_actions();
    let (_, request, _) = wait_request(&mut c);
    reply_ok(&mut c, web, request);
    let _ = wait_downloads(&mut c, 1);
    assert_eq!(settled(answer), Some(Ok(())));
    let staging = staging_in(&dir).expect("staging").join("out.bin");
    std::fs::write(&staging, b"new").unwrap();
    assert!(c.component_event(
        web,
        EventKind::DownloadEnd,
        &end("d5", DownloadOutcome::Finished { bytes: 3 })
    ));
    let events = wait_downloads(&mut c, 2);
    assert_eq!(events[1].state, WebDownloadState::Finished);
    assert_eq!(std::fs::read(&destination).unwrap(), b"new");

    // Declared size not met: failed, destination untouched, staging
    // cleaned.
    assert!(c.component_event(
        web,
        EventKind::DownloadOffer,
        &offer("d6", "out.bin", Some(9))
    ));
    pump(&mut c);
    let held = pending().expect("the second pending download");
    drop(held.accept(DownloadDestination::new(destination.clone()).overwrite(true)));
    c.apply_actions();
    let (_, request, _) = wait_request(&mut c);
    reply_ok(&mut c, web, request);
    let _ = wait_downloads(&mut c, 3);
    let staging = staging_in(&dir).expect("staging").join("out.bin");
    std::fs::write(&staging, b"new").unwrap();
    assert!(c.component_event(
        web,
        EventKind::DownloadEnd,
        &end("d6", DownloadOutcome::Finished { bytes: 3 })
    ));
    let events = wait_downloads(&mut c, 4);
    assert_eq!(events[3].state, WebDownloadState::Failed);
    assert_eq!(
        events[3].code.as_deref(),
        Some(crate::element::codes::DOWNLOAD_SIZE)
    );
    assert_eq!(std::fs::read(&destination).unwrap(), b"new");
    assert!(staging_in(&dir).is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn automatic_downloads_land_in_the_apps_data_directory() {
    reset();
    let dir = scratch("automatic");
    let mut c = core();
    c.set_data_dir(Some(dir.clone()));
    c.mount_root(&crate::element::Root::new::<AutomaticDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);

    assert!(c.component_event(
        web,
        EventKind::DownloadOffer,
        &offer("d7", "a.bin", Some(2))
    ));
    let (_, request, operation) = wait_request(&mut c);
    let crate::webview::WebViewOperation::StartDownload { staging, .. } = operation else {
        panic!("StartDownload: {operation:?}");
    };
    reply_ok(&mut c, web, request);
    let events = wait_downloads(&mut c, 1);
    assert_eq!(events[0].state, WebDownloadState::Started);
    std::fs::write(&staging, b"hi").unwrap();
    assert!(c.component_event(
        web,
        EventKind::DownloadEnd,
        &end("d7", DownloadOutcome::Finished { bytes: 2 })
    ));
    let events = wait_downloads(&mut c, 2);
    assert_eq!(events[1].state, WebDownloadState::Finished);
    let expected = dir.join("downloads").join("d7").join("a.bin");
    assert_eq!(std::fs::read(&expected).unwrap(), b"hi");

    let _ = std::fs::remove_dir_all(&dir);
}

/// An app whose web views may show `hosts` (`capabilities.webview`).
fn webview_hosts(hosts: &[&str]) -> Arc<crate::access::Access> {
    Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(
            &serde_json::json!({ "webview": { "hosts": hosts } }),
        )
        .unwrap(),
        granted: None,
    })
}

/// An offer of a download whose response came from `url`.
fn offer_at(id: &str, url: &str) -> EventPayload {
    download_offer(&DownloadOffer {
        id: id.into(),
        url: url.into(),
        filename: "secret".into(),
        mime_type: Some("application/octet-stream".into()),
        bytes: Some(6),
        method: Some("GET".into()),
        source: WebDownloadSource::Transfer,
    })
}

/// The offer's URL is the response's, after the platform followed its
/// redirects: a download that ended up on a host `webview.hosts` does
/// not allow is never offered to the app, its transfer is released and
/// the app hears it failed with `ERR_ACCESS_DENIED`. One on a granted
/// host is offered as before.
#[test]
fn a_held_download_from_a_host_the_grant_does_not_allow_is_refused() {
    reset();
    let dir = scratch("refused-manual");
    let mut c = core();
    c.set_access(webview_hosts(&["example.com"]));
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);

    let secret = "http://127.0.0.1:18732/secret";
    assert!(c.component_event(web, EventKind::DownloadOffer, &offer_at("r1", secret)));
    let (node, request, operation) = wait_request(&mut c);
    assert_eq!(node, web);
    assert!(
        matches!(
            operation,
            crate::webview::WebViewOperation::CancelDownload { ref id } if id == "r1"
        ),
        "the refused transfer is released: {operation:?}"
    );
    assert!(pending().is_none(), "a refused download is never offered");
    let events = downloads();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].state, WebDownloadState::Failed);
    assert_eq!(events[0].url, secret);
    assert_eq!(
        events[0].code.as_deref(),
        Some(crate::element::codes::ACCESS_DENIED)
    );
    reply_ok(&mut c, web, request);
    pump(&mut c);
    assert_eq!(downloads().len(), 1, "the stop reports nothing more");
    assert!(staging_in(&dir).is_none());

    assert!(c.component_event(
        web,
        EventKind::DownloadOffer,
        &offer_at("a1", "https://example.com/report.bin")
    ));
    pump(&mut c);
    let held = pending().expect("a download from a granted host is offered");
    assert_eq!(held.url, "https://example.com/report.bin");

    let _ = std::fs::remove_dir_all(&dir);
}

/// An automatic download takes the same grant: a refused one stages
/// nothing in the app's data directory.
#[test]
fn an_automatic_download_from_a_host_the_grant_does_not_allow_stages_nothing() {
    reset();
    let dir = scratch("refused-automatic");
    let mut c = core();
    c.set_access(webview_hosts(&["example.com"]));
    c.set_data_dir(Some(dir.clone()));
    c.mount_root(&crate::element::Root::new::<AutomaticDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);

    let secret = "http://127.0.0.1:18732/secret";
    assert!(c.component_event(web, EventKind::DownloadOffer, &offer_at("r2", secret)));
    let (_, request, operation) = wait_request(&mut c);
    assert!(
        matches!(
            operation,
            crate::webview::WebViewOperation::CancelDownload { ref id } if id == "r2"
        ),
        "the refused transfer is released, never started: {operation:?}"
    );
    reply_ok(&mut c, web, request);
    let events = wait_downloads(&mut c, 1);
    assert_eq!(events[0].state, WebDownloadState::Failed);
    assert_eq!(
        events[0].code.as_deref(),
        Some(crate::element::codes::ACCESS_DENIED)
    );
    assert!(!dir.join("downloads").join("r2").exists());

    assert!(c.component_event(
        web,
        EventKind::DownloadOffer,
        &offer_at("a2", "https://example.com/report.bin")
    ));
    let (_, _, operation) = wait_request(&mut c);
    assert!(
        matches!(
            operation,
            crate::webview::WebViewOperation::StartDownload { ref id, .. } if id == "a2"
        ),
        "a download from a granted host starts: {operation:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A download of the page's own content (`data:`, `blob:`, an opaque
/// one too) reaches no host: `webview.hosts` leaves it offered, as
/// before.
#[test]
fn a_download_of_the_pages_own_content_takes_no_host_grant() {
    reset();
    let dir = scratch("page-content");
    let mut c = core();
    c.set_access(webview_hosts(&["example.com"]));
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);

    for (id, url) in [
        ("d1", "data:text/plain;base64,aGk="),
        ("d2", "blob:null/0b3c9a6e-58a1-4b8e-9d1c-3f0e8e4f2a11"),
        ("d3", "BLOB:https://elsewhere.test/1f2e"),
    ] {
        assert!(c.component_event(web, EventKind::DownloadOffer, &offer_at(id, url)));
        pump(&mut c);
        let held = pending().unwrap_or_else(|| panic!("{url} is offered"));
        assert_eq!(held.url, url);
        assert!(
            !downloads()
                .iter()
                .any(|e| e.state == WebDownloadState::Failed),
            "{url} is not refused"
        );
        reset();
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn teardown_cancels_and_cleans_only_after_the_stop_is_acknowledged() {
    reset();
    let dir = scratch("teardown");
    let destination = dir.join("out.bin");
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ToggleDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);
    let press = press_nodes(&batch)[0];

    assert!(c.component_event(web, EventKind::DownloadOffer, &offer("d8", "out.bin", None)));
    pump(&mut c);
    let held = pending().expect("the pending download");
    drop(held.accept(destination.clone()));
    c.apply_actions();
    let (_, request, _) = wait_request(&mut c);
    reply_ok(&mut c, web, request);
    let _ = wait_downloads(&mut c, 1);
    let staging = staging_in(&dir).expect("staging").join("out.bin");
    std::fs::write(&staging, b"abc").unwrap();

    // The view goes: cancelled with teardown, and the platform is told
    // to stop; the staging file stays until it says its writer
    // stopped.
    assert!(c.component_event(press, EventKind::Press, &EventPayload::None));
    let (_, request, operation) = wait_request(&mut c);
    assert!(matches!(
        operation,
        crate::webview::WebViewOperation::CancelDownload { ref id } if id == "d8"
    ));
    // The unified contract: no terminal event before the stop ack and
    // the cleanup. The listener went with the node, so the files and
    // the command are what can be observed.
    assert_eq!(downloads().len(), 1);
    assert!(staging.exists(), "the writer may still hold it");

    reply_ok(&mut c, web, request);
    until("the staging cleanup", || {
        pump(&mut c);
        (!staging.exists()).then_some(())
    });
    assert!(!destination.exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn duplicates_foreign_replies_and_unbound_decisions_change_nothing() {
    reset();
    let dir = scratch("duplicates");
    let destination = dir.join("out.bin");
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);

    assert!(c.component_event(web, EventKind::DownloadOffer, &offer("d9", "out.bin", None)));
    pump(&mut c);
    let held = pending().expect("the pending download");
    assert_eq!(
        settled(WebDownloadPending::default().cancel()),
        Some(Err(crate::webview::downloads::UNBOUND.into()))
    );

    let mut first = held.accept(destination.clone());
    let second = held.accept(destination.clone());
    c.apply_actions();
    let (_, request, _) = wait_request(&mut c);
    assert_eq!(
        settled(second),
        Some(Err(crate::element::codes::DOWNLOAD_STATE.into()))
    );
    assert_eq!(settled(&mut first), None);

    // A reply from another node must not consume the request.
    assert!(c.component_event(
        web.wrapping_add(2),
        EventKind::WebViewReply,
        &reply(request, Ok(serde_json::Value::Null))
    ));
    assert_eq!(settled(&mut first), None);
    reply_ok(&mut c, web, request);
    let _ = wait_downloads(&mut c, 1);
    assert_eq!(settled(first), Some(Ok(())));

    // Progress is accepted and surfaces nothing.
    assert!(c.component_event(
        web,
        EventKind::DownloadProgress,
        &download_progress(&DownloadProgress {
            id: "d9".into(),
            received: 10
        })
    ));
    assert_eq!(downloads().len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_queued_end_then_core_drop_cleans_the_staging_only() {
    reset();
    let dir = scratch("shutdown");
    let destination = dir.join("out.bin");
    std::fs::write(&destination, b"keep").unwrap();
    let sink = crate::webview::downloads::DownloadCleanup::new();
    let mut c = core();
    c.set_download_cleanup(sink.clone());
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);

    assert!(c.component_event(
        web,
        EventKind::DownloadOffer,
        &offer("d10", "out.bin", None)
    ));
    pump(&mut c);
    let held = pending().expect("the pending download");
    drop(held.accept(DownloadDestination::new(destination.clone()).overwrite(true)));
    c.apply_actions();
    let (_, request, _) = wait_request(&mut c);
    reply_ok(&mut c, web, request);
    let _ = wait_downloads(&mut c, 1);
    let staging = staging_in(&dir).expect("the staging directory");
    std::fs::write(staging.join("out.bin"), b"partial").unwrap();

    // The platform's End is queued (and recorded by the sink at send
    // time) but the engine stops before consuming it: dropping the
    // whole core must clean the stopped staging, not just a failed
    // send.
    sink.dispatch(
        web,
        EventKind::DownloadEnd,
        &end("d10", DownloadOutcome::Finished { bytes: 3 }),
    );
    assert!(staging.exists(), "a live core may still publish");
    drop(c);
    until("the sink's cleanup", || (!staging.exists()).then_some(()));
    assert_eq!(std::fs::read(&destination).unwrap(), b"keep");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_late_stop_after_failed_cancel_and_core_drop_cleans_staging() {
    reset();
    let dir = scratch("failed-cancel-shutdown");
    let destination = dir.join("out.bin");
    std::fs::write(&destination, b"keep").unwrap();
    let sink = crate::webview::downloads::DownloadCleanup::new();
    let mut c = core();
    c.set_download_cleanup(sink.clone());
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let web = web_node(&c.commit().unwrap());
    assert!(c.component_event(
        web,
        EventKind::DownloadOffer,
        &offer("late-stop", "out.bin", None)
    ));
    pump(&mut c);
    let held = pending().expect("the pending download");
    drop(held.accept(DownloadDestination::new(destination.clone()).overwrite(true)));
    c.apply_actions();
    let (_, start, _) = wait_request(&mut c);
    reply_ok(&mut c, web, start);
    let _ = wait_downloads(&mut c, 1);
    let staging = staging_in(&dir).expect("the staging directory");
    std::fs::write(staging.join("out.bin"), b"partial").unwrap();

    let answer = held.cancel();
    c.apply_actions();
    let (_, cancel, _) = wait_request(&mut c);
    assert!(c.component_event(
        web,
        EventKind::WebViewReply,
        &reply(cancel, Err("stop not confirmed".into()))
    ));
    pump(&mut c);
    assert!(matches!(settled(answer), Some(Err(_))));
    drop(c);
    assert!(staging.exists(), "a failed cancel cannot authorize cleanup");

    sink.dispatch(
        web + 2,
        EventKind::WebViewReply,
        &reply(cancel, Ok(crate::JsonValue::Null)),
    );
    assert!(staging.exists(), "a foreign reply cannot authorize cleanup");
    sink.dispatch(
        web,
        EventKind::WebViewReply,
        &reply(cancel, Ok(crate::JsonValue::Null)),
    );
    until("the late stop's cleanup", || {
        (!staging.exists()).then_some(())
    });
    assert_eq!(std::fs::read(&destination).unwrap(), b"keep");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_finish_before_the_start_reply_starts_once_then_finishes() {
    reset();
    let dir = scratch("end-before-start");
    let destination = dir.join("out.bin");
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);

    assert!(c.component_event(
        web,
        EventKind::DownloadOffer,
        &offer("d11", "out.bin", Some(3))
    ));
    pump(&mut c);
    let held = pending().expect("the pending download");
    let answer = held.accept(destination.clone());
    c.apply_actions();
    let (_, request, _) = wait_request(&mut c);
    let staging = staging_in(&dir).expect("staging").join("out.bin");
    std::fs::write(&staging, b"abc").unwrap();

    // The native setter re-entered: the writer finished before its
    // Start reply. The app hears started, then finished.
    assert!(c.component_event(
        web,
        EventKind::DownloadEnd,
        &end("d11", DownloadOutcome::Finished { bytes: 3 })
    ));
    let events = wait_downloads(&mut c, 2);
    assert_eq!(events[0].state, WebDownloadState::Started);
    assert_eq!(events[1].state, WebDownloadState::Finished);
    assert_eq!(events[0].bytes, None);
    assert_eq!(events[1].bytes, Some(3), "the real file length");
    assert_eq!(settled(answer), Some(Ok(())));
    assert_eq!(std::fs::read(&destination).unwrap(), b"abc");

    // The late Start reply is not a second start.
    reply_ok(&mut c, web, request);
    pump(&mut c);
    assert_eq!(downloads().len(), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rejected_destination_keeps_the_offer_available() {
    reset();
    let dir = scratch("destination-retry");
    let occupied = dir.join("keep.bin");
    std::fs::write(&occupied, b"keep").unwrap();
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let web = web_node(&c.commit().unwrap());
    assert!(c.component_event(
        web,
        EventKind::DownloadOffer,
        &offer("retry", "out.bin", Some(3))
    ));
    pump(&mut c);
    let held = pending().unwrap();
    let mut refused = held.accept(occupied.clone());
    c.apply_actions();
    let refusal = until("destination refusal", || {
        pump(&mut c);
        settled(&mut refused)
    });
    assert!(refusal.is_err());
    assert_eq!(std::fs::read(&occupied).unwrap(), b"keep");
    assert!(downloads().is_empty());
    let destination = dir.join("out.bin");
    let accepted = held.accept(destination.clone());
    c.apply_actions();
    let (_, request, operation) = wait_request(&mut c);
    let crate::webview::WebViewOperation::StartDownload { staging, .. } = operation else {
        panic!("retry must start the same held download");
    };
    reply_ok(&mut c, web, request);
    assert_eq!(settled(accepted), Some(Ok(())));
    std::fs::write(staging, b"abc").unwrap();
    assert!(c.component_event(
        web,
        EventKind::DownloadEnd,
        &end("retry", DownloadOutcome::Finished { bytes: 3 })
    ));
    let events = wait_downloads(&mut c, 2);
    assert_eq!(events[1].state, WebDownloadState::Finished);
    assert_eq!(std::fs::read(destination).unwrap(), b"abc");
    assert_eq!(std::fs::read(occupied).unwrap(), b"keep");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A cancel whose stop the platform confirms with an end instead of a
/// reply to the stop command: the end is the acknowledgement, so the
/// cancel completes (its terminal event is the cancellation, its
/// staging is cleaned) and the late reply changes nothing.
fn cancel_ended_by(name: &str, outcome: DownloadOutcome) {
    reset();
    let dir = scratch(name);
    let destination = dir.join("out.bin");
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);

    assert!(c.component_event(
        web,
        EventKind::DownloadOffer,
        &offer("ended", "out.bin", Some(3))
    ));
    pump(&mut c);
    let held = pending().expect("the pending download");
    drop(held.accept(destination.clone()));
    c.apply_actions();
    let (_, start, _) = wait_request(&mut c);
    reply_ok(&mut c, web, start);
    let events = wait_downloads(&mut c, 1);
    assert_eq!(events[0].state, WebDownloadState::Started);
    let staging = staging_in(&dir).expect("staging").join("out.bin");
    std::fs::write(&staging, b"abc").unwrap();

    let mut cancel = downloads()[0].cancel();
    c.apply_actions();
    let (_, cancel_request, operation) = wait_request(&mut c);
    assert!(matches!(
        operation,
        crate::webview::WebViewOperation::CancelDownload { ref id } if id == "ended"
    ));
    assert_eq!(settled(&mut cancel), None, "the cancel waits for the stop");

    // The writer ended before the platform answered the stop: the
    // cancel was asked for first, so it stands, and its cleanup runs.
    assert!(c.component_event(web, EventKind::DownloadEnd, &end("ended", outcome)));
    let events = wait_downloads(&mut c, 2);
    assert_eq!(events[1].state, WebDownloadState::Cancelled);
    assert_eq!(events[1].reason, Some(CancelReason::App));
    assert_eq!(settled(cancel), Some(Ok(())));
    assert!(staging_in(&dir).is_none(), "the staging directory goes");
    assert!(!destination.exists(), "a cancel publishes nothing");

    // The late reply answers a command the end already settled.
    reply_ok(&mut c, web, cancel_request);
    pump(&mut c);
    assert_eq!(downloads().len(), 2, "no second terminal event");
    assert!(!destination.exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_finish_before_the_cancel_reply_still_finishes_the_cancel() {
    cancel_ended_by(
        "cancel-ended-finish",
        DownloadOutcome::Finished { bytes: 3 },
    );
}

#[test]
fn a_failure_before_the_cancel_reply_still_finishes_the_cancel() {
    cancel_ended_by(
        "cancel-ended-failure",
        DownloadOutcome::Failed {
            code: None,
            message: "the network went".into(),
        },
    );
}

#[test]
fn a_completed_stage_no_poll_took_is_cleaned_when_the_core_drops() {
    reset();
    let dir = scratch("unpolled-stage");
    let destination = dir.join("out.bin");
    let mut c = core();
    // The core's notify is the only sign the file thread finished the
    // stage: it queues the signal first, then notifies.
    let notified = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = notified.clone();
    c.set_task_notify(std::sync::Arc::new(move || {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    c.mount_root(&crate::element::Root::new::<ManualDownloads>(|| ()));
    let batch = c.commit().unwrap();
    let web = web_node(&batch);
    assert!(c.component_event(
        web,
        EventKind::DownloadOffer,
        &offer("d14", "out.bin", None)
    ));
    pump(&mut c);
    let held = pending().expect("the pending download");
    drop(held.accept(destination.clone()));
    // One notification is the executor's for the action; the second is
    // the file thread's, after the staged signal was queued.
    c.apply_actions();
    let staging = until("the queued stage", || {
        (notified.load(std::sync::atomic::Ordering::SeqCst) >= 2)
            .then(|| staging_in(&dir))
            .flatten()
    });
    assert!(staging.exists());

    // No commit takes the signal: the staging directory no session
    // ever learned must still go when the core does.
    drop(c);
    until("the staged directory's cleanup", || {
        (!staging.exists()).then_some(())
    });
    assert!(!destination.exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_last_download_listener_removed_cancels_with_no_listener() {
    reset();
    let dir = scratch("no-listener");
    let mut c = core();
    let web = js_web_view(&mut c);
    assert!(c.component_event(web, EventKind::DownloadOffer, &offer("nl", "out.bin", None)));
    pump(&mut c);

    // Both listeners removed and given back before the turn ends: the
    // mask it ended with still has them, so nothing is cancelled.
    apply(
        &mut c,
        vec![
            Op::Listen {
                id: web,
                event: EventKind::DownloadPending,
                enabled: false,
            },
            Op::Listen {
                id: web,
                event: EventKind::Download,
                enabled: false,
            },
            Op::Listen {
                id: web,
                event: EventKind::DownloadPending,
                enabled: true,
            },
            Op::Listen {
                id: web,
                event: EventKind::Download,
                enabled: true,
            },
        ],
    );
    if let Some(batch) = c.commit() {
        assert!(requests(&batch.items).is_empty(), "both are back");
    }

    // One listener still hears the download and decides its offer.
    listen(&mut c, web, EventKind::Download, false);
    if let Some(batch) = c.commit() {
        assert!(
            requests(&batch.items).is_empty(),
            "a remaining listener keeps the download"
        );
    }

    // The last one goes: the view stays, and its download is stopped.
    listen(&mut c, web, EventKind::DownloadPending, false);
    let batch = c.commit().expect("the cancel command");
    let (node, request, operation) = requests(&batch.items)
        .into_iter()
        .next()
        .expect("a cancel command");
    assert_eq!(node, web);
    assert!(matches!(
        operation,
        crate::webview::WebViewOperation::CancelDownload { ref id } if id == "nl"
    ));
    assert!(c.key(web).is_ok(), "the view itself stays mounted");
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id } if *id == web)),
        "the view is not released"
    );
    // Nothing is reported until the platform confirms its writer
    // stopped.
    let mut events = Vec::new();
    c.take_events(&mut events);
    assert!(events.is_empty(), "the cancel waits for the stop");

    reply_ok(&mut c, web, request);
    let queued = queued_downloads(&mut c);
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].0, web);
    assert_eq!(queued[0].1, WebDownloadState::Cancelled.to_string());
    assert_eq!(
        queued[0].2.as_deref(),
        Some(CancelReason::NoListener.as_str())
    );

    let _ = std::fs::remove_dir_all(&dir);
}
