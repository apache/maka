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
struct HotSwapHost;

#[nsh_core::element::class]
impl HotSwapHost {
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

fn hot_swap_app() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(HotSwapHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/plugin-hot-swap.tsx")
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
        viewport: Size::new(px(720.0), px(720.0)),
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
fn non_root_plugin_hot_swaps_and_rebinds_in_place_without_reloading_workbench() {
    let mut app = hot_swap_app();
    app.wait_for("text:root:1").unwrap();
    app.wait_for("text:summary:reloads=0:roots=1:stages=1")
        .unwrap();

    // Open stage holding the original v1 UiContributionRef.
    app.press("role:button[Open Demo Stage]").unwrap();
    app.wait_for("text:stage:v1:restored=null").unwrap();

    // Upgrade non-root plugin v1 -> v2: must NOT call reloadUi, must run prepareReload + cleanup,
    // pass restored snapshot to v2, and re-render the open Stage in place even via the stale v1 ref.
    app.press("role:button[Upgrade Demo V2]").unwrap();
    app.wait_for("text:stage:v2:restored={\"cursor\":42}")
        .unwrap();
    app.wait_for("text:summary:reloads=0:roots=1:stages=1")
        .unwrap();
    app.wait_for("text:events:bind:root-id:1|root-activate:1|bind:demo-id:2|activate:v1:restored=null|prepare:v1|cleanup:v1|bind:demo-id:3|activate:v2:restored={\"cursor\":42}")
        .unwrap();

    // Change only bindingBasis (backend hot-reloaded while UI package stayed identical):
    // must rebind and re-activate in place with v2's fresh prepareReload snapshot, still 0 reloads.
    app.press("role:button[Rebind Demo Backend]").unwrap();
    app.wait_for("text:stage:v2:restored={\"cursor\":99}")
        .unwrap();
    app.wait_for("text:summary:reloads=0:roots=1:stages=1")
        .unwrap();

    // Uninstall non-root plugin: 0 reloads, stages drops to 0.
    app.press("role:button[Uninstall Demo]").unwrap();
    app.wait_for("text:summary:reloads=0:roots=1:stages=0")
        .unwrap();

    // Reinstall after uninstall: must NOT inherit stale pre-uninstall snapshot (restored=null).
    app.press("role:button[Reinstall Demo]").unwrap();
    app.wait_for("text:stage:v2:restored=null").unwrap();
    app.wait_for("text:summary:reloads=0:roots=1:stages=1")
        .unwrap();

    // Upgrade root UI: MUST trigger full workbench reloadUi.
    app.press("role:button[Upgrade Root]").unwrap();
    app.wait_for("text:summary:reloads=1:roots=1:stages=1")
        .unwrap();
}

#[test]
fn evicting_32_stale_ui_revisions_triggers_workbench_reload() {
    let mut app = hot_swap_app();
    app.wait_for("text:root:1").unwrap();
    app.press("role:button[Open Demo Stage]").unwrap();
    app.wait_for("text:stage:v1:restored=null").unwrap();

    // First 31 upgrades evict 31 stale revisions (demo1 + churn1..churn30): must stay in-place.
    for i in 1..=31 {
        app.press("role:button[Churn Demo Once]").unwrap();
        let expected_restored = if i == 1 { "{\"cursor\":42}" } else { "null" };
        app.wait_for(&format!("text:stage:churn{i}:restored={expected_restored}"))
            .unwrap();
    }
    app.wait_for("text:summary:reloads=0:roots=1:stages=1")
        .unwrap();

    // 32nd upgrade hits the 32 stale-revision budget and escalates to a clean workbench reloadUi.
    app.press("role:button[Churn Demo Once]").unwrap();
    app.wait_for("text:summary:reloads=1:roots=1:stages=1")
        .unwrap();
}

#[test]
fn prepare_reload_rejection_preserves_active_plugin_without_destroying_it() {
    let mut app = hot_swap_app();
    app.wait_for("text:root:1").unwrap();
    app.press("role:button[Open Demo Stage]").unwrap();
    app.wait_for("text:stage:v1:restored=null").unwrap();

    // Veto prepareReload (matching SessionSurface refusing swap during unsettled send/draft):
    // old v1 plugin MUST stay mounted and untouched, updateError MUST surface, 0 reloads.
    app.press("role:button[Toggle Veto Prepare]").unwrap();
    app.press("role:button[Upgrade Demo V2]").unwrap();
    app.wait_for("text:updateError:yes").unwrap();
    app.wait_for("text:stage:v1:restored=null").unwrap();
    app.wait_for("text:summary:reloads=0:roots=1:stages=1")
        .unwrap();
}

#[test]
fn startup_preload_activates_only_boot_chain_and_never_scoped_remote_roots() {
    let mut app = hot_swap_app();
    app.wait_for("text:root:1").unwrap();

    app.press("role:button[Mount Scoped Remote]").unwrap();
    app.wait_for("text:scoped:ready=yes:loads=0:active=")
        .unwrap();

    app.press("role:button[Mount Preload Boot]").unwrap();
    app.wait_for("text:boot:ready=yes:loads=3:active=comp,conv,root")
        .unwrap();

    // Re-check scoped after boot completes its full async load+activate chain so any delayed
    // preload request from scoped.adopt() would already have incremented loads/activations.
    assert_eq!(
        app.screen()
            .matches("text:scoped:ready=yes:loads=0:active="),
        Ok(true),
    );
}
