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
    platform::{Environment, Idiom, Os},
    prelude::px,
};

fn start_maka_ui_fixture() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let sets = vec![
        nsh_base::registry(),
        maka_workbench::bindings::ui_registry(),
    ];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-provider.tsx")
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
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(900.0), px(900.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    nsh_testing::Headless::start(config).unwrap()
}

#[test]
fn nested_maka_ui_provider_overrides_outer_runtime_during_setup_and_in_browser_tool_card() {
    let mut app = start_maka_ui_fixture();
    app.wait_for("en|light|v1").unwrap();

    // Outer probe sees OUTER runtime (en | light | v1) and OUTER:globe icon.
    assert!(app.shows("en|light|v1"));
    assert!(
        app.screen().matches("id:icon-OUTER-globe").unwrap(),
        "outer probe should render OUTER icon"
    );

    // Nested MakaUiProvider evaluated lazily MUST expose INNER runtime during setup
    // and inside BrowserToolCard without falling back to the outer root provider.
    assert!(
        app.shows("zh-CN|dark|v1"),
        "nested probe setup hooks must see INNER runtime"
    );
    assert!(
        app.screen().matches("id:icon-INNER-globe").unwrap(),
        "nested provider and BrowserToolCard should render INNER icon"
    );

    // Pressing the nested toast button routes through INNER overlays.toast().
    app.press("id:inner-probe-toast-btn").unwrap();
    app.wait_for("INNER:ping").unwrap();
    assert!(app.shows("INNER:ping"));

    // Select requests registered 'down' icon instead of unregistered 'chevronDown'.
    assert!(
        app.screen().matches("id:icon-OUTER-down").unwrap(),
        "Select trigger should request the registered 'down' icon"
    );
    assert!(
        !app.screen().matches("id:icon-OUTER-chevronDown").unwrap(),
        "Select trigger must not request unregistered 'chevronDown'"
    );

    // Clicking Switch label toggles Switch state.
    assert!(app.shows("off"));
    app.press("Toggle me").unwrap();
    app.wait_for("on").unwrap();
    assert!(app.shows("on"));

    // Clicking TextField clear button invokes both onChange and onChangeEvent.
    assert!(app.shows("hello|0"));
    app.press("role:button[Clear query]").unwrap();
    app.wait_for("|1").unwrap();
    assert!(app.shows("|1"));

    // EmptyState action opens ModalDialog cleanly (respecting reducedMotion + animation="none").
    app.press("role:button[Open modal]").unwrap();
    app.wait_for("Dialog body").unwrap();
    assert!(app.shows("Dialog body"));
}
