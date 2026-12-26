//! Standalone macOS close checks for implicit and explicit main windows.
//! Each case runs in its own process with a real `NSApplication` and `NSWindow`.

use std::{process::Command, sync::OnceLock, time::Duration};

use nsh_platform_macos::{
    self as platform, Bundle,
    objc2::{MainThreadMarker, rc::Retained},
    objc2_app_kit::{
        NSApplication, NSApplicationDelegate, NSEvent, NSEventModifierFlags, NSEventType, NSWindow,
    },
    objc2_foundation::{NSPoint, NSString},
};

const TITLE: &str = "Implicit quit check";
static VISIBLE_AFTER_REOPEN: OnceLock<usize> = OnceLock::new();
static VISIBLE_AFTER_CLOSE: OnceLock<usize> = OnceLock::new();

fn case() -> String {
    std::env::var("NSH_IMPLICIT_QUIT_CASE").unwrap()
}

fn app_window(app: &NSApplication) -> Option<Retained<NSWindow>> {
    app.windows()
        .iter()
        .find(|w| w.isVisible() && w.title().to_string() == TITLE)
}

fn visible_app_windows(app: &NSApplication) -> usize {
    app.windows()
        .iter()
        .filter(|w| w.isVisible() && w.title().to_string() == TITLE)
        .count()
}

fn schedule(delay_ms: u64, f: impl FnOnce() + Send + 'static) {
    dispatch2::DispatchQueue::main()
        .after(
            dispatch2::DispatchTime::NOW.time((delay_ms * 1_000_000) as i64),
            f,
        )
        .unwrap();
}

fn send_cmd_w(app: &NSApplication, window: &NSWindow) {
    let chars = NSString::from_str("w");
    let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::Command,
        0.0,
        window.windowNumber(),
        None,
        &chars,
        &chars,
        false,
        13,
    )
    .expect("Cmd+W key event");
    let handled = app
        .mainMenu()
        .is_some_and(|menu| menu.performKeyEquivalent(&event));
    assert!(handled, "main menu should handle Cmd+W");
}

fn reopen_after_hide(number: isize) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    if visible_app_windows(&app) != 0 {
        schedule(50, move || reopen_after_hide(number));
        return;
    }
    app.delegate()
        .unwrap()
        .applicationShouldHandleReopen_hasVisibleWindows(&app, false);
    schedule(50, move || close_reopened_window(number));
}

fn close_reopened_window(number: isize) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let Some(window) = app.windowWithWindowNumber(number).filter(|w| w.isVisible()) else {
        schedule(50, move || close_reopened_window(number));
        return;
    };
    VISIBLE_AFTER_REOPEN.set(visible_app_windows(&app)).unwrap();
    window.performClose(None);
    check_hidden();
}

fn check_hidden() {
    schedule(600, || {
        let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
        VISIBLE_AFTER_CLOSE.set(visible_app_windows(&app)).unwrap();
        platform::quit_app();
    });
}

fn drive(attempt: usize) {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    let Some(window) = app_window(&app) else {
        assert!(attempt < 50, "app window never became visible");
        schedule(100, move || drive(attempt + 1));
        return;
    };
    let name = case();
    if name == "implicit-cmd-w" {
        if !window.isKeyWindow() {
            assert!(attempt < 50, "app window never became key for Cmd+W");
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
            window.makeKeyAndOrderFront(None);
            schedule(100, move || drive(attempt + 1));
            return;
        }
        send_cmd_w(&app, &window);
    } else {
        // Red close button action (`performClose:`).
        window.performClose(None);
    }
    if name == "explicit-reopen" {
        reopen_after_hide(window.windowNumber());
    } else if matches!(
        name.as_str(),
        "implicit-platform" | "implicit-runtime-platform" | "explicit-window"
    ) {
        check_hidden();
    }
}

pub(super) fn run_case() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(12));
        eprintln!("implicit_quit case `{}` timed out", case());
        std::process::exit(2);
    });
    schedule(100, || drive(0));

    let name = case();
    let source = match name.as_str() {
        "implicit-close" | "implicit-cmd-w" => Bundle::source(format!(
            r#"
            import {{ mount }} from "nsh";
            import {{ currentWindow }} from "nsh/desktop";
            import {{ element }} from "nsh:rt";
            mount(() => {{
                currentWindow().set({{ title: {TITLE:?} }});
                return element("view");
            }});
            "#
        )),
        "implicit-platform" => Bundle::source(format!(
            r#"
            import {{ mount }} from "nsh";
            import {{ currentWindow }} from "nsh/desktop";
            import {{ element }} from "nsh:rt";
            mount(() => {{
                currentWindow().set({{ title: {TITLE:?} }});
                return element("view");
            }});
            "#
        ))
        .with_application(Some(r#"{"quitMode":"platform"}"#)),
        "implicit-runtime-platform" => Bundle::source(format!(
            r#"
            import {{ mount }} from "nsh";
            import {{ Application, currentWindow }} from "nsh/desktop";
            import {{ element }} from "nsh:rt";
            mount(() => {{
                Application.setQuitMode("platform");
                currentWindow().set({{ title: {TITLE:?} }});
                return element("view");
            }});
            "#
        )),
        "explicit-reopen" => Bundle::source(format!(
            r#"
            import {{ mount }} from "nsh";
            import {{ Application, Window }} from "nsh/desktop";
            import {{ element }} from "nsh:rt";
            mount(() => {{
                Application.on("reopen", () => Window.get("main").focus());
                return Window({{
                    id: "main",
                    title: {TITLE:?},
                    closeOnPress: false,
                    onClosePress: () => Window.get("main").hide(),
                    get children() {{ return element("view"); }},
                }});
            }});
            "#
        )),
        "explicit-window" => Bundle::source(format!(
            r#"
            import {{ mount, signal }} from "nsh";
            import {{ Window }} from "nsh/desktop";
            import {{ element }} from "nsh:rt";
            mount(() => {{
                const open = signal(true);
                return Window({{
                    id: "main",
                    title: {TITLE:?},
                    get open() {{ return open(); }},
                    onOpenChange: ({{ open: now }}) => open.set(now),
                    get children() {{ return element("view"); }},
                }});
            }});
            "#
        )),
        other => panic!("unknown case: {other}"),
    };

    let options = platform::AppOptions {
        title: TITLE.into(),
        ..platform::AppOptions::default()
    };
    assert_eq!(
        platform::run_app(platform::AppSource::Bundle(source), options),
        std::process::ExitCode::SUCCESS
    );
    if name == "explicit-reopen" {
        assert_eq!(
            VISIBLE_AFTER_REOPEN.get(),
            Some(&1),
            "Dock reopen exposed the host"
        );
    }
    if let Some(count) = VISIBLE_AFTER_CLOSE.get() {
        assert_eq!(
            *count, 0,
            "window should be closed while app stays alive in Dock"
        );
    }
    println!(
        "returned stayed_alive={}",
        VISIBLE_AFTER_CLOSE.get().is_some()
    );
}

pub(super) fn run() {
    for (name, expected) in [
        ("implicit-close", "returned stayed_alive=false"),
        ("implicit-cmd-w", "returned stayed_alive=false"),
        ("implicit-platform", "returned stayed_alive=true"),
        ("implicit-runtime-platform", "returned stayed_alive=true"),
        ("explicit-window", "returned stayed_alive=true"),
        ("explicit-reopen", "returned stayed_alive=true"),
    ] {
        let output = Command::new(std::env::current_exe().unwrap())
            .arg("--ignored")
            .env("NSH_IMPLICIT_QUIT_CASE", name)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{name}: {stdout}\n{stderr}");
        assert!(stdout.contains(expected), "{name}: {stdout}\n{stderr}");
        println!("implicit_quit: {name}: {expected}");
    }
}
