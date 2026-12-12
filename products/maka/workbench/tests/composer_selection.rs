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

#[test]
fn captured_keys_do_not_repeat_composer_selection_events() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let sets = vec![
        nsh_base::registry(),
        maka_workbench::bindings::ui_registry(),
    ];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir.join("tests/fixtures/composer-selection.tsx"),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        ..Default::default()
    })
    .unwrap();
    let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport: Size::new(px(600.0), px(400.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap();

    app.wait_for("role:button[Focus editor]").unwrap();
    app.press("role:button[Focus editor]").unwrap();
    app.wait_for("text:Editor focused").unwrap();

    app.press_key("shift+left").unwrap();
    app.wait_for("text:Selection 2–3").unwrap();
    app.press_key("up").unwrap();
    app.wait_for("text:Capture 1: 2–3").unwrap();

    app.press_key("up").unwrap();
    app.wait_for("text:Capture 2: unchanged").unwrap();

    app.press_key("shift+left").unwrap();
    app.wait_for("text:Selection 1–3").unwrap();
    app.press_key("up").unwrap();
    app.wait_for("text:Capture 3: 1–3").unwrap();
}
