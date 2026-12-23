//! A test's screenshot (`nsh test --target macos`, `app.screenshot`) waits
//! for the images the window shows: an image view whose source is still
//! loading when the picture is asked for is in it once it loads and has
//! faded in, not blank or half faded. The source, a red square, comes from
//! a local server half a second after it is asked. An image out of sight
//! whose source never comes, and one that fails, are not waited for: the
//! picture comes well before the wait's limit. The case owns a process:
//! the host connects to its own test session and runs until the check
//! ends it.
//!
//! ```sh
//! NSH_SCREENSHOT_IMAGES_CHECK_ONLY=1 cargo test -p nsh-platform-macos --features dev --test native -- --ignored
//! ```

use std::{
    io::{Read, Write},
    net::TcpListener,
    process::Command,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU16, Ordering},
    },
    time::{Duration, Instant},
};

use base64::Engine;
use nsh_core::{element::desktop, prelude::*};
use nsh_dev::{DevServer, protocol::TestStep};
use nsh_platform_macos::{
    self as platform,
    objc2::AnyThread,
    objc2_app_kit::{NSBitmapImageRep, NSColorSpace},
    objc2_foundation::NSData,
};

/// The window's content size in points.
const SIZE: i32 = 200;
/// How long the server takes to answer.
const DELAY: Duration = Duration::from_millis(500);

static PORT: AtomicU16 = AtomicU16::new(0);
static NEVER_PORT: AtomicU16 = AtomicU16::new(0);

/// Takes requests and never answers them.
fn never() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a local port");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let held: Vec<_> = listener.incoming().collect();
        drop(held);
    });
    port
}

/// Answers one request with a red square, [`DELAY`] after it came.
fn serve() -> u16 {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="#f00"/></svg>"##;
    let listener = TcpListener::bind("127.0.0.1:0").expect("a local port");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 1024];
        let _ = stream.read(&mut request);
        std::thread::sleep(DELAY);
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{svg}",
            svg.len()
        );
    });
    port
}

fn content() -> impl IntoElement {
    let url = format!("http://127.0.0.1:{}/red.svg", PORT.load(Ordering::SeqCst));
    let never = format!(
        "http://127.0.0.1:{}/never.png",
        NEVER_PORT.load(Ordering::SeqCst)
    );
    view()
        .size_full()
        .bg(rgb(0xffffff))
        .child(image(url).fade_duration(300.0).w(px(100.0)).h(px(100.0)))
        .child(image(never).invisible().w(px(40.0)).h(px(40.0)))
        .child(image("asset:/missing.png").w(px(40.0)).h(px(40.0)))
}

/// The app's own window: the host's never shows (window model v2).
#[component]
fn Scene() -> impl IntoElement {
    desktop::window()
        .id("main")
        .title("Screenshot images check")
        .default_size(size(px(SIZE as f32), px(SIZE as f32)))
        .content(content)
}

/// The sRGB color of the PNG's pixel at `(x, y)` points, as `0xRRGGBB`
/// (the window server's picture is in the display's color space).
fn pixel(png: &[u8], x: f64, y: f64) -> u32 {
    let data = NSData::with_bytes(png);
    let rep = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &data).expect("a PNG");
    let scale = rep.pixelsWide() as f64 / f64::from(SIZE);
    let color = rep
        .colorAtX_y((x * scale) as isize, (y * scale) as isize)
        .and_then(|c| c.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace()))
        .expect("a pixel");
    let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (c(color.redComponent()) << 16) | (c(color.greenComponent()) << 8) | c(color.blueComponent())
}

/// Whether `color` (`0xRRGGBB`) is red, give or take the conversions
/// between the display's color space and sRGB (`#ff2600` on a Display P3
/// screen); the view's white background without the image is not.
fn red(color: u32) -> bool {
    let (r, g, b) = (color >> 16, (color >> 8) & 0xff, color & 0xff);
    r >= 0xe0 && g <= 0x40 && b <= 0x40
}

#[allow(clippy::field_reassign_with_default)]
pub(super) fn run_case() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(30));
        eprintln!("screenshot images check timed out");
        std::process::exit(2);
    });
    PORT.store(serve(), Ordering::SeqCst);
    NEVER_PORT.store(never(), Ordering::SeqCst);
    platform::set_root(platform::Root::of::<Scene>);
    let server =
        Arc::new(DevServer::start("127.0.0.1:0".parse().unwrap(), "", None, |_| {}).unwrap());
    server.test_session();
    server.publish_root();
    let url = format!("ws://{}/ws", server.local_addr());
    static SERVER: OnceLock<Arc<DevServer>> = OnceLock::new();
    let _ = SERVER.set(server.clone());
    std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(10);
        while !server.has_tester() {
            assert!(Instant::now() < end, "no host took the test session");
            std::thread::sleep(Duration::from_millis(10));
        }
        let timeout = Duration::from_secs(15);
        server
            .step(TestStep::Ready { timeout_ms: 10_000 }, timeout)
            .expect("the app rendered");
        let asked = Instant::now();
        let shot = server
            .step(TestStep::Screenshot, timeout)
            .expect("a screenshot");
        let took = asked.elapsed();
        let png = base64::engine::general_purpose::STANDARD
            .decode(shot.as_str().expect("base64"))
            .expect("a PNG");
        // The middle of the image view.
        let middle = pixel(&png, 50.0, 50.0);
        println!(
            "screenshot middle #{middle:06x} red {} in {} ms",
            red(middle),
            took.as_millis()
        );
        std::process::exit(0);
    });
    let mut options = platform::AppOptions::default();
    options.title = "Screenshot images check".into();
    options.size = (SIZE, SIZE);
    let _ = platform::run_app(platform::AppSource::DevServer(url), options);
    panic!("the check ends the process");
}

pub(super) fn run() {
    let output = Command::new(std::env::current_exe().unwrap())
        .arg("--ignored")
        .env("NSH_SCREENSHOT_IMAGES_CASE", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.contains(" red true"),
        "the screenshot was taken before the image loaded: {stdout}\n{stderr}"
    );
    // Far below the wait's 5 s limit: the hidden and the failed images were
    // not waited for.
    let took: u64 = stdout
        .split(" in ")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .and_then(|ms| ms.parse().ok())
        .expect("the screenshot's time");
    assert!(
        took < 3000,
        "the screenshot waited for images out of sight or failed: {stdout}\n{stderr}"
    );
    println!("screenshot_images: a screenshot waits for an image still loading");
}
