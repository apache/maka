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
struct RecallTestHost;

#[nsh_core::element::class]
impl RecallTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn search_with_failed_next_page() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(RecallTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/recall-search-retry.tsx")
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
        viewport: Size::new(px(1024.0), px(760.0)),
        environment: Environment {
            os: Os::Linux,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap();

    app.wait_for("id:recall-search").unwrap();
    app.type_text("id:recall-search", "invoice").unwrap();
    app.wait_for("label:Retry").unwrap();
    app.wait_for("label:Open conversation Invoice notes")
        .unwrap();
    app.wait_for("label:Open conversation Invoice review")
        .unwrap();
    app
}

#[test]
fn loaded_matches_stay_openable_when_the_next_page_fails() {
    let mut app = search_with_failed_next_page();
    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:Opened invoice 2").unwrap();
}

#[test]
fn retry_restarts_search_without_duplicating_loaded_matches() {
    let mut app = search_with_failed_next_page();
    app.press("label:Retry").unwrap();
    app.wait_for("label:Open conversation Invoice export")
        .unwrap();
    assert_eq!(
        app.screen()
            .count("label:Open conversation Invoice notes")
            .unwrap(),
        1
    );
    app.wait_for_gone("label:Retry", Duration::from_secs(2))
        .unwrap();
}
