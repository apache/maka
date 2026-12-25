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

fn start_choice_pill_app(locale: &str, idiom: Idiom) -> nsh_testing::Headless {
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
    let os = match idiom {
        Idiom::Phone => Os::Ios,
        _ => Os::MacOs,
    };
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport: Size::new(px(720.0), px(360.0)),
        environment: Environment {
            os,
            idiom,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

#[test]
fn compact_choice_pill_shares_worker_row_with_exact_order_and_stepping() {
    let mut app = start_choice_pill_app("en", Idiom::Desktop);

    // (a) All pills visible: Prompt -> Divider -> Choice Pill -> Worker Pill on one compact row.
    app.wait_for("text:Prompt template").unwrap();
    app.wait_for("text:Choices·2").unwrap();
    app.wait_for("text:Worker task").unwrap();
    assert!(
        app.screen()
            .matches("label:Pinned prompt shortcuts · 2 pending choices · Active Baka tasks")
            .unwrap()
    );

    // Compact label only: no prompt summary text rendered in the pill.
    assert!(!app.screen().shows("Pick rollout strategy"));
    assert!(!app.screen().shows("Approve budget"));

    let prompt_bounds = app
        .screen()
        .layout("role:button[/Prompt template/]")
        .unwrap()
        .unwrap()
        .bounds;
    let choice_bounds = app
        .screen()
        .layout("label:Choices·2")
        .unwrap()
        .unwrap()
        .bounds;
    let worker_bounds = app
        .screen()
        .layout("role:button[/Worker task/]")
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
        (prompt_bounds.origin.y.0 - choice_bounds.origin.y.0).abs() < 1.0
            && (choice_bounds.origin.y.0 - worker_bounds.origin.y.0).abs() < 1.0,
        "All pills should share one horizontal row"
    );
    // Compact pill dimensions: 28px tall on desktop, not stretched full width (viewport is 720px).
    assert!(
        (choice_bounds.size.height.0 - 28.0).abs() < 1.0,
        "Choice pill height should match native 28px pill: {choice_bounds:?}"
    );
    assert!(
        choice_bounds.size.width.0 < 220.0,
        "Choice pill should be compact, not full-width banner: {choice_bounds:?}"
    );

    // Empty viewport between D10 (above) and D12 (below): both arrows enabled from anywhere.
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

    // Center jumps to nearest above (D10) -> reaches top boundary so ↑ disables while ↓ stays enabled.
    app.press("role:button[2 pending choices]").unwrap();
    app.wait_for("text:/Jumped: D10 \\(#1\\)/").unwrap();
    assert!(
        !app.screen()
            .enabled("role:button[Previous pending choice]")
            .unwrap()
    );
    assert!(
        app.screen()
            .enabled("role:button[Next pending choice]")
            .unwrap()
    );

    // Stepping ↓ jumps to D12 -> reaches bottom boundary so ↓ disables while ↑ re-enables.
    app.press("role:button[Next pending choice]").unwrap();
    app.wait_for("text:/Jumped: D12 \\(#2\\)/").unwrap();
    assert!(
        app.screen()
            .enabled("role:button[Previous pending choice]")
            .unwrap()
    );
    assert!(
        !app.screen()
            .enabled("role:button[Next pending choice]")
            .unwrap()
    );

    app.press("role:button[Previous pending choice]").unwrap();
    app.wait_for("text:/Jumped: D10 \\(#3\\)/").unwrap();

    // (b) Without Prompt pills: Choice Pill is first on the left, followed by Worker Pill.
    app.press("role:button[Scenario no-prompt]").unwrap();
    app.wait_for_gone("text:Prompt template", Duration::from_secs(2))
        .unwrap();
    app.wait_for("text:Choices·2").unwrap();
    app.wait_for("text:Worker task").unwrap();
    assert!(
        app.screen()
            .matches("label:2 pending choices · Active Baka tasks")
            .unwrap()
    );

    let choice_first = app
        .screen()
        .layout("label:Choices·2")
        .unwrap()
        .unwrap()
        .bounds;
    let worker_second = app
        .screen()
        .layout("role:button[/Worker task/]")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(choice_first.origin.x.0 < worker_second.origin.x.0);

    // (c) Prompt + Choice (no Worker): Prompt sits left of Choice with divider gap between them.
    app.press("role:button[Scenario prompt-choice]").unwrap();
    app.wait_for("text:Prompt template").unwrap();
    app.wait_for("text:Choices·2").unwrap();
    app.wait_for_gone("text:Worker task", Duration::from_secs(2))
        .unwrap();
    assert!(
        app.screen()
            .matches("label:Pinned prompt shortcuts · 2 pending choices")
            .unwrap(),
        "Prompt+Choice bar should describe shortcuts and pending choices without active tasks"
    );
    assert!(
        !app.screen()
            .matches("label:Baka shortcuts and active tasks")
            .unwrap()
    );
    let pc_prompt = app
        .screen()
        .layout("role:button[/Prompt template/]")
        .unwrap()
        .unwrap()
        .bounds;
    let pc_choice = app
        .screen()
        .layout("label:Choices·2")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(pc_prompt.origin.x.0 < pc_choice.origin.x.0);
    assert!((pc_prompt.origin.y.0 - pc_choice.origin.y.0).abs() < 1.0);
    // Divider (1px + marginHorizontal 2*2 + 2 gaps of 6 = 17px) separates Prompt pill from Choice pill.
    let pc_gap = pc_choice.origin.x.0 - (pc_prompt.origin.x.0 + pc_prompt.size.width.0);
    assert!(
        (12.0..=22.0).contains(&pc_gap),
        "Expected divider gap (12..=22px) between Prompt and Choice pills, got {pc_gap}"
    );

    // (d) Only Choice Pill visible: outer bar accessibilityLabel is "Jump to pending choice", compact width.
    app.press("role:button[Scenario choice-only]").unwrap();
    app.wait_for_gone("text:Prompt template", Duration::from_secs(2))
        .unwrap();
    app.wait_for("text:Choices·2").unwrap();
    assert!(
        app.screen()
            .matches("label:Jump to pending choice")
            .unwrap(),
        "Choice-only bar should expose Jump to pending choice accessibilityLabel"
    );
    assert!(
        !app.screen().matches("label:Active Baka tasks").unwrap(),
        "Choice-only bar must not fall back to Active Baka tasks"
    );
    let solo_bounds = app
        .screen()
        .layout("label:Choices·2")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        solo_bounds.size.width.0 < 220.0,
        "Solo choice pill should stay compact: {solo_bounds:?}"
    );

    // (e) Prompt + Worker with all choices visible: Choice Pill hides cleanly, divider remains, no empty gap.
    app.press("role:button[Scenario prompt-worker-hidden-choice]")
        .unwrap();
    app.wait_for("text:Prompt template").unwrap();
    app.wait_for("text:Worker task").unwrap();
    app.wait_for_gone("text:Choices·2", Duration::from_secs(2))
        .unwrap();
    assert!(!app.screen().matches("label:Choices·2").unwrap());
    assert!(
        app.screen()
            .matches("label:Baka shortcuts and active tasks")
            .unwrap()
    );
    let pw_prompt = app
        .screen()
        .layout("role:button[/Prompt template/]")
        .unwrap()
        .unwrap()
        .bounds;
    let pw_worker = app
        .screen()
        .layout("role:button[/Worker task/]")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(pw_prompt.origin.x.0 < pw_worker.origin.x.0);
    assert!((pw_prompt.origin.y.0 - pw_worker.origin.y.0).abs() < 1.0);
    let pw_gap = pw_worker.origin.x.0 - (pw_prompt.origin.x.0 + pw_prompt.size.width.0);
    assert!(
        (12.0..=22.0).contains(&pw_gap),
        "Expected divider gap (12..=22px) without ghost choice pill node, got {pw_gap}"
    );

    // Single open choice above viewport: ↑ is enabled and jumps to D10, ↓ is disabled.
    app.press("role:button[Scenario single-choice]").unwrap();
    app.wait_for("text:Choices·1").unwrap();
    assert!(
        app.screen()
            .enabled("role:button[Previous pending choice]")
            .unwrap()
    );
    assert!(
        !app.screen()
            .enabled("role:button[Next pending choice]")
            .unwrap()
    );
    app.press("role:button[Previous pending choice]").unwrap();
    app.wait_for("text:/Jumped: D10 \\(#1\\)/").unwrap();
    app.wait_for_gone("text:Choices·1", Duration::from_secs(2))
        .unwrap();

    // Single open choice below viewport: ↑ is disabled, ↓ is enabled and jumps to D10.
    app.press("role:button[Scenario single-choice-below]")
        .unwrap();
    app.wait_for("text:Choices·1").unwrap();
    assert!(
        !app.screen()
            .enabled("role:button[Previous pending choice]")
            .unwrap()
    );
    assert!(
        app.screen()
            .enabled("role:button[Next pending choice]")
            .unwrap()
    );
    app.press("role:button[Next pending choice]").unwrap();
    app.wait_for("text:/Jumped: D10 \\(#1\\)/").unwrap();
    app.wait_for_gone("text:Choices·1", Duration::from_secs(2))
        .unwrap();

    // Switching from a regular (non-Bot) session into the Bot session keeps Dismiss All available.
    app.press("role:button[Scenario regular-session]").unwrap();
    app.wait_for_gone("text:Choices·1", Duration::from_secs(2))
        .unwrap();
    app.wait_for_gone("text:Choices·2", Duration::from_secs(2))
        .unwrap();
    assert!(
        !app.screen()
            .matches("role:button[Dismiss all pending choices]")
            .unwrap()
    );

    // Dismiss All two-step confirmation: first click arms confirm, nav click cancels, second confirms.
    app.press("role:button[Scenario choice-only]").unwrap();
    app.wait_for("text:Choices·2").unwrap();
    app.press("role:button[Dismiss all pending choices]")
        .unwrap();
    app.wait_for("text:Dismiss all?").unwrap();
    app.press("role:button[Previous pending choice]").unwrap();
    app.wait_for_gone("text:Dismiss all?", Duration::from_secs(2))
        .unwrap();
    app.wait_for("text:/DismissedAll: #0/").unwrap();
    app.press("role:button[Dismiss all pending choices]")
        .unwrap();
    app.wait_for("text:Dismiss all?").unwrap();
    app.press("role:button[Confirm dismiss all pending choices]")
        .unwrap();
    app.wait_for("text:/DismissedAll: #1/").unwrap();
    app.wait_for_gone("text:Choices·2", Duration::from_secs(2))
        .unwrap();

    // (f) All empty (no Prompt, no Worker, all choices visible): outer BotWorkerPills container unmounts completely.
    app.press("role:button[Scenario all-visible]").unwrap();
    app.wait_for_gone("text:Choices·1", Duration::from_secs(2))
        .unwrap();
    app.wait_for_gone("text:Choices·2", Duration::from_secs(2))
        .unwrap();
    assert!(
        !app.screen()
            .matches("label:Jump to pending choice")
            .unwrap()
    );
    assert!(!app.screen().matches("label:Active Baka tasks").unwrap());
    assert!(
        !app.screen()
            .matches("label:Baka shortcuts and active tasks")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("label:Pinned prompt shortcuts")
            .unwrap()
    );
}

#[test]
fn compact_choice_pill_renders_zh_cn_label_without_summary() {
    let mut app = start_choice_pill_app("zh-CN", Idiom::Desktop);
    app.wait_for("text:待选择·2").unwrap();
    assert!(!app.screen().shows("Pick rollout strategy"));
    assert!(!app.screen().shows("Approve budget"));
    app.press("role:button[关闭全部待选择]").unwrap();
    app.wait_for("text:确认关闭").unwrap();
}

#[test]
fn touch_idiom_aligns_pill_row_heights_and_36pt_choice_hit_targets() {
    let mut app = start_choice_pill_app("en", Idiom::Phone);

    app.wait_for("text:Prompt template").unwrap();
    app.wait_for("text:Choices·2").unwrap();
    app.wait_for("text:Worker task").unwrap();

    let prompt_pill = app
        .screen()
        .layout("role:button[/Prompt template/]")
        .unwrap()
        .unwrap()
        .bounds;
    let choice_pill = app
        .screen()
        .layout("label:Choices·2")
        .unwrap()
        .unwrap()
        .bounds;
    let worker_pill = app
        .screen()
        .layout("role:button[/Worker task/]")
        .unwrap()
        .unwrap()
        .bounds;

    assert!(
        prompt_pill.origin.x.0 < choice_pill.origin.x.0
            && choice_pill.origin.x.0 < worker_pill.origin.x.0,
        "Touch row order should be Prompt < Choice < Worker: prompt={prompt_pill:?}, choice={choice_pill:?}, worker={worker_pill:?}"
    );
    assert!(
        (prompt_pill.origin.y.0 - choice_pill.origin.y.0).abs() < 1.0
            && (choice_pill.origin.y.0 - worker_pill.origin.y.0).abs() < 1.0,
        "Touch pills should align on one row"
    );
    assert!(
        (prompt_pill.size.height.0 - 36.0).abs() < 1.0,
        "Touch Prompt pill should be 36pt tall: {prompt_pill:?}"
    );
    assert!(
        (choice_pill.size.height.0 - 36.0).abs() < 1.0,
        "Touch Choice pill should be 36pt tall: {choice_pill:?}"
    );
    assert!(
        (worker_pill.size.height.0 - 36.0).abs() < 1.0,
        "Touch Worker pill should be 36pt tall: {worker_pill:?}"
    );

    let prev_btn = app
        .screen()
        .layout("role:button[Previous pending choice]")
        .unwrap()
        .unwrap()
        .bounds;
    let center_btn = app
        .screen()
        .layout("role:button[2 pending choices]")
        .unwrap()
        .unwrap()
        .bounds;
    let next_btn = app
        .screen()
        .layout("role:button[Next pending choice]")
        .unwrap()
        .unwrap()
        .bounds;
    let dismiss_btn = app
        .screen()
        .layout("role:button[Dismiss all pending choices]")
        .unwrap()
        .unwrap()
        .bounds;

    // Inner buttons stretch to the full inner height (36 - 2 * borderWidth = 34pt) without overflowing the border.
    assert!(
        (34.0..=36.0).contains(&prev_btn.size.height.0) && prev_btn.size.width.0 >= 36.0,
        "Touch prev arrow hit target should fill inner height and be 36pt wide: {prev_btn:?}"
    );
    assert!(
        (34.0..=36.0).contains(&center_btn.size.height.0),
        "Touch center jump button hit target should fill inner height: {center_btn:?}"
    );
    assert!(
        (34.0..=36.0).contains(&next_btn.size.height.0) && next_btn.size.width.0 >= 36.0,
        "Touch next arrow hit target should fill inner height and be 36pt wide: {next_btn:?}"
    );
    assert!(
        (34.0..=36.0).contains(&dismiss_btn.size.height.0) && dismiss_btn.size.width.0 >= 36.0,
        "Touch dismiss-all button hit target should fill inner height and be 36pt wide: {dismiss_btn:?}"
    );
}

#[test]
fn terminal_idiom_aligns_pill_row_heights_to_22px() {
    let mut app = start_choice_pill_app("en", Idiom::Terminal);

    app.wait_for("text:Prompt template").unwrap();
    app.wait_for("text:Choices·2").unwrap();
    app.wait_for("text:Worker task").unwrap();

    let prompt_pill = app
        .screen()
        .layout("role:button[/Prompt template/]")
        .unwrap()
        .unwrap()
        .bounds;
    let choice_pill = app
        .screen()
        .layout("label:Choices·2")
        .unwrap()
        .unwrap()
        .bounds;
    let worker_pill = app
        .screen()
        .layout("role:button[/Worker task/]")
        .unwrap()
        .unwrap()
        .bounds;

    assert!(
        (prompt_pill.size.height.0 - choice_pill.size.height.0).abs() < 1.0
            && (choice_pill.size.height.0 - worker_pill.size.height.0).abs() < 1.0,
        "Terminal pills should have identical height: prompt={prompt_pill:?}, choice={choice_pill:?}, worker={worker_pill:?}"
    );
    assert!(
        (choice_pill.size.height.0 - 22.0).abs() < 1.0,
        "Terminal Choice pill should be 22px tall: {choice_pill:?}"
    );
}
