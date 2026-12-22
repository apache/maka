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

use std::path::Path;

use nsh_core::{
    Command, Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct PromptDialogHost;

#[nsh_core::element::class]
impl PromptDialogHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn refresh_directory(&self) {}

    pub fn notify_network_change(&self) {}

    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        vec![]
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn start_fixture(os: Os, idiom: Idiom) -> nsh_testing::Headless {
    nsh_testing::Headless::start(fixture(os, idiom)).unwrap()
}

fn fixture(os: Os, idiom: Idiom) -> nsh_engine::EngineConfig {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(PromptDialogHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/prompt-dialogs.tsx")
            .canonicalize()
            .unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(manifest_dir.join("../../..")),
        ..Default::default()
    })
    .unwrap();
    nsh_engine::EngineConfig {
        viewport: Size::new(px(900.0), px(700.0)),
        environment: Environment {
            os,
            idiom,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    }
}

fn selection_commands(app: &nsh_testing::Headless) -> Vec<(u32, u32)> {
    app.screen()
        .commands()
        .iter()
        .filter_map(|(_, cmd)| match cmd {
            Command::SetSelection { start, end } => Some((*start, *end)),
            _ => None,
        })
        .collect()
}

#[test]
fn controlled_dialog_keeps_its_modal_scope_through_exit() {
    use std::time::{Duration, SystemTime};
    let mut config = fixture(Os::MacOs, Idiom::Desktop);
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("Modal gone").unwrap();
    for reason in ["cancel", "backdropPress", "swipe"] {
        app.press("role:button[Show modal]").unwrap();
        app.wait_for("Controlled modal").unwrap();
        app.run_for(Duration::from_millis(300)).unwrap();
        match reason {
            "cancel" => app.press_key("escape").unwrap(),
            "backdropPress" => app.press("id:scrim").unwrap(),
            _ => {
                let id = app.screen().id("id:controlled").unwrap();
                app.engine().control().dispatch_event(
                    id,
                    nsh_core::EventKind::RequestClose,
                    nsh_core::EventPayload::Map(vec![(
                        "reason",
                        nsh_core::PayloadValue::Str("swipe".into()),
                    )]),
                );
            }
        }
        app.run_for(Duration::from_millis(75)).unwrap();
        assert!(app.shows("Controlled modal"));
        assert!(app.screen().matches("id:scrim").unwrap());
        app.run_for(Duration::from_millis(100)).unwrap();
        assert!(app.shows("Modal gone"));
        assert!(app.shows(reason));
        assert!(!app.shows("Controlled modal"));
        assert!(!app.screen().matches("id:scrim").unwrap());
    }
}

#[test]
fn prompt_dialogs_emit_static_top_selection_once_and_do_not_resend_on_edits() {
    let mut app = start_fixture(Os::MacOs, Idiom::Desktop);
    app.wait_for("role:button[Open compact]").unwrap();

    for (open_btn, input_label, save_btn, result_prefix) in [
        (
            "role:button[Open compact]",
            "label:One-time compaction prompt",
            "role:button[Compact now]",
            "text:/^compact:/",
        ),
        (
            "role:button[Open compaction]",
            "label:Conversation compaction prompt",
            "role:button[Save conversation compaction prompt]",
            "text:/^compaction:/",
        ),
        (
            "role:button[Open system]",
            "label:Session prompt",
            "role:button[Save session prompt]",
            "text:/^system:/",
        ),
    ] {
        app.clear_commands();
        app.press(open_btn).unwrap();
        app.wait_for(input_label).unwrap();
        assert_eq!(
            selection_commands(&app),
            vec![(0, 0)],
            "{open_btn} must emit SetSelection(0, 0) exactly once on initial mount"
        );
        // Editing without clicking proves desktop autoFocus succeeded and that
        // controlled value updates never resend SetSelection(0, 0).
        app.clear_commands();
        app.press_keys(&["a", "b", "c"]).unwrap();
        assert!(
            selection_commands(&app).is_empty(),
            "{open_btn} must not resend SetSelection when draft changes"
        );
        let after = app
            .screen()
            .input_text(input_label)
            .unwrap()
            .unwrap()
            .to_owned();
        assert!(
            after.contains("abc"),
            "{open_btn} should auto-focus on desktop (got {after:?})"
        );

        app.press(save_btn).unwrap();
        app.wait_for(result_prefix).unwrap();
    }
}

#[test]
fn prompt_dialogs_skip_autofocus_on_touch_idioms() {
    let mut app = start_fixture(Os::Ios, Idiom::Phone);
    app.wait_for("role:button[Open compact]").unwrap();

    app.press("role:button[Open compact]").unwrap();
    app.wait_for("label:One-time compaction prompt").unwrap();
    app.press_keys(&["x", "y", "z"]).unwrap();
    let value = app
        .screen()
        .input_text("label:One-time compaction prompt")
        .unwrap()
        .unwrap()
        .to_owned();
    assert!(
        !value.contains("xyz"),
        "CompactDialog must not auto-focus on touch idioms (got {value:?})"
    );
}

#[test]
fn quick_library_snippets_keep_visible_label_and_multiline_save() {
    let mut app = start_fixture(Os::MacOs, Idiom::Desktop);

    app.wait_for("role:button[Open snippets]").unwrap();
    app.press("role:button[Open snippets]").unwrap();
    app.wait_for("role:button[Add to Snippets]").unwrap();
    app.press("role:button[Add to Snippets]").unwrap();

    // Visible label "Content" remains rendered above the multiline snippet editor.
    app.wait_for("text:Content").unwrap();
    app.type_text("label:Name", "Multi-line snippet").unwrap();
    app.type_text("label:Content", "line one\nline two")
        .unwrap();
    app.press("role:button[Save]").unwrap();

    app.wait_for(r#"text:snippet:"line one\nline two""#)
        .unwrap();
}
