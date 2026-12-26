//! What a Dock click does with a minimized window (#7695): the reopen Apple
//! event the Dock sends, sent by the process to itself. Runs in a process of
//! its own with a real `NSApplication`.

use std::{process::Command, time::Duration};

use nsh_platform_macos::{
    self as platform, Bundle,
    objc2::{MainThreadMarker, class, msg_send, rc::Retained, runtime::AnyObject},
    objc2_app_kit::{NSApplication, NSWindow},
};

const FIRST: &str = "Dock reopen first";
const SECOND: &str = "Dock reopen second";

fn app() -> Retained<NSApplication> {
    NSApplication::sharedApplication(MainThreadMarker::new().unwrap())
}

fn window(title: &str) -> Option<Retained<NSWindow>> {
    app()
        .windows()
        .iter()
        .find(|window| window.title().to_string() == title)
}

/// Runs `then` once `ready` holds.
fn when(
    what: &'static str,
    ready: impl Fn() -> bool + Send + 'static,
    then: impl FnOnce() + Send + 'static,
) {
    fn poll(
        what: &'static str,
        tries: usize,
        ready: impl Fn() -> bool + Send + 'static,
        then: impl FnOnce() + Send + 'static,
    ) {
        if ready() {
            return then();
        }
        assert!(tries < 80, "timed out: {what}");
        after(100, move || poll(what, tries + 1, ready, then));
    }
    poll(what, 0, ready, then);
}

fn after(ms: i64, run: impl FnOnce() + Send + 'static) {
    dispatch2::DispatchQueue::main()
        .after(dispatch2::DispatchTime::NOW.time(ms * 1_000_000), run)
        .unwrap();
}

fn minimized(title: &str) -> bool {
    window(title).is_some_and(|window| window.isMiniaturized() && !window.isVisible())
}

fn shown(title: &str) -> bool {
    window(title).is_some_and(|window| window.isVisible() && !window.isMiniaturized())
}

/// The Apple event a Dock click sends a running app.
fn click_dock_icon() {
    let code = |code: &[u8; 4]| u32::from_be_bytes(*code);
    const NO_REPLY: usize = 1;
    // SAFETY: `NSAppleEventDescriptor`'s documented methods with their
    // argument types; the error is not asked for.
    unsafe {
        let descriptor = class!(NSAppleEventDescriptor);
        let target: Retained<AnyObject> = msg_send![descriptor, currentProcessDescriptor];
        let event: Retained<AnyObject> = msg_send![
            descriptor,
            appleEventWithEventClass: code(b"aevt"),
            eventID: code(b"rapp"),
            targetDescriptor: &*target,
            returnID: -1i16,
            transactionID: 0i32,
        ];
        let reply: Option<Retained<AnyObject>> = msg_send![
            &*event,
            sendEventWithOptions: NO_REPLY,
            timeout: 5.0f64,
            error: std::ptr::null_mut::<*mut AnyObject>(),
        ];
        assert!(reply.is_some(), "the reopen event was not sent");
    }
}

fn minimize(title: &str) {
    window(title).unwrap().miniaturize(None);
}

fn drive() {
    when(
        "both windows show",
        || shown(FIRST) && shown(SECOND),
        || {
            minimize(FIRST);
            when(
                "the first window is minimized",
                || minimized(FIRST),
                || {
                    // Another window is on screen: the click only activates.
                    click_dock_icon();
                    after(1_000, || {
                        assert!(minimized(FIRST), "restored next to a visible window");
                        minimize(SECOND);
                        when("both are minimized", || minimized(SECOND), last_step);
                    });
                },
            );
        },
    );
}

fn last_step() {
    click_dock_icon();
    when(
        "the Dock click restored a window",
        || shown(FIRST) || shown(SECOND),
        || {
            println!("restored");
            platform::quit_app();
        },
    );
}

pub(super) fn run_case() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(30));
        eprintln!("dock_reopen timed out");
        std::process::exit(2);
    });
    after(100, drive);
    let source = Bundle::source(format!(
        r#"
        import {{ mount }} from "nsh";
        import {{ Window }} from "nsh/desktop";
        import {{ element }} from "nsh:rt";
        const own = (id, title) => Window({{
            id,
            title,
            defaultSize: {{ width: 320, height: 200 }},
            get children() {{ return element("view"); }},
        }});
        mount(() => [own("first", {FIRST:?}), own("second", {SECOND:?})]);
        "#
    ));
    assert_eq!(
        platform::run_app(
            platform::AppSource::Bundle(source),
            platform::AppOptions::default()
        ),
        std::process::ExitCode::SUCCESS
    );
}

pub(super) fn run() {
    let output = Command::new(std::env::current_exe().unwrap())
        .arg("--ignored")
        .env("NSH_DOCK_REOPEN_CASE", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("restored"),
        "{stdout}\n{stderr}"
    );
    println!("dock_reopen: a Dock click restores a minimized window");
}
