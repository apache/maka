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

use std::{path::Path, time::Duration};

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct ModelShareUiHost;

#[nsh_core::element::class]
impl ModelShareUiHost {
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

fn start_fixture() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(ModelShareUiHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/model-share-ui.tsx")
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
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport: Size::new(px(960.0), px(760.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

#[test]
fn model_share_ui_renders_live_sources_external_warning_hide_models_and_link_states() {
    let mut app = start_fixture();

    // Live watchModelShares snapshot renders consumer source cards and provider Shared section.
    app.wait_for("text:Alice Mac").unwrap();
    app.wait_for("text:Needs new link").unwrap();
    app.wait_for("text:Bob Studio").unwrap();
    app.wait_for("text:Revoked").unwrap();
    app.wait_for("text:Teammate invite").unwrap();

    // Update link appears only for routeExpired (Alice Mac), never for terminal revoked (Bob Studio).
    assert_eq!(app.screen().count("role:button[Update link]").unwrap(), 1);
    assert!(app.shows("Shared · All models"));
    assert!(!app.shows("Shared from Alice Mac"));

    // Click Share on the local OpenAI connection card -> opens Share modal preselecting it.
    app.press("role:button[Share OpenAI Primary]").unwrap();
    app.wait_for("text:Share models").unwrap();

    // Choose models expands GPT-5; Hide models collapses it cleanly.
    app.press("role:button[Choose models]").unwrap();
    app.wait_for("text:GPT-5").unwrap();
    app.press("role:button[Hide models]").unwrap();
    app.wait_for_gone("text:GPT-5", Duration::from_secs(3))
        .unwrap();

    // Selecting All external agents surfaces the explicit security warning callout.
    app.press("role:button[All]").unwrap();
    app.wait_for(
        "text:External agents run on your computer using your signed-in CLI accounts and quotas.",
    )
    .unwrap();

    // Creating a share delivers the one-time URI link dialog.
    app.press("role:button[Create share link]").unwrap();
    app.wait_for("text:Share link ready").unwrap();
    app.wait_for("role:button[Copy link]").unwrap();

    // Deactivating clears the sensitive one-time link dialog immediately.
    app.press_keys(&["F8"]).unwrap();
    app.wait_for_gone("text:Share link ready", Duration::from_secs(3))
        .unwrap();
}
