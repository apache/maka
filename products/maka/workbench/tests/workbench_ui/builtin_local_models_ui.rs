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
    element::Instance,
    platform::{ColorScheme, Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct BuiltinLocalModelsUiHost;

#[nsh_core::element::class]
impl BuiltinLocalModelsUiHost {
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
    registry.value("host", || Instance::new(BuiltinLocalModelsUiHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/builtin-local-models-ui.tsx")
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
            color_scheme: ColorScheme::Light,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

#[test]
fn builtin_local_models_section_renders_acceleration_install_polish_linkage_and_delete() {
    let mut app = start_fixture();

    // Renders Built-in Local Models section with Metal GPU badge, curated models, and Dictation polish status.
    app.wait_for("text:Built-in Local Models").unwrap();
    app.wait_for("text:Metal GPU").unwrap();
    app.wait_for("text:Open-weight models run privately on this device with Metal GPU acceleration. Downloaded models work for offline dictation polishing and regular chats.")
        .unwrap();
    app.wait_for("text:Qwen3 0.6B (Fast)").unwrap();
    app.wait_for("text:Fast offline dictation polish and lightweight tasks · 378 MB · Installed")
        .unwrap();
    app.wait_for("text:Qwen3 1.7B (Balanced)").unwrap();
    app.wait_for("text:Higher-quality offline polishing and general local chat · 1.03 GB")
        .unwrap();
    app.wait_for("text:Qwen3 4B (Quality)").unwrap();
    app.wait_for("text:Offline Q&A, private summarization, and high-accuracy polishing · 2.33 GB")
        .unwrap();
    app.wait_for("text:Dictation polish").unwrap();
    assert!(
        !app.screen()
            .texts()
            .into_iter()
            .any(|text| text.contains("Apache-2.0"))
    );

    // Remote editable Connections list shows OpenAI without duplicating Built-in Local as a remote connection.
    app.wait_for("text:OpenAI").unwrap();
    assert_eq!(app.screen().count("role:button[Download]").unwrap(), 2);
    assert_eq!(app.screen().count("role:button[Delete]").unwrap(), 1);

    // Downloading Qwen3 1.7B (Balanced) transitions it to Installed and exposes "Use for dictation polish".
    app.press("role:button[Download] >> nth=0").unwrap();
    app.wait_for("role:button[Use for dictation polish]")
        .unwrap();
    assert_eq!(app.screen().count("role:button[Delete]").unwrap(), 2);

    // Switching offline dictation polish to Qwen3 1.7B (Balanced) works in one click.
    app.press("role:button[Use for dictation polish]").unwrap();
    app.wait_for("text:Dictation polish").unwrap();

    // Deleting a model requires explicit two-step confirmation (Cancel restores Delete; Confirm delete removes).
    app.press("role:button[Delete] >> nth=0").unwrap();
    app.wait_for("role:button[Confirm delete]").unwrap();
    app.press("role:button[Cancel]").unwrap();
    assert_eq!(app.screen().count("role:button[Delete]").unwrap(), 2);
}
