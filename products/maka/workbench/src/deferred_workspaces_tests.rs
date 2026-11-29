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
    JsonValue, Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use nsh_testing::Headless;

#[nsh_core::element::class]
struct DeferredHost;

#[nsh_core::element::class]
impl DeferredHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
    #[getter]
    pub fn initial_session(&self) -> JsonValue {
        JsonValue::Null
    }
    pub fn refresh(&self) {}
}

#[test]
fn hidden_workspaces_mount_on_demand_and_serialize_pending_room_opens() {
    let mut registry = crate::bindings::ui_registry();
    registry.value("host", || Instance::new(DeferredHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: std::path::Path::new("tests/fixtures/deferred-workspaces.tsx")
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
        viewport: Size::new(px(1080.0), px(800.0)),
        environment: Environment {
            os: Os::Linux,
            idiom: Idiom::Desktop,
            native_focus_scopes: true,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(bundle)
    };
    let mut app = Headless::start(config).unwrap();

    // Initial empty conversation render must not mount rooms or settings.
    app.wait_for("text:/rooms=0 settings=0 init=none opened= selected=none/")
        .unwrap();

    // Aborted workspace switch (conversation leave() returns false) must not mount rooms.
    app.host()
        .send("openRoom", serde_json::json!("room-aborted"))
        .unwrap();
    app.wait_for(
        "text:/rooms=0 settings=0 init=none opened= selected=none res=room-aborted:false/",
    )
    .unwrap();

    // Allow leaving: first openSession mounts rooms directly on room-a (not saved room-saved),
    // and a second open before attach supersedes the first.
    app.host()
        .send("allowLeave", serde_json::json!(true))
        .unwrap();
    app.host()
        .send("openRoom", serde_json::json!("room-a"))
        .unwrap();
    app.wait_for("text:/rooms=1 settings=0 init=room-a/")
        .unwrap();
    app.host()
        .send("openRoom", serde_json::json!("room-b"))
        .unwrap();
    app.wait_for("text:/res=room-aborted:false,room-a:false/")
        .unwrap();

    // Attaching rooms consumes the latest pending room once and resolves its caller.
    app.host()
        .send("attachRooms", serde_json::json!(null))
        .unwrap();
    app.wait_for("text:/rooms=1 settings=0 init=room-a opened=room-b selected=room-b res=room-aborted:false,room-a:false,room-b:true/")
        .unwrap();

    // Settings mounts on first open and stays resident across close/reopen.
    app.host()
        .send("openSettings", serde_json::json!(null))
        .unwrap();
    app.wait_for("text:/rooms=1 settings=1/").unwrap();
    app.host()
        .send("closeSettings", serde_json::json!(null))
        .unwrap();
    app.host()
        .send("openSettings", serde_json::json!(null))
        .unwrap();
    assert!(app.settle());
    assert!(
        app.screen().matches("text:/rooms=1 settings=1/").unwrap(),
        "unexpected screen texts: {:?}",
        app.screen().texts()
    );
}
