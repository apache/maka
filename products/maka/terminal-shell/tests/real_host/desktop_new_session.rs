/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use super::support::{Fixture, ModelRequest, Options, ReplyGate, mutate, mutate_service};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_app_client::Client;
use maka_workbench::bindings::Bindings;
#[cfg(target_os = "macos")]
use nsh_platform_macos::TerminalSurface;
#[cfg(windows)]
use nsh_platform_windows::terminal::TerminalSurface;
use nsh_terminal::{
    Bounds, CandidateFrame, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, NativeSurface, PlatformInput, TextInputTarget, point, px, size,
};
use serde_json::{Value, json};
use sqlx::Connection;
use std::{
    future::Future,
    path::Path,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Notify, watch};

#[path = "desktop_new_session/rooms.rs"]
mod rooms;
#[path = "desktop_new_session/settings.rs"]
mod settings;

macro_rules! native {
    ($ty:path { $($field:ident: $value:expr),* $(,)? }) => {{
        let mut value = <$ty>::default();
        $(value.$field = $value;)*
        value
    }};
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGMQNE5uAAACKAEoAfdvjgAAAABJRU5ErkJggg==";

struct Desktop {
    platform: Rc<TerminalSurface>,
    frame: Arc<Mutex<Option<CandidateFrame>>>,
    host: nsh_engine::HostChannel,
    client: Client,
    bindings: Bindings,
    outcome: Arc<Mutex<Value>>,
    _foreground: watch::Sender<bool>,
    wake: Arc<Notify>,
}

impl Desktop {
    async fn open(fixture: &Fixture, address: &Path) -> Self {
        Self::open_at(
            fixture,
            address,
            size(
                nsh_terminal::DevicePixels(960),
                nsh_terminal::DevicePixels(640),
            ),
            nsh_core::platform::Appearance::Dark,
        )
        .await
    }

    async fn open_at(
        fixture: &Fixture,
        address: &Path,
        dimensions: nsh_terminal::Size<nsh_terminal::DevicePixels>,
        appearance: nsh_core::platform::Appearance,
    ) -> Self {
        let desktop = Self::open_config(fixture, address, dimensions, appearance, None).await;
        desktop.target_after(None).await;
        desktop
    }

    async fn open_config(
        fixture: &Fixture,
        address: &Path,
        dimensions: nsh_terminal::Size<nsh_terminal::DevicePixels>,
        appearance: nsh_core::platform::Appearance,
        preview: Option<(String, &str, &str)>,
    ) -> Self {
        let client = fixture.client_at(address).await;
        let bindings = Bindings::new(client.clone(), tokio::runtime::Handle::current());
        let mut config = maka_workbench::configuration(
            bindings.registry(Some(fixture.session.clone())),
            tokio::runtime::Handle::current(),
        );
        config.assets = Some(bindings.assets());
        config.chunk_loader = Some(bindings.chunk_loader());
        let preview_ready = preview.as_ref().map(|(_, _, label)| *label);
        if let Some((source, locale, _)) = preview {
            config
                .host
                .set_params(json!({"locale":locale}).as_object().unwrap().clone());
            let mut capabilities = nsh_engine::Capabilities::all();
            capabilities.host = vec!["*".into()];
            config.app = nsh_engine::Bundle::source(source)
                .with_policy(nsh_engine::Policy {
                    declared: Some(capabilities),
                    ..nsh_engine::Policy::development()
                })
                .into();
            config.host.handle_open_url(|request| request.handled());
        }
        let outcome = Arc::new(Mutex::new(Value::Null));
        let observed = outcome.clone();
        config.host.handle("fixture.outcome", move |mut call| {
            *observed.lock().unwrap() = call.take_data();
            call.resolve(Value::Null);
        });
        let (foreground, receiver) = watch::channel(true);
        config.context = config
            .context
            .with(bindings.reload())
            .with(maka_workbench::Foreground(receiver))
            .with(maka_workbench::TerminalPastePaths);
        let wake = Arc::new(Notify::new());
        let notification = wake.clone();
        let frame = Arc::new(Mutex::new(None));
        let captured = frame.clone();
        config.environment.color_scheme = appearance.resolve(config.environment.color_scheme);
        let host = config.host.clone();
        let platform = Rc::new(
            TerminalSurface::new(
                config,
                dimensions,
                1.0,
                Box::new(move |frame| {
                    let frame = std::thread::spawn(move || frame.submit()?.complete())
                        .join()
                        .unwrap()
                        .unwrap();
                    *captured.lock().unwrap() = Some(frame);
                }),
                Arc::new(move || notification.notify_one()),
            )
            .unwrap(),
        );
        let desktop = Self {
            platform,
            frame,
            host,
            client,
            bindings,
            outcome,
            _foreground: foreground,
            wake,
        };
        if let Some(label) = preview_ready {
            desktop.control(label).await;
        } else {
            // The native input sink can focus before the saved draft is editable.
            desktop.control("Focus message composer").await;
        }
        desktop
    }

    fn artifact(&self, name: &str) {
        let Some(directory) = std::env::var_os("MAKA_UI_ARTIFACT_DIR") else {
            return;
        };
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).unwrap();
        self.pump();
        let guard = self.frame.lock().unwrap();
        let Some(frame) = guard.as_ref() else {
            return;
        };
        let size = frame.size();
        let mut ppm = format!("P6\n{} {}\n255\n", size.width.0, size.height.0).into_bytes();
        for pixel in frame.pixels().as_chunks::<4>().0 {
            ppm.extend_from_slice(&pixel[..3]);
        }
        let name = match std::env::var("NEXTEST_TEST_NAME") {
            Ok(test) => {
                let test = test
                    .rsplit("::")
                    .next()
                    .expect("a test name has a final component");
                format!("{test}-{name}")
            }
            Err(_) => name.to_owned(),
        };
        std::fs::write(directory.join(format!("{name}.ppm")), ppm).unwrap();
    }

    fn pixels(&self, bounds: Bounds<nsh_terminal::Pixels>) -> Option<Vec<u8>> {
        let guard = self.frame.lock().unwrap();
        let frame = guard.as_ref()?;
        let stride = frame.size().width.0 as usize * 4;
        let left = f32::from(bounds.left()) as usize * 4;
        let right = f32::from(bounds.right()) as usize * 4;
        Some(
            (f32::from(bounds.top()) as usize..f32::from(bounds.bottom()) as usize)
                .flat_map(|y| {
                    frame.pixels()[y * stride + left..y * stride + right]
                        .iter()
                        .copied()
                })
                .collect(),
        )
    }

    fn pump(&self) {
        self.platform.pump_with_draw(true);
        let error = self.platform.take_error();
        assert!(error.is_none(), "native UI failed: {error:?}");
    }

    async fn next_event(&self) {
        let wake = self.wake.notified();
        if let Some(deadline) = self.platform.next_deadline() {
            let _ = tokio::time::timeout_at(deadline.into(), wake).await;
        } else {
            wake.await;
        }
    }

    async fn until<T>(&self, stage: &str, mut read: impl FnMut() -> Option<T>) -> T {
        tokio::time::timeout(super::support::WAIT_TIMEOUT, async {
            loop {
                self.pump();
                if let Some(value) = read() {
                    return value;
                }
                tokio::task::yield_now().await;
                self.next_event().await;
            }
        })
        .await
        .unwrap_or_else(|_| self.failure(stage))
    }

    /// Acts until `done`, slowly enough that a repeat does not undo what the
    /// last act is still doing: toggle a menu shut, or press in the dialog it opened.
    async fn retry(&self, stage: &str, done: impl Fn() -> bool, act: impl Fn()) {
        let mut acted = None::<std::time::Instant>;
        self.until(stage, || {
            if done() {
                return Some(());
            }
            if acted.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
                act();
                acted = Some(std::time::Instant::now());
            }
            None
        })
        .await
    }

    async fn wait<T>(&self, stage: &str, future: impl Future<Output = T>) -> T {
        tokio::time::timeout(super::support::WAIT_TIMEOUT, async {
            tokio::pin!(future);
            loop {
                self.pump();
                tokio::select! {
                    value = &mut future => return value,
                    () = self.next_event() => {}
                }
            }
        })
        .await
        .unwrap_or_else(|_| self.failure(stage))
    }

    fn failure(&self, stage: &str) -> ! {
        self.artifact("failure");
        let mut rendered: Vec<(&str, Vec<Bounds<nsh_terminal::Pixels>>)> = [
            "Focus message composer",
            "Send message",
            "Stop response",
            "Add to queue",
            "Edit queued message 1",
            "Retry message",
            "Continue response",
            "Messages",
            "Return to latest",
            "Resume following",
            "Copy user message",
        ]
        .into_iter()
        .map(|label| (label, self.controls(label)))
        .collect();
        if let Some(requested) = stage.strip_prefix("no single control labelled ")
            && !rendered.iter().any(|(label, _)| *label == requested)
        {
            rendered.push((requested, self.controls(requested)));
        }
        let frame = self
            .frame
            .lock()
            .unwrap()
            .as_ref()
            .map(|frame| (frame.token(), frame.size()));
        panic!(
            "{stage}; native target: {:?}; native editor text: {:?}; native pending: {}; native active: {}; captured frame: {frame:?}; rendered controls: {rendered:?}; preview outcome: {:?}",
            self.platform.text_input_target(),
            self.platform.editor_text(),
            self.platform.has_pending(),
            self.platform.is_active(),
            self.outcome.lock().unwrap(),
        );
    }

    fn key(&self, name: &str, control: bool) {
        self.key_with(name, native!(Modifiers { control: control }));
    }

    fn key_with(&self, name: &str, modifiers: Modifiers) {
        let keystroke = native!(Keystroke {
            key: name.into(),
            key_char: None,
            modifiers: modifiers
        });
        self.platform
            .dispatch_input(PlatformInput::KeyDown(native!(
                nsh_terminal::KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false
                }
            )))
            .unwrap();
        self.platform
            .dispatch_input(PlatformInput::KeyUp(native!(nsh_terminal::KeyUpEvent {
                keystroke: keystroke
            })))
            .unwrap();
    }

    async fn target_after(&self, previous: Option<TextInputTarget>) {
        self.until("the requested editor was not ready for text input", || {
            self.platform
                .text_input_target()
                .filter(|target| Some(target) != previous.as_ref())
        })
        .await;
    }

    async fn copy_at(
        &self,
        stage: &str,
        position: nsh_terminal::Point<nsh_terminal::Pixels>,
    ) -> String {
        let _ = self.platform.take_clipboard_write();
        self.press_at(position);
        self.until(stage, || self.platform.take_clipboard_write())
            .await
    }

    async fn copy_input(&self) -> String {
        let _ = self.platform.take_clipboard_write();
        let mut focused = None::<std::time::Instant>;
        let mut acted = None::<std::time::Instant>;
        self.until("the selected draft was not copied", || {
            if let Some(copied) = self.platform.take_clipboard_write() {
                return Some(copied);
            }
            if self.platform.text_input_target().is_none() {
                if focused.is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
                    && let [composer] = self.controls("Focus message composer").as_slice()
                {
                    self.press_at(composer.center());
                    focused = Some(std::time::Instant::now());
                }
                return None;
            }
            if acted.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
                self.key("a", true);
                self.key("c", true);
                acted = Some(std::time::Instant::now());
            }
            None
        })
        .await
    }

    async fn paste(&self, text: &str) {
        self.target_after(None).await;
        assert!(self.platform.paste(nsh_core::PasteEvent::new(text)));
    }

    async fn paste_image(&self, bytes: &[u8]) {
        self.target_after(None).await;
        self.platform
            .set_clipboard_text("UNRELATED_SYSTEM_CLIPBOARD");
        let mut event = nsh_core::PasteEvent::default();
        event.files = vec![nsh_core::PastedFile::image(bytes.to_vec())];
        assert!(self.platform.paste(event));
    }

    async fn replace_text(&self, text: &str) {
        self.target_after(None).await;
        self.key("a", true);
        assert!(self.platform.paste(nsh_core::PasteEvent::new(text)));
    }

    async fn type_text(&self, text: &str) {
        self.replace_text(text).await;
        self.expect_text(text).await;
    }

    async fn wait_editor_cleared(&self) {
        self.until("the composer did not clear after sending", || {
            (self.controls("Send message").is_empty()
                && self.platform.editor_text().as_deref() == Some(""))
            .then_some(())
        })
        .await;
    }

    /// Enter does nothing until the typed draft can be sent.
    async fn submit(&self) {
        self.control("Send message").await;
        self.retry(
            "the typed draft was not submitted",
            || self.controls("Send message").is_empty(),
            || {
                if self.platform.text_input_target().is_none() {
                    if let [composer] = self.controls("Focus message composer").as_slice() {
                        self.press_at(composer.center());
                    }
                    return;
                }
                self.key("enter", false);
            },
        )
        .await;
    }

    async fn expect_text(&self, text: &str) {
        self.wait(
            &format!("the expected draft {text:?} did not appear in the editor"),
            async {
                loop {
                    let copied = self.copy_input().await;
                    if copied == text {
                        break;
                    }
                }
            },
        )
        .await;
    }

    fn drop_paths(
        &self,
        paths: Vec<std::path::PathBuf>,
        position: nsh_terminal::Point<nsh_terminal::Pixels>,
    ) {
        self.platform.drop_paths(paths, position);
        self.pump();
    }

    async fn tab_out_of_composer(&self) {
        self.key("tab", false);
        self.until("Tab did not leave the composer input", || {
            self.platform.text_input_target().is_none().then_some(())
        })
        .await;
    }

    async fn new_draft(&self) {
        let previous = self.platform.text_input_target();
        self.key("n", true);
        self.target_after(previous).await;
        self.control("Focus message composer").await;
    }

    async fn choose_folder(&self, path: &Path) {
        let (folders, mut requests) = tokio::sync::mpsc::channel(1);
        self.host.handle("workspace.chooseFolder", move |call| {
            folders.try_send(call).unwrap();
        });
        self.tab_out_of_composer().await;
        self.press("Choose composer workspace").await;
        self.press("Choose another folder…").await;
        let request = self
            .wait("native folder picker was not requested", requests.recv())
            .await
            .unwrap();
        assert_eq!(request.data(), &json!({}));
        assert!(self.controls("Close workspace picker").is_empty());
        request.resolve(json!(path));
        self.target_after(None).await;
    }

    async fn choose_recent_folder(&self, path: &Path) {
        self.tab_out_of_composer().await;
        self.press("Choose composer workspace").await;
        self.press(&format!("Use folder {}", path.display())).await;
        self.target_after(None).await;
    }

    async fn attach(&self, path: &Path) {
        let previous = self.platform.text_input_target();
        self.key("u", true);
        self.target_after(previous).await;
        self.type_text(path.to_str().unwrap()).await;
        let picker = self.platform.text_input_target();
        self.key("enter", false);
        self.target_after(picker).await;
        self.control(&format!(
            "Remove attachment {}",
            path.file_name().unwrap().to_str().unwrap()
        ))
        .await;
    }

    /// Where the window shows controls labelled `label`.
    fn controls(&self, label: &str) -> Vec<Bounds<nsh_terminal::Pixels>> {
        self.platform.pressable_bounds(label)
    }

    async fn composer_height(
        &self,
        stage: &str,
        ready: impl Fn(nsh_terminal::Pixels) -> bool,
    ) -> nsh_terminal::Pixels {
        self.until(stage, || {
            let fields = self.controls("Focus message composer");
            let [field] = fields.as_slice() else {
                return None;
            };
            (field.size.height > px(0.) && ready(field.size.height)).then_some(field.size.height)
        })
        .await
    }

    /// Where the window shows the one control labelled `label`, once it does.
    async fn control(&self, label: &str) -> Bounds<nsh_terminal::Pixels> {
        self.until(&format!("no single control labelled {label}"), || {
            let found = self.controls(label);
            (found.len() == 1).then(|| found[0])
        })
        .await
    }

    async fn return_to_latest(&self, marker: &str) {
        self.press("Return to latest").await;
        self.until(&format!("history did not reach {marker}"), || {
            (self.controls("Return to latest").is_empty() && !self.controls(marker).is_empty())
                .then_some(())
        })
        .await;
    }

    async fn wait_for_toc_landing(&self, marker: &str) {
        // Cross-row jumps mount the row before its TextView aligns the heading.
        self.until(
            &format!("{marker} should land near the top of the viewport"),
            || {
                let [bounds] = self.controls(marker)[..] else {
                    return None;
                };
                (bounds.origin.y < px(320.)).then_some(())
            },
        )
        .await;
    }

    /// Opens the one folded step group and returns where `step` is in it.
    #[cfg(target_os = "macos")]
    async fn open_group(&self, step: &str) -> Bounds<nsh_terminal::Pixels> {
        self.press("Process group").await;
        self.control(step).await
    }

    async fn press_until(&self, label: &str, shown: &str) {
        self.retry(
            &format!("pressing {label} did not show {shown}"),
            || !self.controls(shown).is_empty(),
            || {
                if let [bounds] = self.controls(label)[..] {
                    self.press_at(bounds.center());
                }
            },
        )
        .await;
    }

    /// Clicks the one control labelled `label` once the window shows it.
    async fn press(&self, label: &str) {
        let bounds = self.control(label).await;
        self.press_at(bounds.center());
    }

    async fn press_panel_control(&self, label: &str) {
        // Native hit bounds move and clip while the panel slides into view.
        let mut previous = None;
        let button = self
            .until(&format!("{label} did not settle"), || {
                let [button] = self.controls(label)[..] else {
                    previous = None;
                    return None;
                };
                (previous.replace(button) == Some(button)
                    && button.size.width >= button.size.height
                    && self.draws_in(button))
                .then_some(button)
            })
            .await;
        self.press_at(button.center());
    }

    async fn right_click(&self, label: &str) {
        let bounds = self.control(label).await;
        self.click_at(bounds.center(), MouseButton::Right);
    }

    fn hover_at(&self, position: nsh_terminal::Point<nsh_terminal::Pixels>) {
        self.platform
            .dispatch_input(PlatformInput::MouseMove(native!(MouseMoveEvent {
                position: position,
                pressed_button: None,
                modifiers: Modifiers::default(),
            })))
            .unwrap();
        self.pump();
    }

    /// Whether the last frame draws anything inside `bounds`.
    fn draws_in(&self, bounds: Bounds<nsh_terminal::Pixels>) -> bool {
        self.pixels(bounds)
            .is_some_and(|pixels| pixels.as_chunks::<4>().0.windows(2).any(|w| w[0] != w[1]))
    }

    fn press_at(&self, position: nsh_terminal::Point<nsh_terminal::Pixels>) {
        self.click_at(position, MouseButton::Left);
    }

    fn click_at(&self, position: nsh_terminal::Point<nsh_terminal::Pixels>, button: MouseButton) {
        self.click_with(position, button, Modifiers::default());
    }

    fn click_with(
        &self,
        position: nsh_terminal::Point<nsh_terminal::Pixels>,
        button: MouseButton,
        modifiers: Modifiers,
    ) {
        for input in [
            PlatformInput::MouseMove(native!(MouseMoveEvent {
                position: position,
                pressed_button: None,
                modifiers: modifiers
            })),
            PlatformInput::MouseDown(native!(MouseDownEvent {
                button: button,
                position: position,
                modifiers: modifiers,
                click_count: 1,
                first_mouse: false
            })),
            PlatformInput::MouseUp(native!(MouseUpEvent {
                button: button,
                position: position,
                modifiers: modifiers,
                click_count: 1
            })),
        ] {
            self.platform.dispatch_input(input).unwrap();
        }
        self.pump();
    }

    async fn held(&self, gate: &ReplyGate) {
        self.wait(
            "the original Host result was not held",
            gate.held.notified(),
        )
        .await;
    }

    async fn baka_session(&self) -> String {
        let state = self
            .client
            .query("agent", "bakaWorkItems", json!({}))
            .await
            .unwrap();
        state["sessionId"].as_str().unwrap().to_owned()
    }

    async fn sessions(&self) -> Vec<Value> {
        self.wait("the conversation catalog did not settle", async {
            loop {
                match self
                    .client
                    .query(
                        "agent",
                        "list",
                        json!({"filter":"all","position":{"kind":"start"}}),
                    )
                    .await
                {
                    Ok(page) => return page["sessions"].as_array().unwrap().clone(),
                    Err(error) if error == "agent_catalog_changed" => {
                        tokio::task::yield_now().await
                    }
                    Err(error) => panic!("listing conversations failed: {error}"),
                }
            }
        })
        .await
    }

    async fn request(&self, fixture: &mut Fixture) -> ModelRequest {
        self.wait(
            "the submitted message did not reach the provider",
            fixture.next_request(),
        )
        .await
    }

    async fn finish_turn(&self, reply: ModelRequest) {
        self.control("Stop response").await;
        self.wait("the provider reply did not finish", reply.finish())
            .await;
        self.until("the response did not finish in the workbench", || {
            self.controls("Stop response").is_empty().then_some(())
        })
        .await;
    }

    async fn restart(
        mut self,
        fixture: &Fixture,
        appearance: nsh_core::platform::Appearance,
    ) -> Self {
        // NSH has one process-wide platform queue. Keep that executor, but
        // destroy the JS runtime, native bindings and journal connection.
        // Match desktop detach: native tasks must drain before JS disposal.
        self.wait(
            "native detach waited for JS disposal",
            self.bindings.close(),
        )
        .await
        .unwrap();
        self.platform.stop();
        self.client = fixture.client().await;
        self.bindings = Bindings::new(self.client.clone(), tokio::runtime::Handle::current());
        let mut config = maka_workbench::configuration(
            self.bindings.registry(None),
            tokio::runtime::Handle::current(),
        );
        config.assets = Some(self.bindings.assets());
        config.chunk_loader = Some(self.bindings.chunk_loader());
        let (foreground, receiver) = watch::channel(true);
        self._foreground = foreground;
        config.context = config
            .context
            .with(self.bindings.reload())
            .with(maka_workbench::Foreground(receiver))
            .with(maka_workbench::TerminalPastePaths);
        config.environment.color_scheme = appearance.resolve(config.environment.color_scheme);
        self.host = config.host.clone();
        self.platform.load_with_config(config);
        self
    }

    async fn close(self) {
        self.platform.stop();
        self.bindings.close().await.unwrap();
    }
}

async fn images_fixture() -> Fixture {
    Fixture::configured(Options {
        images: true,
        ..Options::default()
    })
    .await
}

async fn desktop_remembers_folders_without_restoring_unsent_drafts() {
    let mut fixture = images_fixture().await;
    let (path, _) = image_file(&fixture);
    let workspace = fixture.directory.path().join("workspace");
    let nested_workspace = workspace.join("other-project").join("workspace");
    std::fs::create_dir_all(&nested_workspace).unwrap();
    let desktop = Desktop::open(&fixture, &fixture.address).await;
    desktop.new_draft().await;
    desktop.choose_folder(&workspace).await;
    desktop.type_text("UNSENT_LOCAL_ONLY").await;
    desktop.key("right", false);
    desktop.control("Send message").await;
    desktop.attach(&path).await;
    desktop.control("Send message").await;
    desktop.choose_folder(&nested_workspace).await;
    assert_eq!(desktop.copy_input().await, "UNSENT_LOCAL_ONLY");
    desktop.key("right", false);
    desktop.tab_out_of_composer().await;
    desktop.press("Choose composer workspace").await;
    desktop
        .control(&format!("Use folder {}", nested_workspace.display()))
        .await;
    desktop
        .control(&format!("Use folder {}", workspace.display()))
        .await;
    desktop.key("home", false);
    desktop.key("down", false);
    desktop.key("enter", false);
    desktop
        .until("keyboard selection did not close recent folders", || {
            desktop
                .controls("Choose another folder…")
                .is_empty()
                .then_some(())
        })
        .await;
    desktop.target_after(None).await;
    assert_eq!(desktop.copy_input().await, "UNSENT_LOCAL_ONLY");
    let recent = desktop
        .wait("selected folder was not saved", async {
            loop {
                let recent = desktop.client.recent_workspaces().await.unwrap();
                if recent
                    .first()
                    .is_some_and(|item| item.path == workspace.to_str().unwrap())
                {
                    break recent;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
    assert_eq!(desktop.sessions().await.len(), 1);

    // Fail the initial history read, then repair it while the same window is open.
    let mut disk = sqlx::SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new()
            .filename(fixture.directory.path().join("client.db")),
    )
    .await
    .unwrap();
    sqlx::query("UPDATE recent_workspaces SET value='unreadable fixture'")
        .execute(&mut disk)
        .await
        .unwrap();
    let desktop = desktop
        .restart(&fixture, nsh_core::platform::Appearance::Dark)
        .await;
    desktop.control("Toggle right panel").await;
    let baka = desktop.baka_session().await;
    assert_ne!(baka, fixture.session);
    sqlx::query("UPDATE recent_workspaces SET value=?")
        .bind(serde_json::to_string(&recent).unwrap())
        .execute(&mut disk)
        .await
        .unwrap();
    desktop
        .press_until("New conversation", "Choose composer workspace")
        .await;
    desktop.target_after(None).await;
    assert!(desktop.controls("Send message").is_empty());
    assert!(
        desktop
            .controls(&format!(
                "Remove attachment {}",
                path.file_name().unwrap().to_str().unwrap()
            ))
            .is_empty()
    );
    let sessions = desktop.sessions().await;
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    assert!(sessions.iter().any(|row| row["id"] == fixture.session));
    assert!(sessions.iter().any(|row| row["id"] == baka));
    desktop.choose_recent_folder(&workspace).await;
    desktop.type_text("FRESH_AFTER_REOPEN").await;
    desktop.submit().await;
    let request = desktop.request(&mut fixture).await;
    let body = request.body.to_string();
    assert!(body.contains("FRESH_AFTER_REOPEN"));
    assert!(!body.contains("UNSENT_LOCAL_ONLY"));
    assert!(!body.contains("data:image"));
    desktop
        .wait("message did not finish", request.finish())
        .await;
    let sent = desktop
        .sessions()
        .await
        .into_iter()
        .find(|session| session["id"] != fixture.session && session["id"] != baka)
        .unwrap();
    assert_eq!(sent["workspace"]["path"], workspace.to_str().unwrap());
    desktop.wait("finished conversation could not be removed", async {
        loop {
            let observed = desktop.client.query("agent", "observe", json!({"sessionId": sent["id"]})).await.unwrap();
            let result = mutate(&desktop.client, "changeSession", json!({"sessionId":sent["id"], "expectedRevision":observed["session"]["revision"], "action":"remove"})).await;
            if result["kind"] == "removed" { break; }
            assert!(result["kind"] == "revision_conflict" || result["reason"] == "busy", "{result}");
            tokio::task::yield_now().await;
        }
    }).await;
    let desktop = desktop
        .restart(&fixture, nsh_core::platform::Appearance::Dark)
        .await;
    desktop.control("Toggle right panel").await;
    desktop.new_draft().await;
    desktop.choose_recent_folder(&workspace).await;
    desktop.type_text("SAME_FOLDER_AFTER_SESSION_REMOVAL").await;
    desktop.control("Send message").await;
    let sessions = desktop.sessions().await;
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    assert!(sessions.iter().any(|row| row["id"] == fixture.session));
    assert!(sessions.iter().any(|row| row["id"] == baka));
    desktop.close().await;
    fixture.finish().await;
}

fn image_file(fixture: &Fixture) -> (std::path::PathBuf, Vec<u8>) {
    let bytes = STANDARD.decode(PNG).unwrap();
    let path = fixture.directory.path().join("selected.png");
    std::fs::write(&path, &bytes).unwrap();
    (path, bytes)
}

fn assert_image(request: &ModelRequest, text: &str, bytes: &[u8]) {
    assert!(request.body.to_string().contains(text), "{}", request.body);
    let images: Vec<_> = request.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .filter(|part| part["type"] == "image_url")
        .map(|part| {
            STANDARD
                .decode(
                    part["image_url"]["url"]
                        .as_str()
                        .unwrap()
                        .strip_prefix("data:image/png;base64,")
                        .unwrap(),
                )
                .unwrap()
        })
        .collect();
    assert_eq!(images, vec![bytes.to_vec()], "{}", request.body);
}

async fn desktop_composer_click_and_ime_follow_the_text_after_a_mention() {
    let fixture = Fixture::open().await;
    let client = fixture.client().await;
    let referenced = mutate(
        &client,
        "create",
        json!({
            "title":"删过度设计", "labels":[],
            "workspace":{"kind":"session", "sessionId":fixture.session},
        }),
    )
    .await;
    assert_eq!(referenced["kind"], "created", "{referenced}");
    let referenced = referenced["session"]["id"].as_str().unwrap();
    client.close().await.unwrap();
    let desktop = Desktop::open(&fixture, &fixture.address).await;
    desktop.paste("@删过度").await;
    desktop.press("删过度设计").await;
    let mention = format!("[@删过度设计](maka://session/{referenced}) ");
    desktop
        .wait(
            "the selected mention was not inserted",
            super::support::wait_draft(&desktop.client, &fixture.session, &mention),
        )
        .await;
    assert_eq!(desktop.copy_input().await, mention);
    desktop.key("right", false);
    let before_ah = "**它刚刚提了个 PR**，你来 review 一下，你可以用";
    let prefix = format!("{mention}{before_ah}");
    desktop.paste(before_ah).await;
    desktop.expect_text(&prefix).await;
    desktop.key("right", false);
    let composer = desktop.control("Focus message composer").await;
    let insertion = desktop
        .until("the caret did not reach the end of the first part", || {
            desktop
                .platform
                .input_caret_bounds()
                .filter(|bounds| bounds.left() > composer.left() + px(200.))
        })
        .await;
    let suffix = "啊，看看实现干不干净，优不优雅，测试是不是有很多低信心、低价值的测试";
    desktop.paste(suffix).await;
    desktop.expect_text(&format!("{prefix}{suffix}")).await;
    desktop.press_at(point(insertion.left(), insertion.center().y));
    let composition_bounds = Bounds::new(
        point(insertion.left() + px(3.), insertion.top()),
        size(px(9.), insertion.size.height),
    );
    let before = desktop.pixels(composition_bounds).unwrap();
    desktop.artifact("composer-ime-click");
    let target = desktop.platform.text_input_target().unwrap();
    assert!(
        desktop
            .platform
            .apply_composition(&target, "", "a", Some(1..1), true)
            .unwrap()
    );
    let preedit = desktop
        .until(
            "the input method's preedit did not appear at the clicked position",
            || {
                desktop
                    .pixels(composition_bounds)
                    .filter(|pixels| *pixels != before)
            },
        )
        .await;
    desktop.artifact("composer-ime-preedit");
    assert!(
        desktop
            .platform
            .apply_composition(&target, "阿", "", None, false)
            .unwrap()
    );
    desktop
        .until(
            "the committed character did not replace the preedit",
            || {
                desktop
                    .pixels(composition_bounds)
                    .filter(|pixels| *pixels != preedit)
            },
        )
        .await;
    desktop.artifact("composer-ime-committed");
    assert_eq!(desktop.copy_input().await, format!("{prefix}阿{suffix}"));
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_composer_previews_markdown_and_sends_its_source() {
    let mut fixture = Fixture::open().await;
    let client = fixture.client().await;
    let conversation = mutate(
        &client,
        "create",
        json!({
            "title":"Markdown preview", "labels":[],
            "workspace":{"kind":"session", "sessionId":fixture.session},
            "backend":{
                "kind":"model",
                "connectionId":fixture.selection["connectionId"],
                "modelId":fixture.selection["modelId"],
            },
        }),
    )
    .await;
    assert_eq!(conversation["kind"], "created", "{conversation}");
    client.close().await.unwrap();
    let desktop = Desktop::open(&fixture, &fixture.address).await;
    let previous = desktop.platform.text_input_target();
    desktop.press("Open conversation Markdown preview").await;
    desktop.target_after(previous).await;
    let source = "- 检查构建\n- 提交结果\n\n# 发布说明\n\n这是**重点：**先看[文档](https://example.org/docs)，再看 https://example.org/status。";
    desktop.paste(source).await;
    desktop.expect_text(source).await;
    desktop.artifact("composer-markdown-draft");

    // expect_text copied the entire draft, leaving it selected.
    desktop.key("left", false);
    desktop.key_with("right", native!(Modifiers { shift: true }));
    desktop.key("c", true);
    let marker = desktop
        .until("the list marker was not copied", || {
            desktop.platform.take_clipboard_write()
        })
        .await;
    assert_eq!(marker, "-");
    desktop.paste("+").await;
    let edited = source.replacen('-', "+", 1);
    desktop.expect_text(&edited).await;

    desktop.press("Send message").await;
    let mut request = desktop.request(&mut fixture).await;
    let message = request.body["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(message["role"], "user");
    assert_eq!(message["content"].as_str(), Some(edited.as_str()));
    request.delta("Release notes received.").await;
    desktop
        .wait("the response did not finish", request.finish())
        .await;
    desktop
        .until("the response did not finish in the workbench", || {
            desktop.controls("Stop response").is_empty().then_some(())
        })
        .await;
    let copy = desktop.control("Copy user message").await;
    desktop.artifact("composer-markdown-sent");
    // The actions are revealed by hovering over the message body above them.
    desktop.hover_at(point(copy.center().x, copy.top() - px(12.)));
    let copy = desktop
        .until("the copy action did not appear", || {
            let &[copy] = desktop.controls("Copy user message").as_slice() else {
                return None;
            };
            desktop.draws_in(copy).then_some(copy)
        })
        .await;
    let copied = desktop
        .copy_at("the sent message was not copied", copy.center())
        .await;
    assert_eq!(copied, edited);
    desktop.close().await;
    fixture.finish().await;
}

async fn saved_draft(client: &Client, fixture: &Fixture) -> maka_app_client::Draft {
    client
        .load_draft("agent", &fixture.session, super::support::EDITOR)
        .await
        .unwrap()
        .unwrap()
}

async fn desktop_with_saved_draft(
    fixture: &Fixture,
    text: &str,
) -> (Desktop, maka_app_client::Draft) {
    select_fixture_model(fixture).await;
    let desktop = Desktop::open(fixture, &fixture.address).await;
    desktop.type_text(text).await;
    desktop
        .wait(
            "the initial draft did not persist",
            super::support::wait_draft(&desktop.client, &fixture.session, text),
        )
        .await;
    let draft = saved_draft(&desktop.client, fixture).await;
    (desktop, draft)
}

async fn desktop_retry_preserves_another_clients_newer_draft() {
    let fixture = Fixture::open().await;
    let (desktop, draft) = desktop_with_saved_draft(&fixture, "STALE_MESSAGE").await;
    let other = fixture.client().await;
    let newer = other
        .save_draft(
            "agent",
            &fixture.session,
            super::support::EDITOR,
            Some(draft.revision),
            "NEWER_DRAFT".into(),
        )
        .await
        .unwrap();
    assert!(newer.revision > draft.revision);
    desktop.submit().await;
    desktop.control("Dismiss messages").await;
    desktop.press("Messages").await;
    desktop.press("Retry message").await;

    desktop
        .until("retry did not report the draft conflict", || {
            assert_eq!(fixture.request_count(), 0, "stale retry reached provider");
            (desktop.controls("Retry message").is_empty()
                && !desktop.controls("Dismiss messages").is_empty())
            .then_some(())
        })
        .await;
    desktop.press("Messages").await;
    desktop.control("Retry message").await;
    desktop.control("Edit message in composer").await;
    let saved = saved_draft(&other, &fixture).await;
    assert_eq!(saved.revision, newer.revision);
    assert_eq!(saved.text, newer.text);
    assert!(
        desktop
            .client
            .pending_operations("agent", &fixture.session, super::support::EDITOR)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(fixture.request_count(), 0);
    other.close().await.unwrap();
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_retry_sends_after_transient_draft_save_failure() {
    let mut fixture = Fixture::open().await;
    let (desktop, draft) = desktop_with_saved_draft(&fixture, "RETRY_THIS_MESSAGE").await;
    let mut disk = sqlx::SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new()
            .filename(fixture.directory.path().join("client.db")),
    )
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER fail_draft_save BEFORE UPDATE OF text ON drafts
         WHEN NEW.consumed = 0 BEGIN SELECT RAISE(ABORT, 'transient draft save failure'); END",
    )
    .execute(&mut disk)
    .await
    .unwrap();
    desktop.submit().await;
    desktop.control("Dismiss messages").await;
    desktop.press("Messages").await;
    desktop.control("Retry message").await;
    let saved = saved_draft(&desktop.client, &fixture).await;
    assert_eq!(saved.revision, draft.revision);
    assert_eq!(saved.text, draft.text);
    assert_eq!(fixture.request_count(), 0);

    sqlx::query("DROP TRIGGER fail_draft_save")
        .execute(&mut disk)
        .await
        .unwrap();
    disk.close().await.unwrap();
    desktop.press("Retry message").await;
    let request = desktop.request(&mut fixture).await;
    let message = request.body["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(message["role"], "user");
    assert_eq!(message["content"], draft.text);
    desktop.finish_turn(request).await;
    assert_eq!(fixture.request_count(), 1);
    assert!(saved_draft(&desktop.client, &fixture).await.text.is_empty());
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_creates_only_on_first_submission_and_preserves_the_confirmed_snapshot() {
    let mut fixture = images_fixture().await;
    let (path, bytes) = image_file(&fixture);
    let gate = ReplyGate::send(fixture.directory.path(), fixture.address.clone());
    let desktop = Desktop::open(&fixture, &gate.address).await;
    desktop.new_draft().await;
    desktop.attach(&path).await;
    std::fs::write(&path, b"changed after selection").unwrap();
    desktop.type_text("FIRST_DESKTOP_MESSAGE").await;
    assert_eq!(desktop.sessions().await.len(), 1);
    gate.arm();
    desktop.press("Send message").await;
    desktop.held(&gate).await;
    desktop.wait_editor_cleared().await;
    let sessions = desktop.sessions().await;
    assert_eq!(sessions.len(), 2);
    let session = sessions
        .iter()
        .find(|session| session["id"] != fixture.session)
        .unwrap()["id"]
        .as_str()
        .unwrap();
    desktop.type_text("NEXT_DESKTOP_DRAFT").await;
    desktop
        .wait(
            "the next draft was not saved independently of the first send",
            super::support::wait_draft(&desktop.client, session, "NEXT_DESKTOP_DRAFT"),
        )
        .await;
    desktop.artifact("first-send-clicked");
    gate.release();
    let request = desktop.request(&mut fixture).await;
    assert_image(&request, "FIRST_DESKTOP_MESSAGE", &bytes);
    assert!(!request.body.to_string().contains("NEXT_DESKTOP_DRAFT"));
    desktop
        .wait("the first model response did not finish", request.finish())
        .await;
    desktop
        .wait(
            "the first turn did not finish",
            fixture.idle(&desktop.client, session),
        )
        .await;
    desktop.expect_text("NEXT_DESKTOP_DRAFT").await;
    let observed = desktop
        .client
        .query("agent", "observe", json!({"sessionId":session}))
        .await
        .unwrap();
    let history = desktop.client.query("agent", "history", json!({"sessionId":session,"through":observed["through"],"position":{"kind":"tail"},"view":"conversation"})).await.unwrap();
    let messages: Vec<_> = history["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["role"] == "user" && row["text"] == "FIRST_DESKTOP_MESSAGE")
        .collect();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["attachments"].as_array().unwrap().len(), 1);
    assert_eq!(fixture.request_count(), 1);
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_continues_a_failed_run_without_duplicating_the_user_message() {
    let mut fixture = Fixture::open().await;
    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1200),
            nsh_terminal::DevicePixels(900),
        ),
        nsh_core::platform::Appearance::Dark,
    )
    .await;
    desktop.new_draft().await;
    desktop.type_text("RETRIED_IN_PLACE_MESSAGE").await;
    desktop.submit().await;
    let failed = desktop.request(&mut fixture).await;
    failed
        .http_error(
            json!({"error":{"type":"invalid_request_error","message":"FIXTURE_TURN_FAILED"}}),
        )
        .await;
    let resume = desktop.control("Continue response").await;
    let composer = desktop.control("Focus message composer").await;
    assert!(
        resume.center().x > composer.center().x && resume.center().y > composer.center().y,
        "Continue must sit in the composer's lower right: {resume:?}, {composer:?}"
    );
    assert!(desktop.controls("Continue in a new run").is_empty());
    desktop.artifact("continue-in-composer");
    let sessions = desktop.sessions().await;
    let failed_session = sessions
        .iter()
        .find(|value| value["id"] != fixture.session)
        .unwrap();
    let session = failed_session["id"].as_str().unwrap();
    let observed = desktop
        .client
        .query("agent", "observe", json!({"sessionId":session}))
        .await
        .unwrap();
    let history = desktop
        .client
        .query(
            "agent",
            "history",
            json!({
                "sessionId":session, "through":observed["through"], "position":{"kind":"tail"},
                "view":"conversation"
            }),
        )
        .await
        .unwrap();
    let opening = history["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["role"] == "user")
        .unwrap();
    let trace = desktop
        .client
        .query(
            "agent",
            "historyRequests",
            json!({
                "sessionId":session, "through":observed["through"], "position":opening["position"]
            }),
        )
        .await
        .unwrap();
    assert_eq!(trace["requests"].as_array().unwrap().len(), 1);
    assert!(trace["requests"][0]["firstTokenAt"].is_null());
    let finished = &trace["requests"][0]["finished"];
    assert_eq!(finished["outcome"], "error");
    assert!(
        finished["diagnostic"]
            .as_str()
            .unwrap()
            .contains("FIXTURE_TURN_FAILED")
    );
    desktop.press("Trajectory").await;
    desktop.press("Inspect model request fixture-model").await;
    desktop.control("Close record details").await;
    desktop.artifact("trajectory-failed-request");
    desktop.press("Chat").await;
    desktop.new_draft().await;
    let draft = desktop
        .client
        .load_draft("agent", session, super::support::EDITOR)
        .await
        .unwrap();
    desktop
        .client
        .save_draft(
            "agent",
            session,
            super::support::EDITOR,
            draft.map(|draft| draft.revision),
            serde_json::from_value(json!({"text":"","attachments":[],"settledUploads":[],
            "quotes":[{"text":"Quoted follow-up","label":"Earlier reply"}]}))
            .unwrap(),
        )
        .await
        .unwrap();
    desktop
        .press(&format!(
            "Open conversation {}",
            failed_session["title"].as_str().unwrap()
        ))
        .await;
    desktop.control("Remove quote").await;
    desktop.control("Send message").await;
    assert!(
        desktop.controls("Continue response").is_empty(),
        "the quote-only draft should be sent as a new message"
    );
    desktop.press("Remove quote").await;
    desktop.press("Continue response").await;
    let retry = desktop.request(&mut fixture).await;
    let users: Vec<_> = retry.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .collect();
    assert!(
        users
            .last()
            .is_some_and(|message| message.to_string().contains("RETRIED_IN_PLACE_MESSAGE")),
        "{}",
        retry.body
    );
    assert_eq!(
        users
            .iter()
            .filter(|message| message.to_string().contains("RETRIED_IN_PLACE_MESSAGE"))
            .count(),
        1
    );
    retry.finish().await;
    let sessions = desktop.sessions().await;
    assert_eq!(sessions.len(), 2);
    let session = sessions
        .iter()
        .find(|session| session["id"] != fixture.session)
        .unwrap()["id"]
        .as_str()
        .unwrap();
    fixture.idle(&desktop.client, session).await;
    assert_eq!(fixture.request_count(), 2);
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_starred_replies_follow_the_session_without_moving_the_toolbar() {
    let mut fixture = Fixture::open().await;
    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(960),
            nsh_terminal::DevicePixels(640),
        ),
        nsh_core::platform::Appearance::Light,
    )
    .await;
    desktop.new_draft().await;
    desktop
        .type_text("How do I review a pull request locally?")
        .await;
    desktop.submit().await;
    let mut reply = desktop.request(&mut fixture).await;
    reply.delta("Use `gh pr checkout 9345` to check out the branch. Run the focused tests, then review the diff against the base branch.").await;
    desktop.finish_turn(reply).await;
    let original = desktop.control("Mark as important").await;
    desktop.hover_at(original.center());
    desktop.artifact("short-unstarred");
    desktop.press_at(original.center());
    let jump = "Jump to important reply: How do I review a pull request locally?";
    desktop.control(jump).await;
    let starred = desktop.control("Unmark as important").await;
    assert_eq!(original.center(), starred.center());
    desktop.artifact("short-starred");
    let session = desktop
        .sessions()
        .await
        .into_iter()
        .find(|s| s["id"] != fixture.session)
        .unwrap();
    let other = fixture.client().await;
    let input = json!({"sessionId":session["id"]});
    let stars = other
        .query("agent", "starredReplies", input.clone())
        .await
        .unwrap();
    let [saved] = stars["replies"].as_array().unwrap().as_slice() else {
        panic!("expected one starred reply: {stars}");
    };
    let set = |starred: bool| json!({"sessionId":session["id"], "position":saved["position"], "starred":starred});
    assert_eq!(mutate(&other, "setReplyStarred", set(true)).await, true);
    assert_eq!(
        other.query("agent", "starredReplies", input).await.unwrap(),
        stars
    );
    assert_eq!(mutate(&other, "setReplyStarred", set(false)).await, true);
    let cleared = desktop.control("Mark as important").await;
    assert_eq!(cleared.center(), original.center());
    assert!(desktop.controls(jump).is_empty());
    other.close().await.unwrap();
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_history_anchors_keep_the_reader_off_live_output_until_latest() {
    let mut fixture = Fixture::open().await;
    let desktop = Desktop::open(&fixture, &fixture.address).await;
    desktop.new_draft().await;
    let body = "A long reply leaves space between prompts to test the reader. ".repeat(12);
    for turn in 1..=6 {
        desktop.type_text(&format!("History prompt {turn}")).await;
        desktop.submit().await;
        let mut reply = desktop.request(&mut fixture).await;
        reply
            .delta(&format!(
                "<details><summary>History reply {turn}</summary>Details</details>\n\n{body}"
            ))
            .await;
        desktop.finish_turn(reply).await;
    }
    desktop
        .until("the latest reply action bar did not appear", || {
            let [reply] = desktop.controls("▸ History reply 6")[..] else {
                return None;
            };
            desktop
                .controls("Copy message")
                .into_iter()
                .any(|bounds| bounds.top() >= reply.bottom())
                .then_some(())
        })
        .await;
    desktop.control("Jump to turn: History prompt 6").await;
    desktop.press("Jump to turn: History prompt 2").await;
    let prompt_copy = || {
        let [reply] = desktop.controls("▸ History reply 2")[..] else {
            return None;
        };
        desktop
            .controls("Copy user message")
            .into_iter()
            .filter(|bounds| bounds.bottom() <= reply.top())
            .max_by(|a, b| a.bottom().partial_cmp(&b.bottom()).unwrap())
    };
    desktop.control("Return to latest").await;
    let copy = desktop
        .until("History prompt 2 did not land above its reply", prompt_copy)
        .await;
    desktop.hover_at(copy.center());
    let copy = desktop
        .until("the copy action did not appear on History prompt 2", || {
            prompt_copy().filter(|bounds| desktop.draws_in(*bounds))
        })
        .await;
    let copied = desktop
        .copy_at("the selected user message was not copied", copy.center())
        .await;
    if copied != "History prompt 2" {
        desktop.failure(&format!(
            "expected History prompt 2, copied {copied:?} at {copy:?}; reply bounds: {:?}",
            desktop.controls("▸ History reply 2")
        ));
    }
    desktop.artifact("history-anchor");
    let reply = desktop.control("▸ History reply 2").await;
    let star = desktop
        .controls("Mark as important")
        .into_iter()
        .filter(|button| button.top() >= reply.bottom())
        .min_by(|a, b| a.top().partial_cmp(&b.top()).unwrap())
        .expect("the answer has an importance toggle");
    desktop.hover_at(star.center());
    desktop.press_at(star.center());
    desktop.control("Unmark as important").await;
    desktop
        .control("Jump to important reply: History prompt 2")
        .await;
    desktop.hover_at(copy.center());
    desktop.artifact("important-reply");
    desktop.press("Return to latest").await;
    desktop
        .until("the latest reply did not come into view", || {
            (desktop.controls("Return to latest").is_empty()
                && !desktop.controls("Copy message").is_empty())
            .then_some(())
        })
        .await;
    desktop.artifact("important-reply-away");
    desktop.press("Trajectory").await;
    desktop
        .until("the trajectory did not show any requests", || {
            desktop
                .controls("Inspect model request fixture-model")
                .into_iter()
                .next()
        })
        .await;
    desktop.control("Jump to turn: History prompt 2").await;
    desktop.artifact("important-reply-trajectory");
    desktop.press("Chat").await;
    desktop.control("▸ History reply 6").await;
    desktop
        .press("Jump to important reply: History prompt 2")
        .await;
    let marked = desktop.control("▸ History reply 2").await;
    assert!(
        marked.top() < reply.top(),
        "the jump should skip the prompt"
    );
    desktop.press("Unmark as important").await;
    desktop.control("Jump to turn: History prompt 2").await;
    desktop.close().await;
    fixture.finish().await;
}

#[cfg(target_os = "macos")]
async fn desktop_resumes_live_activity_when_scrolling_back_to_latest() {
    let mut fixture = Fixture::configured(Options {
        responses: true,
        ..Options::default()
    })
    .await;
    let client = fixture.client().await;
    mutate(
        &client,
        "send",
        json!({"sessionId": fixture.session, "backend": {
            "kind": "model", "connectionId": fixture.selection["connectionId"],
            "modelId": fixture.selection["modelId"],
        }, "message": "Follow the activity"}),
    )
    .await;
    let mut reply = fixture.next_request().await;
    for index in 0..135 {
        reply
            .packet(json!({"type":"response.output_item.done","item":{
                "type":"reasoning","id":format!("reasoning-{index}"),
                "summary":[{"type":"summary_text","text":format!("Activity line {index}")}]
            }}))
            .await;
    }
    let desktop = Desktop::open(&fixture, &fixture.address).await;
    use nsh_terminal::ScrollWheelEvent;
    let latest = desktop.open_group("Thinking · Activity line 134").await;
    desktop
        .retry(
            "read the first activity across page boundaries",
            || !desktop.controls("Thinking · Activity line 0").is_empty(),
            || {
                desktop
                    .platform
                    .dispatch_input(PlatformInput::ScrollWheel(native!(ScrollWheelEvent {
                        // The floating Latest button covers the bottom row's center after scrolling.
                        position: point(latest.left() + latest.size.width / 4., latest.center().y),
                        delta: nsh_terminal::ScrollDelta::Lines(point(0., 24.))
                    })))
                    .unwrap();
            },
        )
        .await;
    desktop
        .return_to_latest("Thinking · Activity line 134")
        .await;
    let latest = desktop.control("Thinking · Activity line 134").await;
    let scroll = |position, distance| {
        use nsh_terminal::{ScrollDelta, TouchPhase};
        for (phase, dy) in [(TouchPhase::Started, distance), (TouchPhase::Ended, 0.)] {
            desktop
                .platform
                .dispatch_input(PlatformInput::ScrollWheel(native!(ScrollWheelEvent {
                    position: position,
                    delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                    touch_phase: phase,
                })))
                .unwrap();
            desktop.pump();
        }
    };
    scroll(latest.center(), 240.);
    desktop.control("Return to latest").await;
    let header = desktop.control("Process group").await;
    scroll(header.center(), 240.);
    let user = desktop.control("Copy user message").await;
    assert!(desktop.controls("Thinking · Activity line 134").is_empty());
    scroll(user.center(), -240.);
    desktop
        .until("scroll down to resume without clicking Latest", || {
            (!desktop.controls("Thinking · Activity line 134").is_empty()
                && desktop.controls("Return to latest").is_empty()
                && desktop.controls("Resume following").is_empty())
            .then_some(())
        })
        .await;
    reply
        .packet(json!({"type":"response.output_item.done","item":{
            "type":"reasoning","id":"follow-up",
            "summary":[{"type":"summary_text","text":"New activity after scrolling"}]
        }}))
        .await;
    desktop
        .control("Thinking · New activity after scrolling")
        .await;
    reply
        .packet(json!({"type":"response.output_item.done","item":{
            "type":"message","id":"final-answer","role":"assistant","phase":"final_answer",
            "content":[{"type":"output_text","text":"All steps finished."}]
        }}))
        .await;
    reply
        .packet(json!({"type":"response.completed","response":{
            "id":"response-1","usage":{"input_tokens":10,"output_tokens":20}
        }}))
        .await;
    reply.finish_stream().await;
    desktop.control("Copy message").await;
    desktop.close().await;
    // Reopen cold to read a finished long group downward across page boundaries.
    let desktop = Desktop::open(&fixture, &fixture.address).await;
    desktop.press("Turn work details").await;
    let first = desktop.open_group("Thinking · Activity line 0").await;
    assert!(
        desktop
            .controls("Thinking · New activity after scrolling")
            .is_empty()
    );
    desktop
        .retry(
            "read the second page of a closed group without jumping past it",
            || !desktop.controls("Thinking · Activity line 64").is_empty(),
            || {
                desktop
                    .platform
                    .dispatch_input(PlatformInput::ScrollWheel(native!(ScrollWheelEvent {
                        position: first.center(),
                        delta: nsh_terminal::ScrollDelta::Lines(point(0., -12.))
                    })))
                    .unwrap();
            },
        )
        .await;
    assert!(
        desktop
            .controls("Thinking · New activity after scrolling")
            .is_empty()
    );
    desktop
        .retry(
            "read down to the final activity of the closed group",
            || {
                !desktop
                    .controls("Thinking · New activity after scrolling")
                    .is_empty()
            },
            || {
                desktop
                    .platform
                    .dispatch_input(PlatformInput::ScrollWheel(native!(ScrollWheelEvent {
                        position: first.center(),
                        delta: nsh_terminal::ScrollDelta::Lines(point(0., -24.))
                    })))
                    .unwrap();
            },
        )
        .await;
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_sends_a_quoted_correction_in_the_same_conversation() {
    let mut fixture = Fixture::open().await;
    let desktop = Desktop::open(&fixture, &fixture.address).await;
    desktop.new_draft().await;
    desktop.type_text("ORIGINAL_EDIT_MESSAGE").await;
    desktop.submit().await;
    let mut reply = desktop.request(&mut fixture).await;
    reply.delta("ORIGINAL_EDIT_REPLY").await;
    desktop
        .wait("the reply did not finish", reply.finish())
        .await;
    let sessions = desktop.sessions().await;
    assert_eq!(sessions.len(), 2);
    let session = sessions
        .iter()
        .find(|session| session["id"] != fixture.session)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fixture.idle(&desktop.client, &session).await;

    let composer = desktop.platform.text_input_target();
    desktop.press("Edit message").await;
    // Don't let copy_input refocus the composer while the inline editor loads.
    desktop.target_after(composer).await;
    desktop.expect_text("ORIGINAL_EDIT_MESSAGE").await;
    desktop.artifact("message-editor");
    assert_eq!(desktop.sessions().await.len(), 2);
    desktop.type_text("EDITED_IN_PLACE_MESSAGE").await;
    assert_eq!(desktop.sessions().await.len(), 2);
    desktop.press("Send correction").await;
    let edited = desktop.request(&mut fixture).await;
    let messages = edited.body["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    assert_eq!(last["role"], "user");
    let content = last["content"].as_str().unwrap();
    assert!(content.contains("EDITED_IN_PLACE_MESSAGE"), "{content}");
    assert!(
        content.contains("<quoted_excerpt label=\"Correction to my earlier message\">\nORIGINAL_EDIT_MESSAGE\n</quoted_excerpt>"),
        "{content}"
    );
    assert!(messages.iter().any(|message| {
        message["role"] == "assistant"
            && message["content"]
                .as_str()
                .is_some_and(|text| text.contains("ORIGINAL_EDIT_REPLY"))
    }));
    edited.finish().await;
    fixture.idle(&desktop.client, &session).await;
    let sessions = desktop.sessions().await;
    assert_eq!(sessions.len(), 2);
    assert!(sessions.iter().any(|item| item["id"] == session.as_str()));
    desktop.artifact("message-correction");
    assert_eq!(fixture.request_count(), 2);
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_asks_a_side_question_beside_a_reply() {
    let mut fixture = Fixture::open().await;
    let (_, appearance, _, _, _) = visual_case();
    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1440),
            nsh_terminal::DevicePixels(820),
        ),
        appearance,
    )
    .await;
    desktop.new_draft().await;
    desktop.type_text("How does the cache layer work?").await;
    desktop.submit().await;
    let mut reply = desktop.request(&mut fixture).await;
    reply
        .delta(
            "The cache layer sits between the API handlers and the database.\n\n\
             Reads go through a **write-through** cache keyed by the request digest. \
             On a miss the handler loads the row, stores it for five minutes, and returns it.\n\n\
             Writes invalidate the key first and then update the row, so a reader never \
             sees a value older than the last committed write. CACHE_LAYER_EXPLAINED",
        )
        .await;
    desktop
        .wait("the reply did not finish", reply.finish())
        .await;
    let listed = desktop.sessions().await.len();

    // The card opens at once; nothing is created until the question is sent.
    let original = desktop.platform.text_input_target();
    // Reply actions have accessible bounds even before hover reveals them.
    let ask = desktop.control("Ask beside").await;
    desktop.hover_at(point(ask.center().x, ask.top() - px(12.)));
    let ask = desktop
        .until("Ask beside did not appear on the reply", || {
            let [ask] = desktop.controls("Ask beside")[..] else {
                return None;
            };
            desktop.draws_in(ask).then_some(ask)
        })
        .await;
    desktop.press_at(ask.center());
    desktop.control("Close side question").await;
    desktop.target_after(original).await;
    desktop.artifact("side-1-ask");
    assert_eq!(desktop.sessions().await.len(), listed);
    desktop.type_text("Why invalidate before the update?").await;
    desktop.artifact("side-2-typed");
    desktop.submit().await;
    let mut side = desktop.request(&mut fixture).await;
    let body = side.body.to_string();
    assert!(
        body.contains("CACHE_LAYER_EXPLAINED"),
        "the side question lacks the conversation it was asked beside: {body}"
    );
    assert!(body.contains("Why invalidate before the update?"), "{body}");
    desktop.artifact("side-3-working");
    side.delta(
        "If the row were updated first, a reader could cache the **old** value just after \
         the write and keep it for five minutes. Invalidating first closes that window: \
         the next read misses and loads the committed row. SIDE_ANSWER",
    )
    .await;
    desktop
        .wait("the side answer did not finish", side.finish())
        .await;
    // Its answer stands: the reactions are offered, and the reply names it.
    desktop.control("Simpler").await;
    desktop
        .control("Side question: Why invalidate before the update?")
        .await;
    desktop.artifact("side-4-answered");
    // A side question is not one of the listed conversations.
    assert_eq!(desktop.sessions().await.len(), listed);

    // A reaction asks on with what it says.
    desktop.press("Simpler").await;
    let mut simpler = desktop.request(&mut fixture).await;
    let body = simpler.body.to_string();
    assert!(body.contains("Explain that more simply."), "{body}");
    desktop.artifact("side-5-follow-up");
    simpler
        .delta("A reader must never keep a stale copy, so the copy is thrown away first.")
        .await;
    desktop
        .wait("the follow-up did not finish", simpler.finish())
        .await;
    desktop.control("Simpler").await;
    desktop.artifact("side-6-follow-up-answered");

    // Bringing it back puts a reference in the main draft, not its text.
    desktop.press("Bring to the main conversation").await;
    desktop
        .wait("the reference did not reach the main draft", async {
            loop {
                let draft = desktop.copy_input().await;
                if draft.starts_with("[@Why invalidate before the update?](maka://session/") {
                    break;
                }
            }
        })
        .await;
    desktop.artifact("side-7-attached");

    // Closed, the card comes back from its reply.
    desktop.press("Got it, close").await;
    desktop
        .until("the card did not close", || {
            desktop
                .controls("Close side question")
                .is_empty()
                .then_some(())
        })
        .await;
    desktop.artifact("side-8-closed");
    desktop
        .press("Side question: Why invalidate before the update?")
        .await;
    desktop.control("Close side question").await;
    desktop.control("Simpler").await;
    desktop.artifact("side-9-reopened");

    // Discarded, it leaves its reply too.
    desktop.press("Discard this side question").await;
    desktop
        .until("the discarded side question stayed on its reply", || {
            (desktop.controls("Close side question").is_empty()
                && desktop
                    .controls("Side question: Why invalidate before the update?")
                    .is_empty())
            .then_some(())
        })
        .await;
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_asks_a_side_question_beside_a_baka_reply() {
    let mut fixture = Fixture::open().await;
    let client = fixture.client().await;
    let baka = mutate(&client, "openBaka", json!({})).await;
    fixture.session = baka["sessionId"].as_str().unwrap().to_owned();
    let backend = json!({
        "kind": "model",
        "connectionId": fixture.selection["connectionId"],
        "modelId": fixture.selection["modelId"],
    });
    mutate(
        &client,
        "send",
        json!({
            "sessionId": fixture.session,
            "backend": backend,
            "message": "Explain how the Baka delegates work.",
        }),
    )
    .await;
    fixture
        .next_request()
        .await
        .tool_call(
            "SendUser",
            json!({
                "messageId": "baka-side-reply",
                "messages": [{
                    "text": "The Baka coordinator delegates file edits and shell commands to workers, then reports back with concise summaries. BAKA_SIDE_CONTEXT"
                }]
            }),
        )
        .await;
    fixture
        .next_request()
        .await
        .tool_call("sleep", json!({}))
        .await;
    fixture.idle(&client, &fixture.session).await;

    let (_, appearance, _, _, _) = visual_case();
    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1440),
            nsh_terminal::DevicePixels(820),
        ),
        appearance,
    )
    .await;
    let listed = desktop.sessions().await.len();

    // Hover the Baka reply to reveal its bottom action bar, then open a side question.
    let original = desktop.platform.text_input_target();
    let ask = desktop.control("Ask beside").await;
    desktop.hover_at(point(ask.center().x, ask.top() - px(12.)));
    let ask = desktop
        .until("Ask beside did not appear on the Baka reply", || {
            let [ask] = desktop.controls("Ask beside")[..] else {
                return None;
            };
            desktop.draws_in(ask).then_some(ask)
        })
        .await;
    desktop.press_at(ask.center());
    desktop.control("Close side question").await;
    desktop.target_after(original).await;
    desktop.artifact("baka-side-1-ask");
    assert_eq!(desktop.sessions().await.len(), listed);

    desktop
        .type_text("How does worker delegation keep context separate?")
        .await;
    desktop.submit().await;
    let mut side = desktop.request(&mut fixture).await;
    let body = side.body.to_string();
    assert!(
        body.contains("BAKA_SIDE_CONTEXT"),
        "Baka side question must inherit the Baka's SendUser history: {body}"
    );
    assert!(
        body.contains("How does worker delegation keep context separate?"),
        "{body}"
    );
    assert!(
        body.contains("do not call SendUser or sleep"),
        "Baka side question must carry direct-reply guidance: {body}"
    );
    let tool_names: Vec<&str> = side.body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| {
            tool.pointer("/function/name")
                .or_else(|| tool.get("name"))
                .and_then(|value| value.as_str())
        })
        .collect();
    assert!(
        !tool_names.contains(&"SendUser") && !tool_names.contains(&"sleep"),
        "Baka side question must not declare SendUser or sleep tools: {tool_names:?}"
    );
    side.delta(
        "Each worker runs in its own isolated session and reports its final outcome back to the Baka. BAKA_SIDE_ANSWER",
    )
    .await;
    desktop
        .wait("the Baka side answer did not finish", side.finish())
        .await;
    desktop.control("Simpler").await;
    desktop
        .control("Side question: How does worker delegation keep context separate?")
        .await;
    desktop.artifact("baka-side-2-answered");
    assert_eq!(desktop.sessions().await.len(), listed);

    // Multi-turn follow-up inside the Baka side question card.
    desktop.press("Simpler").await;
    let mut simpler = desktop.request(&mut fixture).await;
    let simpler_body = simpler.body.to_string();
    assert!(
        simpler_body.contains("Explain that more simply."),
        "{simpler_body}"
    );
    simpler
        .delta("Workers have separate histories so heavy tool output stays out of the Baka chat.")
        .await;
    desktop
        .wait("the Baka side follow-up did not finish", simpler.finish())
        .await;
    desktop.control("Simpler").await;
    desktop.artifact("baka-side-3-followup");

    // Bringing the side question back puts its session reference into MakaBaka's main draft.
    desktop.press("Bring to the main conversation").await;
    desktop
        .wait("the reference did not reach MakaBaka's main draft", async {
            loop {
                let draft = desktop.copy_input().await;
                if draft.starts_with(
                    "[@How does worker delegation keep context separate?](maka://session/",
                ) {
                    break;
                }
            }
        })
        .await;
    desktop.artifact("baka-side-4-brought-back");

    // Closing and reopening via SideNotes under the Baka reply.
    desktop.press("Got it, close").await;
    desktop
        .until("the Baka side card did not close", || {
            desktop
                .controls("Close side question")
                .is_empty()
                .then_some(())
        })
        .await;
    desktop
        .press("Side question: How does worker delegation keep context separate?")
        .await;
    desktop.control("Close side question").await;
    desktop.control("Simpler").await;
    desktop.artifact("baka-side-5-reopened");

    // Wait for the reopened card's layout to settle before clicking Discard.
    let mut previous = None;
    let discard = desktop
        .until("Discard this side question did not settle", || {
            let [current] = desktop.controls("Discard this side question")[..] else {
                previous = None;
                return None;
            };
            let settled = previous == Some(current) && current.top() > px(300.);
            previous = Some(current);
            settled.then_some(current)
        })
        .await;
    desktop.press_at(discard.center());
    desktop
        .until(
            "the discarded Baka side question stayed on the reply",
            || {
                (desktop.controls("Close side question").is_empty()
                    && desktop
                        .controls(
                            "Side question: How does worker delegation keep context separate?",
                        )
                        .is_empty())
                .then_some(())
            },
        )
        .await;
    desktop.close().await;
    fixture.finish().await;
}

enum ForwardDestination {
    Background,
    BackgroundTrajectory,
    Split,
}

async fn select_fixture_model(fixture: &Fixture) {
    let client = fixture.client().await;
    let selected = mutate(
        &client,
        "selectBackend",
        json!({
            "sessionId":fixture.session,
            "backend":{
                "kind":"model",
                "connectionId":fixture.selection["connectionId"],
                "modelId":fixture.selection["modelId"]
            }
        }),
    )
    .await;
    assert_eq!(selected["kind"], "committed", "{selected}");
    client.close().await.unwrap();
}

async fn open_forward_preview(fixture: &mut Fixture, destination: ForwardDestination) -> Desktop {
    let split = matches!(destination, ForwardDestination::Split);
    select_fixture_model(fixture).await;
    let desktop = Desktop::open_at(
        fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1600),
            nsh_terminal::DevicePixels(960),
        ),
        if split {
            nsh_core::platform::Appearance::Dark
        } else {
            nsh_core::platform::Appearance::Light
        },
    )
    .await;
    if matches!(destination, ForwardDestination::BackgroundTrajectory) {
        desktop.type_text("Review the previous run").await;
        desktop.submit().await;
        let mut reply = desktop.request(fixture).await;
        reply.delta("Ready for implementation").await;
        desktop.finish_turn(reply).await;
        desktop.control("Quote message").await;
    }
    desktop.type_text("KEEP_EXISTING_DRAFT").await;
    desktop
        .wait(
            "the destination draft did not persist",
            super::support::wait_draft(&desktop.client, &fixture.session, "KEEP_EXISTING_DRAFT"),
        )
        .await;
    if matches!(destination, ForwardDestination::BackgroundTrajectory) {
        desktop
            .press_until("Trajectory", "Inspect model request fixture-model")
            .await;
    }
    desktop.new_draft().await;
    desktop.type_text("ORIGINAL_REQUIREMENT").await;
    desktop.submit().await;
    let mut reply = desktop.request(fixture).await;
    reply.delta("PROPOSED_SOLUTION").await;
    desktop.finish_turn(reply).await;
    desktop.control("Quote message").await;
    if split {
        desktop
            .right_click("Open conversation NSH real Agent")
            .await;
        desktop.press("Open to the side").await;
        desktop
            .until("expected two open conversations", || {
                (desktop.controls("Focus message composer").len() == 2).then_some(())
            })
            .await;
    }
    desktop.press("Export").await;
    desktop.press("Select messages").await;
    let row = desktop.control("Select message").await;
    assert!(row.size.width > px(300.));
    desktop.press_at(row.center());
    desktop
        .until("clicking a row should select the second message", || {
            (desktop.controls("Deselect message").len() == 2).then_some(())
        })
        .await;
    assert_eq!(
        desktop.controls("Focus message composer").len(),
        usize::from(split)
    );
    if !split {
        desktop.press_at(row.center());
        desktop.control("Select message").await;
        let reply = desktop.control("Deselect message").await;
        desktop.press_at(point(reply.left() + px(60.), reply.top() + px(12.)));
        desktop
            .until("clicking the reply text should clear the selection", || {
                (desktop.controls("Select message").len() == 2).then_some(())
            })
            .await;
        desktop.press_at(row.center());
        desktop.press("Select message").await;
        desktop
            .until("expected two selected messages", || {
                (desktop.controls("Deselect message").len() == 2).then_some(())
            })
            .await;
        desktop.artifact("forward-messages-selection-row");
    }
    desktop.press("Forward to conversation").await;
    desktop.control("Preview 2 messages").await;
    desktop
}

fn forwarded_prompt(request: &ModelRequest) -> &str {
    let content = request.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .unwrap()["content"]
        .as_str()
        .unwrap();
    assert_eq!(content.matches("<forwarded_transcript>").count(), 1);
    assert_eq!(content.matches("<item>").count(), 2);
    assert!(content.contains(r#""role":"user","text":"ORIGINAL_REQUIREMENT""#));
    assert!(content.contains(r#""role":"assistant","text":"PROPOSED_SOLUTION""#));
    assert!(!content.contains("SessionRead"));
    content
}

async fn register_forward_project(fixture: &Fixture) -> Value {
    let client = fixture.client().await;
    let path = fixture.directory.path().join("Reports");
    std::fs::create_dir(&path).unwrap();
    let registered = mutate(
        &client,
        "project",
        json!({"kind":"register","path":path,"expected":null}),
    )
    .await;
    assert_eq!(registered["kind"], "committed", "{registered}");
    client.close().await.unwrap();
    registered["project"].clone()
}

async fn desktop_forwards_to_a_new_conversation_in_an_empty_project() {
    let mut fixture = Fixture::open().await;
    let project = register_forward_project(&fixture).await;
    let desktop = open_forward_preview(&mut fixture, ForwardDestination::Background).await;
    let before = desktop.sessions().await;
    desktop.control("Add to draft · NSH real Agent").await;
    forward_dialog_artifact(&desktop, "forward-messages-create").await;
    desktop.press("New conversation").await;
    desktop.press("Reports").await;
    desktop.control("New conversation in Reports").await;
    forward_dialog_artifact(&desktop, "forward-messages-create-project").await;
    desktop.key("escape", false);
    desktop.control("Forward to conversation").await;
    assert_eq!(desktop.sessions().await.len(), before.len());
    desktop.press("Forward to conversation").await;
    desktop.press("Project").await;
    desktop.press("Reports").await;
    desktop.press("New conversation in Reports").await;
    desktop.control("Expand 2 messages").await;
    desktop.control("Remove quote").await;
    desktop.control("Focus message composer").await;
    desktop.artifact("forward-messages-created-draft");
    let after = desktop.sessions().await;
    assert_eq!(after.len(), before.len() + 1);
    let created = after
        .iter()
        .find(|item| !before.iter().any(|old| old["id"] == item["id"]))
        .unwrap();
    assert_eq!(
        created["workspace"]["projectId"],
        project["reference"]["id"]
    );
    assert_eq!(created["workspace"]["path"], project["path"]);
    let id = created["id"].as_str().unwrap();
    let saved = desktop
        .client
        .load_draft("agent", id, super::support::EDITOR)
        .await
        .unwrap()
        .unwrap();
    assert!(saved.text.is_empty());
    assert_eq!(saved.quotes.len(), 1);
    let card = saved.quotes[0].transcript.as_ref().unwrap();
    assert_eq!(card.items.len(), 2);
    assert_eq!(card.items[0].text, "ORIGINAL_REQUIREMENT");
    assert_eq!(card.items[1].text, "PROPOSED_SOLUTION");
    assert_eq!(
        card.source.session_id,
        before.iter().find(|s| s["id"] != fixture.session).unwrap()["id"]
    );
    assert_eq!(fixture.request_count(), 1);
    desktop.type_text("IMPLEMENT_WITH_TESTS").await;
    desktop
        .wait(
            "new draft did not persist",
            super::support::wait_draft(&desktop.client, id, "IMPLEMENT_WITH_TESTS"),
        )
        .await;
    let desktop = desktop
        .restart(&fixture, nsh_core::platform::Appearance::Dark)
        .await;
    desktop.control("Baka").await;
    let (reports, rows) = desktop
        .until("expected both conversations after restart", || {
            let [reports] = desktop.controls("New conversation in Reports")[..] else {
                return None;
            };
            let rows = desktop.controls("Open conversation New conversation");
            (rows.len() == 2).then_some((reports, rows))
        })
        .await;
    let first = rows
        .into_iter()
        .filter(|row| row.center().y > reports.center().y)
        .min_by(|a, b| a.top().partial_cmp(&b.top()).unwrap())
        .unwrap();
    desktop.press_at(first.center());
    desktop.control("Remove quote").await;
    desktop.control("Expand 2 messages").await;
    desktop.expect_text("IMPLEMENT_WITH_TESTS").await;
    assert_eq!(fixture.request_count(), 1);
    desktop.press("Send message").await;
    let mut request = desktop.request(&mut fixture).await;
    assert!(forwarded_prompt(&request).contains("IMPLEMENT_WITH_TESTS"));
    request.delta("Acknowledged").await;
    desktop.finish_turn(request).await;
    assert_eq!(fixture.request_count(), 2);
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_forwards_to_an_unopened_conversation_by_project() {
    let mut fixture = Fixture::open().await;
    let project = register_forward_project(&fixture).await;
    let client = fixture.client().await;
    let created = mutate(&client, "create", json!({
            "title":"Implementation", "labels":[],
            "workspace":{"kind":"project","projectId":project["reference"]["id"],"path":project["path"]}
        })).await;
    assert_eq!(created["kind"], "created", "{created}");
    let id = created["session"]["id"].as_str().unwrap();
    client
        .save_draft(
            "agent",
            id,
            super::support::EDITOR,
            None,
            serde_json::from_value(json!({
                "text":"KEEP_OTHER_PROJECT_DRAFT", "attachments":[], "settledUploads":[]
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    client.close().await.unwrap();
    let desktop = open_forward_preview(&mut fixture, ForwardDestination::Background).await;
    desktop.control("Add to draft · NSH real Agent").await;
    desktop.control("Add to draft · Implementation").await;
    forward_dialog_artifact(&desktop, "forward-messages-picker").await;
    desktop.control("Project").await;
    let previous = desktop.platform.text_input_target();
    for _ in 0..8 {
        desktop.key("tab", false);
        desktop.pump();
        if desktop
            .platform
            .text_input_target()
            .is_some_and(|target| Some(target) != previous)
        {
            break;
        }
    }
    desktop.target_after(previous).await;
    desktop.replace_text("NSH").await;
    desktop
        .until("search should narrow the conversation list", || {
            (desktop.controls("Add to draft · Implementation").is_empty()
                && desktop.controls("Add to draft · NSH real Agent").len() == 1)
                .then_some(())
        })
        .await;
    desktop.key("a", true);
    desktop.key("backspace", false);
    desktop.control("Add to draft · Implementation").await;
    desktop.press("Project").await;
    forward_dialog_artifact(&desktop, "forward-messages-projects").await;
    desktop.press("Reports").await;
    desktop.control("New conversation in Reports").await;
    desktop
        .until("project filter should narrow the conversation list", || {
            (desktop.controls("Add to draft · NSH real Agent").is_empty()
                && desktop.controls("Add to draft · Implementation").len() == 1)
                .then_some(())
        })
        .await;
    desktop.press("Add to draft · Implementation").await;
    desktop.control("Remove quote").await;
    desktop.control("Expand 2 messages").await;
    desktop.control("Focus message composer").await;
    desktop.expect_text("KEEP_OTHER_PROJECT_DRAFT").await;
    let saved = desktop
        .client
        .load_draft("agent", id, super::support::EDITOR)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.text, "KEEP_OTHER_PROJECT_DRAFT");
    assert_eq!(saved.quotes.len(), 1);
    let card = saved.quotes[0].transcript.as_ref().unwrap();
    assert_eq!(card.items.len(), 2);
    assert_eq!(card.items[0].text, "ORIGINAL_REQUIREMENT");
    assert_eq!(card.items[1].text, "PROPOSED_SOLUTION");
    assert_eq!(fixture.request_count(), 1);
    let other = desktop
        .client
        .load_draft("agent", &fixture.session, super::support::EDITOR)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(other.text, "KEEP_EXISTING_DRAFT");
    assert!(other.quotes.is_empty());
    desktop.artifact("forward-messages-single");
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_forwards_to_a_hot_conversation_while_typing() {
    let mut fixture = Fixture::open().await;
    let desktop =
        open_forward_preview(&mut fixture, ForwardDestination::BackgroundTrajectory).await;
    assert_eq!(fixture.request_count(), 2);
    desktop.press("Add to draft · NSH real Agent").await;
    desktop.control("Focus message composer").await;
    let edited = "KEEP_EXISTING_DRAFT with instructions";
    desktop.type_text(edited).await;
    desktop
        .wait(
            "editing the hot destination did not persist",
            super::support::wait_draft(&desktop.client, &fixture.session, edited),
        )
        .await;
    let saved = desktop
        .client
        .load_draft("agent", &fixture.session, super::support::EDITOR)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.quotes.len(), 1);
    let card = saved.quotes[0].transcript.as_ref().unwrap();
    assert_eq!(card.items.len(), 2);
    assert_eq!(card.items[0].text, "ORIGINAL_REQUIREMENT");
    assert_eq!(card.items[1].text, "PROPOSED_SOLUTION");
    desktop.control("Expand 2 messages").await;
    assert_eq!(fixture.request_count(), 2);
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_retries_forward_after_a_draft_conflict() {
    let mut fixture = Fixture::open().await;
    let desktop = open_forward_preview(&mut fixture, ForwardDestination::Split).await;
    let editor = super::support::EDITOR;
    let draft = desktop
        .client
        .load_draft("agent", &fixture.session, editor)
        .await
        .unwrap()
        .unwrap();
    let newer = desktop
        .client
        .save_draft(
            "agent",
            &fixture.session,
            editor,
            Some(draft.revision),
            serde_json::from_value(json!({
                "text": "NEWER_TEXT", "attachments": [], "settledUploads": [],
                "quotes": [{"text":"EXISTING_QUOTE"}]
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    desktop.press("Add to draft · NSH real Agent").await;
    desktop.control("Close").await;
    desktop.control("Preview 2 messages").await;
    desktop.control("Add to draft · NSH real Agent").await;
    forward_dialog_artifact(&desktop, "forward-messages-conflict").await;
    let saved = desktop
        .client
        .load_draft("agent", &fixture.session, editor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.revision, newer.revision);
    assert_eq!(saved.quotes.len(), 1);
    assert_eq!(saved.quotes[0].text, "EXISTING_QUOTE");
    desktop.press("Add to draft · NSH real Agent").await;
    desktop
        .until("retry did not append the selection", || {
            (desktop.controls("Remove quote").len() == 2
                && desktop.controls("Add to draft · NSH real Agent").is_empty())
            .then_some(())
        })
        .await;
    let saved = desktop
        .client
        .load_draft("agent", &fixture.session, editor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.text, "NEWER_TEXT");
    assert_eq!(saved.quotes.len(), 2);
    assert_eq!(saved.quotes[0].text, "EXISTING_QUOTE");
    let card = saved.quotes[1].transcript.as_ref().unwrap();
    assert_eq!(card.items.len(), 2);
    assert_eq!(card.items[0].text, "ORIGINAL_REQUIREMENT");
    assert_eq!(card.items[1].text, "PROPOSED_SOLUTION");
    assert_eq!(fixture.request_count(), 1);
    desktop.close().await;
    fixture.finish().await;
}

async fn forward_dialog_artifact(desktop: &Desktop, name: &str) {
    if std::env::var_os("MAKA_UI_ARTIFACT_DIR").is_some() {
        desktop
            .wait(
                "forward dialog animation",
                tokio::time::sleep(Duration::from_millis(350)),
            )
            .await;
        desktop.artifact(name);
    }
}

async fn desktop_forwards_selected_messages_to_an_open_draft() {
    let mut fixture = Fixture::open().await;
    let desktop = open_forward_preview(&mut fixture, ForwardDestination::Split).await;
    if std::env::var_os("MAKA_UI_ARTIFACT_DIR").is_some() {
        desktop.control("Add to draft · NSH real Agent").await;
        desktop
            .wait(
                "forward preview animation",
                tokio::time::sleep(Duration::from_millis(350)),
            )
            .await;
        desktop.artifact("forward-messages-preview");
    }
    desktop.press("Preview 2 messages").await;
    desktop
        .until("preview should block the destination picker", || {
            (desktop.controls("Close").len() == 1
                && desktop.controls("Add to draft · NSH real Agent").is_empty())
            .then_some(())
        })
        .await;
    desktop.key("escape", false);
    desktop.control("Preview 2 messages").await;
    let before = desktop
        .client
        .load_draft("agent", &fixture.session, super::support::EDITOR)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(before.text, "KEEP_EXISTING_DRAFT");
    assert!(before.quotes.is_empty());
    desktop.press("Add to draft · NSH real Agent").await;
    desktop
        .until("forwarded quotes did not reach the other draft", || {
            (desktop.controls("Remove quote").len() == 1
                && desktop.controls("Add to draft · NSH real Agent").is_empty())
            .then_some(())
        })
        .await;
    let draft = desktop
        .client
        .load_draft("agent", &fixture.session, super::support::EDITOR)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(draft.text, "KEEP_EXISTING_DRAFT");
    assert_eq!(draft.quotes.len(), 1);
    let card = draft.quotes[0].transcript.as_ref().unwrap();
    assert_eq!(card.items.len(), 2);
    assert_eq!(card.items[0].text, "ORIGINAL_REQUIREMENT");
    assert_eq!(card.items[1].text, "PROPOSED_SOLUTION");
    let source = desktop
        .sessions()
        .await
        .into_iter()
        .find(|s| s["id"] != fixture.session)
        .unwrap();
    assert_eq!(card.source.session_id, source["id"]);
    assert!(!card.source.truncated);
    assert_eq!(fixture.request_count(), 1);
    let chip = desktop.control("Expand 2 messages").await;
    assert!(desktop.controls("Comment").is_empty());
    let remove = desktop.control("Remove quote").await;
    assert!(chip.center().x < remove.center().x);
    assert!((chip.center().y - remove.center().y).abs() < px(6.));
    desktop.artifact("forward-messages-draft");
    let instructions = "KEEP_EXISTING_DRAFT Verify cancellation first.";
    desktop.type_text(instructions).await;
    desktop.press("Expand 2 messages").await;
    desktop.control("Close").await;
    assert!(desktop.controls("Show message source").is_empty());
    forward_dialog_artifact(&desktop, "forward-messages-expanded").await;
    desktop.key("escape", false);
    desktop.control("Expand 2 messages").await;
    desktop.press("Send message").await;
    let mut request = desktop.request(&mut fixture).await;
    let content = forwarded_prompt(&request);
    assert!(content.contains(instructions));
    assert!(!content.contains("<user_comment>"));
    request.delta("Acknowledged").await;
    desktop.finish_turn(request).await;
    desktop.control("Expand 2 messages").await;
    assert!(desktop.controls("Remove quote").is_empty());
    desktop.artifact("forward-messages-history");
    let desktop = desktop
        .restart(&fixture, nsh_core::platform::Appearance::Dark)
        .await;
    desktop
        .press_until("Open conversation NSH real Agent", "Expand 2 messages")
        .await;
    desktop.press("Expand 2 messages").await;
    desktop.control("Close").await;
    let history = desktop
        .client
        .query(
            "agent",
            "history",
            json!({
                "sessionId": fixture.session, "view": "conversation", "position": {"kind":"tail"}
            }),
        )
        .await
        .unwrap();
    let row = history["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["text"] == instructions)
        .unwrap();
    let summary = &row["quotes"][0];
    assert_eq!(summary["forwarded"], json!({"id":card.id, "count":2}));
    assert!(summary.get("transcript").is_none());
    let query = json!({
        "sessionId":fixture.session, "through":history["through"],
        "position":row["position"], "transcriptId":card.id, "offset":0
    });
    let page = desktop
        .client
        .query("agent", "historyTranscript", query.clone())
        .await
        .unwrap();
    let detail: Value = serde_json::from_str(page["text"].as_str().unwrap()).unwrap();
    assert_eq!(detail["transcript"], json!(card));
    assert!(detail["note"].is_null());
    for (pointer, value) in [
        ("/transcriptId", json!(uuid::Uuid::new_v4())),
        ("/position/itemIndex", json!(1)),
        ("/through", json!(0)),
        ("/sessionId", source["id"].clone()),
    ] {
        let mut invalid = query.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        assert!(
            desktop
                .client
                .query("agent", "historyTranscript", invalid)
                .await
                .is_err(),
            "{pointer}"
        );
    }
    forward_dialog_artifact(&desktop, "forward-messages-reopened").await;
    assert!(desktop.controls("Retry").is_empty());
    desktop.press("Close").await;
    desktop.control("Expand 2 messages").await;
    assert_eq!(fixture.request_count(), 2);
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_pages_a_forwarded_original_without_rewriting_the_draft() {
    let mut fixture = Fixture::open().await;
    let client = fixture.client().await;
    let source = fixture.session.clone();
    let backend = json!({"kind":"model","connectionId":fixture.selection["connectionId"],"modelId":fixture.selection["modelId"]});
    mutate(
        &client,
        "send",
        json!({"sessionId":source,"backend":backend,"message":"Review the rollout plan"}),
    )
    .await;
    let mut reply = fixture.next_request().await;
    let preview = "**Roll out** to the `test group` first.\n\n| Phase | Progress |\n| --- | --- |\n| Pilot | Ready |";
    let body = format!(
        "{preview}\n\n{}🌱\nFinal rollout decision",
        "验".repeat(2698)
    );
    assert!(!body.is_char_boundary(8192));
    reply.delta(&body).await;
    reply.finish().await;
    fixture.idle(&client, &source).await;
    let history = client
        .query(
            "agent",
            "history",
            json!({"sessionId":source,"view":"conversation","position":{"kind":"tail"}}),
        )
        .await
        .unwrap();
    let row = history["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["role"] == "assistant" && row["field"] == "body")
        .unwrap();
    let created = mutate(
        &client,
        "create",
        json!({"title":"Review","labels":[],"workspace":{"kind":"session","sessionId":source},"backend":backend}),
    )
    .await;
    fixture.session = created["session"]["id"].as_str().unwrap().to_owned();
    let editor = super::support::EDITOR;
    let draft = client
        .save_draft(
            "agent",
            &fixture.session,
            editor,
            None,
            serde_json::from_value(json!({
                "text":"Please check", "quotes":[{"text":"Rollout plan", "transcript":{
                    "id":uuid::Uuid::new_v4(),
                    "source":{"sessionId":source,"sessionName":"Rollout","capturedAt":1,"truncated":true},
                    "items":[{"role":"assistant","text":preview,"totalBytes":body.len(),
                        "through":history["through"],"position":row["position"]}]
                }}]
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let desktop = Desktop::open(&fixture, &fixture.address).await;
    desktop.press("Expand 1 message").await;
    desktop.press("Show message source").await;
    desktop.control("Next page").await;
    forward_dialog_artifact(&desktop, "forward-messages-first-page").await;
    desktop.press("Next page").await;
    desktop.control("Previous page").await;
    assert!(desktop.controls("Next page").is_empty());
    desktop.artifact("forward-messages-last-page");
    desktop.press("Previous page").await;
    desktop.control("Next page").await;
    assert!(desktop.controls("Previous page").is_empty());
    desktop.press("Go back").await;
    desktop.control("Show message source").await;
    let observed = client
        .query("agent", "observe", json!({"sessionId":source}))
        .await
        .unwrap();
    let removed = mutate(
        &client,
        "changeSession",
        json!({"sessionId":source,"expectedRevision":observed["session"]["revision"],"action":"remove"}),
    )
    .await;
    assert_eq!(removed["kind"], "removed");
    desktop.press("Show message source").await;
    desktop.control("Retry").await;
    forward_dialog_artifact(&desktop, "forward-messages-unavailable").await;
    desktop.press("Close").await;
    desktop.control("Expand 1 message").await;
    let saved = client
        .load_draft("agent", &fixture.session, editor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.revision, draft.revision);
    assert_eq!(saved.quotes, draft.quotes);
    assert_eq!(fixture.request_count(), 1);
    desktop.press("Send message").await;
    let mut reply = desktop.request(&mut fixture).await;
    reply.delta("Understood").await;
    desktop.finish_turn(reply).await;
    desktop.control("Copy message").await;
    desktop.press("Expand 1 message").await;
    desktop
        .until("the history reader did not load the saved preview", || {
            (desktop.controls("Close").len() == 1
                && desktop.controls("Show message source").len() == 1
                && desktop.controls("Expand 1 message").is_empty())
            .then_some(())
        })
        .await;
    desktop.press("Show message source").await;
    desktop.control("Retry").await;
    forward_dialog_artifact(&desktop, "forward-messages-history-unavailable").await;
    desktop.press("Close").await;
    assert_eq!(fixture.request_count(), 2);
    desktop.close().await;
    client.close().await.unwrap();
    fixture.finish().await;
}

async fn desktop_reads_forwarded_steering_from_live_and_forked_history() {
    let mut fixture = Fixture::open().await;
    let client = fixture.client().await;
    mutate(&client, "send", json!({
        "sessionId":fixture.session, "message":"Start the review",
        "backend":{"kind":"model","connectionId":fixture.selection["connectionId"],"modelId":fixture.selection["modelId"]}
    })).await;
    let first = fixture.next_request().await;
    let text = format!("Review 🌱{}Done", "计划\t".repeat(9000));
    let make_card = |body: &str| {
        json!({
            "text":"Same preview", "note":"Check this",
            "transcript":{
                "id":uuid::Uuid::new_v4(),
                "source":{"sessionId":"archived","sessionName":"Plan","capturedAt":1,"truncated":false},
                "items":[{"role":"assistant","text":body,"totalBytes":body.len(),"through":1,
                    "position":{"kind":"live","fact":uuid::Uuid::new_v4(),"sequence":1,"itemIndex":0}
                }]
            }
        })
    };
    let selected = make_card(&text);
    let other = make_card("Review unrelated details");
    mutate(
        &client,
        "send",
        json!({
            "sessionId": fixture.session, "message":"Check the plan", "delivery":"steer",
            "quotes":[other, {"text":"An ordinary quote"}, selected]
        }),
    )
    .await;
    let mut next = fixture.next_request().await;
    drop(first);
    next.delta("Checked").await;
    next.finish().await;
    fixture.idle(&client, &fixture.session).await;
    let observed = client
        .query("agent", "observe", json!({"sessionId":fixture.session}))
        .await
        .unwrap();
    let forked = mutate(
        &client,
        "fork",
        json!({
            "sessionId": fixture.session, "expectedRevision": observed["session"]["revision"],
            "position":{"kind":"end"}, "title":"Review copy", "labels":[]
        }),
    )
    .await;
    let copy = forked["session"]["id"].as_str().unwrap();
    for (session, kind) in [(fixture.session.as_str(), "live"), (copy, "snapshot")] {
        let history = client
            .query(
                "agent",
                "history",
                json!({
                    "sessionId":session, "view":"conversation", "position":{"kind":"tail"}
                }),
            )
            .await
            .unwrap();
        assert!(serde_json::to_vec(&history).unwrap().len() <= 60 * 1024);
        let row = history["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["text"] == "Check the plan")
            .unwrap();
        assert_eq!(row["position"]["kind"], kind);
        assert!(row["quotes"][1].get("forwarded").is_none());
        let id = &row["quotes"][2]["forwarded"]["id"];
        assert_eq!(*id, selected["transcript"]["id"]);
        let mut result = String::new();
        loop {
            let page = client.query("agent","historyTranscript",json!({
                "sessionId":session, "through":history["through"],"position":row["position"],
                "transcriptId":id, "offset":result.len()
            })).await.unwrap();
            assert!(serde_json::to_vec(&page).unwrap().len() <= 60 * 1024);
            assert_eq!(page["offset"], result.len());
            let part = page["text"].as_str().unwrap();
            assert!(!part.is_empty());
            result.push_str(part);
            if page["totalBytes"] == result.len() {
                break;
            }
        }
        assert!(result.len() > 60 * 1024);
        assert_eq!(serde_json::from_str::<Value>(&result).unwrap(), selected);
        let mid_character = result.find('🌱').unwrap() + 1;
        for offset in [mid_character, result.len()] {
            let invalid = json!({
                "sessionId":session, "through":history["through"],"position":row["position"],
                "transcriptId":id, "offset":offset
            });
            assert!(
                client
                    .query("agent", "historyTranscript", invalid)
                    .await
                    .is_err()
            );
        }
    }
    assert_eq!(fixture.request_count(), 2);
    client.close().await.unwrap();
    fixture.finish().await;
}

async fn desktop_quotes_a_message_into_the_current_session() {
    let mut fixture = Fixture::open().await;
    let (_, appearance, _, _, _) = visual_case();
    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1440),
            nsh_terminal::DevicePixels(820),
        ),
        appearance,
    )
    .await;
    desktop.new_draft().await;
    desktop.type_text("PREFIX_WORD SELECTED_SPAN").await;
    desktop.submit().await;
    let indented_reply = "    indented_first_line();\nCACHE_INVALIDATION_RULE";
    let mut reply = desktop.request(&mut fixture).await;
    reply.delta(indented_reply).await;
    desktop.finish_turn(reply).await;
    let listed = desktop.sessions().await.len();

    // Select only the second word of a multi-word user message and right-click on the
    // selection itself: the app context menu must open with Quote selection and quote only
    // that selected word (not fall back to the full message on menu-item mouse-down).
    let copy_user = desktop.control("Copy user message").await;
    let selected_word = point(copy_user.right() + px(24.), copy_user.top() - px(22.));
    for click_count in [1, 2] {
        for input in [
            PlatformInput::MouseMove(native!(MouseMoveEvent {
                position: selected_word,
                pressed_button: None,
                modifiers: Modifiers::default(),
            })),
            PlatformInput::MouseDown(native!(MouseDownEvent {
                button: MouseButton::Left,
                position: selected_word,
                modifiers: Modifiers::default(),
                click_count: click_count,
            })),
            PlatformInput::MouseUp(native!(MouseUpEvent {
                button: MouseButton::Left,
                position: selected_word,
                modifiers: Modifiers::default(),
                click_count: click_count,
            })),
        ] {
            desktop.platform.dispatch_input(input).unwrap();
            desktop.pump();
        }
    }
    desktop.control("Quote selection").await;
    desktop.click_at(selected_word, MouseButton::Right);
    let menu_quote = desktop
        .until(
            "right-clicking selected user text did not open Quote selection in the menu",
            || {
                let controls = desktop.controls("Quote selection");
                // One button under the message + one MenuItem inside the opened context menu.
                (controls.len() >= 2).then(|| controls[controls.len() - 1])
            },
        )
        .await;
    desktop.press_at(menu_quote.center());
    desktop.control("Remove quote").await;

    // Quote the full assistant reply (which has leading indentation) into the same draft,
    // then also quote the full user message and remove that third quote to verify removal.
    desktop.press("Quote message").await;
    desktop
        .until("the second quote did not appear in the draft", || {
            (desktop.controls("Remove quote").len() == 2).then_some(())
        })
        .await;
    desktop.press("Quote user message").await;
    desktop
        .until("the third quote did not appear in the draft", || {
            (desktop.controls("Remove quote").len() == 3).then_some(())
        })
        .await;
    // Quoting into the current session stays here without creating a side question.
    assert_eq!(desktop.sessions().await.len(), listed);

    // Removing the third quote leaves the right-clicked user selection and indented reply.
    let third_remove = desktop.controls("Remove quote")[2];
    desktop.press_at(third_remove.center());
    desktop
        .until("removing the third quote did not leave two quotes", || {
            (desktop.controls("Remove quote").len() == 2).then_some(())
        })
        .await;
    desktop.artifact("quote-current-session-draft");

    // Send and verify decoded message content holds ONLY the right-clicked word and the
    // indented reply verbatim, without the unselected prefix or the removed full quote.
    desktop.type_text("Can you give a concrete example?").await;
    desktop.submit().await;
    let mut follow_up = desktop.request(&mut fixture).await;
    let last_user = follow_up.body["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(last_user["role"], "user");
    let content = last_user["content"]
        .as_str()
        .expect("last user message content should be a decoded string");
    let expected_reply_excerpt = format!("<quoted_excerpt>\n{indented_reply}\n</quoted_excerpt>");
    assert!(
        content.contains("<quoted_excerpt>\nSELECTED_SPAN\n</quoted_excerpt>"),
        "right-clicking Quote selection must quote only the selected word: {content:?}"
    );
    assert!(
        content.contains(&expected_reply_excerpt)
            && content.contains("Can you give a concrete example?"),
        "expected exact indented quoted excerpt and follow-up in last user message: {content:?}"
    );
    assert!(
        !content.contains("PREFIX_WORD"),
        "unselected prefix and removed full-message quote must not appear: {content:?}"
    );
    desktop
        .until("quotes did not clear after sending", || {
            desktop.controls("Remove quote").is_empty().then_some(())
        })
        .await;
    follow_up
        .delta("<details><summary>Concrete example</summary>Here is a concrete example.</details>")
        .await;
    desktop.finish_turn(follow_up).await;

    // A single-line user message with a session-reference token renders via read-only
    // RichInput. Selecting one word inside it and clicking Quote selection must quote only
    // that selected word rather than falling back to the full message.
    let token_msg = "[@Ref](maka://session/s_ref_1) TARGET_TOKEN_WORD";
    desktop.type_text(token_msg).await;
    desktop.press("Send message").await;
    let mut token_reply = desktop.request(&mut fixture).await;
    token_reply
        .delta("<details><summary>Token checked</summary>Checked.</details>")
        .await;
    desktop.finish_turn(token_reply).await;
    let token_action = |label: &str| {
        let [previous] = desktop.controls("▸ Concrete example")[..] else {
            return None;
        };
        let [last] = desktop.controls("▸ Token checked")[..] else {
            return None;
        };
        desktop
            .controls(label)
            .into_iter()
            .find(|bounds| bounds.top() >= previous.bottom() && bounds.bottom() <= last.top())
    };
    desktop
        .until("the token user message action row did not appear", || {
            token_action("Copy user message")
        })
        .await;
    // Re-sample the action row each time because adding a draft quote shifts the transcript.
    let select_token_word = || {
        let copy = token_action("Copy user message").expect("token message copy action");
        let token_word = point(copy.right() + px(24.), copy.top() - px(22.));
        for click_count in [1, 2] {
            for input in [
                PlatformInput::MouseMove(native!(MouseMoveEvent {
                    position: token_word,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                })),
                PlatformInput::MouseDown(native!(MouseDownEvent {
                    button: MouseButton::Left,
                    position: token_word,
                    modifiers: Modifiers::default(),
                    click_count: click_count,
                })),
                PlatformInput::MouseUp(native!(MouseUpEvent {
                    button: MouseButton::Left,
                    position: token_word,
                    modifiers: Modifiers::default(),
                    click_count: click_count,
                })),
            ] {
                desktop.platform.dispatch_input(input).unwrap();
                desktop.pump();
            }
        }
    };
    // First select TARGET_TOKEN_WORD and then blur the read-only RichInput by focusing
    // the composer: the stale selection must clear so quoting captures the full token line.
    select_token_word();
    desktop.control("Quote selection").await;
    desktop.press("Focus message composer").await;
    desktop
        .until(
            "blurring the token message did not clear Quote selection",
            || desktop.controls("Quote selection").is_empty().then_some(()),
        )
        .await;
    let quote_token_full = token_action("Quote user message").expect("token message quote action");
    desktop.press_at(quote_token_full.center());
    desktop.control("Remove quote").await;

    // Now select TARGET_TOKEN_WORD again and immediately click Quote selection: this second
    // quote must contain only the selected word rather than falling back to the full line.
    select_token_word();
    desktop.press("Quote selection").await;
    desktop
        .until(
            "the token selection quote did not appear in the draft",
            || (desktop.controls("Remove quote").len() == 2).then_some(()),
        )
        .await;
    desktop.type_text("Focus on this word.").await;
    desktop.submit().await;
    let mut token_quote_req = desktop.request(&mut fixture).await;
    let last_token_user = token_quote_req.body["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(last_token_user["role"], "user");
    let token_content = last_token_user["content"]
        .as_str()
        .expect("token follow-up content should be a decoded string");
    let expected_full_token = format!("<quoted_excerpt>\n{token_msg}\n</quoted_excerpt>");
    assert!(
        token_content.contains(&expected_full_token),
        "after blurring the token message, quoting must capture the full line: {token_content:?}"
    );
    assert!(
        token_content.contains("<quoted_excerpt>\nTARGET_TOKEN_WORD\n</quoted_excerpt>"),
        "expected only the selected word from the token message in quoted_excerpt: {token_content:?}"
    );
    token_quote_req.delta("Focused.").await;
    desktop
        .wait("the final reply did not finish", token_quote_req.finish())
        .await;

    assert_eq!(desktop.sessions().await.len(), listed);
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_steering_freezes_each_message_and_queue_is_one_shot() {
    let mut fixture = Fixture::open().await;
    let gate = ReplyGate::send(fixture.directory.path(), fixture.address.clone());
    let (theme, appearance, width_name, width, height) = visual_case();
    let desktop = Desktop::open_at(
        &fixture,
        &gate.address,
        size(
            nsh_terminal::DevicePixels(width),
            nsh_terminal::DevicePixels(height),
        ),
        appearance,
    )
    .await;
    desktop.new_draft().await;
    desktop
        .type_text("Review the current implementation.")
        .await;
    desktop.submit().await;
    let original = desktop
        .wait(
            "initial submission did not reach the provider",
            fixture.next_request(),
        )
        .await;
    let session = desktop
        .sessions()
        .await
        .into_iter()
        .find(|row| row["id"] != fixture.session)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    desktop.control("Stop response").await;

    desktop.type_text("Focus on steering in both modes.").await;
    gate.arm();
    desktop.press("Send message").await;
    desktop.held(&gate).await;
    desktop.wait_editor_cleared().await;
    desktop.type_text("Keep the sidebar compact.").await;
    desktop
        .wait(
            "next draft was not saved independently",
            super::support::wait_draft(&desktop.client, &session, "Keep the sidebar compact."),
        )
        .await;
    desktop.press("Messages").await;
    desktop.press("Focus message composer").await;
    desktop.key("right", false);
    desktop.artifact(&format!("steering-{theme}-{width_name}-sending"));
    gate.release();
    let second = desktop
        .wait(
            "frozen steering did not reach the provider after releasing the send reply",
            fixture.next_request(),
        )
        .await;
    let sent = second.body["messages"].to_string();
    assert!(
        sent.contains("Review the current implementation.")
            && sent.contains("Focus on steering in both modes."),
        "{sent}"
    );
    assert!(
        !sent.contains("Keep the sidebar compact."),
        "new typing must not join the frozen correction"
    );
    desktop.expect_text("Keep the sidebar compact.").await;
    drop(original);

    let queued_followup = "Summarize the changes afterwards for [@REA review](maka://session/ma_8b708bb06d73d5d83a9265c0464928803a7478a2a9083b6c3647cfc8c7c0f102_8fface6128fd12c727e1b3ab8e96acf2) across every remaining edge case in detail.";
    desktop.type_text(queued_followup).await;
    desktop.right_click("Send message").await;
    desktop.control("Add to queue").await;
    desktop.artifact(&format!("steering-{theme}-{width_name}-queue-menu"));
    desktop.key("escape", false);
    desktop
        .until("Escape did not dismiss the send menu", || {
            desktop.controls("Add to queue").is_empty().then_some(())
        })
        .await;
    let observed = desktop
        .wait(
            "the active turn could not be observed after dismissing the menu",
            desktop
                .client
                .query("agent", "observe", json!({"sessionId":session})),
        )
        .await
        .unwrap();
    assert_ne!(
        observed["session"]["activity"], "idle",
        "dismissing the send menu must not stop the active turn"
    );
    desktop.right_click("Send message").await;
    desktop.press("Add to queue").await;
    desktop
        .wait("explicit queue message was not accepted", async {
            loop {
                let queue = desktop
                    .client
                    .query("agent", "queue", json!({"sessionId":session}))
                    .await
                    .unwrap();
                if queue["entries"].as_array().unwrap().iter().any(|row| {
                    row["preview"].as_str().is_some_and(|preview| {
                        preview.starts_with("Summarize the changes afterwards")
                    }) && row["kind"] == "followup"
                }) {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
    assert!(
        desktop.controls("Add to queue").is_empty(),
        "the one-shot menu closes after use"
    );

    let target = desktop.platform.text_input_target().unwrap();
    assert!(
        desktop
            .platform
            .apply_composition(&target, "", "方向", Some(2..2), true)
            .unwrap()
    );
    desktop
        .until("IME input still offered Stop as the primary action", || {
            desktop.controls("Stop response").is_empty().then_some(())
        })
        .await;
    desktop.key("enter", false);
    desktop.key("escape", false);
    desktop
        .wait("IME keys interrupted the active run", async {
            let status = desktop
                .client
                .query("agent", "observe", json!({"sessionId":session}))
                .await
                .unwrap();
            assert_ne!(status["session"]["activity"], "idle");
        })
        .await;
    assert_eq!(
        fixture.request_count(),
        2,
        "IME confirmation must not send a message"
    );
    assert!(
        desktop
            .platform
            .apply_composition(&target, "方向", "", None, false)
            .unwrap()
    );
    desktop.type_text("Check keyboard focus too.").await;
    desktop.submit().await;
    let third = desktop
        .wait(
            "steering after queue and IME did not reach the provider",
            fixture.next_request(),
        )
        .await;
    let sent = third.body["messages"].to_string();
    assert!(
        sent.contains("Check keyboard focus too."),
        "Enter after Queue returns to steering: {sent}"
    );
    assert!(
        !sent.contains("Summarize the changes afterwards."),
        "explicit followup waits until the turn ends"
    );
    drop(second);
    desktop
        .type_text("Preserve this draft after stopping.")
        .await;
    desktop.control("Send message").await;
    assert!(
        desktop.controls("Stop response").is_empty(),
        "a populated draft makes Send the primary action"
    );
    if desktop.controls("Edit queued message 1").is_empty() {
        desktop.press("Messages").await;
    }
    desktop.control("Edit queued message 1").await;
    desktop.press("Focus message composer").await;
    desktop.key("right", false);
    desktop.artifact(&format!("steering-{theme}-{width_name}-active"));
    desktop.press("Model for queued and future messages").await;
    desktop.control("Manage models").await;
    desktop.artifact(&format!("steering-{theme}-{width_name}-model-scope"));
    desktop
        .retry(
            "the model menu did not close",
            || desktop.controls("Manage models").is_empty(),
            || desktop.key("escape", false),
        )
        .await;
    desktop
        .retry(
            "the Messages panel did not close",
            || desktop.controls("Edit queued message 1").is_empty(),
            || {
                if let [messages] = desktop.controls("Messages").as_slice() {
                    desktop.press_at(messages.center());
                }
            },
        )
        .await;
    desktop.right_click("Send message").await;
    desktop.press("Stop response").await;
    desktop
        .wait(
            "Stop did not end the active turn",
            fixture.idle(&desktop.client, &session),
        )
        .await;
    drop(third);
    desktop.press("Focus message composer").await;
    desktop
        .expect_text("Preserve this draft after stopping.")
        .await;
    assert!(
        desktop.controls("Retry message").is_empty(),
        "a failed message does not force the details panel open"
    );
    desktop.control("Dismiss messages").await;
    desktop.press("Messages").await;
    let messages_strip = desktop.control("Messages").await;
    let retry = desktop.control("Retry message").await;
    let edit_in_composer = desktop.control("Edit message in composer").await;
    let dismiss_status = desktop.control("Dismiss message status").await;
    assert!(
        retry.bottom() <= messages_strip.top()
            && edit_in_composer.bottom() <= messages_strip.top()
            && dismiss_status.bottom() <= messages_strip.top(),
        "wrapped stopped message clipped its actions: strip={messages_strip:?}, retry={retry:?}, edit={edit_in_composer:?}, dismiss={dismiss_status:?}"
    );
    desktop.press("Focus message composer").await;
    desktop.key("right", false);
    desktop.artifact(&format!("steering-{theme}-{width_name}-stopped"));
    desktop.press("Edit message in composer").await;
    desktop
        .until(
            "restoring stopped message to composer did not clear Messages",
            || desktop.controls("Messages").is_empty().then_some(()),
        )
        .await;
    desktop
        .expect_text(&format!(
            "Preserve this draft after stopping.\n\n{queued_followup}"
        ))
        .await;
    assert_eq!(fixture.request_count(), 3);
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_file_gestures_preserve_drafts_and_stage_an_image() {
    let fixture = images_fixture().await;
    let desktop = Desktop::open(&fixture, &fixture.address).await;
    // Observe the wrapped path before copying: Select All would cancel an
    // insertion whose file intake is still pending.
    let directory = fixture
        .directory
        .path()
        .join(format!("{}未命名文件夹 2", "x".repeat(220)));
    std::fs::create_dir(&directory).unwrap();
    for (pending, blur) in [(false, false), (false, true), (true, true)] {
        let pending_height = if pending {
            desktop.new_draft().await;
            desktop.type_text("查看 ").await;
            desktop.key("right", false);
            let before = desktop
                .composer_height("the pending composer did not lay out", |_| true)
                .await;
            desktop.paste(&format!("'{}'", directory.display())).await;
            let height = desktop
                .composer_height("the pasted directory did not wrap", |height| {
                    height > before
                })
                .await;
            desktop
                .expect_text(&format!("查看 {}", directory.display()))
                .await;
            Some(height)
        } else {
            None
        };
        let original = "前😀待替换 后";
        desktop.type_text(original).await;
        desktop.key("home", false);
        for _ in 0..2 {
            desktop.key("right", false);
        }
        for _ in 0..3 {
            desktop.key_with("right", native!(Modifiers { shift: true }));
        }
        let _ = desktop.platform.take_clipboard_write();
        let mut acted = None::<std::time::Instant>;
        desktop
            .until("the replacement range was not selected", || {
                if desktop
                    .platform
                    .take_clipboard_write()
                    .is_some_and(|text| text == "待替换")
                {
                    return Some(());
                }
                if acted.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
                    desktop.key("c", true);
                    acted = Some(std::time::Instant::now());
                }
                None
            })
            .await;
        let before = desktop
            .composer_height("the short draft did not lay out", |height| {
                pending_height.is_none_or(|pending| height < pending)
            })
            .await;
        let line = desktop.platform.input_caret_bounds().unwrap().size.height;
        if blur {
            desktop.tab_out_of_composer().await;
        }
        let composer = desktop.control("Focus message composer").await;
        let position = if blur {
            point(
                composer.center().x,
                (composer.top() - px(120.)).max(px(64.)),
            )
        } else {
            composer.center()
        };
        desktop.platform.set_active(false).unwrap();
        desktop
            .until("the source file-manager window was not simulated", || {
                (!desktop.platform.is_active()).then_some(())
            })
            .await;
        desktop.drop_paths(vec![directory.clone()], position);
        let expanded = desktop
            .composer_height(&format!("the dropped directory did not wrap; pending={pending}, blur={blur}, before={before:?}"), |height| {
                height >= before + line
            })
            .await;
        let expected = format!("前😀{} 后", directory.display());
        desktop.expect_text(&expected).await;
        assert_eq!(desktop.sessions().await.len(), 1);
        desktop.key("z", true);
        desktop.expect_text(original).await;
        desktop
            .composer_height("the restored draft did not shrink", |height| {
                height < expanded
            })
            .await;
    }
    assert_eq!(fixture.request_count(), 0);
    let bytes = STANDARD.decode(PNG).unwrap();
    let name = "image.png";
    desktop.paste_image(&bytes).await;
    let remove = desktop.control(&format!("Remove attachment {name}")).await;
    // Below the remove button, inside the thumbnail it sits 36 points into.
    let sample = Bounds::new(
        point(remove.left() - px(20.), remove.top() + px(44.)),
        size(px(1.), px(1.)),
    );
    let surface = [0x20, 0x21, 0x23];
    desktop
        .until("the staged image did not paint", || {
            desktop.pump();
            let pixel = desktop.pixels(sample)?;
            (pixel[..3] != surface).then_some(())
        })
        .await;
    desktop.artifact("staged-image");
    desktop.press(&format!("Open attachment {name}")).await;
    desktop.control("Close full screen image").await;
    desktop.key("escape", false);
    desktop
        .until("the staged image viewer did not close", || {
            desktop
                .controls("Close full screen image")
                .is_empty()
                .then_some(())
        })
        .await;
    desktop.close().await;
    fixture.finish().await;
}

fn visual_case() -> (
    &'static str,
    nsh_core::platform::Appearance,
    &'static str,
    i32,
    i32,
) {
    let case = std::env::var("MAKA_UI_VISUAL_CASE").unwrap_or_else(|_| "dark-wide".into());
    match case.as_str() {
        "light-narrow" => (
            "light",
            nsh_core::platform::Appearance::Light,
            "narrow",
            720,
            720,
        ),
        "light-wide" => (
            "light",
            nsh_core::platform::Appearance::Light,
            "wide",
            1280,
            800,
        ),
        "dark-narrow" => (
            "dark",
            nsh_core::platform::Appearance::Dark,
            "narrow",
            720,
            720,
        ),
        "dark-wide" => (
            "dark",
            nsh_core::platform::Appearance::Dark,
            "wide",
            1280,
            800,
        ),
        _ => panic!("unsupported visual case: {case}"),
    }
}

async fn desktop_composer_large_paste_keeps_controls_on_screen() {
    let fixture = Fixture::open().await;
    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1280),
            nsh_terminal::DevicePixels(800),
        ),
        nsh_core::platform::Appearance::Dark,
    )
    .await;
    let before = desktop.control("Focus message composer").await;
    let mut draft = (0..200)
        .map(|i| format!("Traceback line {i}: a long pasted diagnostic with paths and details\n"))
        .collect::<String>();
    draft.push_str("请检查 /skill:review 这个问题");
    // TerminalPlatform::paste injects IME text, which strips control characters.
    // Native clipboard paste keeps the diagnostic's line breaks.
    desktop.platform.set_clipboard_text(&draft);
    let keystroke = native!(Keystroke {
        key: "v".into(),
        key_char: None,
        modifiers: native!(Modifiers {
            control: true,
            shift: true
        })
    });
    desktop
        .platform
        .dispatch_input(PlatformInput::KeyDown(native!(
            nsh_terminal::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false
            }
        )))
        .unwrap();
    desktop
        .platform
        .dispatch_input(PlatformInput::KeyUp(native!(nsh_terminal::KeyUpEvent {
            keystroke: keystroke
        })))
        .unwrap();
    let card = desktop
        .until("the pasted draft did not size its composer", || {
            let card = desktop
                .controls("Focus message composer")
                .into_iter()
                .next()?;
            (card.size.height > before.size.height).then_some(card)
        })
        .await;
    desktop.artifact("composer-large-paste");
    let window_height = desktop
        .frame
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .size()
        .height
        .0 as f32;
    assert!(
        card.top() >= px(0.) && card.bottom() <= px(window_height),
        "large paste escaped the composer viewport: {card:?}"
    );
    desktop.expect_text(&draft).await;
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_system_permission_guidance_uses_native_actions_without_paths() {
    let fixture = Fixture::open().await;
    let entry = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../terminal-shell/tests/real_host/permission_preview.tsx");
    let output = fixture.directory.path().join("permission-preview");
    let source = tokio::task::spawn_blocking(move || {
        let compiled = maka_ui_build::compile(
            &entry,
            &output,
            Some(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .ancestors()
                    .nth(3)
                    .unwrap(),
            ),
        )
        .unwrap();
        std::fs::read_to_string(compiled.module).unwrap()
    })
    .await
    .unwrap();
    let desktop = Desktop::open_config(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1120),
            nsh_terminal::DevicePixels(800),
        ),
        nsh_core::platform::Appearance::Dark,
        Some((source, "en", "Local Host")),
    )
    .await;
    desktop.control("Ready local").await;
    desktop.press("Enable Accessibility…").await;
    desktop.control("Permission request failed").await;
    desktop.control("Enable Accessibility…").await;
    assert!(desktop.controls("Open Accessibility settings…").is_empty());
    desktop.artifact("system-permission-retry");
    desktop.press("Enable Accessibility…").await;
    desktop.control("Requested accessibility").await;
    desktop.press("Permission still not enabled?").await;
    desktop.press("Show in Finder").await;
    desktop.control("Requested reveal_application").await;
    desktop.artifact("system-permission-native-guidance");
    desktop.press("Permission still not enabled?").await;
    desktop.press("Open Accessibility settings…").await;
    desktop.control("Requested accessibility").await;
    desktop.press("Cancel setup").await;
    desktop
        .control("Request cancelled without granting access")
        .await;
    assert!(desktop.controls("Cancel setup").is_empty());

    desktop.press("Remote Host").await;
    desktop.control("Ready remote").await;
    desktop.press("Enable Accessibility…").await;
    desktop.control("Prompted accessibility").await;
    desktop.press("Permission still not enabled?").await;
    assert!(desktop.controls("Show in Finder").is_empty());
    assert!(desktop.controls("Open Accessibility settings…").is_empty());
    desktop.control("Cancel setup").await;

    desktop.press("Older request").await;
    desktop.control("Ready old").await;
    assert!(desktop.controls("Enable Accessibility…").is_empty());
    assert!(desktop.controls("Open Accessibility settings…").is_empty());
    assert!(desktop.controls("Show in Finder").is_empty());
    desktop.press("Cancel setup").await;
    desktop
        .control("Request cancelled without granting access")
        .await;
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_workspace_stage_inspector_worktrees_and_fullscreen_review() {
    let mut fixture = Fixture::open_with_configuration(
        Options::default(),
        |config, directory| {
            config["agent"]["permissions"]["access"] = json!("workspace_write");
            config["agent"]["toolDiscovery"] = json!(false);
            let linked_wt = directory.join("feature-worktree");
            let wt_parent = directory.join("worktrees");
            std::fs::create_dir_all(&wt_parent).unwrap();
            config["agent"]["skillLibrary"] = Value::Null;
        let workspace = directory.join("workspace");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::fs::write(
            workspace.join("Cargo.lock"),
            "# Automatically generated by Cargo.\nversion = 4\n\n[[package]]\nname = \"maka-engine\"\nversion = \"0.2.0\"\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("src/engine.rs"),
            "pub struct ReviewEngine {\n    pub max_files: usize,\n    pub collapse_locks: bool,\n}\n\nimpl ReviewEngine {\n    pub fn new() -> Self {\n        Self {\n            max_files: 30,\n            collapse_locks: false,\n        }\n    }\n}\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("src/stage.rs"),
            "pub fn default_stage_width() -> u32 {\n    416\n}\n",
        )
        .unwrap();
        let run_git = |cwd: &Path, args: &[&str]| {
            let result = std::process::Command::new("git")
                .arg("-C")
                .arg(cwd)
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&result.stderr)
            );
        };
        run_git(&workspace, &["init", "-b", "main", "--quiet"]);
        run_git(
            &workspace,
            &["remote", "add", "origin", "https://github.com/apache/maka.git"],
        );
        run_git(&workspace, &["add", "."]);
        run_git(
            &workspace,
            &[
                "-c",
                "user.name=M4n5ter",
                "-c",
                "user.email=m4n5terrr@gmail.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--quiet",
                "-m",
                "feat(review): initial review engine",
            ],
        );
        run_git(
            &workspace,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                "feat/linked-stage",
                linked_wt.to_str().unwrap(),
            ],
        );
        for (name, branch) in [
            ("agy-maka-host", "codex/agy-maka-host"),
            ("dependency-audit", "codex/dependency-audit-baseline"),
            ("external-agent-automations", "codex/external-agent-automations"),
            ("external-agent-interruption", "codex/external-agent-interruption"),
            ("goal-recovery-followup", "codex/goal-recovery-followup"),
            ("history-entry", "codex/history-entry"),
            ("history-navigation", "codex/history-navigation"),
            ("history-prompt-anchors", "codex/history-prompt-anchors"),
            ("json-render", "feat/json-render"),
            ("kimi-parallel-tool-results", "codex/kimi-parallel-tool-results"),
            ("maka-activity-edge-fade", "codex/maka-activity-edge-fade"),
            ("maka-automatic-run-recovery", "codex/maka-automatic-run-recovery"),
            ("maka-background-compaction", "codex/maka-background-compaction"),
        ] {
            let path = wt_parent.join(name);
            run_git(
                &workspace,
                &[
                    "worktree",
                    "add",
                    "--quiet",
                    "-b",
                    branch,
                    path.to_str().unwrap(),
                ],
            );
        }
        std::fs::write(
            wt_parent.join("external-agent-automations/src/stage.rs"),
            "pub fn default_stage_width() -> u32 {
    560
}
// Long branch worktree change
",
        )
        .unwrap();
        // Dirty changes in main workspace (Cargo.lock + src/engine.rs + src/stage.rs)
        std::fs::write(
            workspace.join("Cargo.lock"),
            "# Automatically generated by Cargo.\nversion = 4\n\n[[package]]\nname = \"maka-engine\"\nversion = \"0.3.0\"\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("src/engine.rs"),
            "pub struct ReviewEngine {\n    pub max_files: usize,\n    pub collapse_locks: bool,\n    pub preserve_scroll: bool,\n}\n\nimpl ReviewEngine {\n    pub fn new() -> Self {\n        Self {\n            max_files: 30,\n            collapse_locks: true,\n            preserve_scroll: true,\n        }\n    }\n}\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("src/stage.rs"),
            "pub fn default_stage_width() -> u32 {\n    496\n}\n\npub fn supports_fullscreen() -> bool {\n    true\n}\n",
        )
        .unwrap();
        // Distinct dirty change in linked worktree
        std::fs::write(
            linked_wt.join("src/stage.rs"),
            "pub fn default_stage_width() -> u32 {\n    640\n}\n// Linked worktree experiment\n",
        )
        .unwrap();
    })
    .await;

    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1440),
            nsh_terminal::DevicePixels(840),
        ),
        nsh_core::platform::Appearance::Dark,
    )
    .await;

    desktop.new_draft().await;
    desktop
        .choose_folder(&fixture.directory.path().join("workspace"))
        .await;
    desktop
        .type_text("Review the multi-file engine refactor and fullscreen stage UX")
        .await;
    desktop.submit().await;
    let mut reply = desktop.request(&mut fixture).await;
    reply
        .delta("已经核对过 `src/engine.rs` 和 `src/stage.rs` 的改动：\n\n- `Cargo.lock` 默认自动折叠，不会挡住正文代码浏览。\n- 右侧 Stage 支持可搜索、带滚动条的 Git worktree 选择器与严格受限高度的详情面板。")
        .await;
    desktop.finish_turn(reply).await;

    let ws_btn = desktop.control("Browse workspace files").await;
    let add_btn = desktop.control("Add to message").await;
    assert!(
        ws_btn.center().y < add_btn.top(),
        "Browse workspace files must sit in Conversation header above Composer: ws={ws_btn:?}, add={add_btn:?}"
    );
    let composer_before = desktop.control("Focus message composer").await;
    assert!(
        composer_before.bottom() <= px(840.0),
        "Composer started off screen: {composer_before:?}"
    );

    let sessions = desktop.sessions().await;
    let active_sid = sessions
        .iter()
        .find(|s| s["id"] != fixture.session && s["parentSessionId"].is_null())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rev = desktop
        .client
        .query("agent", "gitRevisions", json!({"sessionId": active_sid}))
        .await;
    assert!(
        rev.as_ref()
            .ok()
            .and_then(|v| v["worktrees"].as_array())
            .is_some_and(|w| w.len() >= 15),
        "expected >=15 worktrees in gitRevisions, got: {rev:?}"
    );

    // Verify Conversation header layout
    let inspector_toggle = desktop.control("Toggle session details").await;
    let chat_tab = desktop.control("Chat").await;
    let trajectory_tab = desktop.control("Trajectory").await;
    let stage_toggle = desktop.control("Toggle workspace pane").await;
    assert!(
        ws_btn.right() <= inspector_toggle.left() + px(1.0)
            && inspector_toggle.right() <= chat_tab.left() + px(1.0)
            && stage_toggle.left() >= trajectory_tab.right() - px(1.0),
        "Header controls out of order: ws={ws_btn:?}, inspector={inspector_toggle:?}, chat={chat_tab:?}, trajectory={trajectory_tab:?}, stage={stage_toggle:?}"
    );
    assert!(
        (ws_btn.center().y - chat_tab.center().y).abs() <= px(2.0)
            && (inspector_toggle.center().y - chat_tab.center().y).abs() <= px(2.0)
            && (stage_toggle.center().y - chat_tab.center().y).abs() <= px(2.0),
        "Header controls misaligned vertically: ws={ws_btn:?}, inspector={inspector_toggle:?}, chat={chat_tab:?}, stage={stage_toggle:?}"
    );

    // Opening the inspector must not move the composer or push it off screen.
    desktop.press("Toggle session details").await;
    let inspector_wt = desktop.control("Switch worktree").await;
    let inspector_changes = desktop.control("Review workspace changes").await;
    assert!(
        inspector_wt.size.height >= px(40.0)
            && inspector_wt.size.height <= px(64.0)
            && inspector_changes.size.height >= px(24.0),
        "SessionInspector controls unexpected size: wt={inspector_wt:?}, changes={inspector_changes:?}"
    );
    let composer_with_expanded_inspector = desktop.control("Focus message composer").await;
    assert!(
        (composer_with_expanded_inspector.top() - composer_before.top()).abs() <= px(2.0)
            && composer_with_expanded_inspector.bottom() <= px(840.0),
        "SessionInspector pushed Composer down! before={composer_before:?}, after={composer_with_expanded_inspector:?}"
    );
    desktop.artifact("ux-01-inspector-bounded-height");

    // Open searchable, scrollable WorktreePicker from SessionInspector:
    // verify search box + bounded popup height, then filter and select long-branch worktree
    desktop.press("Switch worktree").await;
    let wt_filter = desktop.control("Filter worktrees…").await;
    assert!(
        wt_filter.bottom() <= px(800.0),
        "Worktree filter out of bounds: {wt_filter:?}"
    );
    // Visible items inside the scrollable popover must stay strictly above window bottom (840pt)
    for visible_wt in desktop.controls("external-agent-automations") {
        assert!(
            visible_wt.bottom() <= px(820.0),
            "Worktree popover overflowed window bottom: {visible_wt:?}"
        );
    }
    desktop.artifact("ux-02-worktree-picker-scrollable");

    desktop.type_text("external-agent-automations").await;
    desktop.key("enter", false);
    desktop
        .until("Worktree popover did not close after selection", || {
            desktop
                .controls("Filter worktrees…")
                .is_empty()
                .then_some(())
        })
        .await;
    let wt_after_long = desktop.control("Switch worktree").await;
    assert!(
        wt_after_long.size.height <= px(64.0) && wt_after_long.size.width >= px(220.0),
        "Long branch name squashed or wrapped worktree card in SessionInspector: {wt_after_long:?}"
    );
    desktop.artifact("ux-03-inspector-long-branch-clean");

    // Close inspector and open Right Workspace Stage -> Launchpad -> Changes Studio
    desktop.press("Toggle session details").await;
    desktop.press("Toggle workspace pane").await;
    desktop.control("Files").await;

    // 3. Open Changes Studio while long-branch worktree is active: verify sub-header never squashes!
    desktop.press("Changes").await;
    let uncommitted_btn = desktop.control("Uncommitted").await;
    let studio_wt_pill = desktop.control("Switch worktree").await;
    assert!(
        uncommitted_btn.size.width >= px(72.0)
            && (uncommitted_btn.center().y - studio_wt_pill.center().y).abs() <= px(2.0),
        "ChangesStudio sub-header squashed by long worktree pill: uncommitted={uncommitted_btn:?}, wt={studio_wt_pill:?}"
    );
    desktop.artifact("ux-04-changes-studio-long-worktree");

    // Filter and switch back to main workspace via ChangesStudio WorktreePicker, then test compact file tab
    desktop.press("Switch worktree").await;
    desktop.control("Filter worktrees…").await;
    desktop.type_text("workspace").await;
    desktop.artifact("ux-05-worktree-picker-search");
    desktop.key("enter", false);
    desktop
        .until("Worktree picker did not close after pressing Enter", || {
            desktop
                .controls("Filter worktrees…")
                .is_empty()
                .then_some(())
        })
        .await;
    desktop.control("Changed files").await;

    let open_src = desktop
        .until("Open source file buttons did not appear", || {
            let btns = desktop.controls("Open source file");
            btns.get(1).copied().or_else(|| btns.first().copied())
        })
        .await;
    desktop.press_at(open_src.center());
    desktop.control("Go back").await;
    let file_tab = desktop
        .until("Compact file stage tab did not appear", || {
            desktop
                .controls("Preview src/engine.rs")
                .into_iter()
                .next()
                .or_else(|| desktop.controls("Preview Cargo.lock").into_iter().next())
        })
        .await;
    assert!(
        file_tab.size.width <= px(200.0),
        "Stage tab stretched abnormally wide: {file_tab:?}"
    );
    let find_button = desktop.control("Find in file").await;
    let editor_body_probe = Bounds::new(
        point(file_tab.left(), find_button.bottom() + px(24.0)),
        size(px(280.0), px(180.0)),
    );
    desktop
        .until(
            "CurrentFile Editor body collapsed to 0px or stayed blank",
            || desktop.draws_in(editor_body_probe).then_some(()),
        )
        .await;
    desktop.artifact("ux-06-file-editor-full-height");
    desktop.press("Go back").await;
    desktop.control("Changed files").await;

    // 4. Enter Fullscreen Stage + Expandable Floating Conversation PiP
    desktop.press("Enter fullscreen").await;
    desktop
        .until("Exit fullscreen control did not appear", || {
            (!desktop.controls("Exit fullscreen").is_empty()).then_some(())
        })
        .await;
    desktop.control("Expand conversation").await;
    desktop.artifact("ux-06-fullscreen-collapsed-pip");

    desktop.press("Expand conversation").await;
    desktop
        .until("Expanded conversation did not appear", || {
            (desktop.controls("Collapse conversation").len() >= 2).then_some(())
        })
        .await;
    desktop.artifact("ux-07-fullscreen-expanded-pip");

    // Optional live GitHub PR capture when MAKA_UX_CAPTURE_GITHUB_PR=1
    if std::env::var_os("MAKA_UX_CAPTURE_GITHUB_PR").is_some() {
        let new_tab = desktop
            .until("New tab control did not appear", || {
                desktop.controls("New tab").into_iter().next()
            })
            .await;
        desktop.press_at(new_tab.center());
        let search_box = desktop
            .until("Launchpad search box did not appear", || {
                desktop
                    .controls("Search files, PR #number, or branch…")
                    .into_iter()
                    .next()
            })
            .await;
        let previous = desktop.platform.text_input_target();
        desktop.press_at(search_box.center());
        desktop.target_after(previous).await;
        desktop.type_text("#6974").await;
        desktop.key("enter", false);
        desktop.control("Summary").await;
        let _ =
            tokio::time::timeout(Duration::from_secs(8), desktop.control("Open on GitHub")).await;
        tokio::time::sleep(Duration::from_millis(350)).await;
        desktop.artifact("ux-08-github-pr-summary");
    }

    let exit_fs = desktop
        .until("Exit fullscreen button missing", || {
            desktop.controls("Exit fullscreen").into_iter().next()
        })
        .await;
    desktop.press_at(exit_fs.center());
    desktop.control("Enter fullscreen").await;

    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_remembers_home_model_across_reopen_and_unavailable_fallback() {
    let mut fixture = Fixture::open().await;
    let desktop = Desktop::open(&fixture, &fixture.address).await;
    desktop.new_draft().await;
    desktop
        .press_until(
            "Choose model and effort",
            "Use fixture-model-alt · NSH fixture",
        )
        .await;
    desktop.press("Use fixture-model-alt · NSH fixture").await;
    let saved = desktop
        .wait("selected home model was not saved", async {
            loop {
                if let Some(saved) = desktop.client.recent_model().await.unwrap()
                    && matches!(
                        &saved.backend,
                        maka_agent_facts::executor::BackendPreference::Model { model_id, .. }
                            if model_id == "fixture-model-alt"
                    )
                {
                    break saved;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
    assert_eq!(saved.label.as_deref(), Some("fixture-model-alt"));
    assert_eq!(desktop.sessions().await.len(), 1);

    let desktop = desktop
        .restart(&fixture, nsh_core::platform::Appearance::Dark)
        .await;
    desktop.control("Toggle right panel").await;
    let baka = desktop.baka_session().await;
    desktop.new_draft().await;
    desktop.type_text("HOME_MODEL_REMEMBERED").await;
    desktop.submit().await;
    let request = desktop.request(&mut fixture).await;
    assert_eq!(
        request.body["model"], "fixture-model-alt",
        "{}",
        request.body
    );
    desktop
        .wait("remembered-model message did not finish", request.finish())
        .await;

    desktop
        .press_until("Choose model and effort", "Use fixture-model · NSH fixture")
        .await;
    desktop.press("Use fixture-model · NSH fixture").await;
    desktop
        .wait("existing session did not switch to fixture-model", async {
            loop {
                let sessions = desktop.sessions().await;
                let created = sessions
                    .iter()
                    .find(|session| session["id"] != fixture.session && session["id"] != baka)
                    .unwrap();
                if created["backend"]["modelId"] == "fixture-model" {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
    assert_eq!(
        desktop.client.recent_model().await.unwrap(),
        Some(saved.clone())
    );

    let mut stale_tier = saved.clone();
    if let maka_agent_facts::executor::BackendPreference::Model { service_tier, .. } =
        &mut stale_tier.backend
    {
        *service_tier = Some("fast".into());
    }
    desktop.client.set_recent_model(stale_tier).await.unwrap();
    let desktop = desktop
        .restart(&fixture, nsh_core::platform::Appearance::Dark)
        .await;
    desktop.control("Toggle right panel").await;
    desktop.new_draft().await;
    desktop.type_text("STALE_SPEED_TIER_NORMALIZED").await;
    desktop.submit().await;
    let request = desktop.request(&mut fixture).await;
    assert_eq!(
        request.body["model"], "fixture-model-alt",
        "{}",
        request.body
    );
    desktop
        .wait("normalized-tier message did not finish", request.finish())
        .await;

    let unavailable = maka_app_client::RecentModel {
        backend: maka_agent_facts::executor::BackendPreference::Executor {
            selection: maka_agent_facts::executor::Selection {
                host_root_id: None,
                executor: "external".into(),
                settings: maka_agent_facts::executor::Settings {
                    runtime: Some("antigravity".into()),
                    model: Some("gemini-4-neon".into()),
                    thinking_level: Some(
                        maka_agent_facts::executor::Effort::try_from("high".to_owned()).unwrap(),
                    ),
                },
            },
        },
        label: Some("Gemini 4 Neon".into()),
    };
    desktop
        .client
        .set_recent_model(unavailable.clone())
        .await
        .unwrap();
    let desktop = desktop
        .restart(&fixture, nsh_core::platform::Appearance::Dark)
        .await;
    desktop.control("Toggle right panel").await;
    desktop.new_draft().await;
    desktop.type_text("UNAVAILABLE_HOME_MODEL").await;
    desktop
        .retry(
            "unavailable remembered model did not fall back to Choose a model",
            || !desktop.controls("Manage models").is_empty(),
            || {
                if let [composer] = desktop.controls("Focus message composer").as_slice() {
                    desktop.press_at(composer.center());
                }
                desktop.key("enter", false);
            },
        )
        .await;
    desktop.artifact("unavailable-home-model");
    assert_eq!(
        desktop.client.recent_model().await.unwrap(),
        Some(unavailable)
    );

    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_renders_provider_citation_markers_as_clean_inline_chips() {
    let mut fixture = Fixture::configured(Options {
        responses: true,
        ..Options::default()
    })
    .await;
    let client = fixture.client().await;
    mutate(
        &client,
        "send",
        json!({"sessionId": fixture.session, "backend": {
            "kind": "model", "connectionId": fixture.selection["connectionId"],
            "modelId": fixture.selection["modelId"],
        }, "message": "排查 Windows VM 重启卡在 Hyper-V STIMER0 的原因，并核对 QEMU 上游记录"}),
    )
    .await;
    let mut reply = fixture.next_request().await;

    let commentary_prefix = "定位到了，卡住的 vCPU 反复在写 Hyper-V 的 `STIMER0`，和 QEMU 已记录的 AMD `hv_passthrough` 启动死锁对上了。我会只改这台 VM 的 CPU 参数，用显式的 Hyper-V 特性列表避开这个组合，保留 KVM 和现有磁盘。";
    let commentary_marker = "\u{E200}cite\u{E202}turn137145search0\u{E201}";
    let commentary_text = format!("{commentary_prefix} {commentary_marker}");
    let commentary_start = format!("{commentary_prefix} ").chars().count() as u64;
    let commentary_end = commentary_text.chars().count() as u64;

    let gitlab_url = "https://gitlab.com/qemu-project/qemu/-/work_items/3468";
    let gitlab_title = "hv-passthrough on AMD intermittently deadlocks Windows Server 2022 boot in STIMER0 re-arm loop (#3468) · Issues · QEMU / QEMU · GitLab";
    let github_url = "https://github.com/trycua/cua/commit/8caf2c5d66e8d9d4db11f5c4089a78cce";
    let github_title =
        "fix(ci): drop the linux-kvm (concurrent) quarantine · trycua/cua@8caf2c5 · GitHub";

    reply
        .packet(json!({"type":"response.output_item.done","item":{
            "type":"reasoning","id":"reason-stimer0",
            "summary":[{"type":"summary_text","text":"核对 QEMU AMD hv_passthrough 与 Hyper-V STIMER0 死锁 issue"}]
        }}))
        .await;
    reply
        .packet(json!({"type":"response.output_item.added","item":{
            "type":"message","id":"msg-commentary","role":"assistant","phase":"commentary","content":[]
        }}))
        .await;
    reply
        .packet(json!({"type":"response.output_text.delta","item_id":"msg-commentary","delta":format!("{commentary_prefix} \u{E200}ci")}))
        .await;
    reply
        .packet(json!({"type":"response.output_text.delta","item_id":"msg-commentary","delta":"te\u{E202}turn137145search0\u{E201}"}))
        .await;
    reply
        .packet(json!({"type":"response.output_item.done","item":{
            "type":"message","id":"msg-commentary","role":"assistant","phase":"commentary",
            "content":[{
                "type":"output_text",
                "text": commentary_text,
                "annotations":[{
                    "type":"url_citation",
                    "url": gitlab_url,
                    "title": gitlab_title,
                    "start_index": commentary_start,
                    "end_index": commentary_end
                }]
            }]
        }}))
        .await;

    let final_p1_a = "已定位根因：\u{E200}entity\u{E202}[\"software\",\"QEMU\",\"emulator\"]\u{E201} 在 AMD 宿主上开启 `hv_passthrough` 时会触发 \u{E203}STIMER0 re-arm loop\u{E204} 死锁";
    let final_m1 = "\u{E200}cite\u{E202}turn137145search0\u{E201}";
    let final_m2 = "\u{E200}cite\u{E202}turn903513view0\u{E201}";
    let final_p1_b = "，导致 Windows Guest 重启卡死。\n\n建议改为显式 Hyper-V 特性列表（关闭 `hv_passthrough`），保留 KVM 与现有磁盘。";
    let final_m3 = "\u{E200}cite\u{E202}turn137145search0\u{E201}";
    let final_text = format!("{final_p1_a} {final_m1} {final_m2}{final_p1_b} {final_m3}");
    let m1_start = format!("{final_p1_a} ").chars().count() as u64;
    let m1_end = m1_start + final_m1.chars().count() as u64;
    let m2_start = m1_end + 1;
    let m2_end = m2_start + final_m2.chars().count() as u64;
    let m3_start = format!("{final_p1_a} {final_m1} {final_m2}{final_p1_b} ")
        .chars()
        .count() as u64;
    let m3_end = final_text.chars().count() as u64;

    reply
        .packet(json!({"type":"response.output_item.done","item":{
            "type":"message","id":"msg-final","role":"assistant","phase":"final_answer",
            "content":[{
                "type":"output_text",
                "text": final_text,
                "annotations":[
                    {"type":"url_citation","url":gitlab_url,"title":gitlab_title,"start_index":m1_start,"end_index":m1_end},
                    {"type":"url_citation","url":github_url,"title":github_title,"start_index":m2_start,"end_index":m2_end},
                    {"type":"url_citation","url":gitlab_url,"title":gitlab_title,"start_index":m3_start,"end_index":m3_end}
                ]
            }]
        }}))
        .await;
    reply
        .packet(json!({"type":"response.completed","response":{
            "id":"response-citations","usage":{"input_tokens":42,"output_tokens":96}
        }}))
        .await;
    reply.finish_stream().await;

    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1080),
            nsh_terminal::DevicePixels(760),
        ),
        nsh_core::platform::Appearance::Dark,
    )
    .await;

    desktop
        .until(
            "inline citation chips did not appear on final answer",
            || {
                (desktop.controls("gitlab.com").len() == 2
                    && desktop.controls("github.com").len() == 1)
                    .then_some(())
            },
        )
        .await;

    desktop.artifact("01-final-answer");

    let copy = desktop.control("Copy message").await;
    let copied = desktop
        .copy_at("final answer was not copied", copy.center())
        .await;
    assert_eq!(
        copied,
        "已定位根因：QEMU 在 AMD 宿主上开启 `hv_passthrough` 时会触发 STIMER0 re-arm loop 死锁，导致 Windows Guest 重启卡死。\n\n建议改为显式 Hyper-V 特性列表（关闭 `hv_passthrough`），保留 KVM 与现有磁盘。"
    );

    desktop.press("Turn work details").await;
    desktop
        .until("expanded commentary citation chip did not appear", || {
            (desktop.controls("gitlab.com").len() == 3 && desktop.controls("github.com").len() == 1)
                .then_some(())
        })
        .await;
    desktop.artifact("02-expanded-commentary");

    desktop.press("Sources").await;
    desktop
        .until("sources inspector links did not appear", || {
            (!desktop.controls(gitlab_title).is_empty()
                && !desktop.controls(github_title).is_empty())
            .then_some(())
        })
        .await;
    desktop.artifact("03-sources-inspector");

    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_external_agent_satisfies_new_session_connection_prompt() {
    let fixture = Fixture::open_with_configuration(
        Options {
            no_connections: true,
            ..Options::default()
        },
        |configuration, directory| {
            configuration["agent"]["external"] = json!({
                "commands": {
                    "antigravity": {
                        "executable": directory.join("missing-antigravity"),
                    }
                }
            });
        },
    )
    .await;

    let desktop = Desktop::open(&fixture, &fixture.address).await;
    desktop.control("Add a model connection").await;
    desktop.new_draft().await;
    desktop.control("Add a model connection").await;

    // Disabled external agents are offered as a connection method of their
    // vendor: Antigravity under Google Gemini.
    desktop.press("Add a model connection").await;
    desktop.press("Connect Google Gemini").await;
    desktop.press("Antigravity").await;
    let toggle_antigravity = async || {
        // The connection method tab and the switch below it share a label.
        let switch = desktop
            .until("no Antigravity switch below its tab", || {
                let [tab, switch] = desktop.controls("Antigravity")[..] else {
                    return None;
                };
                (switch.origin.y > tab.origin.y).then_some(switch)
            })
            .await;
        desktop.press_at(switch.center());
    };
    toggle_antigravity().await;
    desktop
        .press("I understand and accept the external agent permissions")
        .await;
    desktop.press("Confirm permissions and enable").await;

    desktop
        .press_until("Back to app", "Focus message composer")
        .await;
    desktop
        .until(
            "enabled external agent did not clear the missing-connection prompt",
            || {
                desktop
                    .controls("Add a model connection")
                    .is_empty()
                    .then_some(())
            },
        )
        .await;

    // Reopening Settings restores the selected method across the deployment reload.
    desktop.press("Open settings").await;
    toggle_antigravity().await;
    desktop
        .press_until("Back to app", "Focus message composer")
        .await;
    desktop.control("Add a model connection").await;

    // Enabling an external agent from another client on the same Host updates
    // the visible start pane without reopening Settings.
    let other_client = desktop.wait("connect peer client", fixture.client()).await;
    let deployment = desktop
        .wait(
            "management read failed",
            other_client.query("management", "read", json!({})),
        )
        .await
        .unwrap();
    let external = desktop
        .wait(
            "externalAgents query failed",
            other_client.query("agent", "externalAgents", json!({"inspect": true})),
        )
        .await
        .unwrap();
    let mut path = external["target"]["path"].as_array().unwrap().clone();
    path.push(json!("runtimes"));
    path.push(json!("antigravity"));
    let configured = desktop
        .wait(
            "management configureBatch failed",
            mutate_service(
                &other_client,
                "management",
                "configureBatch",
                json!({
                    "expectedRevision": deployment["source"]["reference"]["revision"],
                    "edits": [{
                        "instance": external["target"]["source"]["namespace"],
                        "changes": [{
                            "path": path,
                            "value": { "kind": "boolean", "value": true },
                        }],
                    }],
                }),
            ),
        )
        .await;
    assert_eq!(configured["status"], "committed");
    desktop
        .until(
            "external agent enabled by another client did not clear the missing-connection prompt",
            || {
                desktop
                    .controls("Add a model connection")
                    .is_empty()
                    .then_some(())
            },
        )
        .await;

    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_markdown_toc_follows_active_turn_and_jumps_to_headings() {
    let mut fixture = Fixture::open().await;
    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1560),
            nsh_terminal::DevicePixels(600),
        ),
        nsh_core::platform::Appearance::Dark,
    )
    .await;
    desktop.new_draft().await;

    let long_block = |tag: &str, count: usize| {
        (1..=count)
            .map(|i| {
                format!(
                    "{tag} paragraph {i}: detailed explanation spanning multiple lines so the reply overflows the visible reading window cleanly."
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    };

    // Turn 1: stream across headings in multiple chunks, including a fenced code block
    // inside a list item and a long sparse middle section + wide single-line JSON block.
    desktop.type_text("Turn one long markdown").await;
    desktop.submit().await;
    let mut reply1 = desktop.request(&mut fixture).await;
    reply1
        .delta(&format!(
            "# Turn One Overview\n\n<details><summary>Overview Marker</summary>Overview details.</details>\n\n{}\n\n1. ```python\n   # code comment ignored\n   print(1)\n   ```\n\n",
            long_block("overview", 8),
        ))
        .await;
    let wide_json = format!(r#"{{"entries":[{}]}}"#, r#""payload","#.repeat(600));
    reply1
        .delta(&format!(
            "## Architecture\n\n{}\n\n```json\n{wide_json}\n```\n\n",
            long_block("arch", 28),
        ))
        .await;
    reply1
        .delta(&format!(
            "### Deep Dive\n\n<details><summary>Deep Dive Marker</summary>Deep dive details.</details>\n\n{}\n\n<details><summary>Turn One End</summary>End of turn one.</details>",
            long_block("deep", 10),
        ))
        .await;
    desktop.finish_turn(reply1).await;

    // Wait for all three streamed headings before reading settled TOC bounds.
    let deep_toc = desktop.control("Jump to section: Deep Dive").await;
    let arch_toc = desktop.control("Jump to section: Architecture").await;
    let overview_toc = desktop.control("Jump to section: Turn One Overview").await;
    assert!(
        desktop
            .controls("Jump to section: code comment ignored")
            .is_empty(),
        "list-nested fenced code comment must not appear in TOC"
    );
    // TOC sits in the left margin beside the reading column.
    assert!(
        overview_toc.origin.x < px(520.)
            && arch_toc.origin.x < px(520.)
            && deep_toc.origin.x < px(520.),
        "docked TOC should render in the left margin: overview={overview_toc:?}"
    );
    desktop.artifact("toc-turn1-wide");

    // Clicking the first heading scrolls the top section into the viewport.
    desktop.press("Jump to section: Turn One Overview").await;
    desktop.wait_for_toc_landing("▸ Overview Marker").await;
    desktop.artifact("toc-turn1-overview");

    // Clicking a distant virtualized heading across 28 paragraphs + wide JSON lands on Deep Dive.
    desktop.press("Jump to section: Deep Dive").await;
    desktop.wait_for_toc_landing("▸ Deep Dive Marker").await;
    desktop.artifact("toc-turn1-deep-dive");

    // Turn 2: short Markdown reply with a heading that fits inside the viewport -> TOC hides.
    desktop.return_to_latest("▸ Turn One End").await;
    desktop.type_text("Turn two short markdown").await;
    desktop.submit().await;
    let mut reply2 = desktop.request(&mut fixture).await;
    // Fits completely within the 406pt reading viewport while taking >50% of it so Turn 2
    // becomes the viewed turn instead of Turn 1's tail above it.
    reply2
        .delta(
            "# Short Note\n\n- First concise point.\n- Second concise point.\n- Third concise point.\n\n<details><summary>Short Note End</summary>Short note details.</details>",
        )
        .await;
    desktop.finish_turn(reply2).await;
    desktop.control("▸ Short Note End").await;
    desktop
        .until("TOC should hide when viewing a short turn", || {
            (desktop.controls("Jump to section: Short Note").is_empty()
                && desktop
                    .controls("Jump to section: Turn One Overview")
                    .is_empty())
            .then_some(())
        })
        .await;

    // Turn 3: tall Markdown reply with distinct headings -> TOC switches to Turn 3.
    desktop.type_text("Turn three long markdown").await;
    desktop.submit().await;
    let mut reply3 = desktop.request(&mut fixture).await;
    reply3
        .delta("# Rollout Plan\n\n<details><summary>Rollout Marker</summary>Rollout details.</details>\n\n")
        .await;
    desktop.control("▸ Rollout Marker").await;
    reply3
        .delta(&format!(
            "{}\n\n## Verification\n\n{}\n\n<details><summary>Verify Marker</summary>Verify details.</details>",
            long_block("rollout", 10),
            long_block("verify", 10),
        ))
        .await;
    desktop.finish_turn(reply3).await;
    desktop.control("Jump to section: Verification").await;
    desktop.control("Jump to section: Rollout Plan").await;
    assert!(
        desktop
            .controls("Jump to section: Turn One Overview")
            .is_empty(),
        "TOC should reflect Turn 3, not Turn 1"
    );

    // Jump to top of Turn 3, then Return to latest restores bottom section visibility.
    desktop.press("Jump to section: Rollout Plan").await;
    desktop.wait_for_toc_landing("▸ Rollout Marker").await;
    desktop.return_to_latest("▸ Verify Marker").await;

    // Three prompts have no turn rail. A compact or hidden gutter still leaves the
    // chapter action in the answer itself. Scroll its first row into reach.
    for width in [1180, 960] {
        desktop
            .platform
            .set_viewport(
                size(
                    nsh_terminal::DevicePixels(width),
                    nsh_terminal::DevicePixels(600),
                ),
                1.0,
            )
            .unwrap();
        desktop
            .until("composer should fit the resized viewport", || {
                let [composer] = desktop.controls("Focus message composer")[..] else {
                    return None;
                };
                (composer.right() <= px(width as f32)).then_some(())
            })
            .await;
        let visible_action = || {
            desktop
                .controls("Table of contents")
                .into_iter()
                .find(|bounds| {
                    bounds.size.width >= px(24.)
                        && bounds.top() >= px(40.)
                        && bounds.bottom() <= px(450.)
                        && bounds.right() <= px(width as f32)
                })
        };
        desktop
            .retry(
                "scroll a chapter action into view",
                || visible_action().is_some(),
                || {
                    use nsh_terminal::ScrollWheelEvent;
                    desktop
                        .platform
                        .dispatch_input(PlatformInput::ScrollWheel(native!(ScrollWheelEvent {
                            position: point(px(700.), px(260.)),
                            delta: nsh_terminal::ScrollDelta::Lines(point(0., 14.))
                        })))
                        .unwrap();
                },
            )
            .await;
        let action = visible_action().unwrap();
        desktop.press_at(action.center());
        desktop
            .until("inline chapter action should open its headings", || {
                (!desktop
                    .controls("Jump to section: Turn One Overview")
                    .is_empty()
                    || !desktop.controls("Jump to section: Rollout Plan").is_empty()
                    || !desktop.controls("Jump to section: Short Note").is_empty())
                .then_some(())
            })
            .await;
        desktop.press_at(point(px(850.), px(300.)));
    }

    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_groups_folded_baka_turns_around_the_reply() {
    let mut fixture = Fixture::open().await;
    let client = fixture.client().await;
    let baka = mutate(&client, "openBaka", json!({})).await;
    fixture.session = baka["sessionId"].as_str().unwrap().to_owned();
    let observed = client
        .query("agent", "observe", json!({"sessionId":fixture.session}))
        .await
        .unwrap();
    let session = &observed["session"];
    let model = json!({"connectionId":fixture.selection["connectionId"],"modelId":fixture.selection["modelId"]});
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let scheduled = mutate(&client, "schedule", json!({"kind":"create","input":{"timezone":"UTC","misfire":"skip","task":{
        "title":"Check the release notes", "intentBody":"Review the release notes", "maxFires":3,
        "schedule":{"kind":"interval","everySeconds":1,"startAt":now},
        "effect":{"kind":"session","delivery":"followup","model":model,"target":{"sessionId":fixture.session,
        "workspace":session["workspace"],"permissions":session["permissions"],"boundaryRevision":session["boundaryRevision"],"binding":session["binding"]}}
    }}})).await;
    assert_eq!(scheduled["kind"], "committed", "{scheduled}");
    for turn in 1..=3 {
        // The first timed reply gets a day divider. Keep it before the grouped quiet turns.
        if turn == 1 {
            fixture.next_request().await.tool_call("SendUser", json!({"messageId":"release-status","messages":[{"text":"<details><summary>Release notes</summary>The review is complete.</details>"}]})).await;
        }
        fixture
            .next_request()
            .await
            .tool_call("sleep", json!({}))
            .await;
    }
    fixture.idle(&client, &fixture.session).await;
    let desktop = Desktop::open(&fixture, &fixture.address).await;
    // Consecutive silent Baka turns share one grouped `Background work` row;
    // only the turn that replied keeps its own summary above the reply.
    let (first, reply, copy, background) = desktop
        .until(
            "reply between a folded turn and grouped background work",
            || {
                let [first] = desktop.controls("Turn work details")[..] else {
                    return None;
                };
                let [reply] = desktop.controls("▸ Release notes")[..] else {
                    return None;
                };
                let [copy] = desktop.controls("Copy message")[..] else {
                    return None;
                };
                let [background] = desktop.controls("Background work")[..] else {
                    return None;
                };
                (first.bottom() <= reply.top()
                    && reply.bottom() <= copy.top()
                    && copy.bottom() <= background.top())
                .then_some((first, reply, copy, background))
            },
        )
        .await;
    desktop.artifact("grouped-baka-turns");
    assert_eq!(first.size.height, px(22.));
    assert_eq!(reply.top() - first.bottom(), px(6.));
    assert_eq!(copy.top() - reply.bottom(), px(0.));
    assert_eq!(background.top() - copy.bottom(), px(0.));
    assert_eq!(desktop.controls("Turn work details").len(), 1);
    assert_eq!(desktop.controls("Background work").len(), 1);

    desktop.press_at(background.center());
    let (first_update, second_update) = desktop
        .until("opened background work should reveal its updates", || {
            let [first] = desktop.controls("Update #1 · 1 tool · 1 agent message")[..] else {
                return None;
            };
            let [second] = desktop.controls("Update #2 · 1 tool · 1 agent message")[..] else {
                return None;
            };
            (first.bottom() <= second.top()).then_some((first, second))
        })
        .await;
    assert_eq!(
        desktop
            .controls("Update #1 · 1 tool · 1 agent message")
            .len(),
        1
    );
    assert_eq!(
        desktop
            .controls("Update #2 · 1 tool · 1 agent message")
            .len(),
        1
    );
    desktop.artifact("grouped-baka-turns-expanded");

    desktop.press_at(first_update.center());
    desktop
        .until("opened update should reveal its work", || {
            (!desktop.controls("Process group").is_empty()).then_some(())
        })
        .await;
    desktop.artifact("grouped-baka-turn-work-expanded");
    desktop.press_at(first_update.center());
    desktop
        .until("refolding the update should hide its work", || {
            desktop.controls("Process group").is_empty().then_some(())
        })
        .await;

    desktop.press_at(background.center());
    desktop
        .until("refolding background work should hide its updates", || {
            (desktop
                .controls("Update #1 · 1 tool · 1 agent message")
                .is_empty()
                && desktop
                    .controls("Update #2 · 1 tool · 1 agent message")
                    .is_empty())
            .then_some(())
        })
        .await;
    let [background_again] = desktop.controls("Background work")[..] else {
        panic!("grouped background work should stay after folding");
    };
    assert_eq!(background_again.top(), background.top());
    assert!(first_update.bottom() <= second_update.top());

    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_copies_individual_baka_reply_blocks() {
    let mut fixture = Fixture::open().await;
    let client = fixture.client().await;
    let baka = mutate(&client, "openBaka", json!({})).await;
    fixture.session = baka["sessionId"].as_str().unwrap().to_owned();
    let backend = json!({"kind":"model", "connectionId":fixture.selection["connectionId"], "modelId":fixture.selection["modelId"]});
    mutate(&client, "send", json!({"sessionId":fixture.session, "backend":backend, "message":"Show a function and a shell command."})).await;
    let code = "def greet():\n    return 'Hello'";
    let command = "printf 'hello'\nprintf 'world'";
    let markdown = format!(
        "Function:\n\n~~~python\n{code}\n~~~\n\nCommand:\n\n~~~\n{command}\n~~~\n\nEnd of examples."
    );
    fixture
        .next_request()
        .await
        .tool_call(
            "SendUser",
            json!({"messageId":"block-examples", "messages":[{"text":markdown}]}),
        )
        .await;
    fixture
        .next_request()
        .await
        .tool_call("sleep", json!({}))
        .await;
    fixture.idle(&client, &fixture.session).await;
    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1180),
            nsh_terminal::DevicePixels(900),
        ),
        nsh_core::platform::Appearance::Dark,
    )
    .await;
    let mut buttons = desktop
        .until("each fenced block should have a copy button", || {
            let buttons = desktop.controls("Copy code block");
            (buttons.len() == 2).then_some(buttons)
        })
        .await;
    buttons.sort_by(|a, b| a.top().partial_cmp(&b.top()).unwrap());
    desktop.artifact("baka-block-copy");
    for (button, expected) in buttons.iter().zip([code, command]) {
        assert_eq!(
            desktop
                .copy_at("fenced block was not copied", button.center())
                .await,
            expected
        );
    }
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_markdown_toc_loads_an_older_baka_reply() {
    let mut fixture = Fixture::open().await;
    let client = fixture.client().await;
    let baka = mutate(&client, "openBaka", json!({})).await;
    fixture.session = baka["sessionId"].as_str().unwrap().to_owned();
    let backend = json!({"kind":"model", "connectionId":fixture.selection["connectionId"], "modelId":fixture.selection["modelId"]});
    for n in 1..=5 {
        let prompt = if n == 4 {
            format!("Long turn\n{}", "Fill the history page.\n".repeat(4000))
        } else {
            format!("Baka turn {n}")
        };
        mutate(
            &client,
            "send",
            json!({"sessionId":fixture.session, "backend":backend, "message":prompt}),
        )
        .await;
        if n == 1 {
            let texts = ["First marker", "Second marker"].map(|marker| json!({"text":format!("# Summary\n\n<details><summary>{marker}</summary>Target.</details>\n\n{}", "Detailed release notes.\n\n".repeat(40))}));
            fixture
                .next_request()
                .await
                .tool_call(
                    "SendUser",
                    json!({"messageId":"two-replies", "messages":texts}),
                )
                .await;
        }
        fixture
            .next_request()
            .await
            .tool_call("sleep", json!({}))
            .await;
        fixture.idle(&client, &fixture.session).await;
    }
    let tail = client.query("agent","history",json!({"sessionId":fixture.session,"view":"chat","position":{"kind":"tail"},"includeThinking":true})).await.unwrap();
    assert!(tail["before"].is_object());
    assert!(
        !tail["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["text"] == "Baka turn 1")
    );
    let desktop = Desktop::open(&fixture, &fixture.address).await;
    let first = desktop.control("Jump to turn: Baka turn 1").await;
    desktop.hover_at(first.center());
    let mut entries = desktop
        .until(
            "both outbox headings should be available before loading the turn",
            || {
                let rows = desktop.controls("Jump to section: Summary");
                (rows.len() == 2).then_some(rows)
            },
        )
        .await;
    entries.sort_by(|a, b| a.top().partial_cmp(&b.top()).unwrap());
    desktop.press_at(entries[1].center());
    desktop.wait_for_toc_landing("▸ Second marker").await;
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_markdown_toc_tracks_multi_row_turns_and_long_outline() {
    use nsh_terminal::ScrollWheelEvent;

    let mut fixture = Fixture::configured(Options {
        responses: true,
        ..Options::default()
    })
    .await;
    let client = fixture.client().await;
    let mut chapters = Vec::new();
    for chapter in 1..=7 {
        let paragraphs = (1..=26)
            .map(|p| {
                format!(
                    "Chapter {chapter:02} paragraph {p:02}: sustained multi-line narrative ensuring each outer row spans multiple viewport heights."
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let repeated = if chapter == 2 || chapter == 6 {
            "## Summary\n\n"
        } else {
            ""
        };
        let text = format!(
            "# Chapter {chapter:02}\n\n<details><summary>Start {chapter:02}</summary>Chapter start.</details>\n\n{paragraphs}\n\n{repeated}<details><summary>End {chapter:02}</summary>Chapter end.</details>"
        );
        chapters.push(json!({"type":"output_text", "text":text}));
    }
    let outline = |name: &str| {
        let mut text = format!(
            "## {name} 01\n\n<details><summary>{name} 01 Start</summary>Top marker.</details>\n\n"
        );
        for section in 2..=48 {
            text.push_str(&format!(
                "## {name} {section:02}\n\n{name} {section:02} body paragraph one explaining the architecture.\n\n{name} {section:02} body paragraph two with concrete details.\n\n"
            ));
        }
        text.push_str(&format!(
            "<details><summary>{name} 48 End</summary>Bottom marker.</details>"
        ));
        vec![json!({"type":"output_text", "text":text})]
    };
    let cite_marker = "\u{E200}cite\u{E202}turn4search0\u{E201}";
    let cited_prefix = "# Quick Answer\n\nThe result is 42. ";
    let cited_text = format!(
        "{cited_prefix}{cite_marker}\n\nShort line two.\n\nShort line three.\n\nShort line four.\n\nShort line five."
    );
    let cite_start = cited_prefix.chars().count() as u64;
    let cite_end = cite_start + cite_marker.chars().count() as u64;
    let cited = json!({
        "type":"output_text", "text":cited_text,
        "annotations":[{
            "type":"url_citation","url":"https://example.com/answer","title":"Example Reference",
            "start_index":cite_start,"end_index":cite_end
        }]
    });
    let backend = json!({
        "kind": "model",
        "connectionId": fixture.selection["connectionId"],
        "modelId": fixture.selection["modelId"],
    });
    for (turn, (prompt, outputs)) in [
        ("Multi-row seven chapters", chapters),
        ("Second forty eight sections", outline("Second")),
        ("Short cited answer", vec![cited]),
        ("Forty eight sections", outline("Section")),
    ]
    .into_iter()
    .enumerate()
    {
        mutate(
            &client,
            "send",
            json!({"sessionId": fixture.session, "backend": backend, "message": prompt}),
        )
        .await;
        let mut reply = fixture.next_request().await;
        for (row, output) in outputs.into_iter().enumerate() {
            reply
                .packet(json!({
                    "type": "response.output_item.done",
                    "item": {
                        "type":"message", "id":format!("message-{turn}-{row}"),
                        "role":"assistant", "phase":"final_answer", "content":[output]
                    }
                }))
                .await;
        }
        reply
            .packet(json!({
                "type": "response.completed",
                "response": {
                    "id": format!("response-{turn}"),
                    "usage": {"input_tokens": 10, "output_tokens": 200}
                }
            }))
            .await;
        reply.finish_stream().await;
        fixture.idle(&client, &fixture.session).await;
    }
    client.close().await.unwrap();

    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1560),
            nsh_terminal::DevicePixels(600),
        ),
        nsh_core::platform::Appearance::Dark,
    )
    .await;

    let toc_bar_peak_luma = |bounds: Bounds<nsh_terminal::Pixels>| -> u8 {
        let strip = Bounds::new(
            bounds.origin,
            size(px(16.).min(bounds.size.width), bounds.size.height),
        );
        desktop
            .pixels(strip)
            .unwrap_or_default()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| px[0].max(px[1]).max(px[2]))
            .max()
            .unwrap_or(0)
    };

    let active = async |heading: &str, other: &str| {
        let label = format!("Jump to section: {heading}");
        let other = format!("Jump to section: {other}");
        desktop
            .until(&format!("{heading} should be active"), || {
                let [selected] = desktop.controls(&label)[..] else {
                    return None;
                };
                let [inactive] = desktop.controls(&other)[..] else {
                    return None;
                };
                (toc_bar_peak_luma(selected) > toc_bar_peak_luma(inactive).saturating_add(40))
                    .then_some(selected)
            })
            .await
    };
    desktop.control("▸ Section 48 End").await;
    let sec48 = active("Section 48", "Section 47").await;
    desktop.artifact("toc-long48-initial");

    desktop.hover_at(sec48.center());
    desktop
        .platform
        .dispatch_input(PlatformInput::ScrollWheel(native!(ScrollWheelEvent {
            position: sec48.center(),
            delta: nsh_terminal::ScrollDelta::Pixels(point(px(0.), sec48.size.height * 48.)),
        })))
        .unwrap();
    desktop.control("Jump to section: Section 01").await;
    desktop.hover_at(point(px(900.), px(260.)));
    desktop.press("Jump to section: Section 01").await;
    desktop.control("▸ Section 01 Start").await;
    desktop.hover_at(point(px(900.), px(260.)));
    desktop.return_to_latest("▸ Section 48 End").await;
    desktop.control("Jump to section: Section 48").await;

    desktop.press("Jump to turn: Short cited answer").await;
    desktop.hover_at(point(px(900.), px(260.)));
    desktop.control("example.com").await;
    desktop
        .until("short cited reply must keep TOC hidden", || {
            (desktop.controls("Table of contents").is_empty()
                && desktop.controls("Jump to section: Quick Answer").is_empty()
                && desktop.controls("Jump to section: Section 48").is_empty()
                && desktop.controls("Jump to section: Second 48").is_empty())
            .then_some(())
        })
        .await;

    desktop.press("Jump to turn: Forty eight sections").await;
    desktop.hover_at(point(px(900.), px(260.)));
    desktop.wait_for_toc_landing("▸ Section 01 Start").await;
    let section01 = desktop.control("Jump to section: Section 01").await;
    desktop.hover_at(section01.center());
    desktop
        .platform
        .dispatch_input(PlatformInput::ScrollWheel(native!(ScrollWheelEvent {
            position: section01.center(),
            delta: nsh_terminal::ScrollDelta::Pixels(point(px(0.), section01.size.height * -48.)),
        })))
        .unwrap();
    desktop.control("Jump to section: Section 48").await;
    assert!(desktop.controls("Jump to section: Section 01").is_empty());

    desktop
        .press("Jump to turn: Second forty eight sections")
        .await;
    desktop.hover_at(point(px(900.), px(260.)));
    desktop.wait_for_toc_landing("▸ Second 01 Start").await;
    let docked_second01 = desktop.control("Jump to section: Second 01").await;
    assert!(
        docked_second01.origin.x < px(520.),
        "docked TOC should remain visible in the left margin on wide viewports: {docked_second01:?}"
    );
    let turn1_mark = desktop
        .control("Jump to turn: Multi-row seven chapters")
        .await;
    desktop.hover_at(turn1_mark.center());
    let rail_chapter01 = desktop.control("Jump to section: Chapter 01").await;
    desktop.control("Jump to section: Chapter 07").await;
    assert!(
        !desktop.controls("Jump to section: Second 01").is_empty(),
        "docked TOC for the current turn should stay mounted while hovering a historical turn on the rail"
    );
    desktop.hover_at(rail_chapter01.center());
    desktop.press_at(rail_chapter01.center());
    desktop.wait_for_toc_landing("▸ Start 01").await;
    desktop.hover_at(point(px(900.), px(260.)));
    active("Chapter 01", "Chapter 02").await;
    assert!(desktop.controls("Jump to section: Second 01").is_empty());
    desktop.artifact("toc-multirow-ch1");
    for chapter in 1..=7 {
        desktop
            .control(&format!("Jump to section: Chapter {chapter:02}"))
            .await;
    }
    desktop.press("Jump to section: Chapter 02").await;
    desktop.wait_for_toc_landing("▸ Start 02").await;
    active("Chapter 02", "Chapter 01").await;

    desktop.press("Jump to section: Chapter 01").await;
    desktop.wait_for_toc_landing("▸ Start 01").await;
    active("Chapter 01", "Chapter 07").await;
    desktop.press("Jump to section: Chapter 07").await;
    desktop.wait_for_toc_landing("▸ Start 07").await;
    active("Chapter 07", "Chapter 01").await;
    active("Chapter 07", "Chapter 05").await;
    desktop.artifact("toc-multirow-ch7");

    for (index, marker) in ["▸ End 02", "▸ End 06"].into_iter().enumerate() {
        let mut rows = desktop.controls("Jump to section: Summary");
        rows.sort_by(|a, b| a.top().partial_cmp(&b.top()).unwrap());
        assert_eq!(rows.len(), 2);
        desktop.press_at(rows[index].center());
        let end = desktop.control(marker).await;
        desktop.hover_at(end.center());
    }
    desktop.press("Show message source").await;
    desktop
        .until("source-mode row should be excluded from TOC", || {
            (desktop.controls("Jump to section: Chapter 06").is_empty()
                && !desktop.controls("Jump to section: Chapter 07").is_empty())
            .then_some(())
        })
        .await;
    desktop.press("Show formatted message").await;
    desktop.control("Jump to section: Chapter 06").await;
    desktop.control("▸ End 06").await;
    desktop.close().await;
    fixture.finish().await;
}

#[cfg(target_os = "macos")]
async fn desktop_scrolling_up_past_tall_markdown_reply_does_not_jump_to_bottom() {
    let mut fixture = Fixture::configured(Options {
        responses: true,
        ..Options::default()
    })
    .await;
    let client = fixture.client().await;
    // Turn 0 is a tall markdown reply full of verbose file:// links so its
    // provisional raw-markdown height far exceeds its parsed height, causing a
    // large positive then negative ScrollBy pair when it enters overscan above
    // the viewport while scrolling upward.
    let mut tall_markdown = String::from(
        "## Detailed review findings\n\n<details><summary>Review start</summary>First turn.</details>\n\n",
    );
    for i in 0..55 {
        tall_markdown.push_str(&format!(
            "- **Finding {i}**: inspect [scroll_anchor_module_{i}.rs](file:///Users/example/workspace/products/maka/crates/scroll-engine/src/internal/layout/scroll_anchor_module_{i}.rs#L120-L245) and [history_viewport_{i}.tsx](file:///Users/example/workspace/plugins/agent/conversations/ui/components/history_viewport_{i}.tsx#L410-L520) for anchor drift during async markdown hydration.\n",
        ));
    }
    let filler_reply = |label: &str, paragraphs: usize| {
        let mut out = format!("### {label}\n\n");
        for p in 0..paragraphs {
            out.push_str(&format!(
                "{label} section {p}: verifying scroll anchoring, history pagination, and markdown rendering across multiple turns in the conversation timeline.\n\n"
            ));
        }
        out
    };
    let turns = [
        ("Review the full diff", tall_markdown),
        ("Check the first follow-up", filler_reply("Follow-up 1", 6)),
        ("Check the second follow-up", filler_reply("Follow-up 2", 6)),
        ("Check the third follow-up", filler_reply("Follow-up 3", 10)),
        (
            "Summarize final checks",
            format!(
                "{}\n<details><summary>Final reply end</summary>Last turn.</details>",
                filler_reply("Final summary", 6)
            ),
        ),
    ];

    for (idx, (prompt, body)) in turns.iter().enumerate() {
        mutate(
            &client,
            "send",
            json!({"sessionId": fixture.session, "backend": {
                "kind": "model", "connectionId": fixture.selection["connectionId"],
                "modelId": fixture.selection["modelId"],
            }, "message": prompt}),
        )
        .await;
        let mut reply = fixture.next_request().await;
        for r in 0..4 {
            reply
                .packet(json!({"type":"response.output_item.done","item":{
                    "type":"reasoning","id":format!("r-{idx}-{r}"),
                    "summary":[{"type":"summary_text","text":format!("Checked step {r} for turn {idx}")}]
                }}))
                .await;
        }
        reply.delta(body).await;
        reply.finish().await;
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1732),
            nsh_terminal::DevicePixels(1080),
        ),
        nsh_core::platform::Appearance::Dark,
    )
    .await;
    let tail = desktop.control("▸ Final reply end").await;
    assert!(desktop.controls("Return to latest").is_empty());

    use nsh_terminal::{ScrollDelta, ScrollWheelEvent, TouchPhase};
    let center = point(px(950.), px(500.));

    // Scroll steadily upward all the way to Turn 0, crossing the point where
    // Turn 0 enters overscan and re-measures from provisional raw markdown to
    // parsed blocks, verifying the viewport reaches and stays on Turn 0.
    let mut reached_first_turn = false;
    for flick in 0..32 {
        desktop
            .platform
            .dispatch_input(PlatformInput::ScrollWheel(native!(ScrollWheelEvent {
                position: center,
                delta: ScrollDelta::Pixels(point(px(0.), px(10.))),
                touch_phase: TouchPhase::Started,
            })))
            .unwrap();
        desktop.pump();
        tokio::time::sleep(Duration::from_millis(12)).await;
        for _ in 0..8 {
            desktop
                .platform
                .dispatch_input(PlatformInput::ScrollWheel(native!(ScrollWheelEvent {
                    position: center,
                    delta: ScrollDelta::Pixels(point(px(0.), px(22.))),
                    touch_phase: TouchPhase::Moved,
                })))
                .unwrap();
            desktop.pump();
            tokio::time::sleep(Duration::from_millis(12)).await;
        }
        desktop
            .platform
            .dispatch_input(PlatformInput::ScrollWheel(native!(ScrollWheelEvent {
                position: center,
                delta: ScrollDelta::Pixels(point(px(0.), px(0.))),
                touch_phase: TouchPhase::Ended,
            })))
            .unwrap();
        for _ in 0..4 {
            desktop.pump();
            tokio::time::sleep(Duration::from_millis(12)).await;
        }
        assert!(
            !desktop.controls("Return to latest").is_empty(),
            "upward flick #{flick} jumped back to the bottom"
        );
        if flick >= 10
            && let [start] = desktop.controls("▸ Review start")[..]
            && start.origin.y < px(260.)
        {
            reached_first_turn = true;
            break;
        }
    }
    assert!(
        reached_first_turn,
        "upward scrolling never reached Turn 0 (Review the full diff)"
    );

    // Genuine downward scrolling back to the bottom still resumes following.
    desktop
        .retry(
            "scrolling back down to the tail should resume following",
            // The button hides within 140pt. Keep scrolling until the last reply is back in place.
            || {
                desktop.controls("Return to latest").is_empty()
                    && matches!(desktop.controls("▸ Final reply end").as_slice(), [end]
                        if (end.origin.y - tail.origin.y).abs() <= px(1.))
            },
            || {
                desktop
                    .platform
                    .dispatch_input(PlatformInput::ScrollWheel(native!(ScrollWheelEvent {
                        position: center,
                        delta: ScrollDelta::Lines(point(0., -18.)),
                    })))
                    .unwrap();
            },
        )
        .await;
    desktop.control("▸ Final reply end").await;

    desktop.close().await;
    fixture.finish().await;
}

async fn assert_composer_and_selection_bar_centered(
    dimensions: nsh_terminal::Size<nsh_terminal::DevicePixels>,
    wide: bool,
) {
    let mut fixture = Fixture::open().await;
    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        dimensions,
        nsh_core::platform::Appearance::Dark,
    )
    .await;
    let window_width = px(dimensions.width.0 as f32);

    // 1. Empty state (Logo + Composer).
    let empty_composer = desktop.control("Focus message composer").await;
    assert!(
        empty_composer.left() >= px(0.) && empty_composer.right() <= window_width,
        "empty composer overflowed viewport {dimensions:?}: {empty_composer:?}"
    );
    assert!(
        empty_composer.size.width <= px(800.),
        "empty composer exceeded max column width at {dimensions:?}: {empty_composer:?}"
    );
    if !wide {
        assert!(
            (empty_composer.center().x - window_width / 2.).abs() <= px(4.),
            "narrow empty composer should center in {dimensions:?}: {empty_composer:?}"
        );
    }

    // Pending new conversation empty state (selected() === null, hero Logo + Composer).
    desktop.new_draft().await;
    let pending_composer = desktop.control("Focus message composer").await;
    assert!(
        (pending_composer.left() - empty_composer.left()).abs() <= px(2.)
            && (pending_composer.right() - empty_composer.right()).abs() <= px(2.),
        "pending empty composer shifted horizontally at {dimensions:?}: empty={empty_composer:?}, pending={pending_composer:?}"
    );

    // 2. Active conversation (messages + Composer dock).
    desktop
        .type_text("Verify composer horizontal centering")
        .await;
    desktop.submit().await;
    let mut reply = desktop.request(&mut fixture).await;
    reply.delta("Centering reply body").await;
    desktop.finish_turn(reply).await;
    desktop.control("Quote message").await;
    let active_composer = desktop.control("Focus message composer").await;
    assert!(
        (active_composer.left() - empty_composer.left()).abs() <= px(2.)
            && (active_composer.right() - empty_composer.right()).abs() <= px(2.),
        "active composer shifted horizontally relative to empty composer at {dimensions:?}: empty={empty_composer:?}, active={active_composer:?}"
    );

    // 3. Multi-select mode (Composer hidden, selection bar centered to reading column).
    desktop.press("Export").await;
    desktop.press("Select messages").await;
    let reading_row = desktop.control("Select message").await;
    desktop
        .until("composer should hide in message selection mode", || {
            desktop
                .controls("Focus message composer")
                .is_empty()
                .then_some(())
        })
        .await;

    if wide {
        assert!(
            reading_row.left() > px(400.),
            "wide reading column should sit well inside the main pane, not flush left: {reading_row:?}"
        );
    } else {
        assert!(
            (reading_row.center().x - window_width / 2.).abs() <= px(4.),
            "narrow reading column should center in {dimensions:?}: {reading_row:?}"
        );
    }
    assert!(
        (empty_composer.center().x - reading_row.center().x).abs() <= px(2.)
            && (active_composer.center().x - reading_row.center().x).abs() <= px(2.),
        "composer did not share the centered reading column at {dimensions:?}: empty={empty_composer:?}, active={active_composer:?}, reading_row={reading_row:?}"
    );
    let left_inset = active_composer.left() - reading_row.left();
    let right_inset = reading_row.right() - active_composer.right();
    assert!(
        (left_inset - right_inset).abs() <= px(2.) && left_inset.abs() <= px(16.),
        "composer horizontal edges were not symmetric with the reading column at {dimensions:?}: active={active_composer:?}, reading_row={reading_row:?}"
    );

    let cancel = desktop.control("Cancel").await;
    let forward = desktop.control("Forward to conversation").await;
    assert!(
        cancel.left() >= active_composer.left() - px(2.)
            && forward.right() <= active_composer.right() + px(2.)
            && cancel.left() >= px(0.)
            && forward.right() <= window_width,
        "selection bar escaped the centered column at {dimensions:?}: cancel={cancel:?}, forward={forward:?}, composer={active_composer:?}"
    );
    if wide {
        assert!(
            (active_composer.right() - forward.right()).abs() <= px(24.),
            "wide selection bar should align to the right edge of the centered column: forward={forward:?}, composer={active_composer:?}"
        );
    }

    // 4. Exit multi-select mode (display: none -> flex keeps column centering).
    desktop.press("Cancel").await;
    let restored_composer = desktop.control("Focus message composer").await;
    assert!(
        (restored_composer.left() - active_composer.left()).abs() <= px(2.)
            && (restored_composer.right() - active_composer.right()).abs() <= px(2.)
            && (restored_composer.center().x - reading_row.center().x).abs() <= px(2.),
        "restored composer lost horizontal centering at {dimensions:?}: restored={restored_composer:?}, active={active_composer:?}, reading_row={reading_row:?}"
    );

    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_composer_and_selection_bar_stay_horizontally_centered() {
    assert_composer_and_selection_bar_centered(
        size(
            nsh_terminal::DevicePixels(1440),
            nsh_terminal::DevicePixels(800),
        ),
        true,
    )
    .await;
    assert_composer_and_selection_bar_centered(
        size(
            nsh_terminal::DevicePixels(720),
            nsh_terminal::DevicePixels(640),
        ),
        false,
    )
    .await;
}

async fn desktop_baka_panel_guards_unsaved_discovery_navigation() {
    let mut fixture = Fixture::open().await;
    let client = fixture.client().await;
    let baka = mutate(&client, "openBaka", json!({})).await;
    fixture.session = baka["sessionId"].as_str().unwrap().to_owned();
    client.close().await.unwrap();
    let app = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1440),
            nsh_terminal::DevicePixels(900),
        ),
        nsh_core::platform::Appearance::Dark,
    )
    .await;
    app.control("Baka").await;
    app.press_panel_control("Toggle right panel").await;
    app.press_panel_control("Proactive discovery").await;
    app.press_panel_control("Check schedule").await;
    app.press("Fixed interval").await;
    app.press("Open settings").await;
    app.press("Keep editing").await;
    for item in ["Memory", "Notes"] {
        app.press("Baka").await;
        app.press(item).await;
        app.press("Keep editing").await;
    }
    app.press("Stage").await;
    app.press("Discard changes").await;
    app.control("Quick terminal").await;
    app.close().await;
    fixture.finish().await;
}

async fn desktop_baka_panel_defers_read_until_the_message_is_revealed() {
    let mut fixture = Fixture::open().await;
    let client = fixture.client().await;
    let baka = mutate(&client, "openBaka", json!({})).await;
    fixture.session = baka["sessionId"].as_str().unwrap().to_owned();
    // An offscreen AppKit window is never key. Exercise receipt delivery with
    // NSH's focused virtual window and the same live Host as the native cases.
    let runtime = tokio::runtime::Handle::current();
    let bindings = Bindings::new(fixture.client().await, runtime.clone());
    let mut config =
        maka_workbench::configuration(bindings.registry(Some(fixture.session.clone())), runtime);
    config.assets = Some(bindings.assets());
    config.chunk_loader = Some(bindings.chunk_loader());
    config.viewport = size(px(804.), px(820.));
    config.environment.os = nsh_core::platform::Os::MacOs;
    config.environment.idiom = nsh_core::platform::Idiom::Desktop;
    config.environment.lifecycle = nsh_core::platform::Lifecycle::Active;
    let (_active, receiver) = watch::channel(true);
    config.context = config
        .context
        .with(bindings.reload())
        .with(maka_workbench::Foreground(receiver));
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_until(
        "Baka chat and composer",
        super::support::WAIT_TIMEOUT,
        |screen| {
            screen.matches("id:baka-capsule").unwrap()
                && screen
                    .matches("role:button[Focus message composer]")
                    .unwrap()
        },
    )
    .unwrap();
    let toggle = "id:baka-panel-toggle";
    app.wait_for(toggle).unwrap();
    app.press(toggle).unwrap();
    app.wait_for("id:baka-panel-details").unwrap();
    app.press("id:baka-panel-details").unwrap();
    app.wait_for("role:tab[Links]").unwrap();
    mutate(&client, "send", json!({
        "sessionId":fixture.session,
        "backend":{"kind":"model","connectionId":fixture.selection["connectionId"],"modelId":fixture.selection["modelId"]},
        "message":"Link the report."
    })).await;
    fixture.next_request().await.tool_call("SendUser", json!({
        "messageId":"panel-report","messages":[{"text":"[Release report](https://example.org/report)"}]
    })).await;
    fixture
        .next_request()
        .await
        .tool_call("sleep", json!({}))
        .await;
    fixture.idle(&client, &fixture.session).await;
    let link = "role:link[Release report, Web page, Assistant]";
    app.wait_for(link).unwrap();
    let head = || {
        client.query(
            "agent",
            "bakaOutbox",
            json!({"limit":0,"sessionId":fixture.session}),
        )
    };
    app.hover(link).unwrap();
    let jump = "role:button[Jump to message · Release report]";
    app.wait_for(jump).unwrap();
    let unseen = head().await.unwrap();
    assert_eq!(unseen["through"], 1);
    assert_eq!(unseen["readThrough"], 0);
    app.press(jump).unwrap();
    app.wait_for_gone("id:baka-panel-details", Duration::from_secs(2))
        .unwrap();
    tokio::time::timeout(super::support::WAIT_TIMEOUT, async {
        while head().await.unwrap()["readThrough"] != 1 {
            app.run_for(Duration::from_millis(16)).unwrap();
        }
    })
    .await
    .expect("revealed reply stayed unread");
    drop(app);
    bindings.close().await.unwrap();
    client.close().await.unwrap();
    fixture.finish().await;
}

/// Native cases run on the process main thread, required by AppKit.
async fn desktop_undocked_sidebar_task_and_room_creation() {
    let mut fixture = Fixture::open().await;
    let client = fixture.client().await;
    let room = mutate(
        &client,
        "create",
        json!({
            "kind": "room", "title": "Planning room", "labels": [],
            "workspace": {"kind": "session", "sessionId": fixture.session},
        }),
    )
    .await;
    assert_eq!(room["kind"], "created", "{room}");
    let baka = mutate(&client, "openBaka", json!({})).await;
    mutate(
        &client,
        "changeBakaWorkItem",
        json!({"kind":"adopt","sessionId":fixture.session}),
    )
    .await;
    mutate(&client, "send", json!({
        "sessionId":fixture.session, "message":"Check the plan",
        "backend":{"kind":"model","connectionId":fixture.selection["connectionId"],"modelId":fixture.selection["modelId"]}
    })).await;
    let mut worker = fixture.next_request().await;
    fixture.session = baka["sessionId"].as_str().unwrap().to_owned();
    client.close().await.unwrap();

    let desktop = Desktop::open(&fixture, &fixture.address).await;
    let task = "NSH real Agent, In progress";
    let row = desktop.control(task).await;
    desktop.press_panel_control("Toggle right panel").await;
    desktop.press("Expand session browser").await;
    let drawer_row = desktop
        .until("task did not appear in the sidebar drawer", || {
            desktop
                .controls(task)
                .into_iter()
                .find(|item| item.left() < px(240.))
        })
        .await;
    assert_eq!(drawer_row.size.width, row.size.width);
    desktop.click_with(
        drawer_row.center(),
        MouseButton::Left,
        native!(Modifiers { alt: true }),
    );
    desktop.control("Close side pane").await;
    desktop
        .until(
            "drawer stayed open after opening the task beside Baka",
            || desktop.controls("Planning room").is_empty().then_some(()),
        )
        .await;
    desktop.press("Close side pane").await;
    desktop
        .press_until("Planning room", "Mention a session")
        .await;
    desktop.press("New conversation").await;
    desktop.control("Choose composer workspace").await;
    desktop.target_after(None).await;
    desktop
        .choose_folder(&fixture.directory.path().join("workspace"))
        .await;
    desktop.control("Focus message composer").await;
    assert!(desktop.controls("Mention a session").is_empty());
    desktop.close().await;
    worker.delta("Checked").await;
    worker.finish().await;
    fixture.finish().await;
}

async fn desktop_new_conversation_leaves_the_direct_draft() {
    let mut fixture = Fixture::open().await;
    let client = fixture.client().await;
    let baka = mutate(&client, "openBaka", json!({})).await;
    fixture.session = baka["sessionId"].as_str().unwrap().to_owned();
    client
        .set_recent_workspace(
            fixture
                .directory
                .path()
                .join("workspace")
                .to_str()
                .unwrap()
                .to_owned(),
        )
        .await
        .unwrap();
    client.close().await.unwrap();

    let desktop = Desktop::open(&fixture, &fixture.address).await;
    let open_task = || async {
        desktop.press_panel_control("Toggle right panel").await;
        desktop.press_panel_control("New task").await;
        desktop.control("Back to Baka").await;
    };
    open_task().await;
    desktop.press("Focus message composer").await;
    desktop.type_text("UNSENT_DIRECT_TASK").await;
    desktop.press("New conversation").await;
    desktop
        .until("the sidebar button kept the Direct task active", || {
            (desktop.controls("Back to Baka").is_empty()
                && desktop.platform.editor_text().as_deref() == Some(""))
            .then_some(())
        })
        .await;
    desktop.type_text("UNSENT_CHAT").await;

    desktop.press("Baka · Ready").await;
    open_task().await;
    desktop.expect_text("UNSENT_DIRECT_TASK").await;
    desktop.key("n", true);
    desktop.expect_text("UNSENT_CHAT").await;
    assert!(desktop.controls("Back to Baka").is_empty());
    assert_eq!(fixture.request_count(), 0);
    desktop.close().await;
    fixture.finish().await;
}

async fn desktop_room_notifications_reach_badge_and_honor_mute() {
    use nsh_core::{
        Command, EventKind, EventPayload, MountBatch, MountItem, PayloadValue, ROOT_ID,
        notifications::{NotificationCommand, NotificationEvent},
        platform::{Idiom, Os},
    };

    fn notifications(screen: &nsh_testing::Screen) -> Vec<NotificationCommand> {
        screen
            .commands()
            .iter()
            .filter_map(|(_, command)| match command {
                Command::Notification(command) => Some(command.clone()),
                _ => None,
            })
            .collect()
    }

    fn room_shows(screen: &nsh_testing::Screen) -> Vec<(String, String)> {
        notifications(screen)
            .into_iter()
            .filter_map(|command| match command {
                NotificationCommand::Show { notification, .. }
                    if notification.title == "Probe room" =>
                {
                    Some((notification.title, notification.body))
                }
                _ => None,
            })
            .collect()
    }

    fn badge(screen: &nsh_testing::Screen) -> Option<u32> {
        notifications(screen)
            .into_iter()
            .rev()
            .find_map(|command| match command {
                NotificationCommand::SetBadge(count) => Some(count),
                _ => None,
            })
    }

    fn wait(
        app: &mut nsh_testing::Headless,
        label: &str,
        ready: impl Fn(&nsh_testing::Screen) -> bool,
    ) {
        app.wait_until(label, super::support::WAIT_TIMEOUT, ready)
            .unwrap_or_else(|error| {
                panic!(
                    "{label}: {error}; notifications={:?}",
                    notifications(app.screen())
                )
            });
    }

    async fn agent_room_message(
        fixture: &mut Fixture,
        client: &Client,
        room_id: &str,
        member: &str,
        text: &str,
        payload: &str,
    ) {
        let sent = mutate(
            client,
            "send",
            json!({"sessionId": room_id, "message": text, "mentions": [member]}),
        )
        .await;
        assert_eq!(sent["kind"], "posted", "{sent}");
        let request = fixture.next_request().await;
        request
            .tool_call(
                "SessionSend",
                json!({"sessionId": room_id, "message": payload}),
            )
            .await;
        let finish = fixture.next_request().await;
        finish.finish().await;
        fixture.idle(client, member).await;
    }

    async fn room_unread_count(client: &Client, room_id: &str) -> u64 {
        let page = client
            .query(
                "agent",
                "list",
                json!({"filter": "all", "position": {"kind": "start"}}),
            )
            .await
            .unwrap();
        page["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == room_id)
            .and_then(|row| row["unreadCount"].as_u64())
            .unwrap()
    }

    async fn wait_room_unread(client: &Client, room_id: &str, expected: u64) {
        tokio::time::timeout(super::support::WAIT_TIMEOUT, async {
            while room_unread_count(client, room_id).await != expected {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("Room unread count did not reach {expected}"));
    }

    let mut fixture = Fixture::open_with_configuration(
        Options {
            session_tools: true,
            ..Options::default()
        },
        |config, _| config["agent"]["toolDiscovery"] = json!(false),
    )
    .await;
    let client = fixture.client().await;
    let room = mutate(
        &client,
        "create",
        json!({
            "kind": "room",
            "title": "Probe room",
            "labels": [],
            "workspace": {"kind": "session", "sessionId": fixture.session},
        }),
    )
    .await;
    assert_eq!(room["kind"], "created", "{room}");
    let room_id = room["session"]["id"].as_str().unwrap().to_owned();
    let created = mutate(
        &client,
        "create",
        json!({
            "title": "Probe responder",
            "labels": [],
            "workspace": {"kind": "session", "sessionId": fixture.session},
            "backend": {
                "kind": "model",
                "connectionId": fixture.selection["connectionId"],
                "modelId": fixture.selection["modelId"],
            },
        }),
    )
    .await;
    let member = created["session"]["id"].as_str().unwrap().to_owned();
    let added = mutate(
        &client,
        "roomManage",
        json!({
            "sessionId": room_id,
            "action": {"kind": "add_members", "memberSessionIds": [member]},
        }),
    )
    .await;
    assert_eq!(added["kind"], "members_added", "{added}");

    let workbench_client = fixture.client_at(&fixture.address).await;
    let bindings = Bindings::new(workbench_client.clone(), tokio::runtime::Handle::current());
    let mut config = maka_workbench::configuration(
        bindings.registry(Some(fixture.session.clone())),
        tokio::runtime::Handle::current(),
    );
    config.assets = Some(bindings.assets());
    config.chunk_loader = Some(bindings.chunk_loader());
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    config.environment.lifecycle = nsh_core::platform::Lifecycle::Active;
    config.environment.notifications = true;
    config.viewport = size(px(960.), px(640.));
    config
        .host
        .set_params(json!({"locale": "en"}).as_object().unwrap().clone());
    let (_foreground, receiver) = watch::channel(true);
    config.context = config
        .context
        .with(bindings.reload())
        .with(maka_workbench::Foreground(receiver));
    let mut app = nsh_testing::Headless::start(config).unwrap();
    let control = app.engine().control();
    let answered = Arc::new(Mutex::new(std::collections::HashSet::new()));
    let seen_permissions = answered.clone();
    app.observe(move |_, batch: &MountBatch| {
        for item in &batch.items {
            let MountItem::Command {
                id: ROOT_ID,
                command: Command::Notification(NotificationCommand::Permission { id, .. }),
            } = item
            else {
                continue;
            };
            if !seen_permissions.lock().unwrap().insert(*id) {
                continue;
            }
            control.dispatch_event(
                ROOT_ID,
                EventKind::Notification,
                EventPayload::Map(vec![
                    (NotificationEvent::ID, PayloadValue::Number(*id as f64)),
                    (
                        NotificationEvent::PERMISSION,
                        PayloadValue::Str("granted".into()),
                    ),
                ]),
            );
        }
    });
    wait(&mut app, "Workbench with Room sidebar", |screen| {
        screen.matches("role:button[Probe room]").unwrap()
    });
    wait(&mut app, "initial zero badge", |screen| {
        badge(screen) == Some(0)
    });
    wait(&mut app, "English settings label", |screen| {
        screen.matches("role:button[Open settings]").unwrap()
    });

    agent_room_message(
        &mut fixture,
        &client,
        &room_id,
        &member,
        "Probe ping",
        "Agent probe reply",
    )
    .await;
    wait_room_unread(&client, &room_id, 1).await;
    wait(&mut app, "Room notification shown", |screen| {
        !room_shows(screen).is_empty()
    });
    let room_notices = room_shows(app.screen());
    assert_eq!(room_notices.len(), 1, "{:?}", notifications(app.screen()));
    assert_eq!(room_notices[0].1, "New messages");

    // A human self-post advances the tail while unread stays the same: no new notice.
    let shown_before = room_shows(app.screen()).len();
    let sent = mutate(
        &client,
        "send",
        json!({"sessionId": room_id, "message": "Self post while unread"}),
    )
    .await;
    assert_eq!(sent["kind"], "posted", "{sent}");
    wait_room_unread(&client, &room_id, 1).await;
    let _ = app.wait_until("quiet after self post", Duration::from_millis(700), |_| {
        false
    });
    assert_eq!(room_shows(app.screen()).len(), shown_before);

    // Muting removes the Room from the badge and suppresses later messages.
    wait(&mut app, "notification badge includes the Room", |screen| {
        badge(screen).is_some_and(|count| count >= 1)
    });
    let badge_before_mute = badge(app.screen()).unwrap();
    let muted = mutate(
        &client,
        "roomManage",
        json!({"sessionId": room_id, "action": {"kind": "set_muted", "muted": true}}),
    )
    .await;
    assert_eq!(muted["kind"], "muted_updated", "{muted}");
    wait(&mut app, "badge drops on mute", |screen| {
        badge(screen) == Some(badge_before_mute - 1)
    });
    agent_room_message(
        &mut fixture,
        &client,
        &room_id,
        &member,
        "Probe ping while muted",
        "Agent muted reply",
    )
    .await;
    wait_room_unread(&client, &room_id, 2).await;
    let _ = app.wait_until("quiet while muted", Duration::from_millis(700), |_| false);
    assert_eq!(room_shows(app.screen()).len(), shown_before);
    assert_eq!(badge(app.screen()), Some(badge_before_mute - 1));

    let unmuted = mutate(
        &client,
        "roomManage",
        json!({"sessionId": room_id, "action": {"kind": "set_muted", "muted": false}}),
    )
    .await;
    assert_eq!(unmuted["kind"], "muted_updated", "{unmuted}");
    wait(&mut app, "badge returns on unmute", |screen| {
        badge(screen) == Some(badge_before_mute)
    });
    let _ = app.wait_until("quiet after unmute", Duration::from_millis(700), |_| false);
    assert_eq!(
        room_shows(app.screen()).len(),
        shown_before,
        "unmuting must not replay old unread notifications"
    );

    // Foreground Room: opening it suppresses notifications for new messages.
    app.press("role:button[Probe room, unread]").unwrap();
    wait(&mut app, "Room view visible", |screen| {
        screen.matches("text:Agent muted reply").unwrap()
    });
    wait_room_unread(&client, &room_id, 0).await;
    agent_room_message(
        &mut fixture,
        &client,
        &room_id,
        &member,
        "Probe ping while viewing",
        "Agent viewed reply",
    )
    .await;
    wait(&mut app, "Room shows the viewed message", |screen| {
        screen.matches("text:Agent viewed reply").unwrap()
    });
    let _ = app.wait_until(
        "quiet while viewing Room",
        Duration::from_millis(700),
        |_| false,
    );
    assert_eq!(
        room_shows(app.screen()).len(),
        shown_before,
        "a foreground Room must not notify for its own new messages"
    );

    drop(app);
    bindings.close().await.unwrap();
    workbench_client.close().await.unwrap();
    client.close().await.unwrap();
    fixture.finish().await;
}

pub(crate) const CASES: &[&str] = &[
    "desktop_baka_panel_guards_unsaved_discovery_navigation",
    "desktop_baka_panel_defers_read_until_the_message_is_revealed",
    "desktop_new_conversation_leaves_the_direct_draft",
    "desktop_undocked_sidebar_task_and_room_creation",
    "desktop_external_agent_satisfies_new_session_connection_prompt",
    "desktop_room_mention_keys_preserve_editor_focus",
    "desktop_room_reply_wakes_an_agent_without_mixing_drafts",
    "desktop_room_notifications_reach_badge_and_honor_mute",
    "desktop_room_scheduled_messages_panel_and_editor",
    "desktop_room_default_responder_switches_routes_and_renders",
    "desktop_settings_page_shell_preserves_state_and_overlays",
    "desktop_remembers_folders_without_restoring_unsent_drafts",
    "desktop_remembers_home_model_across_reopen_and_unavailable_fallback",
    "desktop_composer_click_and_ime_follow_the_text_after_a_mention",
    "desktop_composer_previews_markdown_and_sends_its_source",
    "desktop_retry_preserves_another_clients_newer_draft",
    "desktop_retry_sends_after_transient_draft_save_failure",
    "desktop_creates_only_on_first_submission_and_preserves_the_confirmed_snapshot",
    "desktop_continues_a_failed_run_without_duplicating_the_user_message",
    "desktop_starred_replies_follow_the_session_without_moving_the_toolbar",
    "desktop_history_anchors_keep_the_reader_off_live_output_until_latest",
    #[cfg(target_os = "macos")]
    "desktop_resumes_live_activity_when_scrolling_back_to_latest",
    #[cfg(target_os = "macos")]
    "desktop_scrolling_up_past_tall_markdown_reply_does_not_jump_to_bottom",
    "desktop_sends_a_quoted_correction_in_the_same_conversation",
    "desktop_asks_a_side_question_beside_a_reply",
    "desktop_asks_a_side_question_beside_a_baka_reply",
    "desktop_quotes_a_message_into_the_current_session",
    "desktop_forwards_to_a_new_conversation_in_an_empty_project",
    "desktop_forwards_to_an_unopened_conversation_by_project",
    "desktop_forwards_selected_messages_to_an_open_draft",
    "desktop_pages_a_forwarded_original_without_rewriting_the_draft",
    "desktop_reads_forwarded_steering_from_live_and_forked_history",
    "desktop_forwards_to_a_hot_conversation_while_typing",
    "desktop_retries_forward_after_a_draft_conflict",
    "desktop_steering_freezes_each_message_and_queue_is_one_shot",
    "desktop_file_gestures_preserve_drafts_and_stage_an_image",
    "desktop_composer_large_paste_keeps_controls_on_screen",
    "desktop_composer_and_selection_bar_stay_horizontally_centered",
    "desktop_system_permission_guidance_uses_native_actions_without_paths",
    "desktop_workspace_stage_inspector_worktrees_and_fullscreen_review",
    "desktop_renders_provider_citation_markers_as_clean_inline_chips",
    "desktop_markdown_toc_follows_active_turn_and_jumps_to_headings",
    "desktop_groups_folded_baka_turns_around_the_reply",
    "desktop_copies_individual_baka_reply_blocks",
    "desktop_markdown_toc_loads_an_older_baka_reply",
    "desktop_markdown_toc_tracks_multi_row_turns_and_long_outline",
];

pub(crate) fn run(name: &str) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    match name {
        "desktop_baka_panel_guards_unsaved_discovery_navigation" => {
            runtime.block_on(desktop_baka_panel_guards_unsaved_discovery_navigation())
        }
        "desktop_baka_panel_defers_read_until_the_message_is_revealed" => {
            runtime.block_on(desktop_baka_panel_defers_read_until_the_message_is_revealed())
        }
        "desktop_new_conversation_leaves_the_direct_draft" => {
            runtime.block_on(desktop_new_conversation_leaves_the_direct_draft())
        }
        "desktop_undocked_sidebar_task_and_room_creation" => {
            runtime.block_on(desktop_undocked_sidebar_task_and_room_creation())
        }
        "desktop_external_agent_satisfies_new_session_connection_prompt" => {
            runtime.block_on(desktop_external_agent_satisfies_new_session_connection_prompt())
        }
        "desktop_room_mention_keys_preserve_editor_focus" => {
            runtime.block_on(rooms::desktop_room_mention_keys_preserve_editor_focus())
        }
        "desktop_room_reply_wakes_an_agent_without_mixing_drafts" => {
            runtime.block_on(rooms::desktop_room_reply_wakes_an_agent_without_mixing_drafts())
        }
        "desktop_room_notifications_reach_badge_and_honor_mute" => {
            runtime.block_on(desktop_room_notifications_reach_badge_and_honor_mute())
        }
        "desktop_room_scheduled_messages_panel_and_editor" => {
            runtime.block_on(rooms::desktop_room_scheduled_messages_panel_and_editor())
        }
        "desktop_room_default_responder_switches_routes_and_renders" => {
            runtime.block_on(rooms::desktop_room_default_responder_switches_routes_and_renders())
        }
        "desktop_settings_page_shell_preserves_state_and_overlays" => {
            runtime.block_on(settings::desktop_settings_page_shell_preserves_state_and_overlays())
        }
        "desktop_remembers_folders_without_restoring_unsent_drafts" => {
            runtime.block_on(desktop_remembers_folders_without_restoring_unsent_drafts())
        }
        "desktop_remembers_home_model_across_reopen_and_unavailable_fallback" => {
            runtime.block_on(desktop_remembers_home_model_across_reopen_and_unavailable_fallback())
        }
        "desktop_composer_click_and_ime_follow_the_text_after_a_mention" => {
            runtime.block_on(desktop_composer_click_and_ime_follow_the_text_after_a_mention())
        }
        "desktop_composer_previews_markdown_and_sends_its_source" => {
            runtime.block_on(desktop_composer_previews_markdown_and_sends_its_source())
        }
        "desktop_retry_preserves_another_clients_newer_draft" => {
            runtime.block_on(desktop_retry_preserves_another_clients_newer_draft())
        }
        "desktop_retry_sends_after_transient_draft_save_failure" => {
            runtime.block_on(desktop_retry_sends_after_transient_draft_save_failure())
        }
        "desktop_creates_only_on_first_submission_and_preserves_the_confirmed_snapshot" => runtime
            .block_on(
                desktop_creates_only_on_first_submission_and_preserves_the_confirmed_snapshot(),
            ),
        "desktop_continues_a_failed_run_without_duplicating_the_user_message" => {
            runtime.block_on(desktop_continues_a_failed_run_without_duplicating_the_user_message())
        }
        "desktop_starred_replies_follow_the_session_without_moving_the_toolbar" => runtime
            .block_on(desktop_starred_replies_follow_the_session_without_moving_the_toolbar()),
        "desktop_history_anchors_keep_the_reader_off_live_output_until_latest" => {
            runtime.block_on(desktop_history_anchors_keep_the_reader_off_live_output_until_latest())
        }
        #[cfg(target_os = "macos")]
        "desktop_resumes_live_activity_when_scrolling_back_to_latest" => {
            runtime.block_on(desktop_resumes_live_activity_when_scrolling_back_to_latest())
        }
        #[cfg(target_os = "macos")]
        "desktop_scrolling_up_past_tall_markdown_reply_does_not_jump_to_bottom" => runtime
            .block_on(desktop_scrolling_up_past_tall_markdown_reply_does_not_jump_to_bottom()),
        "desktop_sends_a_quoted_correction_in_the_same_conversation" => {
            runtime.block_on(desktop_sends_a_quoted_correction_in_the_same_conversation())
        }
        "desktop_asks_a_side_question_beside_a_reply" => {
            runtime.block_on(desktop_asks_a_side_question_beside_a_reply())
        }
        "desktop_asks_a_side_question_beside_a_baka_reply" => {
            runtime.block_on(desktop_asks_a_side_question_beside_a_baka_reply())
        }
        "desktop_quotes_a_message_into_the_current_session" => {
            runtime.block_on(desktop_quotes_a_message_into_the_current_session())
        }
        "desktop_forwards_to_a_new_conversation_in_an_empty_project" => {
            runtime.block_on(desktop_forwards_to_a_new_conversation_in_an_empty_project())
        }
        "desktop_forwards_to_an_unopened_conversation_by_project" => {
            runtime.block_on(desktop_forwards_to_an_unopened_conversation_by_project())
        }
        "desktop_forwards_selected_messages_to_an_open_draft" => {
            runtime.block_on(desktop_forwards_selected_messages_to_an_open_draft())
        }
        "desktop_pages_a_forwarded_original_without_rewriting_the_draft" => {
            runtime.block_on(desktop_pages_a_forwarded_original_without_rewriting_the_draft())
        }
        "desktop_reads_forwarded_steering_from_live_and_forked_history" => {
            runtime.block_on(desktop_reads_forwarded_steering_from_live_and_forked_history())
        }
        "desktop_forwards_to_a_hot_conversation_while_typing" => {
            runtime.block_on(desktop_forwards_to_a_hot_conversation_while_typing())
        }
        "desktop_retries_forward_after_a_draft_conflict" => {
            runtime.block_on(desktop_retries_forward_after_a_draft_conflict())
        }
        "desktop_steering_freezes_each_message_and_queue_is_one_shot" => {
            runtime.block_on(desktop_steering_freezes_each_message_and_queue_is_one_shot())
        }
        "desktop_file_gestures_preserve_drafts_and_stage_an_image" => {
            runtime.block_on(desktop_file_gestures_preserve_drafts_and_stage_an_image())
        }
        "desktop_composer_large_paste_keeps_controls_on_screen" => {
            runtime.block_on(desktop_composer_large_paste_keeps_controls_on_screen())
        }
        "desktop_composer_and_selection_bar_stay_horizontally_centered" => {
            runtime.block_on(desktop_composer_and_selection_bar_stay_horizontally_centered())
        }
        "desktop_system_permission_guidance_uses_native_actions_without_paths" => {
            runtime.block_on(desktop_system_permission_guidance_uses_native_actions_without_paths())
        }
        "desktop_workspace_stage_inspector_worktrees_and_fullscreen_review" => {
            runtime.block_on(desktop_workspace_stage_inspector_worktrees_and_fullscreen_review())
        }
        "desktop_renders_provider_citation_markers_as_clean_inline_chips" => {
            runtime.block_on(desktop_renders_provider_citation_markers_as_clean_inline_chips())
        }
        "desktop_markdown_toc_follows_active_turn_and_jumps_to_headings" => {
            runtime.block_on(desktop_markdown_toc_follows_active_turn_and_jumps_to_headings())
        }
        "desktop_groups_folded_baka_turns_around_the_reply" => {
            runtime.block_on(desktop_groups_folded_baka_turns_around_the_reply())
        }
        "desktop_copies_individual_baka_reply_blocks" => {
            runtime.block_on(desktop_copies_individual_baka_reply_blocks())
        }
        "desktop_markdown_toc_loads_an_older_baka_reply" => {
            runtime.block_on(desktop_markdown_toc_loads_an_older_baka_reply())
        }
        "desktop_markdown_toc_tracks_multi_row_turns_and_long_outline" => {
            runtime.block_on(desktop_markdown_toc_tracks_multi_row_turns_and_long_outline())
        }
        other => panic!("unknown native desktop case: {other}"),
    }
}
