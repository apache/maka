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

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use nsh_core::{
    MountItem, Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct SidebarHost;

#[nsh_core::element::class]
impl SidebarHost {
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

#[test]
fn catalog_update_keeps_sidebar_row_mounted_and_clears_hover_on_leave() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(SidebarHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/sidebar-row-stability.tsx")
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
        viewport: Size::new(px(360.0), px(640.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap();

    let row_a = "role:button[Open conversation Alpha review]";
    let row_b = "role:button[Open conversation Beta review]";
    let actions_a = "role:button[Actions for Alpha review]";
    let actions_b = "role:button[Actions for Beta review]";

    app.wait_for(row_a).unwrap();
    app.wait_for(row_b).unwrap();

    app.hover(row_a).unwrap();
    app.wait_until(
        "row A actions appear on hover",
        Duration::from_secs(2),
        |screen| {
            screen
                .view_style(actions_a)
                .ok()
                .flatten()
                .is_some_and(|style| style.opacity > 0.5)
        },
    )
    .unwrap();

    let deletes = Arc::new(AtomicUsize::new(0));
    let deletes_obs = Arc::clone(&deletes);
    let recording = Arc::new(AtomicUsize::new(0));
    let recording_obs = Arc::clone(&recording);
    app.observe(move |_step, batch| {
        if recording_obs.load(Ordering::Acquire) == 0 {
            return;
        }
        let n = batch
            .items
            .iter()
            .filter(|item| matches!(item, MountItem::Delete { .. }))
            .count();
        deletes_obs.fetch_add(n, Ordering::AcqRel);
    });

    // Update an unrelated sibling session's status (working -> idle):
    // untouched hovered row A must not tear down its trigger subtree or lose hover.
    recording.store(1, Ordering::Release);
    app.send_host_event(
        "catalog-tick",
        serde_json::json!({
            "id": "s-working",
            "activity": "idle",
            "title": "Working review (idle)"
        }),
    )
    .unwrap();
    app.wait_for("text:Working review (idle)").unwrap();
    recording.store(0, Ordering::Release);

    app.hover(row_b).unwrap();
    app.wait_until(
        "row B actions appear on hover",
        Duration::from_secs(2),
        |screen| {
            screen
                .view_style(actions_b)
                .ok()
                .flatten()
                .is_some_and(|style| style.opacity > 0.5)
        },
    )
    .unwrap();

    let row_a_opacity = app
        .screen()
        .view_style(actions_a)
        .unwrap()
        .map(|style| style.opacity);
    assert_eq!(
        row_a_opacity,
        Some(0.0),
        "row A hover stuck after sibling catalog update (opacity={row_a_opacity:?}, deletes={})",
        deletes.load(Ordering::Acquire),
    );

    // Only the sibling working-row spinner swaps to a timestamp (<= 4 nodes),
    // never a full multi-row trigger teardown (~40+ deletes across all rows).
    let delete_count = deletes.load(Ordering::Acquire);
    assert!(
        delete_count < 10,
        "unexpected mass view teardown on sibling catalog update: {delete_count} deletes",
    );

    app.press(row_a).unwrap();
    app.wait_for("text:selected:s-alpha").unwrap();
}
