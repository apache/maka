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
    Size,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

fn start_dictation_polish_undo() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let sets = vec![
        nsh_base::registry(),
        maka_workbench::bindings::ui_registry(),
    ];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir.join("tests/fixtures/dictation-polish-undo.tsx"),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        ..Default::default()
    })
    .unwrap();
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(640.0), px(420.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("role:button[Focus editor]").unwrap();
    app.press("role:button[Focus editor]").unwrap();
    app.wait_for("text:Editor focused").unwrap();
    app
}

#[test]
fn cmd_z_after_dictation_polish_reverts_to_raw_transcript_in_real_composer_input() {
    let mut app = start_dictation_polish_undo();
    app.wait_for("text:Draft: Prefix ").unwrap();

    // Step 1: Raw transcript lands immediately in the real ComposerInput.
    app.press("role:button[Insert raw dictation]").unwrap();
    app.wait_for("text:Status: raw-inserted").unwrap();
    app.wait_for("text:Draft: Prefix 呃 请帮我测试 maka")
        .unwrap();

    // Step 2: Async polish replaces the raw span as a second isolated undoable transaction.
    app.press("role:button[Apply polished span]").unwrap();
    app.wait_for("text:Status: polish-applied").unwrap();
    app.wait_for("text:Draft: Prefix 请帮我测试 Maka。")
        .unwrap();

    // Step 3: Real Cmd+Z reverts strictly to the raw dictation text (never deleting rawText).
    app.press("role:button[Focus editor]").unwrap();
    app.press_key("cmd+z").unwrap();
    app.wait_for("text:Draft: Prefix 呃 请帮我测试 maka")
        .unwrap();

    // Step 4: A second Cmd+Z reverts back to the pre-dictation draft.
    app.press_key("cmd+z").unwrap();
    app.wait_for("text:Draft: Prefix ").unwrap();
}

#[test]
fn late_polish_never_overwrites_after_epoch_bump_or_manual_edit() {
    let mut app = start_dictation_polish_undo();
    app.press("role:button[Insert raw dictation]").unwrap();
    app.wait_for("text:Status: raw-inserted").unwrap();
    app.wait_for("text:Draft: Prefix 呃 请帮我测试 maka")
        .unwrap();

    // Simulate user manual confirmation or starting a new turn bumping the polish epoch.
    app.press("role:button[Bump polish epoch]").unwrap();
    app.wait_for("text:Status: epoch-bumped").unwrap();

    // Late polish arrives for the superseded epoch and must be skipped.
    app.press("role:button[Apply polished span]").unwrap();
    app.wait_for("text:Status: polish-skipped").unwrap();
    app.wait_for("text:Draft: Prefix 呃 请帮我测试 maka")
        .unwrap();
}
