//! What `nsh/test`'s `App` drives: an app on a headless engine
//! ([`Headless`]), or on a real platform's host (`nsh test --target`),
//! whose test agent takes the same steps ([`crate::agent`]) through the
//! dev server ([`Host`]).

use std::time::Duration;

use nsh_core::{
    AlertDialogRequest, ResolvedTextStyle,
    element::ClipboardItem,
    geometry::{Point, Points, Size},
    platform::{ColorScheme, Lifecycle, ReservedRegion, ReservedRegions},
};
use nsh_dev::protocol::{ClockChange, TestClipboardItem, TestMouseButton, TestStep, ViewStyle};
use serde_json::Value;

use crate::{
    DragOptions,
    headless::{DialogAnswer, Headless},
    module::{LocaleSettingsOptions, NetworkStateOptions},
};

/// An app a test opened, driven by steps and read by queries.
pub(crate) trait Driver: Send {
    /// Names the step the batches that come next belong to (`--trace`).
    fn step(&mut self, name: &str);
    /// Presses `selector` at `at` in the view it names (its top left
    /// corner), else where a tap lands.
    fn press(&mut self, selector: &str, at: Option<Point<Points>>) -> Result<(), String>;
    /// Presses `selector` as `press` places it, with the mouse's `button`
    /// (middle, back or forward) instead of the primary one.
    fn press_button(
        &mut self,
        selector: &str,
        at: Option<Point<Points>>,
        button: nsh_core::MouseButton,
    ) -> Result<(), String> {
        let _ = (selector, at, button);
        Err(headless_only("press with a `button`"))
    }
    fn long_press(&mut self, selector: &str) -> Result<(), String>;
    fn type_text(&mut self, selector: &str, text: &str) -> Result<(), String>;
    fn submit(&mut self, selector: &str) -> Result<(), String>;
    fn clear(&mut self, selector: &str) -> Result<(), String>;
    fn scroll(&mut self, selector: &str, distance: Points) -> Result<(), String>;
    fn drag(
        &mut self,
        selector: &str,
        by: Point<Points>,
        options: DragOptions,
    ) -> Result<(), String>;
    /// An input method composes `text` in the input `selector` names.
    fn compose(&mut self, selector: &str, text: &str) -> Result<(), String>;
    /// Drops local files (`file:` URLs) or web links (`http:`, `https:`)
    /// on what `selector` names.
    fn drop_files(&mut self, selector: &str, uris: Vec<String>) -> Result<(), String> {
        let _ = (selector, uris);
        Err("`dropFiles` runs headless, on Linux and on macOS for now".into())
    }
    /// Drags without lifting, until [`Driver::drop_held`].
    fn drag_and_hold(
        &mut self,
        selector: &str,
        by: Point<Points>,
        options: DragOptions,
    ) -> Result<(), String> {
        let _ = (selector, by, options);
        Err("`dragAndHold` runs headless, on Linux and on iOS for now".into())
    }
    /// Lifts the finger `drag_and_hold` left down.
    fn drop_held(&mut self) -> Result<(), String> {
        Err("`drop` runs headless and on Linux for now".into())
    }
    /// Several fingers at once, an action of each per tick (`app.touch`).
    fn touch(&mut self, pointers: &[crate::TouchPointer]) -> Result<(), String> {
        let _ = pointers;
        Err(headless_only("touch"))
    }
    fn press_key(&mut self, keys: &str) -> Result<(), String>;
    /// Holds (`down`) or lets go of modifier keys for the pointer's steps.
    fn hold_keys(&mut self, keys: &str, down: bool) -> Result<(), String> {
        let _ = keys;
        Err(headless_only(if down {
            "keyboard.down"
        } else {
            "keyboard.up"
        }))
    }
    fn hover(&mut self, selector: &str) -> Result<(), String>;
    /// A mouse wheel turns over the middle of `selector` by `delta` points
    /// (positive: content moves up / left, as DOM's `deltaY`/`deltaX`),
    /// carrying the modifier keys `hold_keys` holds.
    fn wheel(&mut self, selector: &str, delta: Point<Points>) -> Result<(), String> {
        let _ = (selector, delta);
        Err(headless_only("wheel"))
    }
    fn right_click(&mut self, selector: &str) -> Result<(), String>;
    /// Pastes `content` into the input `selector` names, as the user's
    /// paste does with it on the clipboard.
    fn paste(&mut self, selector: &str, content: &nsh_core::PasteEvent) -> Result<(), String>;
    fn choose_menu_item(&mut self, label: &str) -> Result<(), String>;
    fn close_menu(&mut self) -> Result<(), String>;
    fn back(&mut self) -> Result<(), String>;
    /// Goes forward in the browser's history (`app.forward`): the web's
    /// alone.
    fn forward(&mut self) -> Result<(), String> {
        Err(crate::failure::web_only("forward"))
    }
    fn wait(&mut self, time: Duration) -> Result<(), String>;
    fn wait_for_within(&mut self, selector: &str, timeout: Duration) -> Result<(), String>;
    fn wait_for_gone(&mut self, selector: &str, timeout: Duration) -> Result<(), String>;
    fn next_change(&mut self, timeout: Duration) -> Result<(), String>;
    /// What `waitUntil` waits for between looks on a manual clock: moves it
    /// by a display frame (`timeout` at most) and applies what came; how
    /// far it moved (zero on the system's clock, where it is
    /// [`Driver::next_change`]).
    fn next_frame(&mut self, timeout: Duration) -> Result<Duration, String>;
    fn set_viewport(&mut self, size: Size<Points>) -> Result<(), String>;
    fn set_color_scheme(&mut self, scheme: ColorScheme) -> Result<(), String>;
    /// Whether the app is in use, as the system reports it (`lifecycle()`).
    fn set_lifecycle(&mut self, state: Lifecycle) -> Result<(), String> {
        let _ = state;
        Err(headless_only("setLifecycle"))
    }
    /// The system wakes from sleep (`wakeCount()`).
    fn wake(&mut self) -> Result<(), String> {
        Err(headless_only("wake"))
    }
    /// The device's network changes as `state` names (`network()`).
    fn set_network_state(&mut self, state: NetworkStateOptions) -> Result<(), String> {
        let _ = state;
        Err(headless_only("setNetworkState"))
    }
    /// The regions the device reserves become `regions`
    /// (`reservedRegions()`), as when a display folds or unfolds.
    fn set_reserved_regions(&mut self, regions: Vec<ReservedRegion>) -> Result<(), String> {
        let _ = regions;
        Err(headless_only("setReservedRegions"))
    }
    /// The software keyboard over the viewport becomes `height` points tall
    /// (`keyboardFrame()`), as the platform reports it.
    fn set_keyboard_height(&mut self, height: Points) -> Result<(), String> {
        let _ = height;
        Err(headless_only("setKeyboardHeight"))
    }
    /// The OS asks the app to show itself (`Application.on("reopen")`).
    fn reopen(&mut self) -> Result<(), String> {
        Err(headless_only("reopen"))
    }
    /// The user asks to quit (`Application.on("quitRequest")`).
    fn quit_request(&mut self) -> Result<(), String> {
        Err(headless_only("quitRequest"))
    }
    /// The user's locale settings that `settings` names, as the system
    /// reports them (`localeSettings()`).
    fn set_locale_settings(&mut self, settings: LocaleSettingsOptions) -> Result<(), String> {
        let _ = settings;
        Err(headless_only("setLocaleSettings"))
    }
    /// The system hands the app a link that opens it (`openWithUrl`).
    fn open_with_url(&mut self, url: &str) -> Result<(), String> {
        let _ = url;
        Err(headless_only("openWithUrl"))
    }
    /// The images of `url` (a `*` glob) fail to load (`failImages`).
    fn fail_images(&mut self, url: &str) -> Result<(), String> {
        let _ = url;
        Err(headless_only("failImages"))
    }
    /// The URLs matching `url` (a `*` glob) fail to open (`failOpenUrls`).
    fn fail_open_urls(&mut self, url: &str) -> Result<(), String> {
        let _ = url;
        Err(headless_only("failOpenUrls"))
    }
    fn run_for(&mut self, time: Duration) -> Result<(), String>;
    fn fast_forward(&mut self, time: Duration) -> Result<(), String>;
    fn set_system_time(&mut self, at: std::time::SystemTime) -> Result<(), String>;
    /// Only the test's explicit steps move the manual clock from now on
    /// (`clock.pause`).
    fn pause_clock(&mut self) -> Result<(), String> {
        Err(headless_only("clock.pause"))
    }
    /// Steps move the manual clock again while the app animates
    /// (`clock.resume`).
    fn resume_clock(&mut self) -> Result<(), String> {
        Err(headless_only("clock.resume"))
    }
    /// The oldest dialog not answered yet.
    fn pending_dialog(&mut self) -> Option<AlertDialogRequest>;
    fn answer_dialog(&mut self, answer: DialogAnswer) -> Result<(), String>;
    /// The oldest pick (`Picker.pickImages`, `Picker.pickFiles`) not answered yet.
    fn pending_pick(&mut self) -> Option<nsh_core::picker::Pick>;
    /// Answers the oldest pick with `files`.
    fn answer_pick(&mut self, files: Vec<nsh_core::picker::PickedFile>) -> Result<(), String>;
    /// The picks the app asked for, in order.
    fn picks(&mut self) -> Result<Vec<nsh_core::picker::Pick>, String>;
    /// Calls `method` of the fake a native module gives headless runs
    /// (`nsh_core::fake`), named `name`, with `args`; its answer.
    fn call_fake(
        &mut self,
        name: &str,
        method: &str,
        args: &[nsh_core::JsonValue],
    ) -> Result<nsh_core::JsonValue, String> {
        let _ = (method, args);
        Err(headless_only(&format!("the fake {name:?}")))
    }
    /// The work the app's core did since it started (`app.workCounts()`).
    fn work_counts(&mut self) -> Result<nsh_core::WorkCounts, String> {
        Err(headless_only("`workCounts()`"))
    }
    /// What the app asked of the speaker, in order.
    fn audio_calls(&mut self) -> Result<Vec<crate::headless::AudioCall>, String> {
        Err(headless_only("`audio()`"))
    }
    /// The players playing reach their end.
    fn end_audio(&mut self) -> Result<(), String> {
        Err(headless_only("ending a player"))
    }
    /// The texts on screen, in order; with a selector, the text each view
    /// it matches shows ([`crate::screen::Screen::match_texts`]).
    fn texts(&mut self, selector: Option<&str>) -> Result<Vec<String>, String>;
    /// Why the app's engine stopped (its thread panicked), when no step
    /// failed with it yet: the test fails with it even when no step came
    /// after. Given once.
    fn unreported_stop(&mut self) -> Option<String> {
        None
    }
    fn count(&mut self, selector: &str) -> Result<usize, String>;
    fn enabled(&mut self, selector: &str) -> Result<bool, String>;
    fn shows(&mut self, selector: &str) -> Result<bool, String>;
    fn value(&mut self, selector: &str) -> Result<Option<String>, String>;
    fn span_style(&mut self, selector: &str) -> Result<ResolvedTextStyle, String>;
    fn view_style(&mut self, selector: &str) -> Result<Option<ViewStyle>, String>;
    /// The registered native component the view `selector` names hosts
    /// (`app.nativeProps`). A real platform runs the component itself.
    fn native_component(
        &mut self,
        selector: &str,
    ) -> Result<Option<crate::screen::NativeComponent>, String> {
        let _ = selector;
        Err(headless_only("`nativeProps()`"))
    }
    /// The native component `selector` names emits its event `name` with
    /// `data` (`app.nativeEvent`), which then settles.
    fn native_event(
        &mut self,
        selector: &str,
        name: &str,
        data: nsh_core::JsonValue,
    ) -> Result<(), String> {
        let _ = (name, data);
        Err(headless_only(&format!("`nativeEvent({selector:?})`")))
    }
    /// The commands the native component `selector` names was sent since
    /// it mounted (`app.nativeCommands`). A real platform runs the
    /// component itself.
    fn native_commands(
        &mut self,
        selector: &str,
    ) -> Result<Option<Vec<crate::screen::NativeCommand>>, String> {
        let _ = selector;
        Err(headless_only("`nativeCommands()`"))
    }
    fn layout(&mut self, selector: &str) -> Result<Option<nsh_dev::protocol::ViewLayout>, String>;
    /// The views on screen with their frames, in tree order
    /// (`app.layoutTree`).
    fn layout_nodes(&mut self) -> Result<Vec<crate::screen::LayoutNode>, String>;
    fn accessibility(
        &mut self,
        selector: Option<&str>,
    ) -> Result<Option<nsh_dev::protocol::AccessibilityNode>, String>;
    fn dialogs(&mut self) -> Result<Vec<AlertDialogRequest>, String>;
    /// The open context menu's actions, `None` when none is open.
    fn menu(&mut self) -> Result<Option<Vec<crate::menu::Entry>>, String>;
    fn clipboard(&mut self) -> Result<Option<String>, String>;
    /// The item on the clipboard, every format (`app.clipboardItem`).
    fn clipboard_item(&mut self) -> Result<Option<ClipboardItem>, String>;
    /// The embedding app sends event `name` with `data` to the app
    /// (`app.host.send`), which then settles.
    fn send_host_event(&mut self, name: &str, data: Value) -> Result<(), String>;
    /// The URLs the app opened, in order (`app.openedUrls`): recorded,
    /// never opened.
    fn opened_urls(&mut self) -> Result<Vec<String>, String>;
    /// A picture of the app: PNG bytes, or UTF-8 Cell JSON on the terminal target.
    fn screenshot(&mut self) -> Result<Vec<u8>, String>;
    /// The app's storage's entries, as a host keeps them (a headless
    /// engine's `App` reads its storage itself).
    fn storage(&mut self) -> Result<std::collections::BTreeMap<String, String>, String> {
        Err(headless_only("reading the storage this way"))
    }
    /// The ids of the app's open windows, in opening order.
    fn window_ids(&mut self) -> Result<Vec<String>, String>;
    /// Whether the app quit (`Application.quit()`, its Quit item, or the
    /// core quitting on its last window's close).
    fn quit(&mut self) -> Result<bool, String> {
        Err(headless_only("reading whether the app quit"))
    }
    /// The state of the app's window `id` as the platform reports it;
    /// `None` while it is not open.
    fn window_state(&mut self, id: &str) -> Result<Option<nsh_core::desktop::WindowState>, String>;
    /// The user presses the close button of the app's window `id`.
    fn press_window_close(&mut self, id: &str) -> Result<(), String>;
    /// A picture of the app's window `id`, as [`Driver::screenshot`] is of
    /// the main window: PNG bytes of its content.
    fn window_screenshot(&mut self, id: &str) -> Result<Vec<u8>, String>;
}

impl Driver for Headless {
    fn step(&mut self, name: &str) {
        Headless::step(self, name);
    }
    fn press(&mut self, selector: &str, at: Option<Point<Points>>) -> Result<(), String> {
        self.press_with(selector, at)
    }
    fn long_press(&mut self, selector: &str) -> Result<(), String> {
        Headless::long_press(self, selector)
    }
    fn type_text(&mut self, selector: &str, text: &str) -> Result<(), String> {
        Headless::type_text(self, selector, text)
    }
    fn submit(&mut self, selector: &str) -> Result<(), String> {
        Headless::submit(self, selector)
    }
    fn clear(&mut self, selector: &str) -> Result<(), String> {
        Headless::clear(self, selector)
    }
    fn scroll(&mut self, selector: &str, distance: Points) -> Result<(), String> {
        Headless::scroll(self, selector, distance)
    }
    fn drag(
        &mut self,
        selector: &str,
        by: Point<Points>,
        options: DragOptions,
    ) -> Result<(), String> {
        Headless::drag(self, selector, by, options)
    }
    fn hold_keys(&mut self, keys: &str, down: bool) -> Result<(), String> {
        Headless::hold_keys(self, keys, down)
    }
    fn drag_and_hold(
        &mut self,
        selector: &str,
        by: Point<Points>,
        options: DragOptions,
    ) -> Result<(), String> {
        Headless::drag_and_hold(self, selector, by, options)
    }
    fn drop_files(&mut self, selector: &str, uris: Vec<String>) -> Result<(), String> {
        Headless::drop_files(self, selector, uris)
    }
    fn compose(&mut self, selector: &str, text: &str) -> Result<(), String> {
        Headless::compose(self, selector, text)
    }
    fn drop_held(&mut self) -> Result<(), String> {
        Headless::drop_held(self)
    }
    fn touch(&mut self, pointers: &[crate::TouchPointer]) -> Result<(), String> {
        Headless::touch(self, pointers)
    }
    fn press_key(&mut self, keys: &str) -> Result<(), String> {
        Headless::press_key(self, keys)
    }
    fn hover(&mut self, selector: &str) -> Result<(), String> {
        Headless::hover(self, selector)
    }
    fn wheel(&mut self, selector: &str, delta: Point<Points>) -> Result<(), String> {
        Headless::wheel(self, selector, delta)
    }
    fn press_button(
        &mut self,
        selector: &str,
        at: Option<Point<Points>>,
        button: nsh_core::MouseButton,
    ) -> Result<(), String> {
        Headless::press_button(self, selector, at, button)
    }
    fn right_click(&mut self, selector: &str) -> Result<(), String> {
        Headless::right_click(self, selector)
    }
    fn paste(&mut self, selector: &str, content: &nsh_core::PasteEvent) -> Result<(), String> {
        Headless::paste(self, selector, content)
    }
    fn choose_menu_item(&mut self, label: &str) -> Result<(), String> {
        Headless::choose_menu_item(self, label)
    }
    fn close_menu(&mut self) -> Result<(), String> {
        Headless::close_menu(self)
    }
    fn back(&mut self) -> Result<(), String> {
        Headless::back(self)
    }
    fn wait(&mut self, time: Duration) -> Result<(), String> {
        Headless::wait(self, time)
    }
    fn wait_for_within(&mut self, selector: &str, timeout: Duration) -> Result<(), String> {
        Headless::wait_for_within(self, selector, timeout)
    }
    fn wait_for_gone(&mut self, selector: &str, timeout: Duration) -> Result<(), String> {
        Headless::wait_for_gone(self, selector, timeout)
    }
    fn next_change(&mut self, timeout: Duration) -> Result<(), String> {
        Headless::next_change(self, timeout)
    }
    fn next_frame(&mut self, timeout: Duration) -> Result<Duration, String> {
        Headless::next_frame(self, timeout)
    }
    fn set_viewport(&mut self, size: Size<Points>) -> Result<(), String> {
        Headless::set_viewport(self, size)
    }
    fn set_color_scheme(&mut self, scheme: ColorScheme) -> Result<(), String> {
        let name = match scheme {
            ColorScheme::Dark => "dark",
            _ => "light",
        };
        self.set_environment(&format!("setColorScheme({name})"), |e| {
            e.color_scheme = scheme;
        })
    }
    fn set_lifecycle(&mut self, state: Lifecycle) -> Result<(), String> {
        self.set_environment(&format!("setLifecycle({})", state.name()), |e| {
            e.lifecycle = state;
        })
    }
    fn wake(&mut self) -> Result<(), String> {
        self.set_environment("wake()", |e| e.wake_count = e.wake_count.wrapping_add(1))
    }
    fn set_network_state(&mut self, state: NetworkStateOptions) -> Result<(), String> {
        let what = format!("setNetworkState({})", state.label());
        self.set_environment(&what, |e| state.apply(&mut e.network))
    }
    fn set_reserved_regions(&mut self, regions: Vec<ReservedRegion>) -> Result<(), String> {
        let what = format!("setReservedRegions({} regions)", regions.len());
        self.set_environment(&what, |e| {
            e.reserved_regions = ReservedRegions::new(regions)
        })
    }
    fn set_keyboard_height(&mut self, height: Points) -> Result<(), String> {
        let what = format!("setKeyboardHeight({})", height.0);
        self.set_environment(&what, |e| e.keyboard_height = height)
    }
    fn reopen(&mut self) -> Result<(), String> {
        Headless::reopen(self)
    }
    fn quit_request(&mut self) -> Result<(), String> {
        Headless::quit_request(self)
    }
    fn set_locale_settings(&mut self, settings: LocaleSettingsOptions) -> Result<(), String> {
        let pins = settings.pins("setLocaleSettings")?;
        let what = format!("setLocaleSettings({})", settings.label());
        self.set_environment(&what, |e| pins.apply(e))
    }
    fn fail_images(&mut self, url: &str) -> Result<(), String> {
        Headless::fail_images(self, url)
    }
    fn fail_open_urls(&mut self, url: &str) -> Result<(), String> {
        Headless::fail_open_urls(self, url)
    }
    fn open_with_url(&mut self, url: &str) -> Result<(), String> {
        Headless::open_with_url(self, url)
    }
    fn run_for(&mut self, time: Duration) -> Result<(), String> {
        Headless::run_for(self, time)
    }
    fn fast_forward(&mut self, time: Duration) -> Result<(), String> {
        Headless::fast_forward(self, time)
    }
    fn set_system_time(&mut self, at: std::time::SystemTime) -> Result<(), String> {
        Headless::set_system_time(self, at)
    }
    fn pause_clock(&mut self) -> Result<(), String> {
        Headless::pause_clock(self)
    }
    fn resume_clock(&mut self) -> Result<(), String> {
        Headless::resume_clock(self)
    }
    fn pending_dialog(&mut self) -> Option<AlertDialogRequest> {
        Headless::pending_dialog(self).cloned()
    }
    fn answer_dialog(&mut self, answer: DialogAnswer) -> Result<(), String> {
        Headless::answer_dialog(self, answer)
    }
    fn pending_pick(&mut self) -> Option<nsh_core::picker::Pick> {
        Headless::pending_pick(self)
    }
    fn answer_pick(&mut self, files: Vec<nsh_core::picker::PickedFile>) -> Result<(), String> {
        Headless::answer_pick(self, files)
    }
    fn picks(&mut self) -> Result<Vec<nsh_core::picker::Pick>, String> {
        self.catch_up();
        Ok(Headless::picks(self))
    }
    fn call_fake(
        &mut self,
        name: &str,
        method: &str,
        args: &[nsh_core::JsonValue],
    ) -> Result<nsh_core::JsonValue, String> {
        Headless::call_fake(self, name, method, args)
    }
    fn work_counts(&mut self) -> Result<nsh_core::WorkCounts, String> {
        self.catch_up();
        Headless::work_counts(self)
    }
    fn audio_calls(&mut self) -> Result<Vec<crate::headless::AudioCall>, String> {
        self.catch_up();
        Ok(Headless::audio_calls(self))
    }
    fn end_audio(&mut self) -> Result<(), String> {
        Headless::end_audio(self)
    }
    fn unreported_stop(&mut self) -> Option<String> {
        Headless::unreported_stop(self)
    }
    fn texts(&mut self, selector: Option<&str>) -> Result<Vec<String>, String> {
        self.catch_up();
        match selector {
            Some(selector) => self.screen().match_texts(selector),
            None => Ok(self
                .screen()
                .texts()
                .into_iter()
                .map(str::to_owned)
                .collect()),
        }
    }
    fn count(&mut self, selector: &str) -> Result<usize, String> {
        self.catch_up();
        self.screen().count(selector)
    }
    fn enabled(&mut self, selector: &str) -> Result<bool, String> {
        self.catch_up();
        self.screen().enabled(selector)
    }
    fn shows(&mut self, selector: &str) -> Result<bool, String> {
        self.catch_up();
        self.screen().matches(selector)
    }
    fn value(&mut self, selector: &str) -> Result<Option<String>, String> {
        self.catch_up();
        Ok(self.screen().input_text(selector)?.map(str::to_owned))
    }
    fn span_style(&mut self, selector: &str) -> Result<ResolvedTextStyle, String> {
        self.catch_up();
        self.screen().span_style(selector)
    }
    fn view_style(&mut self, selector: &str) -> Result<Option<ViewStyle>, String> {
        self.catch_up();
        Ok(self
            .screen()
            .view_style_with_shadows(selector)?
            .map(crate::style_protocol::view_style))
    }
    fn native_component(
        &mut self,
        selector: &str,
    ) -> Result<Option<crate::screen::NativeComponent>, String> {
        self.catch_up();
        self.screen().native_component(selector)
    }
    fn native_event(
        &mut self,
        selector: &str,
        name: &str,
        data: nsh_core::JsonValue,
    ) -> Result<(), String> {
        Headless::native_event(self, selector, name, data)
    }
    fn native_commands(
        &mut self,
        selector: &str,
    ) -> Result<Option<Vec<crate::screen::NativeCommand>>, String> {
        self.catch_up();
        self.screen().native_commands(selector)
    }
    fn layout(&mut self, selector: &str) -> Result<Option<nsh_dev::protocol::ViewLayout>, String> {
        self.catch_up();
        Ok(self
            .screen()
            .layout(selector)?
            .map(crate::screen::protocol_layout))
    }
    fn layout_nodes(&mut self) -> Result<Vec<crate::screen::LayoutNode>, String> {
        self.catch_up();
        Ok(self.screen().layout_nodes())
    }
    fn accessibility(
        &mut self,
        selector: Option<&str>,
    ) -> Result<Option<nsh_dev::protocol::AccessibilityNode>, String> {
        self.catch_up();
        Ok(self
            .screen()
            .accessibility(selector)?
            .map(crate::screen::protocol_accessibility))
    }
    fn dialogs(&mut self) -> Result<Vec<AlertDialogRequest>, String> {
        self.catch_up();
        Ok(self.screen().dialogs().to_vec())
    }
    fn menu(&mut self) -> Result<Option<Vec<crate::menu::Entry>>, String> {
        self.catch_up();
        Ok(Headless::menu(self))
    }
    fn clipboard(&mut self) -> Result<Option<String>, String> {
        self.catch_up();
        Ok(self.screen().clipboard().map(str::to_owned))
    }
    fn clipboard_item(&mut self) -> Result<Option<ClipboardItem>, String> {
        self.catch_up();
        Ok(self.screen().clipboard_item().cloned())
    }
    fn send_host_event(&mut self, name: &str, data: Value) -> Result<(), String> {
        Headless::send_host_event(self, name, data)
    }
    fn opened_urls(&mut self) -> Result<Vec<String>, String> {
        self.catch_up();
        Ok(self.screen().opened_urls().to_vec())
    }
    fn screenshot(&mut self) -> Result<Vec<u8>, String> {
        Err(
            "a screenshot needs a real platform, which draws the app: run the test with `--target`"
                .into(),
        )
    }
    fn window_ids(&mut self) -> Result<Vec<String>, String> {
        Headless::window_ids(self)
    }
    fn quit(&mut self) -> Result<bool, String> {
        Ok(Headless::quit(self))
    }
    fn window_state(&mut self, id: &str) -> Result<Option<nsh_core::desktop::WindowState>, String> {
        Headless::window_state(self, id)
    }
    fn press_window_close(&mut self, id: &str) -> Result<(), String> {
        Headless::press_window_close(self, id)
    }
    fn window_screenshot(&mut self, id: &str) -> Result<Vec<u8>, String> {
        if Headless::window_state(self, id)?.is_none() {
            return Err(format!("no window {id:?} is open"));
        }
        self.screenshot()
    }
}

/// A real platform's host running an app for a test (`nsh test --target`):
/// it takes [`TestStep`]s through its test agent. Dropping it closes the
/// app.
pub trait Host: Send {
    /// Asks the host's agent to take `step`, waiting `timeout` at most:
    /// what a query gives (`null` for actions), or why it failed.
    fn step(&self, step: TestStep, timeout: Duration) -> Result<Value, String>;
}

/// How long a step may take on a host before the test gives up on it: its
/// own waits (a `waitFor`'s timeout, a quiet app) plus room for the round
/// trip.
const STEP_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a host may take to move the app's clock and settle.
const CLOCK_STEP_TIMEOUT: Duration = Duration::from_secs(90);
/// A display frame, which a wait moves a manual clock by between two looks
/// (the agent's frame).
const FRAME: Duration = Duration::from_millis(16);
/// How long a look takes on a paused clock, which a wait polling a
/// condition takes between two looks: real time only.
const PAUSED_LOOK: Duration = Duration::from_millis(50);

/// An app on a real platform's host.
pub(crate) struct Remote {
    host: Box<dyn Host>,
    /// The step taken now, which a traced app's batches print under.
    step: std::sync::Arc<std::sync::Mutex<String>>,
    /// The app runs on a manual clock (`open`'s `clock`).
    manual_clock: bool,
    /// The test paused the manual clock (`clock.pause()`): only its explicit
    /// steps move it until `clock.resume()`, as headless.
    clock_held: bool,
}

impl Remote {
    pub(crate) fn new(
        host: Box<dyn Host>,
        step: std::sync::Arc<std::sync::Mutex<String>>,
        manual_clock: bool,
    ) -> Self {
        Remote {
            host,
            step,
            manual_clock,
            clock_held: false,
        }
    }

    /// Takes `step` on the host; an action names what a traced app's
    /// batches print under, as headless runs name it.
    pub(crate) fn take(&self, step: TestStep) -> Result<Value, String> {
        if let Some(name) = step_name(&step) {
            *self.step.lock().unwrap_or_else(|e| e.into_inner()) = name;
        }
        let timeout = match &step {
            TestStep::Wait { ms } | TestStep::WaitFor { timeout_ms: ms, .. } => {
                STEP_TIMEOUT + Duration::from_millis(*ms)
            }
            // The timers due on the way run meanwhile.
            TestStep::Clock { .. } => CLOCK_STEP_TIMEOUT,
            _ => STEP_TIMEOUT,
        };
        self.host.step(step, timeout)
    }

    /// Moves the app's manual clock as `change` says; `what` names the
    /// step when the app has none.
    fn clock(&self, what: &str, change: ClockChange) -> Result<(), String> {
        if !self.manual_clock {
            return Err(format!(
                "clock.{what} needs a manual clock: open the app with one (`open(entry, {{ clock: {{}} }})`)"
            ));
        }
        self.action(TestStep::Clock { change })
    }

    fn action(&self, step: TestStep) -> Result<(), String> {
        self.take(step).map(drop)
    }

    fn query<T: serde::de::DeserializeOwned>(&self, step: TestStep) -> Result<T, String> {
        let value = self.take(step)?;
        serde_json::from_value(value).map_err(|e| format!("the host answered oddly: {e}"))
    }
}

/// The name `--trace` prints an action's batches under (as
/// [`Headless`]'s steps name theirs); `None` for a query.
fn step_name(step: &TestStep) -> Option<String> {
    Some(match step {
        TestStep::Press { selector } => format!("press({selector})"),
        TestStep::PressAt { selector, x, y } => {
            format!("press({selector}, {}, {})", Points(*x), Points(*y))
        }
        TestStep::PressButton {
            selector,
            button,
            x: Some(x),
            y: Some(y),
        } => format!(
            "press({selector}, {}, {}, {})",
            Points(*x),
            Points(*y),
            button.name()
        ),
        TestStep::PressButton {
            selector, button, ..
        } => format!("press({selector}, {})", button.name()),
        TestStep::LongPress { selector } => format!("longPress({selector})"),
        TestStep::Type { selector, text } => format!("type({selector}, {text:?})"),
        TestStep::Submit { selector } => format!("submit({selector})"),
        TestStep::Clear { selector } => format!("clear({selector})"),
        TestStep::Scroll { selector, distance } => {
            format!("scroll({selector}, {})", Points(*distance))
        }
        TestStep::Drag {
            selector,
            x,
            y,
            hold_ms,
        } => {
            let hold = hold_ms
                .map(|ms| format!(", hold={ms}ms"))
                .unwrap_or_default();
            format!("drag({selector}, {}, {}{hold})", Points(*x), Points(*y))
        }
        TestStep::DragAndHold {
            selector,
            x,
            y,
            hold_ms,
        } => {
            let hold = hold_ms
                .map(|ms| format!(", hold={ms}ms"))
                .unwrap_or_default();
            format!(
                "dragAndHold({selector}, {}, {}{hold})",
                Points(*x),
                Points(*y)
            )
        }
        TestStep::Drop => String::from("drop()"),
        TestStep::PressKey { keys } => format!("keyboard.press({keys})"),
        TestStep::Hover { selector } => format!("hover({selector})"),
        TestStep::Wheel { selector, x, y } => {
            format!("wheel({selector}, {}, {})", Points(*x), Points(*y))
        }
        TestStep::RightClick { selector } => format!("rightClick({selector})"),
        TestStep::Paste { selector, .. } => format!("paste({selector})"),
        TestStep::Compose { selector, text } => format!("compose({selector}, {text:?})"),
        TestStep::ChooseMenuItem { label } => format!("chooseMenuItem({label})"),
        TestStep::CloseMenu => "closeMenu".to_owned(),
        TestStep::HostSend { name, .. } => format!("host.send({name})"),
        TestStep::Back => "back".to_owned(),
        TestStep::Forward => "forward".to_owned(),
        TestStep::PressWindowClose { id } => format!("window({id}).pressClose"),
        TestStep::Wait { ms } => format!("wait({ms})"),
        TestStep::Clock {
            change: ClockChange::RunFor { ms },
        } => format!("clock.runFor({ms})"),
        TestStep::Clock {
            change: ClockChange::FastForward { ms },
        } => format!("clock.fastForward({ms})"),
        TestStep::Clock {
            change: ClockChange::Pause,
        } => "clock.pause()".to_owned(),
        TestStep::Clock {
            change: ClockChange::Resume,
        } => "clock.resume()".to_owned(),
        TestStep::WaitFor {
            selector,
            gone: false,
            ..
        } => format!("waitFor({selector})"),
        TestStep::WaitFor { selector, .. } => format!("waitFor({selector}, gone)"),
        TestStep::SetViewport { width, height } => {
            format!("setViewport({}, {})", Points(*width), Points(*height))
        }
        TestStep::SetColorScheme { dark } => {
            format!("setColorScheme({})", if *dark { "dark" } else { "light" })
        }
        TestStep::AnswerPick { .. } => "answerPick".to_owned(),
        _ => return None,
    })
}

/// What a test asks of a real platform that only headless runs do.
pub(crate) fn headless_only(what: &str) -> String {
    crate::failure::unsupported_here(
        what,
        "it runs headless only for now; run the test without `--target`",
    )
}

fn ms(time: Duration) -> u64 {
    time.as_millis().min(u128::from(u64::MAX)) as u64
}

impl Driver for Remote {
    fn step(&mut self, name: &str) {
        *self.step.lock().unwrap_or_else(|e| e.into_inner()) = name.to_owned();
    }
    fn press(&mut self, selector: &str, at: Option<Point<Points>>) -> Result<(), String> {
        self.action(match at {
            Some(at) => TestStep::PressAt {
                selector: selector.into(),
                x: at.x.0,
                y: at.y.0,
            },
            None => TestStep::Press {
                selector: selector.into(),
            },
        })
    }
    fn press_button(
        &mut self,
        selector: &str,
        at: Option<Point<Points>>,
        button: nsh_core::MouseButton,
    ) -> Result<(), String> {
        let button = match button {
            nsh_core::MouseButton::Middle => TestMouseButton::Middle,
            nsh_core::MouseButton::Back => TestMouseButton::Back,
            nsh_core::MouseButton::Forward => TestMouseButton::Forward,
            nsh_core::MouseButton::Left | nsh_core::MouseButton::Right => {
                return self.press(selector, at);
            }
        };
        self.action(TestStep::PressButton {
            selector: selector.into(),
            button,
            x: at.map(|p| p.x.0),
            y: at.map(|p| p.y.0),
        })
    }
    fn long_press(&mut self, selector: &str) -> Result<(), String> {
        self.action(TestStep::LongPress {
            selector: selector.into(),
        })
    }
    fn type_text(&mut self, selector: &str, text: &str) -> Result<(), String> {
        self.action(TestStep::Type {
            selector: selector.into(),
            text: text.into(),
        })
    }
    fn submit(&mut self, selector: &str) -> Result<(), String> {
        self.action(TestStep::Submit {
            selector: selector.into(),
        })
    }
    fn clear(&mut self, selector: &str) -> Result<(), String> {
        self.action(TestStep::Clear {
            selector: selector.into(),
        })
    }
    fn scroll(&mut self, selector: &str, distance: Points) -> Result<(), String> {
        self.action(TestStep::Scroll {
            selector: selector.into(),
            distance: distance.0,
        })
    }
    fn drag(
        &mut self,
        selector: &str,
        by: Point<Points>,
        options: DragOptions,
    ) -> Result<(), String> {
        self.action(TestStep::Drag {
            hold_ms: options.hold_ms(),
            selector: selector.into(),
            x: by.x.0,
            y: by.y.0,
        })
    }
    fn press_key(&mut self, keys: &str) -> Result<(), String> {
        self.action(TestStep::PressKey { keys: keys.into() })
    }
    fn drag_and_hold(
        &mut self,
        selector: &str,
        by: Point<Points>,
        options: DragOptions,
    ) -> Result<(), String> {
        self.action(TestStep::DragAndHold {
            hold_ms: options.hold_ms(),
            selector: selector.into(),
            x: by.x.0,
            y: by.y.0,
        })
    }
    fn drop_held(&mut self) -> Result<(), String> {
        self.action(TestStep::Drop)
    }
    fn compose(&mut self, selector: &str, text: &str) -> Result<(), String> {
        self.action(TestStep::Compose {
            selector: selector.into(),
            text: text.into(),
        })
    }
    fn drop_files(&mut self, selector: &str, uris: Vec<String>) -> Result<(), String> {
        self.action(TestStep::DropFiles {
            selector: selector.into(),
            uris,
        })
    }
    fn hold_keys(&mut self, keys: &str, down: bool) -> Result<(), String> {
        self.action(TestStep::HoldKeys {
            keys: keys.into(),
            down,
        })
    }
    fn hover(&mut self, selector: &str) -> Result<(), String> {
        self.action(TestStep::Hover {
            selector: selector.into(),
        })
    }
    fn wheel(&mut self, selector: &str, delta: Point<Points>) -> Result<(), String> {
        self.action(TestStep::Wheel {
            selector: selector.into(),
            x: delta.x.0,
            y: delta.y.0,
        })
    }
    fn right_click(&mut self, selector: &str) -> Result<(), String> {
        self.action(TestStep::RightClick {
            selector: selector.into(),
        })
    }
    fn paste(&mut self, selector: &str, content: &nsh_core::PasteEvent) -> Result<(), String> {
        self.action(TestStep::Paste {
            selector: selector.into(),
            text: content.text.clone(),
            html: content.html.clone(),
            files: content
                .files
                .iter()
                .map(|f| nsh_dev::protocol::TestFile::new(&f.name, &f.mime, f.data.to_vec()))
                .collect(),
            uris: content.uris.clone(),
        })
    }
    fn choose_menu_item(&mut self, label: &str) -> Result<(), String> {
        self.action(TestStep::ChooseMenuItem {
            label: label.into(),
        })
    }
    fn close_menu(&mut self) -> Result<(), String> {
        self.action(TestStep::CloseMenu)
    }
    fn back(&mut self) -> Result<(), String> {
        self.action(TestStep::Back)
    }
    fn forward(&mut self) -> Result<(), String> {
        self.action(TestStep::Forward)
    }
    // On a manual clock the app's time passes too, as headless, but not on
    // one the test paused: that wait is real time only.
    fn wait(&mut self, time: Duration) -> Result<(), String> {
        self.action(TestStep::Wait { ms: ms(time) })?;
        if self.manual_clock && !self.clock_held {
            self.action(TestStep::Clock {
                change: ClockChange::RunFor { ms: ms(time) },
            })?;
        }
        Ok(())
    }
    fn wait_for_within(&mut self, selector: &str, timeout: Duration) -> Result<(), String> {
        self.action(TestStep::WaitFor {
            selector: selector.into(),
            timeout_ms: ms(timeout),
            gone: false,
        })
    }
    fn wait_for_gone(&mut self, selector: &str, timeout: Duration) -> Result<(), String> {
        self.action(TestStep::WaitFor {
            selector: selector.into(),
            timeout_ms: ms(timeout),
            gone: true,
        })
    }
    fn next_change(&mut self, timeout: Duration) -> Result<(), String> {
        self.action(TestStep::NextChange {
            timeout_ms: ms(timeout),
        })
    }
    fn next_frame(&mut self, timeout: Duration) -> Result<Duration, String> {
        if !self.manual_clock {
            return self.next_change(timeout).map(|()| Duration::ZERO);
        }
        // A paused clock does not move: a short look in real time, so a
        // condition polled between looks is looked at often.
        if self.clock_held {
            return self
                .next_change(timeout.min(PAUSED_LOOK))
                .map(|()| Duration::ZERO);
        }
        // A whole millisecond at least: the wait's time runs out.
        let by = ms(timeout.min(FRAME)).max(1);
        self.action(TestStep::NextFrame { ms: by })?;
        Ok(Duration::from_millis(by))
    }
    fn set_viewport(&mut self, size: Size<Points>) -> Result<(), String> {
        self.action(TestStep::SetViewport {
            width: size.width.0,
            height: size.height.0,
        })
    }
    fn set_color_scheme(&mut self, scheme: ColorScheme) -> Result<(), String> {
        self.action(TestStep::SetColorScheme {
            dark: scheme == ColorScheme::Dark,
        })
    }
    fn run_for(&mut self, time: Duration) -> Result<(), String> {
        self.clock("runFor", ClockChange::RunFor { ms: ms(time) })
    }
    fn fast_forward(&mut self, time: Duration) -> Result<(), String> {
        self.clock("fastForward", ClockChange::FastForward { ms: ms(time) })
    }
    fn set_system_time(&mut self, at: std::time::SystemTime) -> Result<(), String> {
        let unix_ms = match at.duration_since(std::time::UNIX_EPOCH) {
            Ok(since) => since.as_secs_f64() * 1000.0,
            Err(before) => -before.duration().as_secs_f64() * 1000.0,
        };
        self.clock("setSystemTime", ClockChange::SetSystemTime { unix_ms })
    }
    // (The platform decides whether it can hold its animations to the clock:
    // the app's side answers with an error where it cannot.)
    fn pause_clock(&mut self) -> Result<(), String> {
        self.clock("pause", ClockChange::Pause)?;
        self.clock_held = true;
        Ok(())
    }
    fn resume_clock(&mut self) -> Result<(), String> {
        self.clock("resume", ClockChange::Resume)?;
        self.clock_held = false;
        Ok(())
    }
    fn pending_dialog(&mut self) -> Option<AlertDialogRequest> {
        self.query(TestStep::PendingDialog).ok().flatten()
    }
    fn answer_dialog(&mut self, answer: DialogAnswer) -> Result<(), String> {
        let button = match answer {
            DialogAnswer::Press(text) => Some(text),
            DialogAnswer::TypeAndPress { .. } => {
                return Err("a native host answers a dialog with a button only: \
                     type into its text field in a headless run"
                    .into());
            }
            DialogAnswer::Dismiss => None,
        };
        self.action(TestStep::AnswerDialog { button })
    }
    fn pending_pick(&mut self) -> Option<nsh_core::picker::Pick> {
        let pick: Option<nsh_dev::protocol::TestPick> =
            self.query(TestStep::PendingPick).ok().flatten();
        pick.map(crate::pick_protocol::from_wire_pick)
    }
    fn answer_pick(&mut self, files: Vec<nsh_core::picker::PickedFile>) -> Result<(), String> {
        let files = files
            .iter()
            .map(crate::pick_protocol::to_wire_picked_file)
            .collect();
        self.action(TestStep::AnswerPick { files })
    }
    fn picks(&mut self) -> Result<Vec<nsh_core::picker::Pick>, String> {
        let picks: Vec<nsh_dev::protocol::TestPick> = self.query(TestStep::Picks)?;
        Ok(picks
            .into_iter()
            .map(crate::pick_protocol::from_wire_pick)
            .collect())
    }
    fn texts(&mut self, selector: Option<&str>) -> Result<Vec<String>, String> {
        self.query(TestStep::Texts {
            selector: selector.map(Into::into),
        })
    }
    fn count(&mut self, selector: &str) -> Result<usize, String> {
        self.query(TestStep::Count {
            selector: selector.into(),
        })
    }
    fn enabled(&mut self, selector: &str) -> Result<bool, String> {
        self.query(TestStep::Enabled {
            selector: selector.into(),
        })
    }
    fn shows(&mut self, selector: &str) -> Result<bool, String> {
        self.query(TestStep::Shows {
            selector: selector.into(),
        })
    }
    fn value(&mut self, selector: &str) -> Result<Option<String>, String> {
        self.query(TestStep::Value {
            selector: selector.into(),
        })
    }
    fn view_style(&mut self, selector: &str) -> Result<Option<ViewStyle>, String> {
        self.query(TestStep::ViewStyle {
            selector: selector.into(),
        })
    }
    fn layout(&mut self, selector: &str) -> Result<Option<nsh_dev::protocol::ViewLayout>, String> {
        self.query(TestStep::Layout {
            selector: selector.into(),
        })
    }
    fn layout_nodes(&mut self) -> Result<Vec<crate::screen::LayoutNode>, String> {
        let nodes: Vec<nsh_dev::protocol::LayoutNode> = self.query(TestStep::LayoutTree)?;
        nodes
            .into_iter()
            .map(crate::screen::from_protocol_layout_node)
            .collect()
    }
    fn accessibility(
        &mut self,
        selector: Option<&str>,
    ) -> Result<Option<nsh_dev::protocol::AccessibilityNode>, String> {
        self.query(TestStep::Accessibility {
            selector: selector.map(Into::into),
        })
    }
    fn span_style(&mut self, selector: &str) -> Result<ResolvedTextStyle, String> {
        let span: nsh_dev::protocol::SpanStyle = self.query(TestStep::SpanStyle {
            selector: selector.into(),
        })?;
        Ok(ResolvedTextStyle {
            color: nsh_core::Color(span.color),
            font_size: nsh_core::Points(span.font_size),
            font_weight: span.font_weight,
            line_height: nsh_core::Points(span.line_height),
            letter_spacing: nsh_core::Points(span.letter_spacing),
            font_family: span.font_family.as_deref().map(nsh_core::FontFamily::new),
            italic: span.italic,
            decoration: nsh_core::TextDecoration {
                underline: span.underline,
                line_through: span.line_through,
            },
            background: span.background.map(|color| nsh_core::TextBackground {
                color: nsh_core::Color(color),
                radius: nsh_core::Points::ZERO,
                node: 0,
                top: Default::default(),
                bottom: Default::default(),
            }),
            ..ResolvedTextStyle::default()
        })
    }
    fn dialogs(&mut self) -> Result<Vec<AlertDialogRequest>, String> {
        self.query(TestStep::Dialogs)
    }
    fn menu(&mut self) -> Result<Option<Vec<crate::menu::Entry>>, String> {
        self.query(TestStep::Menu)
    }
    fn clipboard(&mut self) -> Result<Option<String>, String> {
        self.query(TestStep::Clipboard)
    }
    fn clipboard_item(&mut self) -> Result<Option<ClipboardItem>, String> {
        let item: Option<TestClipboardItem> = self.query(TestStep::ClipboardItem)?;
        Ok(item.map(|wire| {
            let mut item = ClipboardItem::default();
            item.text = wire.text;
            item.html = wire.html;
            item
        }))
    }
    fn send_host_event(&mut self, name: &str, data: Value) -> Result<(), String> {
        self.action(TestStep::HostSend {
            name: name.into(),
            data,
        })
    }
    fn opened_urls(&mut self) -> Result<Vec<String>, String> {
        self.query(TestStep::OpenedUrls)
    }
    fn screenshot(&mut self) -> Result<Vec<u8>, String> {
        use base64::Engine as _;
        let png: String = self.query(TestStep::Screenshot)?;
        base64::engine::general_purpose::STANDARD
            .decode(png)
            .map_err(|e| format!("the host sent a broken picture: {e}"))
    }
    fn storage(&mut self) -> Result<std::collections::BTreeMap<String, String>, String> {
        self.query(TestStep::Scene {
            query: nsh_dev::protocol::SceneQuery::Storage,
        })
    }
    fn window_ids(&mut self) -> Result<Vec<String>, String> {
        let value = self.query(TestStep::WindowIds)?;
        serde_json::from_value(value).map_err(|e| format!("the host sent broken window ids: {e}"))
    }
    fn window_state(&mut self, id: &str) -> Result<Option<nsh_core::desktop::WindowState>, String> {
        let value = self.take(TestStep::WindowState { id: id.into() })?;
        crate::window_json::from_json(value)
    }
    fn press_window_close(&mut self, id: &str) -> Result<(), String> {
        self.action(TestStep::PressWindowClose { id: id.into() })
    }
    fn window_screenshot(&mut self, id: &str) -> Result<Vec<u8>, String> {
        use base64::Engine as _;
        let png: String = self.query(TestStep::WindowScreenshot { id: id.into() })?;
        base64::engine::general_purpose::STANDARD
            .decode(png)
            .map_err(|e| format!("the host sent a broken picture: {e}"))
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        // The host exits; dropping the host handle reaps it.
        let _ = self.host.step(TestStep::Quit, Duration::from_secs(5));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use nsh_core::{ViewKind, geometry::Bounds};

    use super::*;

    struct StubHost(Arc<Mutex<Value>>);

    impl Host for StubHost {
        fn step(&self, step: TestStep, _: Duration) -> Result<Value, String> {
            match step {
                TestStep::ClipboardItem => Ok(self.0.lock().unwrap().clone()),
                TestStep::LayoutTree => Ok(self.0.lock().unwrap().clone()),
                TestStep::Quit => Ok(Value::Null),
                other => Err(format!("unexpected step: {other:?}")),
            }
        }
    }

    #[test]
    fn remote_clipboard_item_decodes_none_plain_text_and_html() {
        let reply = Arc::new(Mutex::new(Value::Null));
        let mut remote = Remote::new(Box::new(StubHost(reply.clone())), Arc::default(), false);

        // Queries do not overwrite the active `--trace` action name.
        assert_eq!(step_name(&TestStep::ClipboardItem), None);

        assert_eq!(remote.clipboard_item(), Ok(None));

        *reply.lock().unwrap() = serde_json::json!({ "text": "plain" });
        let mut plain = ClipboardItem::default();
        plain.text = "plain".into();
        assert_eq!(remote.clipboard_item(), Ok(Some(plain)));

        *reply.lock().unwrap() = serde_json::json!({
            "text": "a b",
            "html": "<p>a <b>b</b></p>",
        });
        let mut rich = ClipboardItem::default();
        rich.text = "a b".into();
        rich.html = Some("<p>a <b>b</b></p>".into());
        assert_eq!(remote.clipboard_item(), Ok(Some(rich)));
    }

    #[test]
    fn remote_layout_nodes_converts_protocol_nodes() {
        let mut remote = Remote::new(
            Box::new(StubHost(Arc::new(Mutex::new(serde_json::json!([
                {
                    "id": 2,
                    "kind": "scroll",
                    "test_id": "list",
                    "parent": 1,
                    "x": 0.0,
                    "y": 10.5,
                    "width": 320.0,
                    "height": 400.0,
                    "scroll": true
                },
                {
                    "id": 4,
                    "kind": "text",
                    "parent": 2,
                    "x": 16.0,
                    "y": 24.5,
                    "width": 100.0,
                    "height": 20.0,
                    "hidden": true,
                    "clips": true
                }
            ]))))),
            Arc::new(Mutex::new(String::new())),
            false,
        );
        let nodes = remote.layout_nodes().unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].id, 2);
        assert_eq!(nodes[0].kind, ViewKind::Scroll);
        assert_eq!(nodes[0].test_id.as_deref(), Some("list"));
        assert_eq!(nodes[0].parent, 1);
        assert_eq!(
            nodes[0].bounds,
            Bounds::new(
                Point::new(Points(0.0), Points(10.5)),
                Size::new(Points(320.0), Points(400.0)),
            )
        );
        assert!(!nodes[0].hidden);
        assert!(!nodes[0].clips);
        assert!(nodes[0].scroll.is_some());

        assert_eq!(nodes[1].id, 4);
        assert_eq!(nodes[1].kind, ViewKind::Text);
        assert!(nodes[1].test_id.is_none());
        assert_eq!(nodes[1].parent, 2);
        assert!(nodes[1].hidden);
        assert!(nodes[1].clips);
        assert!(nodes[1].scroll.is_none());

        let mut bad = Remote::new(
            Box::new(StubHost(Arc::new(Mutex::new(serde_json::json!([
                {
                    "id": 2,
                    "kind": "unknownKind",
                    "parent": 1,
                    "x": 0.0,
                    "y": 0.0,
                    "width": 10.0,
                    "height": 10.0
                }
            ]))))),
            Arc::new(Mutex::new(String::new())),
            false,
        );
        assert!(bad.layout_nodes().is_err());
    }

    #[test]
    fn remote_driver_refuses_headless_only_native_command_queries() {
        let mut remote = Remote::new(
            Box::new(StubHost(Arc::new(Mutex::new(Value::Null)))),
            Arc::default(),
            false,
        );
        let read_err = remote.native_commands("id:wifi").unwrap_err();
        assert_eq!(
            crate::failure::code_of(&read_err),
            Some(crate::failure::UNSUPPORTED),
            "{read_err}"
        );
    }
}
