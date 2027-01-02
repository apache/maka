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

// Module-eval in app/locale.ts reads `host.systemLocale`, so the bundle needs a
// `maka/host` `host` value even though the fixture drives the page through its
// own HostProvider stub.
#[nsh_core::element::class]
struct StorageAnchorsFixtureHost;

#[nsh_core::element::class]
impl StorageAnchorsFixtureHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_fixture() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(StorageAnchorsFixtureHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/storage-search-anchors.tsx")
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
        viewport: Size::new(px(1100.0), px(760.0)),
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

fn catalog_ids(screen: &nsh_testing::Screen) -> Vec<String> {
    screen
        .texts()
        .into_iter()
        .find_map(|text| text.strip_prefix("catalog:"))
        .expect("storage catalog")
        .split(',')
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect()
}

#[test]
fn storage_page_resolves_settings_search_anchor_requests() {
    let mut app = start_fixture();
    app.wait_for("text:Categories").unwrap();
    let screen = app.screen();
    let ids = catalog_ids(screen);
    assert!(!ids.is_empty());
    for id in ids {
        app.send_host_event("fixture-anchor", id.clone().into())
            .unwrap();
        app.wait_for(&format!("id:settings-highlight-{id}"))
            .unwrap();
        app.wait_for("text:pending:none").unwrap();
    }
}

#[test]
fn storage_page_keeps_unknown_anchor_ids_unhighlighted() {
    let mut app = start_fixture();
    app.wait_for("text:Categories").unwrap();
    app.send_host_event("fixture-anchor", "unknown".into())
        .unwrap();
    app.wait_for("text:pending:unknown").unwrap();
    let screen = app.screen();
    for id in catalog_ids(screen) {
        assert_eq!(
            screen
                .count(&format!("id:settings-highlight-{id}"))
                .unwrap(),
            0
        );
    }
}

#[test]
fn storage_show_more_recovers_a_conversation_that_moved_to_the_front() {
    let mut app = start_fixture();
    app.wait_for("text:Categories").unwrap();
    app.send_host_event("open-sessions", serde_json::Value::Null)
        .unwrap();
    app.wait_for("text:rows:50:true").unwrap();
    app.send_host_event("move-last-and-append", serde_json::Value::Null)
        .unwrap();
    app.wait_for("text:/rows:.*:false/").unwrap();
    assert!(app.screen().shows("rows:51:false"));
    assert!(app.screen().shows("session-50"));
}
