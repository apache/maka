//! A Rust component's web view serves the URL schemes it registers
//! (`WebView::url_scheme`) when the view is the component's root, mounted
//! from TSX or nested in a Rust view (#6734, point 1): its `WKWebView` is
//! made with a handler for the scheme in its configuration.
//!
//! `NSH_WEB_URL_SCHEME_COMPONENT_CHECK_ONLY=1` runs it alone.
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{
    element::{Registry, web_view_html},
    prelude::*,
};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained, runtime::AnyObject},
    objc2_app_kit::{NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask},
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};

static SHOW: AtomicBool = AtomicBool::new(false);

/// A web view serving `app-assets:`, as the component's root.
#[component]
fn SchemeWeb() -> impl IntoElement {
    web_view_html("<body>scheme</body>".to_string(), None)
        .url_scheme("app-assets", |request| request.fail())
        .w(px(300.0))
        .h(px(160.0))
}

/// A Rust app mounting [`SchemeWeb`] once [`SHOW`] is set.
#[component]
fn Page() -> impl IntoElement {
    let show = signal(false);
    set_interval(Duration::from_millis(2), move || {
        show.set(SHOW.load(Ordering::SeqCst))
    });
    view().flex_1().child(when(move || show.get(), scheme_web))
}

/// A JS app mounting [`SchemeWeb`] from its UI set after `delay` ms.
const JS_APP: &str = r#"
import { component, element, insert, prop } from "nsh:rt";
import { mount, nativeModule, signal } from "nsh";
const { SchemeWeb } = nativeModule("test/web-scheme");
const shown = signal(false);
function App() {
    const root = element("view");
    prop(root, "style", { flex: 1 });
    insert(root, () => (shown() ? component(SchemeWeb, {}) : null));
    setTimeout(() => shown.set(true), 300);
    return root;
}
mount(App);
"#;

fn web_view_under(view: &NSView) -> Option<Retained<NSView>> {
    view.subviews().iter().find_map(|v| {
        if v.class().name().to_bytes().ends_with(b"WKWebView") {
            Some(v.clone())
        } else {
            web_view_under(&v)
        }
    })
}

/// Whether the `WKWebView` under `view` was made with a handler for
/// `app-assets` (`None`: none is made yet).
fn serves_scheme(view: &NSView) -> Option<bool> {
    let web = web_view_under(view)?;
    // SAFETY: WebKit's documented API on the main thread.
    let handler: Option<Retained<AnyObject>> = unsafe {
        let config: Retained<AnyObject> = msg_send![&web, configuration];
        msg_send![&config, urlSchemeHandlerForURLScheme: &*NSString::from_str("app-assets")]
    };
    Some(handler.is_some())
}

fn pump(seconds: f64) {
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(seconds));
}

/// Mounts [`SchemeWeb`] on a fresh app (JS or Rust); whether its web view
/// serves the scheme.
fn made_with_scheme(mtm: MainThreadMarker, js: bool) -> bool {
    SHOW.store(false, Ordering::SeqCst);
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
    if js {
        app.load(platform::Bundle::source(JS_APP.to_owned()).into());
    } else {
        app.load(platform::App::Rust(platform::Root::of::<Page>()));
    }
    window.orderFront(None);
    pump(0.3);
    SHOW.store(true, Ordering::SeqCst);
    let end = Instant::now() + Duration::from_secs(15);
    let served = loop {
        if let Some(served) = serves_scheme(&app.view()) {
            break served;
        }
        assert!(
            Instant::now() < end,
            "the component's web view was never made"
        );
        pump(0.01);
    };
    app.stop();
    window.close();
    pump(0.2);
    served
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm).finishLaunching();
    // The default set (`nsh/base`'s core part) and this test's.
    let mut set = Registry::ui_set("test/web-scheme");
    set.register::<SchemeWeb>();
    platform::set_ui_sets(vec![
        nsh_base::registry_of([nsh_base::parts::core as nsh_base::parts::Part]),
        set,
    ]);
    let js = made_with_scheme(mtm, true);
    let rust = made_with_scheme(mtm, false);
    println!("web_url_scheme_component: from TSX: {js}, nested in Rust: {rust}");
    assert!(
        js,
        "a Rust component's web view mounted from TSX was made without its URL scheme"
    );
    assert!(
        rust,
        "a Rust component's web view nested in a Rust view was made without its URL scheme"
    );
    println!("web_url_scheme_component: the web view is made with its URL schemes");
}
