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
use std::time::Duration;

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct RoomOffpageFixtureHost;

#[nsh_core::element::class]
impl RoomOffpageFixtureHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local-root".into()
    }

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
    registry.value("host", || Instance::new(RoomOffpageFixtureHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/room-non-first-page.tsx")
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
fn offpage_local_room_preserves_header_menu_new_room_workspace_and_metadata_participants() {
    let mut app = start_fixture();
    app.wait_for("text:selected:none").unwrap();

    // Open a local room absent from the first list page while its single observe call is gated.
    app.send_host_event("fixture-cmd", "open-offpage".into())
        .unwrap();
    app.wait_for("text:selected:room-offpage").unwrap();
    app.wait_for("text:title:Offpage Local Room").unwrap();
    app.wait_for("text:dir:/work/offpage-project").unwrap();

    // Before observe completes, New room falls back to knownMeta for default workspace.
    app.press("role:button[Create or join a room]").unwrap();
    app.wait_for("text:New room").unwrap();
    app.press("text:New room").unwrap();
    app.wait_for("text:offpage-project").unwrap();
    app.press("role:button[Cancel]").unwrap();
    app.wait_for_gone("label:Room name", Duration::from_secs(5))
        .unwrap();

    // Release observe for the selected room so known is hydrated and local room actions render.
    app.send_host_event("fixture-cmd", "release-observe".into())
        .unwrap();
    // Participant names resolve via sessionMetadata, never full observe.
    app.wait_for("text:Offpage Member Agent").unwrap();
    app.press("role:button[Room actions]").unwrap();
    app.wait_for("text:Rename room").unwrap();
    app.wait_for("text:Delete room").unwrap();

    // Verify observe ran ONLY for the selected room, participants used sessionMetadata,
    // and roomManage(read_core) was never called.
    app.wait_for("text:observed:room-offpage").unwrap();
    app.wait_for("text:meta:room-offpage,agent-member-1")
        .unwrap();
    assert!(
        !app.screen().shows("roomManage:read_core")
            && (app.screen().shows("mutations:none") || app.screen().shows("mutations:markRead")),
        "opening room must not fire roomManage read_core mutation"
    );

    // Deleting the room must clear both known and knownMeta.
    app.press("text:Delete room").unwrap();
    app.wait_for("text:Delete").unwrap();
    app.wait_for("text:mutations:markRead,roomManage:preview_removal")
        .unwrap();
    app.press("text:Delete").unwrap();
    app.wait_for("text:selected:none").unwrap();
    app.wait_for("text:title:Rooms").unwrap();
}
