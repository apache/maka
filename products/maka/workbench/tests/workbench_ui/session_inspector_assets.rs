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

use std::{path::Path, time::Duration};

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct SessionInspectorAssetsFixtureHost;

#[nsh_core::element::class]
impl SessionInspectorAssetsFixtureHost {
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
    registry.value("host", || Instance::new(SessionInspectorAssetsFixtureHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/session-inspector-assets.tsx")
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
        viewport: Size::new(px(900.0), px(640.0)),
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
fn virtualizes_long_asset_list_and_lazy_mounts_row_actions() {
    let mut app = start_fixture();
    app.wait_for("text:Asset 000").unwrap();

    assert!(!app.screen().shows("Asset 119"));
    assert!(
        !app.screen()
            .matches("role:button[Jump to message · Asset 000]")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("role:button[Copy link · Asset 000]")
            .unwrap()
    );

    app.hover("role:link[Asset 000, Web page, Assistant]")
        .unwrap();
    app.wait_for("role:button[Jump to message · Asset 000]")
        .unwrap();
    app.wait_for("role:button[Copy link · Asset 000]").unwrap();

    app.press("role:button[Jump to message · Asset 000]")
        .unwrap();
    app.wait_for("text:jumped:asset-000").unwrap();
}

#[test]
fn scroll_reaches_tail_without_show_more_or_stale_hover_leak() {
    let mut app = start_fixture();
    app.wait_for("text:Asset 000").unwrap();

    app.hover("role:link[Asset 000, Web page, Assistant]")
        .unwrap();
    app.wait_for("role:button[Jump to message · Asset 000]")
        .unwrap();

    for _ in 0..20 {
        if app.screen().shows("Asset 119") {
            break;
        }
        app.scroll("label:Session details", px(600.0)).unwrap();
    }

    assert!(
        app.screen().shows("Asset 119"),
        "scrolling did not reach tail item Asset 119"
    );
    assert!(!app.screen().shows("Show more"));
    assert!(
        !app.screen()
            .matches("role:button[Jump to message · Asset 000]")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("role:button[Jump to message · Asset 119]")
            .unwrap()
    );

    app.hover("role:link[Asset 119, Web page, Assistant]")
        .unwrap();
    app.wait_for("role:button[Jump to message · Asset 119]")
        .unwrap();
    app.press("role:button[Jump to message · Asset 119]")
        .unwrap();
    app.wait_for("text:jumped:asset-119").unwrap();
}

#[test]
fn lazy_context_menu_opens_and_filters_reach_virtualized_tail() {
    let mut app = start_fixture();
    app.wait_for("text:Asset 000").unwrap();

    assert!(
        !app.screen()
            .matches("role:menuitem[Open link]")
            .unwrap()
    );

    app.right_click("role:link[Asset 000, Web page, Assistant]")
        .unwrap();
    app.wait_for("role:menuitem[Open link]").unwrap();
    app.wait_for("role:menuitem[Jump to message]").unwrap();

    app.press("role:menuitem[Open link]").unwrap();
    app.wait_for("text:opened:asset-000").unwrap();
    app.wait_for_gone("role:menuitem[Open link]", Duration::from_secs(2))
        .unwrap();

    app.type_text("label:Filter assets…", "Asset 119").unwrap();
    app.wait_for("text:Asset 119").unwrap();
    app.wait_for_gone("text:Asset 000", Duration::from_secs(2))
        .unwrap();

    app.press("label:Clear search").unwrap();
    app.wait_for("text:Asset 000").unwrap();
}
