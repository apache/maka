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
struct RoomFixtureHost;
#[nsh_core::element::class]
impl RoomFixtureHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

#[test]
fn room_members_panel_adds_a_session_from_another_computer() {
    let mut registry = crate::bindings::ui_registry();
    registry.value("host", || Instance::new(RoomFixtureHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: std::path::Path::new("tests/fixtures/room-members.tsx")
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
    let mut capabilities = nsh_engine::Capabilities::all();
    capabilities.host = vec!["*".into()];
    let bundle = nsh_engine::Bundle::source(bundle.code).with_policy(nsh_engine::Policy {
        declared: Some(capabilities),
        ..nsh_engine::Policy::development()
    });
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(860.0), px(680.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(bundle)
    };
    let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    config.host.handle("fixture.roomManage", {
        let received = received.clone();
        move |call| {
            received.lock().unwrap().push(call.data().clone());
            call.resolve(serde_json::Value::Null);
        }
    });
    let mut app = Headless::start(config).unwrap();
    app.wait_for("label:Local Reviewer").unwrap();
    app.press("label:Build Mac").unwrap();
    app.type_text("label:Search sessions…", "Review").unwrap();
    app.wait_for("label:Reviewer · Build Mac").unwrap();
    app.press("label:Reviewer · Build Mac").unwrap();
    app.wait_for("text:Roster refreshed").unwrap();
    assert!(app.screen().shows("Local Reviewer"));
    assert!(app.screen().shows("Reviewer · Build Mac"));
    assert_eq!(
        received.lock().unwrap().as_slice(),
        [serde_json::json!({"method":"roomManage", "input":{
            "sessionId":"planning",
            "action":{"kind":"add_remote_member","rootId":"b".repeat(64),"sessionId":"reviewer"}
        }})]
    );
}
