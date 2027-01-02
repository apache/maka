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
    platform::{ColorScheme, Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct HandoverTestHost;

#[nsh_core::element::class]
impl HandoverTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_handover_app(color_scheme: ColorScheme) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(HandoverTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/interaction-human-handover.tsx")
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
        viewport: Size::new(px(480.0), px(460.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            color_scheme,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

#[test]
fn human_handover_card_renders_reason_opens_terminal_and_submits_confirm_and_cancel() {
    for scheme in [ColorScheme::Light, ColorScheme::Dark] {
        let mut app = start_handover_app(scheme);
        app.wait_for("id:human-handover-reason").unwrap();
        app.wait(Duration::from_millis(200)).unwrap();

        let texts = app.screen().texts();
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Enter sudo password in the terminal")),
            "expected handover reason in rendered texts: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("Waiting for input")),
            "expected Waiting for input title: {texts:?}"
        );

        let reason = app
            .screen()
            .layout("id:human-handover-reason")
            .unwrap()
            .expect("reason laid out")
            .bounds;
        let open_btn = app
            .screen()
            .layout("id:human-handover-open-terminal")
            .unwrap()
            .expect("open terminal button laid out")
            .bounds;
        let cancel_btn = app
            .screen()
            .layout("id:human-handover-cancel")
            .unwrap()
            .expect("cancel button laid out")
            .bounds;
        let confirm_btn = app
            .screen()
            .layout("id:human-handover-confirm")
            .unwrap()
            .expect("confirm button laid out")
            .bounds;
        assert!(f32::from(reason.size.width) > 0.0 && f32::from(reason.size.height) > 0.0);
        assert!(
            f32::from(open_btn.origin.y)
                >= f32::from(reason.origin.y) + f32::from(reason.size.height) - 1.0
        );
        assert!(f32::from(cancel_btn.size.width) > 0.0 && f32::from(confirm_btn.size.width) > 0.0);
        assert!(
            f32::from(cancel_btn.origin.x) + f32::from(cancel_btn.size.width)
                <= f32::from(confirm_btn.origin.x) + 1.0
        );
        assert!(f32::from(confirm_btn.origin.x) + f32::from(confirm_btn.size.width) <= 480.0);
        assert!(f32::from(confirm_btn.origin.y) + f32::from(confirm_btn.size.height) <= 460.0);

        // Open terminal button invokes openTerminal with exact processRef.
        app.press("id:human-handover-open-terminal").unwrap();
        app.wait_for("text:Opened: maka://runtime/background-tasks/pty-handover-42")
            .unwrap();

        // Done submits human_handover_confirm and transitions card to settled state.
        app.press("id:human-handover-confirm").unwrap();
        app.wait_for(r#"text:Submitted: {"kind":"human_handover_confirm"}"#)
            .unwrap();
        app.wait_for("text:Response recorded").unwrap();

        // Reset and click Cancel -> submits human_handover_cancel.
        app.press("role:button[Reset handover]").unwrap();
        app.wait_for("id:human-handover-cancel").unwrap();
        app.press("id:human-handover-cancel").unwrap();
        app.wait_for(r#"text:Submitted: {"kind":"human_handover_cancel"}"#)
            .unwrap();
    }
}
