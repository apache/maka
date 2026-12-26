//! What the tests that make GTK widgets share. GTK takes the thread that
//! first initializes it as its main thread for good, and each test runs on
//! a thread of its own, so they all run on one thread of their own
//! ([`run`]). Without a display they do not run; `xvfb-run -a cargo test`
//! gives them a virtual one, as CI does.

use std::{
    cell::RefCell,
    panic::{self, AssertUnwindSafe},
    rc::Rc,
    sync::{OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};

use gtk4::{self as gtk, glib, prelude::*};
use nsh_core::{
    Bounds, MountItem, NodeId, Points,
    geometry::{bounds, point, size},
};

use crate::{surface::Surface, view::NshView};

/// A test's work for the GTK thread.
type Job = Box<dyn FnOnce() + Send>;

thread_local! {
    /// The last panic on the GTK thread, with where it happened.
    static PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Runs `f` on the tests' GTK thread and returns what it returns; `None`
/// where no display is set (it does not run). A display that is set but
/// gives GTK no X11 display, a Wayland session without Xwayland included,
/// fails the test.
///
/// A panic in `f` fails the calling test with its message and location.
/// The GTK thread's own panic output cannot show them: a thread takes its
/// output capture from the one that spawns it, so it goes to the test that
/// happened to start the thread, long finished.
pub(crate) fn run<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    static JOBS: OnceLock<Option<mpsc::Sender<Job>>> = OnceLock::new();
    let jobs = JOBS.get_or_init(|| {
        let hook = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if thread::current().name() == Some("gtk") {
                PANIC.with(|p| *p.borrow_mut() = Some(info.to_string()));
            }
            hook(info);
        }));
        let (jobs, queue) = mpsc::channel::<Job>();
        let (ready, started) = mpsc::channel();
        thread::Builder::new()
            .name("gtk".into())
            .spawn(move || {
                // The tests run on X11, as CI does (`GDK_BACKEND=x11`): their
                // input goes through XTest, and on a Wayland session GTK
                // blocks in a popup's configure and has crashed in a removed
                // field's teardown (#2628). Xwayland gives a desktop session
                // the same backend; a Wayland session without it has no X11
                // display, so GTK does not start and the tests fail below
                // instead of hanging in that configure.
                gtk::gdk::set_allowed_backends("x11");
                let initialized = gtk::init().is_ok();
                let _ = ready.send(initialized);
                if initialized {
                    for job in queue {
                        job();
                    }
                }
            })
            .expect("the GTK thread starts");
        started.recv().unwrap_or(false).then_some(jobs)
    });
    let Some(jobs) = jobs else {
        let display = std::env::var_os("DISPLAY");
        assert!(
            display.is_none(),
            "GTK cannot open the X11 display {display:?}"
        );
        let wayland = std::env::var_os("WAYLAND_DISPLAY");
        assert!(
            wayland.is_none(),
            "the GTK tests run on X11, and the Wayland display {wayland:?} has no Xwayland: \
             run them under `xvfb-run -a`"
        );
        return None;
    };
    let (done, result) = mpsc::channel();
    jobs.send(Box::new(move || {
        // The thread lives on for the other tests.
        let result = panic::catch_unwind(AssertUnwindSafe(f))
            .map_err(|_| PANIC.take().unwrap_or_else(|| "panicked".into()));
        let _ = done.send(result);
    }))
    .expect("the GTK thread takes work");
    match result.recv().expect("the GTK thread answers") {
        Ok(value) => Some(value),
        Err(panic) => panic!("the GTK thread {panic}"),
    }
}

/// A surface with no app and no GPU device (the tests open none).
pub(crate) fn surface() -> Rc<Surface> {
    let surface = Surface::new(Default::default());
    surface.without_shader_renderer();
    surface
}

/// Applies `items` to `surface`'s views as a batch applies them, without
/// its end.
pub(crate) fn apply(surface: &Rc<Surface>, items: &[MountItem]) {
    for item in items {
        surface.mounter.borrow_mut().apply(surface, item);
    }
}

/// The view of node `id`.
pub(crate) fn view(surface: &Surface, id: NodeId) -> NshView {
    surface
        .mounter
        .borrow()
        .views
        .get(&id)
        .cloned()
        .expect("the view")
}

/// The frame at `x`, `y` (points) of `width` × `height`.
pub(crate) fn frame(x: f32, y: f32, width: f32, height: f32) -> Bounds<Points> {
    bounds(
        point(Points(x), Points(y)),
        size(Points(width), Points(height)),
    )
}

/// A window of 200 × 200 points showing `surface`, presented.
pub(crate) fn show(surface: &Surface) -> gtk::Window {
    let window = gtk::Window::new();
    window.set_default_size(200, 200);
    window.set_child(Some(&surface.root));
    window.present();
    window
}

/// A theme in the user's `~/.config/gtk-4.0/gtk.css`, at the priority GTK
/// loads that file with, until it is dropped.
pub(crate) struct UserTheme(gtk::CssProvider);

impl UserTheme {
    pub(crate) fn new(css: &str) -> Self {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(css);
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().expect("a display"),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_USER,
        );
        Self(provider)
    }
}

impl Drop for UserTheme {
    fn drop(&mut self) {
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_remove_provider_for_display(&display, &self.0);
        }
    }
}

/// What `widget`, in a shown window, draws: its pixels in rows, red, green,
/// blue and (premultiplied) alpha.
pub(crate) fn pixels(widget: &impl IsA<gtk::Widget>) -> Vec<[u8; 4]> {
    let (w, h) = (widget.width() as f32, widget.height() as f32);
    let snapshot = gtk::Snapshot::new();
    gtk::WidgetPaintable::new(Some(widget)).snapshot(&snapshot, f64::from(w), f64::from(h));
    let Some(node) = snapshot.to_node() else {
        return Vec::new();
    };
    let texture = widget
        .native()
        .and_then(|n| n.renderer())
        .expect("a shown window has a renderer")
        .render_texture(&node, Some(&gtk::graphene::Rect::new(0.0, 0.0, w, h)));
    let mut downloader = gtk::gdk::TextureDownloader::new(&texture);
    downloader.set_format(gtk::gdk::MemoryFormat::R8g8b8a8Premultiplied);
    let (bytes, stride) = downloader.download_bytes();
    bytes
        .chunks(stride)
        .flat_map(|row| row[..w as usize * 4].as_chunks::<4>().0.to_vec())
        .collect()
}

/// Runs the GTK thread's main loop until `done`, for five seconds at most:
/// whether it is done.
pub(crate) fn wait_until(mut done: impl FnMut() -> bool) -> bool {
    let cx = glib::MainContext::default();
    let until = Instant::now() + Duration::from_secs(5);
    while !done() {
        if Instant::now() >= until {
            return false;
        }
        if !cx.iteration(false) {
            thread::sleep(Duration::from_millis(2));
        }
    }
    true
}

/// Flushes the engine again until it reports idle: a flush that ends while
/// something is still due (a timer coming due as it ran) answers false once
/// and nothing more.
pub(crate) fn flush(surface: &Surface) {
    let (sent, received) = mpsc::channel();
    let send = || {
        let sent = sent.clone();
        surface.control(|control| {
            control.flush(move |idle| {
                let _ = sent.send(idle);
            });
        });
    };
    send();
    assert!(wait_until(|| match received.try_recv() {
        Ok(true) => true,
        Ok(false) => {
            send();
            false
        }
        Err(_) => false,
    }));
}
