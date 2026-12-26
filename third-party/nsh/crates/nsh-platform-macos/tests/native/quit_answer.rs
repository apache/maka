//! What an app answers when another process asks it to quit with an Apple
//! event: the system, as the user logs out, restarts or shuts down, or a
//! script. An app that quits must not answer that the user cancelled, which
//! stops a logout. Each app is a process of its own, and the events go only
//! to these: none asks the computer to log out or shut down.

use std::{
    io::{BufRead, BufReader, Read},
    process::{Command, ExitCode, Stdio},
    time::Duration,
};

use nsh_core::{
    desktop::QuitRequestOptions,
    element::desktop::{
        cancel_quit_request, on_quit_request, quit, set_quit_request_options, window,
    },
    prelude::*,
};
use nsh_platform_macos::{
    self as platform,
    objc2::{class, msg_send, rc::Retained, runtime::AnyObject},
};

/// `userCanceledErr`.
const CANCELLED: i32 = -128;

#[component]
fn App() -> impl IntoElement {
    let case = std::env::var("NSH_QUIT_ANSWER_CASE").unwrap();
    if case != "default" {
        set_quit_request_options(QuitRequestOptions::default().system(true));
        on_quit_request(move || {
            if case == "approves" {
                quit();
            } else {
                cancel_quit_request();
                set_timeout(Duration::from_millis(300), quit);
            }
        });
    }
    // Once the options are mounted.
    set_timeout(Duration::from_millis(100), || {
        drop(run_on_main_thread(|| println!("ready")));
    });
    window().id("main").content(|| text("Quit answer check"))
}

/// Asks process `pid` to quit, as the system does (`system`) or a script, and
/// returns the error it answers with, 0 for none.
fn ask_to_quit(pid: u32, system: bool) -> i32 {
    let code = |code: &[u8; 4]| u32::from_be_bytes(*code);
    const WAIT_FOR_REPLY: usize = 3;
    // SAFETY: `NSAppleEventDescriptor`'s documented methods with their
    // argument types; the error of sending is not asked for.
    unsafe {
        let descriptor = class!(NSAppleEventDescriptor);
        let target: Retained<AnyObject> =
            msg_send![descriptor, descriptorWithProcessIdentifier: pid as i32];
        let event: Retained<AnyObject> = msg_send![
            descriptor,
            appleEventWithEventClass: code(b"aevt"),
            eventID: code(b"quit"),
            targetDescriptor: &*target,
            returnID: -1i16,
            transactionID: 0i32,
        ];
        if system {
            // `keyAEQuitReason`: a shutdown.
            let reason: Retained<AnyObject> =
                msg_send![descriptor, descriptorWithTypeCode: code(b"shut")];
            let _: () = msg_send![
                &*event,
                setAttributeDescriptor: &*reason,
                forKeyword: code(b"why?"),
            ];
        }
        let reply: Option<Retained<AnyObject>> = msg_send![
            &*event,
            sendEventWithOptions: WAIT_FOR_REPLY,
            timeout: 10.0f64,
            error: std::ptr::null_mut::<*mut AnyObject>(),
        ];
        let error: Option<Retained<AnyObject>> = msg_send![
            &*reply.expect("the app did not answer"),
            paramDescriptorForKeyword: code(b"errn"),
        ];
        error.map_or(0, |error| msg_send![&*error, int32Value])
    }
}

pub(super) fn run_case() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(20));
        eprintln!("quit_answer timed out");
        std::process::exit(2);
    });
    // What an update waiting for the app to quit sets.
    nsh_core::restart::set_at_exit(Some(Box::new(|| println!("at exit"))));
    let options = platform::AppOptions {
        headless: true,
        ..Default::default()
    };
    assert_eq!(
        platform::run_app(
            platform::AppSource::Rust(platform::Root::of::<App>()),
            options
        ),
        ExitCode::SUCCESS
    );
    println!("returned");
}

pub(super) fn run() {
    for (case, system, answer, end) in [
        ("default", true, 0, "at exit\nreturned\n"),
        ("default", false, 0, "at exit\nreturned\n"),
        // AppKit ends the process.
        ("approves", true, 0, "at exit\n"),
        // The app quits by itself later.
        ("refuses", true, CANCELLED, "at exit\nreturned\n"),
    ] {
        let mut app = Command::new(std::env::current_exe().unwrap())
            .arg("--ignored")
            .env("NSH_QUIT_ANSWER_CASE", case)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = BufReader::new(app.stdout.take().unwrap());
        let mut ready = String::new();
        stdout.read_line(&mut ready).unwrap();
        assert_eq!(ready, "ready\n", "{case}");
        assert_eq!(ask_to_quit(app.id(), system), answer, "{case}, {system}");
        let mut rest = String::new();
        stdout.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, end, "{case}, {system}");
        assert!(app.wait().unwrap().success(), "{case}, {system}");
    }
    println!("quit_answer: an app that quits does not answer that the user cancelled");
}
