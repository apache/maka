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
struct ImportDialogFixtureHost;

#[nsh_core::element::class]
impl ImportDialogFixtureHost {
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
    registry.value("host", || Instance::new(ImportDialogFixtureHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/import-dialog-popovers.tsx")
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
        viewport: Size::new(px(960.0), px(720.0)),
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
fn import_dialog_filters_and_computer_popovers_toggle_on_trigger_press() {
    let mut app = start_fixture();
    app.wait_for("text:Refactor popover trigger").unwrap();

    // Clicking the Filters trigger opens the popover rather than double-toggling it closed.
    app.press("id:import-filters-button").unwrap();
    app.wait_for("text:Project folder").unwrap();
    app.wait_for("text:Include archived").unwrap();
    app.wait_for("role:button[Maka Repo]").unwrap();

    // Toggling Include archived inside the popover surfaces archived entries.
    app.press("role:switch[Include archived]").unwrap();
    app.wait_for("text:Old archived chat").unwrap();

    // Selecting a project folder filters out entries from other folders, and All folders restores them.
    app.press("role:button[Maka Repo]").unwrap();
    app.wait_for_gone("text:Old archived chat", Duration::from_secs(3))
        .unwrap();
    app.press("role:button[All folders]").unwrap();
    app.wait_for("text:Old archived chat").unwrap();

    // Clicking the Filters trigger again closes the popover.
    app.press("id:import-filters-button").unwrap();
    app.wait_for_gone("text:Project folder", Duration::from_secs(3))
        .unwrap();

    // Clicking the computer switcher trigger opens the connected computers popover.
    app.press("role:button[Switch computer]").unwrap();
    app.wait_for("role:button[Remote Workstation]").unwrap();

    // Clicking it again closes the computer switcher popover.
    app.press("role:button[Switch computer]").unwrap();
    app.wait_for_gone("role:button[Remote Workstation]", Duration::from_secs(3))
        .unwrap();
}
