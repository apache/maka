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
struct RoomFindRecycleHost;

#[nsh_core::element::class]
impl RoomFindRecycleHost {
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
    registry.value("host", || Instance::new(RoomFindRecycleHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/room-find-recycle.tsx")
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
        viewport: Size::new(px(900.0), px(520.0)),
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
fn room_find_cross_screen_jump_preserves_auto_expanded_long_message_after_cell_recycle() {
    let mut app = start_fixture();
    app.wait_for("text:/Latest check: RECYCLE_TAIL_NEEDLE_ALPHA/")
        .unwrap();
    assert!(
        !app.screen()
            .matches("text:/Tail verification marker: RECYCLE_TAIL_NEEDLE_ALPHA/")
            .unwrap_or(false),
        "offscreen collapsed top message tail should not be mounted before jumping"
    );

    app.send_host_event("fixture-cmd", "open-find".into())
        .unwrap();
    app.wait_for("label:Find in conversation").unwrap();
    app.type_text("label:Find in conversation", "RECYCLE_TAIL_NEEDLE_ALPHA")
        .unwrap();

    // Jumping from the bottom of the 45-row list to row 1 recycles virtualized List cells;
    // the auto-expanded long human message must remain expanded with its tail match visible.
    app.wait_for("text:1/2").unwrap();
    app.wait_for("text:/Tail verification marker: RECYCLE_TAIL_NEEDLE_ALPHA/")
        .unwrap();
    app.wait_for("text:Show less").unwrap();

    // Step across screens down to the bottom match and back up to force another recycle cycle.
    app.press("role:button[Next match]").unwrap();
    app.wait_for("text:2/2").unwrap();
    app.wait_for("text:/Latest check: RECYCLE_TAIL_NEEDLE_ALPHA/")
        .unwrap();

    app.press("role:button[Previous match]").unwrap();
    app.wait_for("text:1/2").unwrap();
    app.wait_until(
        "tail match remains expanded after recycling back to row 1",
        Duration::from_secs(5),
        |screen| {
            screen
                .matches("text:/Tail verification marker: RECYCLE_TAIL_NEEDLE_ALPHA/")
                .unwrap_or(false)
                && screen.shows("Show less")
        },
    )
    .unwrap();
}

#[test]
fn room_find_keeps_remote_hit_retryable_after_failed_history_read() {
    let mut app = start_fixture();
    app.wait_for("text:/Latest check: RECYCLE_TAIL_NEEDLE_ALPHA/")
        .unwrap();

    app.send_host_event("fixture-cmd", "open-find".into())
        .unwrap();
    app.wait_for("label:Find in conversation").unwrap();
    app.type_text("label:Find in conversation", "REMOTE_RETRY_NEEDLE")
        .unwrap();

    // Remote-only hit starts unrevealed (0/1).
    app.wait_for("text:0/1").unwrap();

    // First Next triggers a transient history read failure; the remote hit must stay
    // retryable (count remains 0/1! rather than dropping to 0).
    app.press("role:button[Next match]").unwrap();
    app.wait_for("text:0/1!").unwrap();

    // Second Next retries the history read, loads rm_0, and focuses match 1/1.
    app.press("role:button[Next match]").unwrap();
    app.wait_for("text:1/1").unwrap();
    app.wait_for("text:/Recovered remote needle: REMOTE_RETRY_NEEDLE/")
        .unwrap();

    // Confirmed missing remote hit (around_message succeeded without containing rm_missing)
    // is excluded cleanly rather than looping forever.
    let mut app2 = start_fixture();
    app2.wait_for("text:/Latest check: RECYCLE_TAIL_NEEDLE_ALPHA/")
        .unwrap();
    app2.send_host_event("fixture-cmd", "open-find".into())
        .unwrap();
    app2.wait_for("label:Find in conversation").unwrap();
    app2.type_text("label:Find in conversation", "REMOTE_MISSING_NEEDLE")
        .unwrap();
    app2.wait_for("text:0/1").unwrap();
    app2.press("role:button[Next match]").unwrap();
    app2.wait_for("text:Search failed").unwrap();
}
