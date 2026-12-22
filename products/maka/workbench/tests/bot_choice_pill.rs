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
struct ChoicePillTestHost {
    locale: String,
}

#[nsh_core::element::class]
impl ChoicePillTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        self.locale.clone()
    }
}

fn start_choice_pill_app(locale: &str) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    let locale_owned = locale.to_string();
    registry.value("host", move || {
        Instance::new(ChoicePillTestHost {
            locale: locale_owned.clone(),
        })
    });
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/bot-choice-pill.tsx")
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
        viewport: Size::new(px(720.0), px(320.0)),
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
fn compact_choice_pill_shares_worker_row_with_exact_order_and_stepping() {
    let mut app = start_choice_pill_app("en");

    // 1. All pills visible: Prompt -> Divider -> Choice Pill -> Worker Pill on one compact row.
    app.wait_for("text:Prompt template").unwrap();
    app.wait_for("text:Choices·2").unwrap();
    app.wait_for("text:Worker task").unwrap();

    // Compact label only: no prompt summary text rendered in the pill.
    assert!(!app.screen().shows("Pick rollout strategy"));
    assert!(!app.screen().shows("Approve budget"));

    let prompt_bounds = app
        .screen()
        .layout("text:Prompt template")
        .unwrap()
        .unwrap()
        .bounds;
    let choice_bounds = app
        .screen()
        .layout("label:Jump to pending choice")
        .unwrap()
        .unwrap()
        .bounds;
    let worker_bounds = app
        .screen()
        .layout("text:Worker task")
        .unwrap()
        .unwrap()
        .bounds;

    // Exact horizontal order: Prompt < Choice Pill < Worker Pill, all on the same row.
    assert!(
        prompt_bounds.origin.x.0 < choice_bounds.origin.x.0,
        "Prompt pill should appear left of Choice pill: prompt={prompt_bounds:?}, choice={choice_bounds:?}"
    );
    assert!(
        choice_bounds.origin.x.0 < worker_bounds.origin.x.0,
        "Choice pill should appear left of Worker pill: choice={choice_bounds:?}, worker={worker_bounds:?}"
    );
    assert!(
        (prompt_bounds.origin.y.0 - choice_bounds.origin.y.0).abs() < 12.0
            && (choice_bounds.origin.y.0 - worker_bounds.origin.y.0).abs() < 12.0,
        "All pills should share one horizontal row"
    );
    // Compact pill dimensions: 28px tall, not stretched full width (viewport is 720px).
    assert!(
        (choice_bounds.size.height.0 - 28.0).abs() < 1.0,
        "Choice pill height should match native 28px pill: {choice_bounds:?}"
    );
    assert!(
        choice_bounds.size.width.0 < 220.0,
        "Choice pill should be compact, not full-width banner: {choice_bounds:?}"
    );

    // Multi-card stepping: both arrows enabled, center jumps to active (D10), ↑/↓ cycle D12/D10.
    assert!(
        app.screen()
            .enabled("role:button[Previous pending choice]")
            .unwrap()
    );
    assert!(
        app.screen()
            .enabled("role:button[Next pending choice]")
            .unwrap()
    );

    app.press("text:Choices·2").unwrap();
    app.wait_for("text:Jumped: D10 (#1)").unwrap();

    app.press("role:button[Next pending choice]").unwrap();
    app.wait_for("text:Jumped: D12 (#2)").unwrap();

    app.press("role:button[Previous pending choice]").unwrap();
    app.wait_for("text:Jumped: D10 (#3)").unwrap();

    // 2. Without Prompt pills: Choice Pill is first on the left, followed by Worker Pill.
    app.press("role:button[Scenario no-prompt]").unwrap();
    app.wait_for_gone("text:Prompt template", Duration::from_secs(2))
        .unwrap();
    app.wait_for("text:Choices·2").unwrap();
    app.wait_for("text:Worker task").unwrap();

    let choice_first = app
        .screen()
        .layout("label:Jump to pending choice")
        .unwrap()
        .unwrap()
        .bounds;
    let worker_second = app
        .screen()
        .layout("text:Worker task")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(choice_first.origin.x.0 < worker_second.origin.x.0);

    // 3. Only Choice Pill visible: still renders compactly on a single row (not full-width).
    app.press("role:button[Scenario choice-only]").unwrap();
    app.wait_for_gone("text:Worker task", Duration::from_secs(2))
        .unwrap();
    app.wait_for("text:Choices·2").unwrap();
    let solo_bounds = app
        .screen()
        .layout("label:Jump to pending choice")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        solo_bounds.size.width.0 < 220.0,
        "Solo choice pill should stay compact: {solo_bounds:?}"
    );

    // 4. Single open choice: arrows disabled symmetrically, center click still jumps.
    app.press("role:button[Scenario single-choice]").unwrap();
    app.wait_for("text:Choices·1").unwrap();
    assert!(
        !app.screen()
            .enabled("role:button[Previous pending choice]")
            .unwrap()
    );
    assert!(
        !app.screen()
            .enabled("role:button[Next pending choice]")
            .unwrap()
    );

    app.press("text:Choices·1").unwrap();
    app.wait_for("text:Jumped: D10 (#1)").unwrap();

    // 5. All open choices visible in viewport: pill auto-hides completely.
    app.press("role:button[Scenario all-visible]").unwrap();
    app.wait_for_gone("text:Choices·1", Duration::from_secs(2))
        .unwrap();
    app.wait_for_gone("text:Choices·2", Duration::from_secs(2))
        .unwrap();
}

#[test]
fn compact_choice_pill_renders_zh_cn_label_without_summary() {
    let mut app = start_choice_pill_app("zh-CN");
    app.wait_for("text:待选择·2").unwrap();
    assert!(!app.screen().shows("Pick rollout strategy"));
    assert!(!app.screen().shows("Approve budget"));
}
