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
struct SessionInspectorFixtureHost;

#[nsh_core::element::class]
impl SessionInspectorFixtureHost {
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
    registry.value("host", || Instance::new(SessionInspectorFixtureHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/session-inspector-changes.tsx")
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
        viewport: Size::new(px(900.0), px(640.0)),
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
fn session_inspector_counts_changed_files_per_path() {
    let mut app = start_fixture();
    app.wait_for("text:fixture-mounted").unwrap();

    app.wait_until(
        "inspector shows one count per changed path",
        Duration::from_secs(5),
        |screen| screen.shows("2 files") && !screen.shows("3 files"),
    )
    .unwrap();
}

#[test]
fn review_notes_follow_their_worktree_in_changes_and_diff_tabs() {
    let mut app = start_fixture();
    app.wait_for("text:2 files").unwrap();
    app.press("label:Review workspace changes").unwrap();
    app.wait_for("text:linked annotation").unwrap();
    assert!(!app.screen().shows("main annotation"));
    app.press("text:Review main").unwrap();
    app.wait_for("text:main, tabs: 1, source: yes").unwrap();
    app.press("text:Review linked").unwrap();
    app.wait_for("text:linked, tabs: 2, source: no").unwrap();
    app.press("text:Review linked").unwrap();
    app.press("text:Back").unwrap();
    app.wait_for("text:main, tabs: 2, source: yes").unwrap();
    app.press("text:Forward").unwrap();
    app.wait_for("text:linked, tabs: 2, source: no").unwrap();
    app.press("text:Review main").unwrap();
    app.wait_for("text:main, tabs: 2, source: yes").unwrap();
}
