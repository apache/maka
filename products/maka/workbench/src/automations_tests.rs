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

#[nsh_core::element::class]
struct AutomationsHost;
#[nsh_core::element::class]
impl AutomationsHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start(width: f32, height: f32) -> Headless {
    let mut registry = crate::bindings::ui_registry();
    registry.value("host", || Instance::new(AutomationsHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: std::path::Path::new("tests/fixtures/automations.tsx")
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
        viewport: Size::new(px(width), px(height)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    Headless::start(config).unwrap()
}

#[test]
fn automations_workspace_renders_master_detail_triggers_run_now_clears_finished_and_creates_with_steering()
 {
    let mut app = start(1100.0, 760.0);

    // Master-detail shows both list and selected detail with run history and Run now.
    app.wait_for("text:Daily PR digest").unwrap();
    app.wait_for("text:Delivered summary to Core Refactor")
        .unwrap();
    app.press("role:button[Run now]").unwrap();
    app.wait_for("text:trigger_now:t-active").unwrap();

    // Finished tab shows one-click Clear finished with inline confirmation.
    app.press("role:tab[Finished]").unwrap();
    app.wait_for("text:2 finished").unwrap();
    app.press("role:button[Clear finished]").unwrap();
    app.wait_for("text:Delete 2 finished automations?").unwrap();
    app.press("role:button[Clear finished]").unwrap();
    app.wait_for("text:clear_finished:2").unwrap();
    app.wait_for("text:No finished automations").unwrap();

    // New automation defaults to steering delivery, derives title from message, opens searchable session picker, and supports script dry-run.
    app.press("role:button[New automation]").unwrap();
    app.wait_for("role:button[Save]").unwrap();
    app.press("role:button[Conversation]").unwrap();
    app.wait_for("role:button[Core Refactor]").unwrap();
    app.press("role:button[Core Refactor]").unwrap();
    app.press("role:tab[Script condition]").unwrap();
    app.type_text("label:Script condition", "console.log(true);")
        .unwrap();
    app.press("role:button[Test script]").unwrap();
    app.wait_for("text:Matched (true) — will trigger").unwrap();
    app.wait_for("text:status=ready\ntrue").unwrap();

    // Switch back to Repeating and save with empty title -> auto-title + steering.
    app.press("role:tab[Repeating]").unwrap();
    app.type_text(
        "label:Message to send",
        "Check nightly builds and report failures",
    )
    .unwrap();
    app.press("role:button[Save]").unwrap();
    app.wait_for("text:create:Check nightly builds and report failures:steering")
        .unwrap();
}
