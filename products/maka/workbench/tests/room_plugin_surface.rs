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
struct RoomPluginFixtureHost;

#[nsh_core::element::class]
impl RoomPluginFixtureHost {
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
    registry.value("host", || Instance::new(RoomPluginFixtureHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/room-plugin-surface.tsx")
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
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap();
    app.first_render().unwrap();
    app
}

#[test]
fn room_plugin_surface_isolates_maka_host_composes_space_slot_and_preserves_escape_capsule() {
    let mut app = start_fixture();

    // Parent workbench has maka/host, mounts RoomPluginSurface + SpaceSlot Chat drawer,
    // and exchanges typed JSON + binary Uint8Array across SpaceBridge.
    app.wait_for("text:host:true").unwrap();
    app.wait_for("text:Texas Holdem").unwrap();
    app.wait_for("text:Room Chat Drawer").unwrap();
    app.wait_for("text:pot:150").unwrap();
    app.wait_for("text:bin:ok").unwrap();
    app.wait_for("text:model_sharing_unavailable").unwrap();

    // Inspect child surface directly to confirm native text + Canvas rendered inside it.
    let viewport_id = app.screen().id("id:room-plugin-viewport-poker").unwrap();
    let child_screen = app
        .plugin_surface_screen(viewport_id)
        .expect("child plugin screen mounted");
    assert!(child_screen.id("text:Pot:150").is_ok());
    assert!(child_screen.layout("id:poker-felt").unwrap().is_some());

    // Toggle secondary SpaceSlot drawer off and back on.
    app.press("role:button[Toggle Chat]").unwrap();
    app.wait_until(
        "chat drawer hidden",
        std::time::Duration::from_secs(2),
        |screen| screen.id("text:Room Chat Drawer").is_err(),
    )
    .unwrap();
    app.press("role:button[Toggle Chat]").unwrap();
    app.wait_for("text:Room Chat Drawer").unwrap();

    // Switch to a malicious plugin trying to import `maka/host` even though parent has it.
    app.press("role:button[Load Malicious]").unwrap();
    app.wait_for("id:room-plugin-error-poker").unwrap();
    assert!(
        app.screen().id("id:room-plugin-capsule-poker").is_ok(),
        "host-owned trust capsule must stay intact when plugin faults"
    );

    // Host-owned escape button cleanly leaves the faulted plugin and destroys its child VM.
    app.press("id:room-plugin-escape-poker").unwrap();
    app.wait_for("text:Returned to Room Chat").unwrap();
    assert!(
        app.plugin_surface_ids().is_empty(),
        "escaping a faulted RoomPluginSurface must tear down its child VM"
    );
}
