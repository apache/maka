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
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct ChannelsTestHost;

#[nsh_core::element::class]
impl ChannelsTestHost {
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

fn channels_hub_app() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(ChannelsTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/channels-settings-hub.tsx")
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
        viewport: Size::new(px(1024.0), px(720.0)),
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
fn channels_hub_hides_channel_sidebar_entries_switches_with_leave_guard_and_keyboard() {
    let mut app = channels_hub_app();
    app.wait_for("text:General body").unwrap();

    // Channel plugins are consolidated under Channels and not shown as top-level sidebar buttons.
    assert!(!app.shows("Alpha Channel"));
    assert!(!app.shows("Beta Channel"));

    // Open Channels -> auto-selects first channel directly with zero extra click.
    app.press("role:button[Settings section Channels]").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();

    // Mark Alpha dirty -> switching to Beta is blocked by Alpha's leave guard.
    app.press("role:button[Mark alpha dirty]").unwrap();
    app.press("role:button[Channel Beta Channel]").unwrap();
    app.wait_for("text:state:unmounts=0;blocked=1;revealed=0")
        .unwrap();
    assert!(app.shows("Alpha panel active"));

    // Clear dirty draft -> clicking Beta switches cleanly and disposes Alpha.
    app.press("role:button[Clear alpha draft]").unwrap();
    app.press("role:button[Channel Beta Channel]").unwrap();
    app.wait_for("text:Beta panel active").unwrap();
    app.wait_for("text:state:unmounts=1;blocked=1;revealed=0")
        .unwrap();

    // Keyboard ArrowLeft on the active channel tab switches back to Alpha.
    app.press_key("left").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();
}

#[test]
fn settings_search_jumps_into_channels_hub_subchannel_and_reveals_anchor() {
    let mut app = channels_hub_app();
    app.wait_for("text:General body").unwrap();

    app.type_text("text:Search settings…", "Beta pairings")
        .unwrap();
    app.wait_for("text:Beta Channel › Beta pairings").unwrap();
    app.press("text:Beta Channel › Beta pairings").unwrap();

    app.wait_for("text:Beta panel active").unwrap();
    app.wait_for("text:state:unmounts=1;blocked=0;revealed=1")
        .unwrap();
}

#[test]
fn channels_empty_state_navigates_to_plugins() {
    let mut app = channels_hub_app();
    app.wait_for("text:General body").unwrap();

    app.press("role:button[Disable all channels]").unwrap();
    app.press("role:button[Settings section Channels]").unwrap();
    app.wait_for("text:No channels enabled").unwrap();

    app.press("role:button[Open Plugins]").unwrap();
    app.wait_for("text:Plugins catalog body").unwrap();
}
