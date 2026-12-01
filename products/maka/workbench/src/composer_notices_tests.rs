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
    atomic::{AtomicBool, Ordering},
};

#[nsh_core::element::class]
struct NoticesHost {
    requested: std::cell::Cell<bool>,
    granted: Arc<AtomicBool>,
}
#[nsh_core::element::class]
impl NoticesHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    pub fn dictation_microphone_status(&self) -> String {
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

    pub fn message_dictation(&self) -> Result<(), String> {
        Err("Reached the fixture recorder".into())
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn start(idiom: Idiom) -> Headless {
    start_with_microphone(idiom, Arc::default())
}

fn start_with_microphone(idiom: Idiom, granted: Arc<AtomicBool>) -> Headless {
    let mut registry = crate::bindings::ui_registry();
    registry.value("host", move || {
        Instance::new(NoticesHost {
            requested: Default::default(),
            granted: granted.clone(),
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
            os: Os::MacOs,
            idiom,
            native_focus_scopes: true,
            fallback_key_bindings: true,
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

#[test]
fn microphone_permission_keeps_composer_editable_and_sendable() {
    let granted = Arc::new(AtomicBool::new(false));
    let mut app = start_with_microphone(Idiom::Desktop, granted.clone());
    app.wait_for("label:Send message").unwrap();
    app.press_key("f9").unwrap();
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
    let focus = |app: &mut Headless, focused| {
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
    };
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
}
