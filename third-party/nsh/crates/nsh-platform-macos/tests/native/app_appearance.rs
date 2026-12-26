//! The app's appearance (`nsh.json` `"appearance"`, `setColorScheme`) as
//! AppKit sees it, read from the real views and the application:
//! - in the standalone runner, the application takes it from launch on
//!   (`NSApplication.appearance`, which the UI AppKit draws itself, as the
//!   dimming behind an alert sheet, follows), and `"system"` clears it;
//!   the app's views take it too;
//! - an embedded `AppView` takes it from launch on, over its host window's,
//!   and never changes its host app's (the application's stays unset); a
//!   window the app opens takes it on the `NSWindow` itself (its frame,
//!   title bar and sheets), not only on its views, and follows its changes;
//!   a detached `PopupPanel` overlay takes the root view's explicit
//!   appearance when forced, falls back to its owner window's under
//!   `"system"`, and updates live when the scheme changes;
//! - an embedded `AppView` under `"system"` follows the embedding app's
//!   appearance (`AppView::set_appearance`) over its host window's, in its
//!   views and its environment (`dark()`), until the app sets its own, and
//!   follows the host window again once the embedding app gives `System`;
//! - an app that forced an appearance and follows the system again reads the
//!   system's (`dark()`) on its next turn (#7999): the standalone runner's,
//!   and an embedded view's whose host window changed meanwhile.
//!
//! Each case runs in a process of its own, so the application starts with
//! no appearance of its own whatever other checks set:
//! `NSH_APP_APPEARANCE_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored`.

use std::{
    process::Command,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
    time::{Duration, Instant},
};

use nsh_core::{
    element::desktop::{WindowRef, open_window, window},
    prelude::*,
};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message},
    objc2_app_kit::{
        NSAccessibility, NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua,
        NSAppearanceNameDarkAqua, NSApplication, NSBackingStoreType, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize},
};

/// What the app does next: set the scheme to 1 system, 2 light, 3 dark;
/// 4 open a window of its own; 5 show an anchored popup overlay; 6 system,
/// then read `dark()` on the next turn into [`NEXT_TURN`] (0: nothing).
static ACTION: AtomicUsize = AtomicUsize::new(0);

/// What `dark()` was on the turn after action 6: 1 light, 2 dark (0: not
/// read yet).
static NEXT_TURN: AtomicUsize = AtomicUsize::new(0);

fn case() -> String {
    std::env::var("NSH_APP_APPEARANCE_CASE").unwrap()
}

/// The app's content: it does what the check asks for.
#[component]
fn Content() -> impl IntoElement {
    let opened: std::rc::Rc<std::cell::RefCell<Vec<WindowRef>>> = Default::default();
    let show_popup = signal(false);
    let anchor = element_ref();
    set_interval(Duration::from_millis(5), move || {
        match ACTION.swap(0, SeqCst) {
            1 => set_color_scheme(Appearance::System),
            2 => set_color_scheme(Appearance::Light),
            3 => set_color_scheme(Appearance::Dark),
            4 => opened.borrow_mut().extend(open_window(
                window().id("opened").title("Opened").content(|| {
                    view()
                        .test_id("opened")
                        .size_full()
                        .child(text("Opened window"))
                }),
            )),
            5 => show_popup.set(true),
            6 => {
                set_color_scheme(Appearance::System);
                set_timeout(Duration::ZERO, || {
                    NEXT_TURN.store(1 + usize::from(nsh_core::element::dark()), SeqCst);
                });
            }
            _ => {}
        }
    });
    view()
        .test_id("content")
        .size_full()
        .child(
            view()
                .element_ref(&anchor)
                .w(px(120.0))
                .h(px(28.0))
                .child(text("App appearance check")),
        )
        // The environment's scheme, as the app reads it.
        .child(dynamic(|| {
            view()
                .test_id(if nsh_core::element::dark() {
                    "scheme-dark"
                } else {
                    "scheme-light"
                })
                .w(px(20.0))
                .h(px(20.0))
        }))
        .child(dynamic(move || {
            show_popup.get().then(move || {
                overlay()
                    .anchor(&anchor)
                    .test_id("popup")
                    .w(px(120.0))
                    .h(px(60.0))
                    .child(text("Popup overlay"))
            })
        }))
}

/// The standalone app's one window: the app root is the invisible host.
#[component]
fn App() -> impl IntoElement {
    window().id("main").content(content)
}

/// The view with accessibility identifier `id` in or under `view`.
fn find(view: &NSView, id: &str) -> Option<objc2::rc::Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|i| i.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|v| find(&v, id))
}

/// The app's content view, in whichever window shows it.
fn content_view(app: &NSApplication) -> Option<objc2::rc::Retained<NSView>> {
    app.windows()
        .iter()
        .find_map(|w| find(&*w.contentView()?, "content"))
}

/// The window showing the view with accessibility identifier `id`.
fn window_of(app: &NSApplication, id: &str) -> Option<objc2::rc::Retained<NSWindow>> {
    app.windows()
        .iter()
        .find(|w| w.contentView().is_some_and(|v| find(&v, id).is_some()))
        .map(|w| w.retain())
}

/// The opened window's own appearance (set on the `NSWindow`) and its
/// effective one.
fn opened(app: &NSApplication) -> (Option<bool>, bool) {
    window_appearance(app, "opened")
}

/// The popup panel's own appearance (set on the `NshPopupPanel`) and its
/// effective one.
fn popup_panel(app: &NSApplication) -> (Option<bool>, bool) {
    window_appearance(app, "popup")
}

fn window_appearance(app: &NSApplication, id: &str) -> (Option<bool>, bool) {
    let window = window_of(app, id).unwrap_or_else(|| panic!("the {id} window"));
    (
        dark(window.appearance().as_deref()),
        dark(Some(&window.effectiveAppearance())).unwrap(),
    )
}

/// `Some(true)`: a dark appearance, `Some(false)`: a light one.
fn dark(appearance: Option<&NSAppearance>) -> Option<bool> {
    appearance.map(|a| a.name().to_string().contains("Dark"))
}

/// Runs the main run loop until `done` holds, for at most 5 s.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        let soon = NSDate::dateWithTimeIntervalSinceNow(0.02);
        NSRunLoop::currentRunLoop().runUntilDate(&soon);
    }
}

/// The application's appearance and the content's.
fn measure(app: &NSApplication) -> (Option<bool>, bool) {
    let view = content_view(app).expect("the content view");
    (
        dark(app.appearance().as_deref()),
        dark(Some(&view.effectiveAppearance())).unwrap(),
    )
}

/// The application's appearance and the content's, after the app set the
/// scheme `action` asks for (0: as it launched), running the run loop.
fn after(app: &NSApplication, action: usize) -> (Option<bool>, bool) {
    if action != 0 {
        ACTION.store(action, SeqCst);
        until("the scheme change", || ACTION.load(SeqCst) == 0);
    }
    // The engine's batch reaches the main queue a turn or two later.
    let soon = NSDate::dateWithTimeIntervalSinceNow(0.2);
    NSRunLoop::currentRunLoop().runUntilDate(&soon);
    measure(app)
}

thread_local! {
    /// The standalone case's readings, in order.
    static READINGS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Runs `stage` of the standalone case 200 ms from now, on the main queue
/// (which `run_app`'s run loop drains: the case never runs a loop of its
/// own inside a queue block, which would hold the engine's batches).
fn later(stage: usize) {
    dispatch2::DispatchQueue::main()
        .after(dispatch2::DispatchTime::NOW.time(200_000_000), move || {
            drive(stage)
        })
        .unwrap();
}

/// Reads the standalone app's appearance once the app set the scheme of
/// the stage before: as it launched (0), under `"system"` (1), in light
/// (2); then quits.
fn drive(stage: usize) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    // Not mounted yet, or the app has not taken the last change yet.
    if content_view(&app).is_none() || ACTION.load(SeqCst) != 0 {
        later(stage);
        return;
    }
    let (application, view) = measure(&app);
    let reading = match stage {
        0 => format!("launch {application:?} {view}"),
        // Under "system" the content follows the system's.
        1 => format!(
            "system {application:?} {}",
            view == dark(Some(&app.effectiveAppearance())).unwrap()
        ),
        _ => format!("light {application:?} {view}"),
    };
    READINGS.with(|r| r.borrow_mut().push(reading));
    match stage {
        0 => ACTION.store(1, SeqCst),
        1 => ACTION.store(2, SeqCst),
        _ => {
            println!("{}", READINGS.with(|r| r.borrow().join(" ")));
            platform::quit_app();
            return;
        }
    }
    // The engine's batch for the change reaches the main queue later.
    dispatch2::DispatchQueue::main()
        .after(dispatch2::DispatchTime::NOW.time(300_000_000), move || {
            drive(stage + 1)
        })
        .unwrap();
}

/// The standalone runner launched in dark: it reports the application's
/// and the content's appearance at launch, under `"system"` and in light.
fn standalone() {
    later(0);
    let options = platform::AppOptions {
        title: "App appearance check".into(),
        appearance: Appearance::Dark,
        ..Default::default()
    };
    // As a packaged app with `"appearance": "dark"` has it: the runner opens
    // in it (`AppOptions::appearance`, from the bundle's Info.plist) and
    // the app sets it (`Root::appearance`, generated from `nsh.json`).
    let source =
        platform::AppSource::Rust(platform::Root::of::<App>().appearance(Appearance::Dark));
    assert_eq!(
        platform::run_app(source, options),
        std::process::ExitCode::SUCCESS
    );
}

/// The standalone app forces the opposite of the system's appearance
/// (stage 0), then follows the system again (1): `dark()` on its next turn
/// is the system's (2).
fn follow_again(stage: usize, system_dark: bool) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let ready = content_view(&app).is_some()
        && ACTION.load(SeqCst) == 0
        && (stage < 2 || NEXT_TURN.load(SeqCst) != 0);
    if ready {
        match stage {
            0 => ACTION.store(if system_dark { 2 } else { 3 }, SeqCst),
            1 => ACTION.store(6, SeqCst),
            _ => {
                let dark = NEXT_TURN.load(SeqCst) == 2;
                println!("followed the system again {}", dark == system_dark);
                platform::quit_app();
                return;
            }
        }
    }
    // The engine's batch for the change reaches the main queue later.
    dispatch2::DispatchQueue::main()
        .after(dispatch2::DispatchTime::NOW.time(300_000_000), move || {
            follow_again(stage + usize::from(ready), system_dark)
        })
        .unwrap();
}

/// The standalone runner under `"system"`: [`follow_again`].
fn system(app: &NSApplication) {
    follow_again(0, dark(Some(&app.effectiveAppearance())).unwrap());
    let options = platform::AppOptions {
        title: "App appearance check".into(),
        ..Default::default()
    };
    let source = platform::AppSource::Rust(platform::Root::of::<App>());
    assert_eq!(
        platform::run_app(source, options),
        std::process::ExitCode::SUCCESS
    );
}

/// An embedded `AppView` launched in dark in a light host window: it
/// reports the application's and the content's appearance at launch,
/// under `"system"` (the host window's) and in dark again.
fn embedded() {
    let mtm = MainThreadMarker::new().expect("the main thread");
    let app = NSApplication::sharedApplication(mtm);
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 300.0));
    // SAFETY: a plain titled window, released by the check's end.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    // SAFETY: an immutable AppKit constant.
    let light = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua });
    window.setAppearance(light.as_deref());
    let options = platform::AppOptions {
        size: (400, 300),
        appearance: Appearance::Dark,
        ..Default::default()
    };
    let view = platform::AppView::new(mtm, options);
    window.setContentView(Some(&view.view()));
    crate::test_window::show_background(&window);
    // The host's launch value and the app's own, as for the runner.
    view.load(
        platform::Root::of::<Content>()
            .appearance(Appearance::Dark)
            .into(),
    );
    until("the first mount", || content_view(&app).is_some());
    let (launch_app, launch_view) = after(&app, 0);
    // A window opened with no change of scheme since launch.
    ACTION.store(4, SeqCst);
    until("the opened window", || window_of(&app, "opened").is_some());
    let (launch_own, launch_effective) = opened(&app);
    // An anchored overlay moved to a detached `PopupPanel` with no change of
    // scheme since launch.
    ACTION.store(5, SeqCst);
    until("the popup panel", || window_of(&app, "popup").is_some());
    let (popup_launch_own, popup_launch_effective) = popup_panel(&app);
    let (system_app, system_view) = after(&app, 1);
    let (system_own, system_effective) = opened(&app);
    let (popup_system_own, popup_system_effective) = popup_panel(&app);
    let (dark_app, dark_view) = after(&app, 3);
    let (dark_own, dark_effective) = opened(&app);
    let (popup_dark_own, popup_dark_effective) = popup_panel(&app);
    println!(
        "launch {launch_app:?} {launch_view} system {system_app:?} {system_view} dark {dark_app:?} {dark_view}"
    );
    println!(
        "opened launch {launch_own:?} {launch_effective} system {system_own:?} {system_effective} dark {dark_own:?} {dark_effective}"
    );
    println!(
        "popup launch {popup_launch_own:?} {popup_launch_effective} system {popup_system_own:?} {popup_system_effective} dark {popup_dark_own:?} {popup_dark_effective}"
    );
    for w in app.windows().iter() {
        if w.title().to_string() == "Opened" {
            w.close();
        }
    }
    view.stop();
    window.close();
}

/// The content's effective appearance and the environment's scheme, as
/// `dark/dark`, after the run loop ran the change through.
fn scheme(app: &NSApplication) -> String {
    let soon = NSDate::dateWithTimeIntervalSinceNow(0.2);
    NSRunLoop::currentRunLoop().runUntilDate(&soon);
    let view = content_view(app).expect("the content view");
    let effective = dark(Some(&view.effectiveAppearance())).unwrap();
    let env = if find(&view, "scheme-dark").is_some() {
        true
    } else {
        assert!(find(&view, "scheme-light").is_some(), "the scheme probe");
        false
    };
    format!("{effective}/{env}")
}

/// An embedded `AppView` following the system in a light host window: the
/// embedding app's dark appearance stands in for the window's, the app's
/// own light one wins over it, `"system"` gives the embedding app's back,
/// and the embedding app's `System` the host window's.
fn host() {
    let mtm = MainThreadMarker::new().expect("the main thread");
    let app = NSApplication::sharedApplication(mtm);
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 300.0));
    // SAFETY: a plain titled window, released by the check's end.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    // SAFETY: an immutable AppKit constant.
    let light = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua });
    window.setAppearance(light.as_deref());
    let options = platform::AppOptions {
        size: (400, 300),
        ..Default::default()
    };
    let view = platform::AppView::new(mtm, options);
    window.setContentView(Some(&view.view()));
    crate::test_window::show_background(&window);
    view.load(platform::Root::of::<Content>().into());
    until("the first mount", || content_view(&app).is_some());
    let launch = scheme(&app);
    view.set_appearance(Appearance::Dark);
    let host_dark = scheme(&app);
    let _ = after(&app, 2);
    let app_light = scheme(&app);
    let _ = after(&app, 1);
    let app_system = scheme(&app);
    view.set_appearance(Appearance::System);
    let system = scheme(&app);
    // The host window turns dark while the app forces light.
    let _ = after(&app, 2);
    // SAFETY: an immutable AppKit constant.
    let dark = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua });
    window.setAppearance(dark.as_deref());
    let forced = scheme(&app);
    let _ = after(&app, 6);
    until("the next turn", || NEXT_TURN.load(SeqCst) != 0);
    let next_turn = NEXT_TURN.load(SeqCst) == 2;
    // An app that starts where one forced light shows it as AppKit does.
    let _ = after(&app, 2);
    view.load(platform::Root::of::<Content>().into());
    until("the next app's mount", || content_view(&app).is_some());
    let reloaded = scheme(&app);
    println!(
        "host launch {launch} dark {host_dark} app-light {app_light} app-system {app_system} system {system} forced {forced} next-turn {next_turn} reloaded {reloaded}"
    );
    view.stop();
    window.close();
}

pub(super) fn run_case() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(20));
        eprintln!("app appearance check timed out");
        std::process::exit(2);
    });
    // The application has no appearance of its own until the app's.
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    assert!(app.appearance().is_none(), "the application starts unset");
    match case().as_str() {
        "standalone" => standalone(),
        "embedded" => embedded(),
        "host" => host(),
        "system" => system(&app),
        other => panic!("no app appearance case {other}"),
    }
}

pub(super) fn run() {
    let cases: [(&str, &[&str]); 4] = [
        // The application is dark from launch, unset under "system" (the
        // content then follows the system's), light in light.
        (
            "standalone",
            &["launch Some(true) true system None true light Some(false) false"],
        ),
        (
            "embedded",
            &[
                // The application stays unset; the content is dark from
                // launch over its light host window, follows the host
                // window under "system", and is dark again.
                "launch None true system None false dark None true",
                // A window it opens is dark on the `NSWindow` itself from
                // launch, whatever the host app's; unset under "system"
                // (it follows the host app's, then the system's); dark
                // again.
                "opened launch Some(true) true system None ",
                " dark Some(true) true",
                // A detached `PopupPanel` takes the root view's explicit dark
                // appearance at launch, falls back to the light host window's
                // appearance under "system", and updates live back to dark.
                "popup launch Some(true) true system Some(false) false dark Some(true) true",
            ],
        ),
        (
            "host",
            // Light from the host window, dark from the embedding app, light
            // from the app's own, dark again under "system", light again
            // from the host window once the embedding app gives `System`.
            // Light stays while the app forces it over a host window turned
            // dark, which the app shows on its next turn once it follows
            // the system again. An app loaded where one left light forced
            // is in light, its views and `dark()` alike.
            &[
                "host launch false/false dark true/true app-light false/false app-system true/true system false/false forced false/false next-turn true reloaded false/false",
            ],
        ),
        ("system", &["followed the system again true"]),
    ];
    for (case, expected) in cases {
        let output = Command::new(std::env::current_exe().unwrap())
            .arg("--ignored")
            .env("NSH_APP_APPEARANCE_CASE", case)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{case}: {stdout}\n{stderr}");
        for expected in expected {
            assert!(stdout.contains(expected), "{case}: {stdout}\n{stderr}");
        }
        println!("app_appearance: {case}: {}", expected.join(" / "));
    }
}
