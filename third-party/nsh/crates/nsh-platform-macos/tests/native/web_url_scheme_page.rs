//! A web view shows pages of a URL scheme it serves (`WebView::url_scheme`)
//! once the app itself opened one, without a `webview.hosts` entry (#6734,
//! point 2): they link to each other and run at an origin of their own. A
//! page the app did not open there cannot navigate to them.
//!
//! `NSH_WEB_URL_SCHEME_PAGE_CHECK_ONLY=1` runs it alone.
use std::{
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_core::{
    access::Capabilities,
    element::{web_view, web_view_html},
    prelude::*,
    web_resource::{WebResource, WebResourceRequest},
};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly},
    objc2_app_kit::{NSApplication, NSBackingStoreType, NSWindow, NSWindowStyleMask},
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize},
};

/// Tells what works on the page, then opens the scheme's other page.
const INDEX: &str = r#"<!doctype html><script type="module">
let stored; try { localStorage.setItem("k", "v"); stored = localStorage.getItem("k"); } catch (e) { stored = String(e); }
history.pushState({}, "", "/route");
const { value } = await import("/module.js");
window.nsh.postMessage(["index", location.href, isSecureContext, stored, value].join(" "));
location.href = "/about.html";
</script>"#;
const ABOUT: &str =
    "<!doctype html><script>window.nsh.postMessage('about ' + location.href)</script>";
/// A page without the app's origin, which tries to open the app's page.
const OTHER: &str = "<!doctype html><script>location.href = 'app-assets://app/index.html'</script>";

/// How [`Page`] opens its web view: an index of [`CASES`].
static CASE: AtomicUsize = AtomicUsize::new(0);
const CASES: [&str; 3] = ["src", "base URL", "other page"];

/// What the web view reported and the scheme's documents it asked for.
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn log(line: String) {
    LOG.lock().unwrap().push(line);
}

fn serve(request: WebResourceRequest) {
    let (mime, body) = match request.url() {
        "app-assets://app/module.js" => ("text/javascript", "export const value = 'module';"),
        "app-assets://app/about.html" => ("text/html", ABOUT),
        url => {
            log(format!("asked {url}"));
            ("text/html", INDEX)
        }
    };
    request.respond(WebResource::new(mime, body.as_bytes()));
}

#[component]
fn Page() -> impl IntoElement {
    let web = match CASE.load(Ordering::SeqCst) {
        0 => web_view("app-assets://app/index.html".to_string()),
        1 => web_view_html(INDEX.to_string(), Some("app-assets://app/")),
        _ => web_view_html(OTHER.to_string(), None),
    };
    view().flex_1().child(
        web.url_scheme("app-assets", serve)
            .on_message(|message: &str| log(message.to_owned()))
            .on_error(|message: &str| log(format!("error {message}")))
            .flex_1(),
    )
}

fn pump(seconds: f64) {
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(seconds));
}

/// What [`LOG`] holds once a line starts with `last`.
fn opened(mtm: MainThreadMarker, case: usize, last: &str) -> Vec<String> {
    CASE.store(case, Ordering::SeqCst);
    LOG.lock().unwrap().clear();
    // SAFETY: created on the main thread and retained until after close.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(360.0, 240.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let app = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (360, 240),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    // Web views are granted, and no host.
    let capabilities = serde_json::json!({ "webview": { "hosts": [] } });
    app.load(platform::App::Rust(
        platform::Root::of::<Page>().capabilities(Capabilities::from_json(&capabilities).unwrap()),
    ));
    window.orderFront(None);
    let end = Instant::now() + Duration::from_secs(20);
    while !LOG.lock().unwrap().iter().any(|l| l.starts_with(last)) {
        assert!(
            Instant::now() < end,
            "{}: no `{last}` in {:?}",
            CASES[case],
            LOG.lock().unwrap()
        );
        pump(0.01);
    }
    // Anything that comes after it.
    pump(0.3);
    app.stop();
    window.close();
    pump(0.2);
    LOG.lock().unwrap().clone()
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    let pages = [
        "index app-assets://app/route true v module",
        "about app-assets://app/about.html",
    ];
    let src = opened(mtm, 0, "about");
    println!("web_url_scheme_page: src: {src:?}");
    assert_eq!(
        src,
        ["asked app-assets://app/index.html", pages[0], pages[1]]
    );
    // The app's HTML is the page: the scheme is not asked for it.
    let base = opened(mtm, 1, "about");
    println!("web_url_scheme_page: base URL: {base:?}");
    assert_eq!(base, pages);
    let other = opened(mtm, 2, "error");
    println!("web_url_scheme_page: other page: {other:?}");
    assert!(
        matches!(&other[..], [e] if e.contains("app-assets://app/index.html is not granted")),
        "a page the app did not open there reached its scheme: {other:?}"
    );
    println!("web_url_scheme_page: the app's pages open, and only for the app");
}
