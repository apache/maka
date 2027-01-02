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
use std::sync::Arc;
use std::time::Duration;

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct RoomSpaceEscapeFixtureHost;

#[nsh_core::element::class]
impl RoomSpaceEscapeFixtureHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        vec![]
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn start_fixture(network: Arc<nsh_testing::StubNetwork>) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(RoomSpaceEscapeFixtureHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/room-space-escape.tsx")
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
    let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport: Size::new(px(1024.0), px(720.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        network: Some(network),
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap();
    app.first_render().unwrap();
    app
}

fn escape(mode: &str) -> nsh_testing::Headless {
    let mut app = start_fixture(Arc::default());
    app.wait_for("text:fixture:idle").unwrap();
    app.send_host_event("fixture-go", mode.into()).unwrap();
    app.wait_for("text:Back to chat").unwrap();
    app.press("role:button[Back to chat]").unwrap();
    app.wait_for_gone("text:Back to chat", Duration::from_secs(5))
        .unwrap();
    app
}

fn assert_can_reopen_space(app: &mut nsh_testing::Headless) {
    app.wait_for("id:room-header-return-space").unwrap();
    app.press("id:room-header-return-space").unwrap();
    app.wait_for("text:Back to chat").unwrap();
}

#[test]
fn escape_without_a_working_layout_update_still_returns_to_chat() {
    let mut app = escape("reject");
    app.wait_for("text:requested:chat").unwrap();
    assert_can_reopen_space(&mut app);
}

#[test]
fn escape_persists_the_primary_switch_when_the_host_accepts_it() {
    let mut app = escape("ok");
    app.wait_for("text:requested:chat").unwrap();
    assert_eq!(
        app.screen().count("id:room-header-return-space").unwrap(),
        0
    );
}

#[test]
fn escape_without_a_chat_space_falls_back_to_the_local_overlay() {
    let mut app = escape("no-chat");
    app.wait_for("text:requested:none").unwrap();
    assert_can_reopen_space(&mut app);
}

#[test]
fn closing_room_spaces_cancels_debounced_discovery() {
    let mut response = nsh_testing::StubResponse::default();
    response.delay = Duration::from_secs(2);
    response.body = br#"{"total_count":0,"items":[]}"#.to_vec();
    let network = Arc::new(nsh_testing::StubNetwork::new([(
        "https://api.github.com/search/repositories*".into(),
        response,
    )]));
    let mut app = start_fixture(network.clone());
    app.wait_for("text:fixture:idle").unwrap();
    app.send_host_event("fixture-go", "ok".into()).unwrap();
    app.wait_for("id:room-header-space-picker").unwrap();
    app.press("id:room-header-space-picker").unwrap();
    app.wait_for("text:Discover").unwrap();
    app.press("text:Discover").unwrap();
    let search = "label:Search room plugins";
    app.wait_for(search).unwrap();
    assert_eq!(network.requests().len(), 1);
    app.type_text(search, "whiteboard").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(
        app.screen().count("text:No room plugins found.").unwrap(),
        0,
        "empty state flashed during discovery"
    );
    app.press("role:button[Done]").unwrap();
    app.wait_for_gone(search, Duration::from_secs(5)).unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    assert_eq!(network.requests().len(), 1, "search started after close");
}
