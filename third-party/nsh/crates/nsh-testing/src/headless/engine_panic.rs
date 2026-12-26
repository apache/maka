//! What ended the engine thread of a headless app when it panicked: the
//! driver's sink lives on that thread and is dropped while it unwinds, so
//! it records the panic ([`ChannelSink`](super::ChannelSink)'s drop), and
//! every later step fails with it instead of waiting for an engine that is
//! gone.
//!
//! The panic's message and location reach only a panic hook. One is
//! installed once per process, after the hook in place (Rust's own prints
//! the panic and, with `RUST_BACKTRACE`, its backtrace, as before); it
//! keeps the text of a panic on the engine threads the driver started
//! ([`watch_this_thread`]) and ignores every other thread's.

use std::{
    cell::{Cell, RefCell},
    panic::PanicHookInfo,
    sync::Once,
};

thread_local! {
    /// This thread is an engine thread the driver started.
    static WATCHED: Cell<bool> = const { Cell::new(false) };
    /// The last panic of this (watched) thread, as [`describe`] gives it.
    static LAST: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Keeps the panics of the calling thread, an engine's (its text engine is
/// made on it), for [`take`].
pub(super) fn watch_this_thread() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            previous(info);
            // A hook must not panic: the thread-locals may be gone while
            // the thread exits, and the slot may be borrowed if a panic
            // comes from inside `take`.
            if WATCHED.try_with(Cell::get).unwrap_or(false) {
                let _ = LAST.try_with(|last| {
                    if let Ok(mut last) = last.try_borrow_mut() {
                        *last = Some(describe(info));
                    }
                });
            }
        }));
    });
    WATCHED.set(true);
}

/// The last panic of this thread, if it is watched ([`watch_this_thread`])
/// and the hook saw it.
pub(super) fn take() -> Option<String> {
    LAST.try_with(|last| last.try_borrow_mut().ok()?.take())
        .ok()
        .flatten()
}

/// `<file>:<line>:<column>: <message>`, as Rust's own hook names a panic.
fn describe(info: &PanicHookInfo<'_>) -> String {
    let message = info.payload_as_str().unwrap_or("Box<dyn Any>");
    match info.location() {
        Some(at) => format!("{}:{}:{}: {message}", at.file(), at.line(), at.column()),
        None => message.to_owned(),
    }
}

/// What the steps of an app fail with once its engine thread panicked
/// (`panic`: [`take`]'s text, when the hook saw it).
pub(super) fn failure(panic: Option<String>) -> String {
    match panic {
        Some(panic) => format!("the app's engine panicked at {panic}"),
        // Another hook replaced the driver's: the panic is printed above.
        None => "the app's engine panicked (see the panic printed above)".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        ops::Range,
        time::{Duration, Instant},
    };

    use nsh_core::{
        ApproxTextEngine, AttachmentAlignments, AttributedText, Bounds, Point, Points, Size,
        TextEngine, TextLayout, TextLine, TextOptions, TextPosition, prelude::*,
    };
    use nsh_engine::{Clock, EngineConfig};

    use crate::Headless;

    /// The text whose layout panics the engine's thread ([`Breaking`]).
    const BROKEN: &str = "Broken";

    /// [`ApproxTextEngine`], panicking when it prepares [`BROKEN`]: a panic
    /// in the engine, under the app's code (whose own panics the core
    /// catches).
    struct Breaking(ApproxTextEngine);

    impl Breaking {
        fn check(text: &AttributedText) {
            if text.text == BROKEN {
                panic!("the layout broke the engine");
            }
        }
    }

    impl TextEngine for Breaking {
        type Prepared = <ApproxTextEngine as TextEngine>::Prepared;

        fn prepare(&self, text: &AttributedText) -> Self::Prepared {
            Self::check(text);
            self.0.prepare(text)
        }
        fn prepare_aligned(
            &self,
            text: &AttributedText,
            alignments: &AttachmentAlignments,
        ) -> Self::Prepared {
            Self::check(text);
            self.0.prepare_aligned(text, alignments)
        }
        fn prepare_with(
            &self,
            text: &AttributedText,
            alignments: &AttachmentAlignments,
            options: &TextOptions,
        ) -> Self::Prepared {
            Self::check(text);
            self.0.prepare_with(text, alignments, options)
        }
        fn measure(&self, prepared: &Self::Prepared, max_width: Option<Points>) -> Size<Points> {
            self.0.measure(prepared, max_width)
        }
        fn first_baseline(&self, prepared: &Self::Prepared, width: Points) -> Option<Points> {
            self.0.first_baseline(prepared, width)
        }
        fn uniform_input_line_height(&self) -> bool {
            self.0.uniform_input_line_height()
        }
        fn breaks_lines_greedily(&self) -> bool {
            self.0.breaks_lines_greedily()
        }
        fn draws_colors_from_text(&self) -> bool {
            self.0.draws_colors_from_text()
        }
        fn shapes_across_paint_spans(&self) -> bool {
            self.0.shapes_across_paint_spans()
        }
        fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> TextLayout {
            self.0.layout(prepared, size)
        }
        fn lines(&self, layout: &TextLayout) -> Vec<TextLine> {
            self.0.lines(layout)
        }
        fn attachments(&self, layout: &TextLayout) -> Vec<Option<Point<Points>>> {
            self.0.attachments(layout)
        }
        fn hit_test(&self, layout: &TextLayout, point: Point<Points>) -> TextPosition {
            self.0.hit_test(layout, point)
        }
        fn caret_rect(
            &self,
            layout: &TextLayout,
            position: TextPosition,
        ) -> Option<Bounds<Points>> {
            self.0.caret_rect(layout, position)
        }
        fn range_rects(
            &self,
            layout: &TextLayout,
            range: Range<u32>,
            out: &mut Vec<Bounds<Points>>,
        ) {
            self.0.range_rects(layout, range, out)
        }
        fn register_font(&self, data: &[u8]) -> Result<(), String> {
            self.0.register_font(data)
        }
    }

    /// A count; a press that shows [`BROKEN`] at once (`Boom`), and one
    /// that shows it a while after its step settled (`Later`).
    #[component]
    fn Breaker() -> impl IntoElement {
        let count = signal(0_u32);
        let broken = signal(false);
        view()
            .child(text(move || format!("Count: {}", count.get())))
            .child(
                view()
                    .on_press(move || count.update(|c| *c += 1))
                    .child(text("Add")),
            )
            .child(
                view()
                    .on_press(move || broken.set(true))
                    .child(text("Boom")),
            )
            .child(
                view()
                    .on_press(move || {
                        spawn(async move {
                            timer(Duration::from_millis(300)).await;
                            broken.set(true);
                        });
                    })
                    .child(text("Later")),
            )
            .child(dynamic(move || broken.get().then(|| text(BROKEN))))
    }

    /// [`Breaker`] on `clock`, rendered and counting 1.
    fn started(clock: Clock) -> Headless {
        let mut config = EngineConfig::new(crate::windowed_root::<Breaker>());
        config.clock = clock;
        let mut app =
            Headless::start_with_text_engine(config, || Breaking(ApproxTextEngine)).unwrap();
        app.first_render().unwrap();
        app.press("Add").unwrap();
        app
    }

    /// Fails unless `error` names the panic of [`Breaking`] and where it
    /// was.
    fn assert_names_the_panic(error: &str) {
        let at = format!("the app's engine panicked at {}:", file!());
        assert!(
            error.starts_with(&at) && error.ends_with(": the layout broke the engine"),
            "{error}"
        );
    }

    /// The step the engine panicked in fails with the panic, and so does
    /// every step after it, at once.
    fn steps_fail_with_the_panic(clock: Clock) {
        let mut app = started(clock);
        assert_names_the_panic(&app.press("Boom").unwrap_err());
        let started = Instant::now();
        assert_names_the_panic(&app.press("Add").unwrap_err());
        assert_names_the_panic(&app.wait_for("Count: 2").unwrap_err());
        assert_names_the_panic(&app.wait(Duration::from_secs(3)).unwrap_err());
        assert_names_the_panic(&app.next_frame(Duration::from_secs(3)).unwrap_err());
        // No step waited for the gone engine (`waitFor` would 5 s).
        let took = started.elapsed();
        assert!(took < Duration::from_secs(1), "{took:?}");
        // What it showed last stays readable.
        assert!(app.shows("Count: 1"));
    }

    #[test]
    fn steps_fail_with_the_panic_that_stopped_the_engine() {
        steps_fail_with_the_panic(Clock::system());
    }

    #[test]
    fn on_a_manual_clock_steps_fail_with_the_panic_that_stopped_the_engine() {
        steps_fail_with_the_panic(Clock::manual(std::time::SystemTime::UNIX_EPOCH));
    }

    /// A panic after the last step is given once to the runner, which
    /// fails the test with it; one a step failed with is not.
    #[cfg(feature = "js")]
    #[test]
    fn a_panic_no_step_saw_is_given_once() {
        let mut app = started(Clock::system());
        app.press("Later").unwrap();
        assert_eq!(app.unreported_stop(), None);
        // The timer panics 300 ms after the step; wait for it, up to 5 s.
        let deadline = Instant::now() + Duration::from_secs(5);
        let stopped = loop {
            if let Some(stopped) = app.unreported_stop() {
                break stopped;
            }
            assert!(
                Instant::now() < deadline,
                "the timer's panic never stopped the engine"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_names_the_panic(&stopped);
        assert_eq!(app.unreported_stop(), None);
        // Steps still fail with it.
        assert_names_the_panic(&app.press("Add").unwrap_err());

        let mut app = started(Clock::system());
        assert_names_the_panic(&app.press("Boom").unwrap_err());
        assert_eq!(app.unreported_stop(), None);
    }
}
