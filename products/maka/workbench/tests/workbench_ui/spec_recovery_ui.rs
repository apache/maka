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
struct SpecRecoveryTestHost;

#[nsh_core::element::class]
impl SpecRecoveryTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(SpecRecoveryTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/spec-recovery-ui.tsx")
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
        viewport: Size::new(px(720.0), px(900.0)),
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
fn failed_spec_card_sends_concise_followup_and_runtime_retry_recovers_locally() {
    let mut app = start();
    app.wait_for("role:button[Ask Agent to regenerate]")
        .unwrap();
    app.wait_for("role:button[Retry]").unwrap();

    // Error details stay collapsed by default.
    assert!(!app.screen().matches("text:/Unknown component/").unwrap());
    assert!(
        !app.screen()
            .matches("text:/Transient render crash/")
            .unwrap()
    );

    // Only the writable card shows the follow-up button; the read-only card hides it.
    assert!(
        app.screen()
            .matches("id:writable-card >> role:button[Ask Agent to regenerate]")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("id:readonly-card >> role:button[Ask Agent to regenerate]")
            .unwrap()
    );

    // Clicking Show error details reveals the diagnostic; Hide error details collapses it.
    app.press("id:writable-card >> role:button[Show error details]")
        .unwrap();
    app.wait_for("text:/Unknown component/").unwrap();
    app.press("id:writable-card >> role:button[Hide error details]")
        .unwrap();
    assert!(!app.screen().matches("text:/Unknown component/").unwrap());

    // Clicking Ask Agent to regenerate sends one follow-up and disables the button while in flight.
    app.press("role:button[Ask Agent to regenerate]").unwrap();
    app.wait_for("text:/^sent:1:.*Unknown component/").unwrap();
    assert!(app.press("role:button[Ask Agent to regenerate]").is_err());
    assert!(app.screen().matches("text:/^sent:1:/").unwrap());

    app.press("role:button[Finish send]").unwrap();
    app.press("role:button[Toggle writable]").unwrap();
    assert!(
        !app.screen()
            .matches("role:button[Ask Agent to regenerate]")
            .unwrap()
    );

    // Runtime render error keeps local Retry separate and recovers the element in place.
    app.press("id:runtime-card >> role:button[Retry]").unwrap();
    app.wait_for("text:Recovered locally").unwrap();
}
