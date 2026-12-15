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
struct QuestionStepperTestHost;

#[nsh_core::element::class]
impl QuestionStepperTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_stepper_app() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(QuestionStepperTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/interaction-question-stepper.tsx")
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
        viewport: Size::new(px(720.0), px(520.0)),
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
fn question_stepper_preserves_drafts_guards_enter_and_keeps_single_skip_draft_only() {
    let mut app = start_stepper_app();

    // 1. Multi-question mode: blank Enter in Other does not advance or submit.
    app.wait_for("text:First question").unwrap();
    app.wait_for("text:1/2").unwrap();
    app.type_text("label:Other answer 1", "\n").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    app.wait_for("text:1/2").unwrap();
    app.wait_for("text:Submitted: none").unwrap();

    // 2. Typing a non-blank Other answer and pressing Enter advances to Q2,
    //    and paging back preserves the Other draft.
    app.type_text("label:Other answer 1", "Custom one\n")
        .unwrap();
    app.wait_for("text:Second question").unwrap();
    app.wait_for("text:2/2").unwrap();

    app.press("role:button[Previous]").unwrap();
    app.wait_for("text:First question").unwrap();
    app.wait_for("text:1/2").unwrap();
    assert_eq!(
        app.screen()
            .input_field_text("label:Other answer 1")
            .unwrap(),
        Some("Custom one")
    );

    // 3. Answer Q2, backtrack to edit Q1 to preset "Beta", ensure blank Enter on
    //    empty Other does not submit early, then submit in original question order.
    app.press("role:button[Next] >> nth=0").unwrap();
    app.wait_for("text:Second question").unwrap();
    app.press("role:button[Two · 2. Second question]").unwrap();
    app.wait_for("text:2/2").unwrap();

    app.press("role:button[Previous]").unwrap();
    app.wait_for("text:First question").unwrap();
    app.press("role:button[Beta · 1. First question]").unwrap();
    app.wait_for("text:Second question").unwrap();

    app.type_text("label:Other answer 2", "\n").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    app.wait_for("text:Submitted: none").unwrap();

    app.press("id:question-primary-action").unwrap();
    app.wait_for(r#"text:Submitted: ["Beta","Two"]"#).unwrap();

    // 4. Single-question Skip stays draft-only until Submit answers is pressed.
    app.press("role:button[Mode single]").unwrap();
    app.wait_for("text:Single question").unwrap();
    app.press("role:button[Skip · 1. Single question]").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    app.wait_for("text:Submitted: none").unwrap();
    assert!(
        app.screen()
            .selected("role:button[Skip · 1. Single question]")
            .unwrap()
    );

    app.press("id:question-primary-action").unwrap();
    app.wait_for("text:Submitted: [null]").unwrap();

    // 5. Answering Q2 first wraps around to unanswered Q1.
    app.press("role:button[Mode wrap]").unwrap();
    app.wait_for("text:First question").unwrap();
    app.press("role:button[Next] >> nth=0").unwrap();
    app.wait_for("text:Second question").unwrap();
    app.press("role:button[Two · 2. Second question]").unwrap();
    app.wait_for("text:First question").unwrap();
    app.wait_for("text:1/2").unwrap();
}
