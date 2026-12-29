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
struct RoleScheduledCardTestHost;

#[nsh_core::element::class]
impl RoleScheduledCardTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_cards(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(RoleScheduledCardTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/role-scheduled-tool-cards.tsx")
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
    let viewport = Size::new(px(760.0), px(4200.0));
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport,
        environment: Environment {
            os: Os::MacOs,
            idiom,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

fn wait_for_text_containing(app: &mut nsh_testing::Headless, needle: &str) {
    app.wait_until(
        &format!("text containing {needle:?}"),
        Duration::from_secs(3),
        |screen| screen.texts().into_iter().any(|t| t.contains(needle)),
    )
    .unwrap();
}

#[test]
fn group_work_card_shows_the_task_members_and_choices_without_raw_json() {
    let mut app = start_cards(Idiom::Desktop);
    let title = "text:Group tasks · Release (2)";
    app.wait_for(title).unwrap();
    assert!(!app.screen().matches("text:publish").unwrap());
    app.press(title).unwrap();
    app.wait_for("text:Release").unwrap();
    wait_for_text_containing(&mut app, "Build release\nreviewer");
    app.wait_for("text:Linked choices").unwrap();
    app.wait_for("text:publish").unwrap();
    app.wait_for("text:Waiting on you").unwrap();
    let text = app.screen().texts().join(" ");
    assert!(!text.contains("memberSessionIds") && !text.contains("work_release"));
}

#[test]
fn agent_role_and_scheduled_task_cards_render_all_modes_folding_and_errors() {
    let mut app = start_cards(Idiom::Desktop);
    let gone = Duration::from_secs(2);

    // AgentRole: list (with invalidFile error preserved), read (with folded instruction),
    // conflict warning, deleted receipt, and running save arguments.
    app.wait_for("text:List agent roles").unwrap();
    app.wait_for("text:2 roles").unwrap();
    wait_for_text_containing(
        &mut app,
        "Neon Reviewer (@neon-reviewer) · .maka/agents/neon-reviewer.md · Gemini Neon · Antigravity · high",
    );
    app.wait_for("text:Invalid YAML frontmatter: unexpected colon on line 4")
        .unwrap();

    app.wait_for("text:Read agent role · neon-reviewer")
        .unwrap();
    app.wait_for("text:Gemini Neon · Antigravity · high")
        .unwrap();
    app.wait_for("text:Read-only · Worktree · Skills: deep-code-review, simplify-audit")
        .unwrap();
    // 10-line markdown instruction folds to 6 preview lines on desktop with expand chip.
    app.wait_for("role:button[Show 4 more lines]").unwrap();
    app.press("role:button[Show 4 more lines]").unwrap();
    wait_for_text_containing(&mut app, "9. Keep review findings actionable and concrete.");
    app.wait_for("role:button[Show fewer lines]").unwrap();

    app.wait_for("text:This role changed on disk.").unwrap();
    app.wait_for("text:Role deleted").unwrap();
    app.wait_for("text:stale-helper · Personal (~/.maka/agents)")
        .unwrap();
    app.wait_for("text:old-auditor").unwrap();
    app.wait_for("text:gpt-5 (openai) · high").unwrap();

    // Expand collapsed save card to verify Role saved status and detail projection.
    app.press("text:Save agent role · Neon Reviewer").unwrap();
    app.wait_for("text:Role saved").unwrap();
    app.wait_for("text:Verify every invariant.").unwrap();

    // ScheduledTask: create (script + waiting for approval), get (ScheduledDetail + runs + lastError),
    // test_script (matched + error), list, and failed pause.
    app.wait_for("text:Create automation · Watch CI").unwrap();
    app.wait_for("text:Proactive discovery · Read-only")
        .unwrap();
    app.wait_for("text:Automation saved · Waiting for approval · Revision 1")
        .unwrap();
    // create with expiresAt: null must not report Cleared (Patch::Clear only exists on update).
    assert!(
        !app.screen()
            .texts()
            .into_iter()
            .any(|t| t.contains("Expires on: Cleared")),
        "create with null expiresAt must not show Cleared"
    );

    // Expanding update with maxFires: null / expiresAt: null shows Cleared.
    app.press("text:Update automation · Watch CI").unwrap();
    wait_for_text_containing(&mut app, "Maximum runs: Cleared");
    wait_for_text_containing(&mut app, "Expires on: Cleared");

    wait_for_text_containing(
        &mut app,
        "GitHub API rate limit exceeded (403 secondary throttle)",
    );
    wait_for_text_containing(&mut app, "Consecutive errors: 2");
    app.wait_for("text:commit-5e7081543f").unwrap();
    app.wait_for("text:Recent runs").unwrap();
    wait_for_text_containing(&mut app, "HTTP 403 rate limit");

    app.wait_for("text:Matched (true) — will trigger · 42 ms")
        .unwrap();
    app.wait_for("text:PR #8313 merged on main").unwrap();
    app.wait_for("text:Fetched 1 merged pull request").unwrap();
    app.wait_for("text:Using cached token").unwrap();

    app.wait_for("text:Script reported an error · 17 ms")
        .unwrap();
    app.wait_for("text:Error: missing build record at check.js:1:7")
        .unwrap();

    app.wait_for("text:Morning Digest").unwrap();
    wait_for_text_containing(&mut app, "Cron · 0 9 * * 1-5");
    app.wait_for("text:Nightly Discovery").unwrap();
    app.wait_for("text:More automations are available").unwrap();

    app.wait_for("text:This automation no longer exists.")
        .unwrap();
    app.wait_for("text:task-missing").unwrap();

    // Verify no raw JSON keys leaked into projected cards by default.
    app.wait_for_gone("text:writableLocations", gone).unwrap();
    app.wait_for_gone("text:lastDedupeKey", gone).unwrap();
}

#[test]
fn agent_role_and_scheduled_task_cards_render_in_terminal_idiom() {
    let mut app = start_cards(Idiom::Terminal);
    app.wait_for("text:List agent roles").unwrap();
    app.wait_for("text:2 roles").unwrap();
    app.wait_for("text:Matched (true) — will trigger · 42 ms")
        .unwrap();
    app.wait_for("text:This automation no longer exists.")
        .unwrap();
}
