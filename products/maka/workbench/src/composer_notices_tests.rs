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

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use nsh_testing::Headless;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[derive(Clone, Copy)]
enum RecorderMode {
    FailStart,
    RetryThenSucceed,
    NoAudioRecorded,
    NoMicrophone,
    WindowsDenied,
}

#[nsh_core::element::class]
struct FixtureDictation {
    mode: RecorderMode,
    attempts: AtomicUsize,
}
#[nsh_core::element::class]
impl FixtureDictation {
    pub fn start(
        &self,
        _connection: Option<serde_json::Value>,
        _quick_launcher: Option<bool>,
    ) -> Result<bool, String> {
        if matches!(self.mode, RecorderMode::WindowsDenied) {
            return Err("dictation.error.microphone_permission_denied".into());
        }
        Ok(true)
    }

    pub fn level(&self) -> f64 {
        0.5
    }

    pub fn cancel(&self) {}

    pub fn finish(&self) -> Result<String, String> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        match self.mode {
            RecorderMode::NoMicrophone => Err("dictation.error.no_microphone".into()),
            RecorderMode::NoAudioRecorded => Err("dictation.error.no_audio_recorded".into()),
            RecorderMode::RetryThenSucceed if attempt == 0 => Err("Offline".into()),
            _ => Ok(" dictated".into()),
        }
    }
}

#[nsh_core::element::class]
struct NoticesHost {
    requested: std::cell::Cell<bool>,
    granted: Arc<AtomicBool>,
    recorder_mode: RecorderMode,
}
#[nsh_core::element::class]
impl NoticesHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    pub fn dictation_microphone_status(&self) -> String {
        if matches!(self.recorder_mode, RecorderMode::WindowsDenied) {
            return "checkOnStart".into();
        }
        if self.granted.load(Ordering::SeqCst) {
            "granted"
        } else if self.requested.get() {
            "denied"
        } else {
            "notDetermined"
        }
        .into()
    }

    pub fn authorize_dictation_microphone(&self) {
        self.requested.set(true);
    }

    pub fn legacy_dictation_key(&self) -> bool {
        true
    }

    pub fn query(
        &self,
        _domain: String,
        _name: String,
        _args: serde_json::Value,
    ) -> Vec<serde_json::Value> {
        Vec::new()
    }

    pub fn message_dictation(&self) -> Result<Instance<FixtureDictation>, String> {
        match self.recorder_mode {
            RecorderMode::FailStart => Err("Reached the fixture recorder".into()),
            mode => Ok(Instance::new(FixtureDictation {
                mode,
                attempts: AtomicUsize::new(0),
            })),
        }
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn start(idiom: Idiom) -> Headless {
    start_with_host(idiom, Arc::default(), RecorderMode::FailStart)
}

fn start_with_microphone(idiom: Idiom, granted: Arc<AtomicBool>) -> Headless {
    start_with_host(idiom, granted, RecorderMode::FailStart)
}

fn start_with_host(
    idiom: Idiom,
    granted: Arc<AtomicBool>,
    recorder_mode: RecorderMode,
) -> Headless {
    let mut registry = crate::bindings::ui_registry();
    registry.class::<FixtureDictation>();
    registry.value("host", move || {
        Instance::new(NoticesHost {
            requested: Default::default(),
            granted: granted.clone(),
            recorder_mode,
        })
    });
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: std::path::Path::new("tests/fixtures/composer-notices.tsx")
            .canonicalize()
            .unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")),
        ..Default::default()
    })
    .unwrap();
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(900.0), px(700.0)),
        environment: Environment {
            os: if matches!(recorder_mode, RecorderMode::WindowsDenied) {
                Os::Windows
            } else {
                Os::MacOs
            },
            idiom,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    Headless::start(config).unwrap()
}

fn assert_main_composer_deduplicates_blocks(idiom: Idiom) {
    let mut app = start(idiom);

    // 1. Workspace block: owned by request InlineCallout, never duplicated in Composer.
    app.wait_for("text:The workspace for this task is unavailable.")
        .unwrap();
    assert_eq!(
        app.screen()
            .count("text:The workspace for this task is unavailable.")
            .unwrap(),
        1
    );
    assert!(!app.screen().enabled("label:Send message").unwrap());

    // 2. Real attachment intake -> uploading -> failed flow through createAttachmentDraft:
    //    Before any tray row exists, Composer owns the preparing hint.
    app.press_key("f2").unwrap();
    app.wait_for("text:Preparing attachments… You can keep typing.")
        .unwrap();
    assert_eq!(
        app.screen()
            .count("text:Preparing attachments… You can keep typing.")
            .unwrap(),
        1
    );
    assert!(!app.screen().enabled("label:Send message").unwrap());

    //    Once the intake emits an uploading row while still open, DraftAttachments owns
    //    progress and Composer must drop the preparing hint immediately.
    app.press_key("f6").unwrap();
    app.wait_for("text:Confirming upload…").unwrap();
    assert_eq!(app.screen().count("text:Confirming upload…").unwrap(), 1);
    assert_eq!(
        app.screen()
            .count("text:Preparing attachments… You can keep typing.")
            .unwrap(),
        0
    );
    assert_eq!(
        app.screen()
            .count("text:Uploading attachments… Your typing is kept.")
            .unwrap(),
        0
    );
    assert!(!app.screen().enabled("label:Send message").unwrap());

    //    Failed upload row stays owned by DraftAttachments, not repeated in Composer.
    app.press_key("f7").unwrap();
    app.wait_for("text:Disk read failed").unwrap();
    assert_eq!(app.screen().count("text:Disk read failed").unwrap(), 1);
    assert_eq!(
        app.screen()
            .count("text:Remove the failed attachment or choose it again.")
            .unwrap(),
        0
    );
    assert!(!app.screen().enabled("label:Send message").unwrap());

    // 3. Draft block: owned by Composer shelf (desktop) / warning row (terminal), appears once.
    app.press_key("f3").unwrap();
    app.wait_for(
        "text:This conversation is archived. Restore it in Sessions to send; your draft is kept.",
    )
    .unwrap();
    assert_eq!(
        app.screen()
            .count(
                "text:This conversation is archived. Restore it in Sessions to send; your draft is kept."
            )
            .unwrap(),
        1
    );
    assert!(!app.screen().enabled("label:Send message").unwrap());
}

#[test]
fn desktop_composer_renders_each_send_block_only_in_its_owning_surface() {
    assert_main_composer_deduplicates_blocks(Idiom::Desktop);
}

#[test]
fn terminal_composer_renders_each_send_block_only_in_its_owning_surface() {
    assert_main_composer_deduplicates_blocks(Idiom::Terminal);
}

#[test]
fn compact_composer_renders_owned_blocks_immediately_without_duplicating_workspace_callout() {
    let mut app = start(Idiom::Desktop);
    app.wait_for("label:Send message").unwrap();
    app.press_key("f4").unwrap();
    app.wait_for("label:Ask Maka").unwrap();

    // Workspace block stays only in request; submitting does not duplicate it or send.
    assert_eq!(
        app.screen()
            .count("text:The workspace for this task is unavailable.")
            .unwrap(),
        1
    );
    app.submit("label:Ask Maka").unwrap();
    assert!(app.settle());
    assert_eq!(
        app.screen()
            .count("text:The workspace for this task is unavailable.")
            .unwrap(),
        1
    );
    assert!(app.screen().matches("text:submissions:0").unwrap());

    // Recovering draft block is shown immediately (CompactComposer has no toolbar spinner).
    app.press_key("f8").unwrap();
    app.wait_for("text:Checking send status…").unwrap();
    assert_eq!(app.screen().count("text:Checking send status…").unwrap(), 1);
    app.submit("label:Ask Maka").unwrap();
    assert!(app.settle());
    assert!(app.screen().matches("text:submissions:0").unwrap());

    // Attachments block shows once in CompactComposer because it has no DraftAttachments tray.
    app.press_key("f2").unwrap();
    app.press_key("f7").unwrap();
    app.wait_for("text:Remove the failed attachment or choose it again.")
        .unwrap();
    assert_eq!(
        app.screen()
            .count("text:Remove the failed attachment or choose it again.")
            .unwrap(),
        1
    );
    app.submit("label:Ask Maka").unwrap();
    assert!(app.settle());
    assert!(app.screen().matches("text:submissions:0").unwrap());

    // Once unblocked, submitting the same input dispatches normally.
    app.press_key("f5").unwrap();
    app.submit("label:Ask Maka").unwrap();
    app.wait_for("text:submissions:1").unwrap();
}

fn focus(app: &mut Headless, focused: bool) {
    use nsh_core::{
        EventKind, EventPayload,
        desktop::{WindowEvent, WindowState},
    };
    let root = app
        .screen()
        .commands()
        .iter()
        .find_map(|(id, command)| {
            if let nsh_core::Command::Desktop(command) = command
                && let nsh_core::desktop::DesktopCommand::OpenWindow(open) = command.as_ref()
                && open.options.id == "main"
            {
                Some(*id)
            } else {
                None
            }
        })
        .unwrap_or(nsh_core::ROOT_ID);
    let mut state = WindowState::default();
    state.focused = focused;
    app.engine().control().dispatch_event(
        root,
        EventKind::Window,
        EventPayload::Window(Box::new(WindowEvent::State(Box::new(state)))),
    );
    assert!(app.settle());
}

#[test]
fn microphone_permission_keeps_composer_editable_and_sendable() {
    let granted = Arc::new(AtomicBool::new(false));
    let mut app = start_with_microphone(Idiom::Desktop, granted.clone());
    app.wait_for("label:Send message").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("label:Dictate a message").unwrap();
    app.type_text("label:Message composer", " draft").unwrap();
    app.press_key("mod+left").unwrap();
    app.press_key("right").unwrap();
    app.press("label:Dictate a message").unwrap();
    app.wait_for("label:Allow").unwrap();
    assert!(app.screen().enabled("label:Send message").unwrap());
    // A simultaneous draft warning shares the shelf without replacing the permission action.
    app.press_key("f3").unwrap();
    app.wait_for(
        "text:This conversation is archived. Restore it in Sessions to send; your draft is kept.",
    )
    .unwrap();
    assert!(app.screen().enabled("label:Allow").unwrap());
    app.press_key("f5").unwrap();
    app.press("label:Allow").unwrap();
    app.wait_for("label:Open System Settings").unwrap();
    app.press("label:Open System Settings").unwrap();
    assert!(app.screen().enabled("label:Open System Settings").unwrap());

    focus(&mut app, false);
    granted.store(true, Ordering::SeqCst);
    assert!(app.screen().enabled("label:Open System Settings").unwrap());
    focus(&mut app, true);
    assert!(!app.screen().matches("label:Open System Settings").unwrap());
    app.press_key("x").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:submissions:1").unwrap();
    app.wait_for("text:hxello world draft").unwrap();
    assert!(app.screen().enabled("label:Dictate a message").unwrap());
    let reached_recorder = |app: &Headless| {
        app.screen()
            .texts()
            .iter()
            .any(|text| text.contains("Reached the fixture recorder"))
    };
    assert!(!reached_recorder(&app));
    app.press("label:Dictate a message").unwrap();
    assert!(app.settle());
    assert!(reached_recorder(&app));
    // Dictation errors stay in ComposerShelf and must never block typing or sending.
    assert!(app.screen().enabled("label:Send message").unwrap());
    app.type_text("label:Message composer", "still works")
        .unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:submissions:2").unwrap();
    app.press("label:Dismiss").unwrap();
    assert!(app.settle());
    assert!(!reached_recorder(&app));
}

#[test]
fn dictation_retry_keeps_composer_unblocked_and_allows_retry_or_send() {
    let granted = Arc::new(AtomicBool::new(true));
    let mut app = start_with_host(Idiom::Desktop, granted, RecorderMode::RetryThenSucceed);
    app.wait_for("label:Send message").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("label:Dictate a message").unwrap();

    // Start recording and finish -> first transcription fails into non-blocking retry shelf.
    app.press("label:Dictate a message").unwrap();
    app.wait_for("label:Finish and transcribe").unwrap();
    app.press("label:Finish and transcribe").unwrap();
    app.wait_for("text:Transcription failed").unwrap();
    app.wait_for("text:Offline").unwrap();

    // Bottom toolbar and Enter-to-send remain usable during retry.
    assert!(app.screen().enabled("label:Send message").unwrap());
    assert!(app.screen().enabled("label:Dictate a message").unwrap());
    app.press("label:Retry transcription").unwrap();
    app.wait_for("text:hello world dictated").unwrap();
    assert!(!app.screen().matches("text:Transcription failed").unwrap());

    // Enter still submits while in retry state, and Dismiss clears the shelf.
    app.press("label:Dictate a message").unwrap();
    app.wait_for("label:Finish and transcribe").unwrap();
    app.press("label:Finish and transcribe").unwrap();
    app.wait_for("text:Transcription failed").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:submissions:1").unwrap();
    app.press("label:Dismiss").unwrap();
    assert!(app.settle());
    assert!(!app.screen().matches("text:Transcription failed").unwrap());
}

#[test]
fn dictation_windows_denial_offers_settings_for_desktop_apps() {
    let mut app = start_with_host(Idiom::Desktop, Arc::default(), RecorderMode::WindowsDenied);
    app.wait_for("label:Send message").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("label:Dictate a message").unwrap();
    app.press("label:Dictate a message").unwrap();
    app.wait_for("text:Allow desktop apps to access your microphone in Settings.")
        .unwrap();
    app.press("label:Open settings").unwrap();
    assert!(app.settle());
    assert!(app.screen().enabled("label:Open settings").unwrap());
    focus(&mut app, false);
    focus(&mut app, true);
    assert!(!app.screen().matches("label:Open settings").unwrap());
    assert!(!app.screen().matches("label:Open System Settings").unwrap());
}

#[test]
fn dictation_capture_error_returns_to_idle_with_dismissible_shelf() {
    for (mode, message) in [
        (
            RecorderMode::NoAudioRecorded,
            "text:No microphone audio was recorded.",
        ),
        (
            RecorderMode::NoMicrophone,
            "text:No microphone is connected.",
        ),
    ] {
        let granted = Arc::new(AtomicBool::new(true));
        let mut app = start_with_host(Idiom::Desktop, granted, mode);
        app.wait_for("label:Send message").unwrap();
        app.press_key("f9").unwrap();
        app.wait_for("label:Dictate a message").unwrap();

        app.press("label:Dictate a message").unwrap();
        app.wait_for("label:Finish and transcribe").unwrap();
        app.press("label:Finish and transcribe").unwrap();

        // No-audio errors return directly to idle with a dismissible ComposerShelf error (not retry).
        app.wait_for(message).unwrap();
        assert!(!app.screen().matches("text:Transcription failed").unwrap());
        assert!(!app.screen().matches("label:Retry transcription").unwrap());
        assert!(app.screen().enabled("label:Send message").unwrap());
        assert!(app.screen().enabled("label:Dictate a message").unwrap());

        app.press("label:Dismiss").unwrap();
        assert!(app.settle());
        assert!(!app.screen().matches(message).unwrap());
    }
}

#[test]
fn dictation_retry_after_transcribe_and_send_only_inserts_without_autosending() {
    let granted = Arc::new(AtomicBool::new(true));
    let mut app = start_with_host(Idiom::Desktop, granted, RecorderMode::RetryThenSucceed);
    app.wait_for("label:Send message").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("label:Dictate a message").unwrap();

    // Clear the initial draft so expected === "" when dictation starts.
    app.type_text("label:Message composer", " ").unwrap();
    app.press_key("mod+a").unwrap();
    app.press_key("backspace").unwrap();

    // Start recording and choose "Transcribe and send" (finish(true)) -> fails into retry.
    app.press("label:Dictate a message").unwrap();
    app.wait_for("label:Transcribe and send").unwrap();
    app.press("label:Transcribe and send").unwrap();
    app.wait_for("text:Transcription failed").unwrap();
    app.wait_for("text:Offline").unwrap();

    // User manually types and sends a message during retry, then draft is empty again.
    app.type_text("label:Message composer", "manual reply")
        .unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:submissions:1").unwrap();
    app.press_key("mod+a").unwrap();
    app.press_key("backspace").unwrap();

    // Clicking Retry transcription must only insert into the draft and never auto-send.
    app.press("label:Retry transcription").unwrap();
    app.wait_for("text: dictated").unwrap();
    assert!(!app.screen().matches("text:Transcription failed").unwrap());
    assert!(app.screen().matches("text:submissions:1").unwrap());
}
