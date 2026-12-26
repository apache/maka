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
    platform::{Environment, Idiom, Lifecycle, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct StorageNavTestHost;

#[nsh_core::element::class]
impl StorageNavTestHost {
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

fn start_storage_nav_fixture() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(StorageNavTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/storage-system-and-nav.tsx")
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
            lifecycle: Lifecycle::Active,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

#[test]
fn storage_system_detail_shows_core_database_and_allows_navigation_during_cleanup() {
    let mut app = start_storage_nav_fixture();
    app.wait_for("text:Categories").unwrap();
    app.wait_for("text:Free 152 MB").unwrap();

    // Start an in-flight storage cleanup (simulating slow VACUUM).
    app.press("text:Free 152 MB").unwrap();
    app.wait_for("text:Cleaning…").unwrap();
    app.wait_for("text:cleanup-calls:1").unwrap();
    app.wait_for("text:cleanup-state:running").unwrap();

    // Drill into System & cache while cleanup is still running.
    app.press("text:System & cache >> nth=1").unwrap();
    app.wait_for("text:Protected data").unwrap();
    app.wait_for("text:Core runtime database").unwrap();
    app.wait_for("text:6.26 GB").unwrap();
    app.wait_for("text:Configuration & credentials").unwrap();
    app.wait_for("text:Local drafts & client state").unwrap();

    // Conflicting cleanup actions inside System & cache must remain disabled (no re-entrancy).
    let _ = app.press("text:Compact database");
    app.wait_for("text:cleanup-calls:1").unwrap();

    // Header back button must remain enabled and return to Storage overview.
    app.press("role:button[Back to storage overview]").unwrap();
    app.wait_for("text:Categories").unwrap();
    app.wait_for("text:Cleaning…").unwrap();

    // Re-enter System & cache, then switch sidebar section to General and back to Storage.
    app.press("text:System & cache >> nth=1").unwrap();
    app.wait_for("text:Core runtime database").unwrap();
    app.press("role:button[Settings section General]").unwrap();
    app.wait_for("text:Personalization").unwrap();
    app.press("role:button[Settings section Storage]").unwrap();
    app.wait_for("text:Core runtime database").unwrap();
    app.wait_for("text:cleanup-calls:1").unwrap();

    // Back to app must remain unlocked while cleanup is in flight.
    app.press("role:button[Back to app]").unwrap();
    app.wait_for("text:opened:false").unwrap();

    // Reopen settings and finish the in-flight cleanup; state settles cleanly without errors.
    app.send_host_event("fixture-reopen-settings", serde_json::Value::Null)
        .unwrap();
    app.wait_for("text:opened:true").unwrap();
    app.wait_for("text:Core runtime database").unwrap();

    app.send_host_event("fixture-finish-cleanup", serde_json::Value::Null)
        .unwrap();
    app.wait_for("text:cleanup-state:done").unwrap();
    app.press("role:button[Back to storage overview]").unwrap();
    app.wait_for("text:Categories").unwrap();
    app.wait_for("text:6.66 GB").unwrap();
    assert_eq!(app.screen().count("text:Cleaning…").unwrap(), 0);
}

#[test]
fn storage_recovers_fresh_overview_and_clears_dbstat_pending_when_navigating_during_post_cleanup_refresh()
 {
    let mut app = start_storage_nav_fixture();
    app.wait_for("text:Categories").unwrap();
    app.wait_for("text:Free 152 MB").unwrap();

    // Hold the first post-cleanup overview refresh so we can switch away and back while
    // cleanup mutation has already completed but cleaning() is still awaiting refreshActiveView.
    app.send_host_event(
        "fixture-hold-post-cleanup-overview",
        serde_json::Value::Null,
    )
    .unwrap();
    app.press("text:Free 152 MB").unwrap();
    app.wait_for("text:cleanup-state:running").unwrap();

    // Finish the Host cleanup mutation; post-cleanup refreshActiveView is now in flight.
    app.send_host_event("fixture-finish-cleanup", serde_json::Value::Null)
        .unwrap();
    app.wait_for("text:cleanup-state:done").unwrap();
    app.wait_for("text:held-overviews:1").unwrap();
    app.wait_for("text:Cleaning…").unwrap();

    // Switch away to General (invalidating the in-flight post-cleanup refresh) and immediately
    // return to Storage before the invalidated query settles. activate() must launch a fresh
    // refresh that fetches the post-cleanup bytes and settles waitForDbstat.
    app.press("role:button[Settings section General]").unwrap();
    app.wait_for("text:Personalization").unwrap();
    app.press("role:button[Settings section Storage]").unwrap();
    app.wait_for("text:held-dbstat:1").unwrap();

    // Drill into System & cache while dbstatPending is still true (showing "…").
    app.press("text:System & cache >> nth=1").unwrap();
    app.wait_for("text:Core runtime database").unwrap();
    app.wait_for("text:…").unwrap();

    // Release the invalidated first post-cleanup overview query, then release waitForDbstat.
    app.send_host_event("fixture-release-first-overview", serde_json::Value::Null)
        .unwrap();
    app.send_host_event("fixture-release-dbstat-waits", serde_json::Value::Null)
        .unwrap();

    // Core runtime database must settle from "…" to 6.26 GB, and overview must show fresh 6.66 GB.
    app.wait_for("text:6.26 GB").unwrap();
    app.press("role:button[Back to storage overview]").unwrap();
    app.wait_for("text:Categories").unwrap();
    app.wait_for("text:6.66 GB").unwrap();
    assert_eq!(app.screen().count("text:Cleaning…").unwrap(), 0);
}
