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
    start_choice_pill_app_with_viewport(locale, idiom, 720.0, 360.0)
}

fn start_choice_pill_app_with_viewport(
    locale: &str,
    idiom: Idiom,
    width: f32,
    height: f32,
) -> nsh_testing::Headless {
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
            .join("tests/fixtures/baka-choice-pill.tsx")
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
        viewport: Size::new(px(width), px(height)),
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

    // Control row keeps Prompt < Choice on one row; fixed worker grid sits directly beneath.
    assert!(
        prompt_bounds.origin.x.0 < choice_bounds.origin.x.0,
        "Prompt pill should appear left of Choice pill: prompt={prompt_bounds:?}, choice={choice_bounds:?}"
    );
    assert!(
        (prompt_bounds.origin.y.0 - choice_bounds.origin.y.0).abs() < 1.0,
        "Prompt and Choice should share the control row: prompt={prompt_bounds:?}, choice={choice_bounds:?}"
    );
    assert!(
        worker_bounds.origin.y.0 > choice_bounds.origin.y.0 + choice_bounds.size.height.0
            && (worker_bounds.origin.x.0 - prompt_bounds.origin.x.0).abs() < 1.0,
        "Worker grid should sit below the control row aligned to the left edge: choice={choice_bounds:?}, worker={worker_bounds:?}"
    );
    assert!(
        worker_bounds.size.width.0 < 260.0,
        "Single worker pill should occupy one 3-column slot, not stretch full width: {worker_bounds:?}"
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
    assert!(
        worker_second.origin.y.0 > choice_first.origin.y.0 + choice_first.size.height.0
            && (worker_second.origin.x.0 - choice_first.origin.x.0).abs() < 1.0,
        "Without Prompt pills, Choice sits on the control row above the worker grid: choice={choice_first:?}, worker={worker_second:?}"
    );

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
    assert!(
        pw_worker.origin.y.0 > pw_prompt.origin.y.0 + pw_prompt.size.height.0
            && (pw_worker.origin.x.0 - pw_prompt.origin.x.0).abs() < 1.0,
        "With Choice hidden, Prompt stays on the control row above the left-aligned worker grid: prompt={pw_prompt:?}, worker={pw_worker:?}"
    );
    let pw_vgap = pw_worker.origin.y.0 - (pw_prompt.origin.y.0 + pw_prompt.size.height.0);
    assert!(
        (4.0..=10.0).contains(&pw_vgap),
        "Expected clean 6px vertical gap between control row and worker grid, got {pw_vgap}"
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

    // Switching from a regular (non-Baka) session into the Baka session keeps Dismiss All available.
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

    // (f) All empty (no Prompt, no Worker, all choices visible): outer BakaWorkerPills container unmounts completely.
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
            && (prompt_pill.origin.y.0 - choice_pill.origin.y.0).abs() < 1.0,
        "Touch control row should keep Prompt < Choice on one row: prompt={prompt_pill:?}, choice={choice_pill:?}"
    );
    assert!(
        worker_pill.origin.y.0 > choice_pill.origin.y.0 + choice_pill.size.height.0
            && (worker_pill.origin.x.0 - prompt_pill.origin.x.0).abs() < 1.0,
        "Touch worker grid should sit below the control row aligned to the left edge: choice={choice_pill:?}, worker={worker_pill:?}"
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

#[test]
fn worker_grid_keeps_fixed_bounds_and_short_status_across_dynamic_progress_updates() {
    let mut app = start_choice_pill_app("en", Idiom::Desktop);
    app.wait_for("text:Prompt template").unwrap();
    app.press("role:button[Scenario three-workers]").unwrap();

    app.wait_for("text:Auth audit").unwrap();
    app.wait_for("text:UI polish").unwrap();
    app.wait_for("text:CI triage").unwrap();

    // Long file paths and verbose summary sentences stay out of pill text (reserved for hover tooltips).
    assert!(!app.screen().shows("BakaWorkerPills.tsx"));
    assert!(!app.screen().shows("Comparing failure logs"));
    assert!(app.screen().shows("Thinking"));
    assert!(app.screen().shows("Working"));

    let bar0 = app
        .screen()
        .layout("label:Active Baka tasks")
        .unwrap()
        .unwrap()
        .bounds;
    let alpha0 = app
        .screen()
        .layout("role:button[/Auth audit/]")
        .unwrap()
        .unwrap()
        .bounds;
    let beta0 = app
        .screen()
        .layout("role:button[/UI polish/]")
        .unwrap()
        .unwrap()
        .bounds;
    let gamma0 = app
        .screen()
        .layout("role:button[/CI triage/]")
        .unwrap()
        .unwrap()
        .bounds;

    assert!(
        (bar0.size.height.0 - 28.0).abs() < 1.0,
        "3 active workers in 3-column desktop grid must occupy exactly one 28px row: {bar0:?}"
    );
    assert!(
        (alpha0.origin.y.0 - beta0.origin.y.0).abs() < 1.0
            && (beta0.origin.y.0 - gamma0.origin.y.0).abs() < 1.0,
        "All 3 active worker pills must align on row 1: {alpha0:?}, {beta0:?}, {gamma0:?}"
    );
    assert!(
        (alpha0.size.width.0 - beta0.size.width.0).abs() < 1.5
            && (beta0.size.width.0 - gamma0.size.width.0).abs() < 1.5,
        "3-column worker grid cells must have equal width: {alpha0:?}, {beta0:?}, {gamma0:?}"
    );
    assert!(
        alpha0.origin.x.0 < beta0.origin.x.0
            && beta0.origin.x.0 < gamma0.origin.x.0
            && gamma0.origin.x.0 + gamma0.size.width.0 <= 720.0,
        "3 active worker pills should fill the 720px row left-to-right: {alpha0:?}, {beta0:?}, {gamma0:?}"
    );

    // Cycle dynamic progress: thinking -> edit(long file path) -> verbose summary -> waiting(approval).
    for expected_step in 1..=3 {
        app.press("role:button[Cycle worker progress]").unwrap();
        app.wait_for(&format!("text:/ProgressStep: {expected_step}/"))
            .unwrap();

        assert!(!app.screen().shows("BakaWorkerPills.tsx"));
        assert!(!app.screen().shows("Inspecting full-width layout metrics"));
        assert!(!app.screen().shows("Waiting for approval"));
        if expected_step == 3 {
            assert!(app.screen().shows("Waiting"));
        }

        let bar_next = app
            .screen()
            .layout("label:Active Baka tasks")
            .unwrap()
            .unwrap()
            .bounds;
        let alpha = app
            .screen()
            .layout("role:button[/Auth audit/]")
            .unwrap()
            .unwrap()
            .bounds;
        let beta = app
            .screen()
            .layout("role:button[/UI polish/]")
            .unwrap()
            .unwrap()
            .bounds;
        let gamma = app
            .screen()
            .layout("role:button[/CI triage/]")
            .unwrap()
            .unwrap()
            .bounds;

        assert!(
            (bar_next.size.height.0 - bar0.size.height.0).abs() < 0.5
                && (alpha.origin.x.0 - alpha0.origin.x.0).abs() < 0.5
                && (alpha.origin.y.0 - alpha0.origin.y.0).abs() < 0.5
                && (alpha.size.width.0 - alpha0.size.width.0).abs() < 0.5
                && (beta.origin.x.0 - beta0.origin.x.0).abs() < 0.5
                && (beta.origin.y.0 - beta0.origin.y.0).abs() < 0.5
                && (beta.size.width.0 - beta0.size.width.0).abs() < 0.5
                && (gamma.origin.x.0 - gamma0.origin.x.0).abs() < 0.5
                && (gamma.origin.y.0 - gamma0.origin.y.0).abs() < 0.5
                && (gamma.size.width.0 - gamma0.size.width.0).abs() < 0.5,
            "Dynamic progress step {expected_step} caused pixel jitter: bar={bar_next:?}, alpha={alpha:?}, beta={beta:?}, gamma={gamma:?}"
        );
    }

    // Hover tooltips surface the full title and latest detailed progress kept out of the pill.
    app.hover("role:button[/UI polish/]").unwrap();
    app.wait_for("text:UI polish: stabilize pill row height")
        .unwrap();
    app.wait_for("text:Editing products/maka/workbench/app/BakaWorkerPills.tsx")
        .unwrap();

    app.hover("role:button[/CI triage/]").unwrap();
    app.wait_for("text:CI triage: verify failing test logs")
        .unwrap();
    app.wait_for("text:/Comparing failure logs from macOS and Linux runners/")
        .unwrap();

    // Step 3 placed worker-alpha in waiting(approval): tooltip reports the exact waiting reason.
    app.hover("role:button[/Auth audit/]").unwrap();
    app.wait_for("text:Waiting for approval").unwrap();
}

#[test]
fn five_workers_form_two_aligned_equal_width_rows_without_stretching_partial_row() {
    let mut app = start_choice_pill_app("en", Idiom::Desktop);
    app.wait_for("text:Prompt template").unwrap();
    app.press("role:button[Scenario five-workers]").unwrap();

    app.wait_for("text:Auth audit").unwrap();
    app.wait_for("text:Docs sync").unwrap();

    let bar = app
        .screen()
        .layout("label:Active Baka tasks")
        .unwrap()
        .unwrap()
        .bounds;
    let w1 = app
        .screen()
        .layout("role:button[/Auth audit/]")
        .unwrap()
        .unwrap()
        .bounds;
    let w2 = app
        .screen()
        .layout("role:button[/UI polish/]")
        .unwrap()
        .unwrap()
        .bounds;
    let w3 = app
        .screen()
        .layout("role:button[/Schema check/]")
        .unwrap()
        .unwrap()
        .bounds;
    let w4 = app
        .screen()
        .layout("role:button[/Search index/]")
        .unwrap()
        .unwrap()
        .bounds;
    let w5 = app
        .screen()
        .layout("role:button[/Docs sync/]")
        .unwrap()
        .unwrap()
        .bounds;

    // 2 rows of 28px + 6px row gap = 62px total height.
    assert!(
        (bar.size.height.0 - 62.0).abs() < 1.5,
        "5 workers in 3-column grid should occupy 2 rows (62px): {bar:?}"
    );
    // Row 1 holds w1, w2, w3; row 2 holds w4, w5.
    assert!(
        (w1.origin.y.0 - w2.origin.y.0).abs() < 1.0 && (w2.origin.y.0 - w3.origin.y.0).abs() < 1.0
    );
    assert!((w4.origin.y.0 - w5.origin.y.0).abs() < 1.0 && w4.origin.y.0 > w1.origin.y.0 + 28.0);
    // Partial row 2 stays strictly column-aligned with row 1 instead of stretching full width.
    assert!(
        (w4.origin.x.0 - w1.origin.x.0).abs() < 1.0
            && (w4.size.width.0 - w1.size.width.0).abs() < 1.5
            && (w5.origin.x.0 - w2.origin.x.0).abs() < 1.0
            && (w5.size.width.0 - w2.size.width.0).abs() < 1.5,
        "Partial second row must match row 1 column x and width: w1={w1:?}, w2={w2:?}, w4={w4:?}, w5={w5:?}"
    );
}

#[test]
fn many_workers_form_fixed_grid_and_preserve_choice_strip_across_idioms() {
    for (idiom, expected_height) in [
        (Idiom::Desktop, 28.0_f32),
        (Idiom::Phone, 36.0_f32),
        (Idiom::Terminal, 22.0_f32),
    ] {
        let mut app = start_choice_pill_app("en", idiom);
        app.wait_for("text:Prompt template").unwrap();
        app.press("role:button[Scenario many-workers-choice]")
            .unwrap();

        app.wait_for("text:Choices·2").unwrap();
        app.wait_for("text:Auth audit").unwrap();
        app.wait_for("text:+1").unwrap();

        let choice_bounds = app
            .screen()
            .layout("label:Choices·2")
            .unwrap()
            .unwrap()
            .bounds;
        let first_worker = app
            .screen()
            .layout("role:button[/Auth audit/]")
            .unwrap()
            .unwrap()
            .bounds;
        let second_worker = app
            .screen()
            .layout("role:button[/UI polish/]")
            .unwrap()
            .unwrap()
            .bounds;
        let toggle_btn = app
            .screen()
            .layout("role:button[Show 1 more tasks]")
            .unwrap()
            .unwrap()
            .bounds;

        assert!(
            (choice_bounds.size.height.0 - expected_height).abs() < 1.0
                && (first_worker.size.height.0 - expected_height).abs() < 1.0
                && (toggle_btn.size.height.0 - expected_height).abs() < 1.0,
            "Idiom {idiom:?} heights must match {expected_height}: choice={choice_bounds:?}, worker={first_worker:?}, toggle={toggle_btn:?}"
        );
        assert!(
            first_worker.origin.y.0 > choice_bounds.origin.y.0 + choice_bounds.size.height.0
                && (first_worker.origin.y.0 - second_worker.origin.y.0).abs() < 1.0
                && (first_worker.size.width.0 - second_worker.size.width.0).abs() < 1.5,
            "Idiom {idiom:?} workers should form an equal-width grid beneath ChoiceStrip: choice={choice_bounds:?}, w1={first_worker:?}, w2={second_worker:?}"
        );
        assert!(
            toggle_btn.origin.y.0 > first_worker.origin.y.0
                && (toggle_btn.origin.x.0 - first_worker.origin.x.0).abs() < 1.0,
            "Idiom {idiom:?} +1 toggle should align to column 1 below full worker rows: w1={first_worker:?}, toggle={toggle_btn:?}"
        );

        // Expanding the 7th worker fills the same trailing row (column 1 = worker 7, column 2 = Collapse tasks) without extra height.
        app.press("role:button[Show 1 more tasks]").unwrap();
        app.wait_for("text:Collapse tasks").unwrap();
        app.wait_for("text:Seventh worker").unwrap();
        let seventh = app
            .screen()
            .layout("role:button[/Seventh worker/]")
            .unwrap()
            .unwrap()
            .bounds;
        let collapse_btn = app
            .screen()
            .layout("role:button[Collapse tasks]")
            .unwrap()
            .unwrap()
            .bounds;
        assert!(
            (seventh.origin.y.0 - toggle_btn.origin.y.0).abs() < 1.0
                && (seventh.origin.x.0 - first_worker.origin.x.0).abs() < 1.0
                && (seventh.size.width.0 - first_worker.size.width.0).abs() < 1.5
                && (collapse_btn.origin.y.0 - seventh.origin.y.0).abs() < 1.0
                && (collapse_btn.origin.x.0 - second_worker.origin.x.0).abs() < 1.0,
            "Idiom {idiom:?} expanding 7th worker should stay on the same trailing row aligned to grid columns: w1={first_worker:?}, w2={second_worker:?}, w7={seventh:?}, collapse={collapse_btn:?}"
        );

        // Choice strip actions (↑/↓ and Dismiss All confirmation) stay independent and interactive.
        app.press("role:button[Dismiss all pending choices]")
            .unwrap();
        app.wait_for("text:Dismiss all?").unwrap();
        let choice_confirm = app
            .screen()
            .layout("label:Choices·2")
            .unwrap()
            .unwrap()
            .bounds;
        assert!(
            (choice_confirm.origin.y.0 - choice_bounds.origin.y.0).abs() < 0.5
                && (choice_confirm.size.height.0 - expected_height).abs() < 1.0,
            "Idiom {idiom:?} arming Dismiss all? must keep control row stable: {choice_confirm:?}"
        );
    }
}

#[test]
fn narrow_viewports_keep_choice_strip_and_two_column_grid_uncompressed() {
    for (idiom, width, height, expected_height) in [
        (Idiom::Phone, 375.0_f32, 667.0_f32, 36.0_f32),
        (Idiom::Desktop, 420.0_f32, 360.0_f32, 28.0_f32),
    ] {
        let mut app = start_choice_pill_app_with_viewport("en", idiom, width, height);
        app.wait_for("text:Prompt template").unwrap();
        app.press("role:button[Scenario many-workers-choice]")
            .unwrap();

        app.wait_for("text:Choices·2").unwrap();
        app.wait_for("text:Auth audit").unwrap();
        app.wait_for("text:Schema check").unwrap();

        let choice = app
            .screen()
            .layout("label:Choices·2")
            .unwrap()
            .unwrap()
            .bounds;
        let w1 = app
            .screen()
            .layout("role:button[/Auth audit/]")
            .unwrap()
            .unwrap()
            .bounds;
        let w2 = app
            .screen()
            .layout("role:button[/UI polish/]")
            .unwrap()
            .unwrap()
            .bounds;
        let w3 = app
            .screen()
            .layout("role:button[/Schema check/]")
            .unwrap()
            .unwrap()
            .bounds;

        assert!(
            choice.origin.x.0 + choice.size.width.0 <= width,
            "Narrow {idiom:?} ({width}px) ChoiceStrip must stay inside viewport: {choice:?}"
        );
        assert!(
            (choice.size.height.0 - expected_height).abs() < 1.0
                && (w1.size.height.0 - expected_height).abs() < 1.0
                && w1.origin.y.0 > choice.origin.y.0 + choice.size.height.0,
            "Narrow {idiom:?} ({width}px) must keep ChoiceStrip above worker grid: choice={choice:?}, w1={w1:?}"
        );
        // 2-column grid on narrow viewports: w1 & w2 share row 1 with equal width; w3 starts row 2 aligned with w1.
        assert!(
            (w1.origin.y.0 - w2.origin.y.0).abs() < 1.0
                && (w1.size.width.0 - w2.size.width.0).abs() < 1.5
                && w2.origin.x.0 + w2.size.width.0 <= width
                && w3.origin.y.0 > w1.origin.y.0 + expected_height
                && (w3.origin.x.0 - w1.origin.x.0).abs() < 1.0
                && (w3.size.width.0 - w1.size.width.0).abs() < 1.5,
            "Narrow {idiom:?} ({width}px) should render an uncompressed 2-column grid: w1={w1:?}, w2={w2:?}, w3={w3:?}"
        );

        // Arming Dismiss all? widens the control-row ChoiceStrip without shifting the grid below.
        app.press("role:button[Dismiss all pending choices]")
            .unwrap();
        app.wait_for("text:Dismiss all?").unwrap();
        let choice_confirm = app
            .screen()
            .layout("label:Choices·2")
            .unwrap()
            .unwrap()
            .bounds;
        let w1_confirm = app
            .screen()
            .layout("role:button[/Auth audit/]")
            .unwrap()
            .unwrap()
            .bounds;
        assert!(
            choice_confirm.origin.x.0 + choice_confirm.size.width.0 <= width
                && (choice_confirm.origin.y.0 - choice.origin.y.0).abs() < 0.5
                && (w1_confirm.origin.y.0 - w1.origin.y.0).abs() < 0.5
                && (w1_confirm.size.width.0 - w1.size.width.0).abs() < 0.5,
            "Narrow {idiom:?} ({width}px) arming Dismiss all? must keep ChoiceStrip inside viewport and grid untouched: choice={choice_confirm:?}, w1={w1_confirm:?}"
        );
    }
}
