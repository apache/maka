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

use std::{
    path::Path,
    time::{Duration, SystemTime},
};

use nsh_core::{
    Size,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

fn start_patterns_fixture() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let sets = vec![
        nsh_base::registry(),
        maka_workbench::bindings::ui_registry(),
    ];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-patterns.tsx")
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
    let mut config = nsh_engine::EngineConfig {
        viewport: Size::new(px(1100.0), px(2200.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    nsh_testing::Headless::start(config).unwrap()
}

#[test]
fn task_patterns_enforce_invariants_and_interactive_flows_in_quickjs() {
    let mut app = start_patterns_fixture();
    app.wait_for("id:patterns-root").unwrap();

    // 1. Single Primary CTA invariant: demote mode reports violation and strict throw mode throws.
    app.wait_for("text:violation:1:Escalate").unwrap();
    assert!(app.shows("violation:1:Escalate"));

    app.press("id:trigger-strict-throw").unwrap();
    app.wait_for("text:caught:SinglePrimaryCtaError").unwrap();
    assert!(app.shows("caught:SinglePrimaryCtaError"));

    // 2. ChoiceApprovalPattern: select option -> Approve primary CTA activates.
    app.press("id:choice-pattern-option-opt-b").unwrap();
    app.press("id:choice-approve-btn").unwrap();
    app.wait_for("text:approved:opt-b").unwrap();
    assert!(app.shows("approved:opt-b"));

    // 3. SettingsPattern: draft edit -> dirty bar -> unsaved leave modal -> Keep editing ->
    //    failed Save -> Revert changes rollback.
    assert!(app.shows("draft:alpha"));
    assert!(!app.screen().matches("id:settings-dirty-bar").unwrap());

    app.press("id:settings-edit-btn").unwrap();
    app.wait_for("text:draft:beta").unwrap();
    app.wait_for("id:settings-dirty-bar").unwrap();

    app.press("id:settings-leave-btn").unwrap();
    app.wait_for("id:settings-leave-dialog").unwrap();
    // P1-2: saveAndLeave failure keeps dialog open and renders error Callout inside the dialog!
    app.press("id:settings-leave-dialog-save").unwrap();
    app.wait_for("id:settings-leave-dialog-error").unwrap();
    assert!(app.shows("Validation rejected"));
    assert!(app.screen().matches("id:settings-leave-dialog").unwrap());
    app.press("id:settings-leave-dialog-stay").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert!(!app.screen().matches("id:settings-leave-dialog").unwrap());
    assert!(app.shows("left:0"));
    assert!(app.shows("draft:beta"));

    app.press("Revert changes").unwrap();
    app.wait_for("text:draft:alpha").unwrap();
    assert!(!app.screen().matches("id:settings-dirty-bar").unwrap());

    // 4. AsyncActionPattern: width lock during 300ms+ loading + in-place failure recovery retry.
    let idle_width = app
        .screen()
        .layout("id:async-run-btn")
        .unwrap()
        .unwrap()
        .bounds
        .size
        .width;
    app.press("id:async-run-btn").unwrap();
    app.run_for(Duration::from_millis(320)).unwrap();
    let loading_width = app
        .screen()
        .layout("id:async-run-btn")
        .unwrap()
        .unwrap()
        .bounds
        .size
        .width;
    assert_eq!(
        loading_width, idle_width,
        "AsyncActionPattern button width must stay locked during loading"
    );

    app.run_for(Duration::from_millis(100)).unwrap();
    app.wait_for("Upload timed out").unwrap();
    // Advance past 500ms min-hold so retry button is ready, then retry in-place.
    app.run_for(Duration::from_millis(500)).unwrap();
    app.press("id:async-pattern-error >> Retry").unwrap();
    app.run_for(Duration::from_millis(400)).unwrap();
    app.wait_for("text:async:succeeded").unwrap();
    assert!(app.shows("async:succeeded"));

    // 5. DestructiveActionPattern: reversible Undo bar blocks re-trigger while open and restores cleanly.
    assert!(app.shows("archived:no"));
    app.press("id:undo-pattern-trigger").unwrap();
    app.wait_for("text:archived:yes").unwrap();
    app.wait_for("Thread archived").unwrap();
    assert!(
        app.screen()
            .accessibility_state("id:undo-pattern-trigger")
            .unwrap()
            .disabled,
        "Undo trigger button must be disabled while pending undo bar is open"
    );
    app.press("id:undo-pattern-undo-btn").unwrap();
    app.wait_for("text:archived:no").unwrap();
    assert!(!app.screen().matches("id:undo-pattern-undo-bar").unwrap());

    // 6. DestructiveActionPattern: irreversible ModalDialog locks initial focus on Cancel.
    assert!(app.shows("deleted:0"));
    app.press("id:confirm-pattern-trigger").unwrap();
    app.wait_for("id:confirm-pattern-dialog").unwrap();
    // Pressing Return immediately MUST activate Cancel (not Delete permanently).
    app.press_key("Return").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert!(
        !app.screen().matches("id:confirm-pattern-dialog").unwrap(),
        "Pressing Return on freshly opened destructive dialog should activate Cancel"
    );
    assert!(
        app.shows("deleted:0"),
        "Initial focus on Cancel must prevent accidental execution"
    );

    // Re-open and explicitly press bottom-right concrete danger verb CTA.
    app.press("id:confirm-pattern-trigger").unwrap();
    app.wait_for("id:confirm-pattern-dialog").unwrap();
    app.press("id:confirm-pattern-confirm").unwrap();
    app.wait_for("text:deleted:1").unwrap();
    assert!(!app.screen().matches("id:confirm-pattern-dialog").unwrap());

    // 7. CollectionPattern: non-destructive inline refresh error when totalCount > 0, retry clears it, then filter chips.
    assert!(
        app.screen()
            .matches("id:collection-pattern-refresh-error")
            .unwrap()
    );
    assert!(app.shows("Refresh timed out"));
    app.press("id:collection-pattern-refresh-error >> Retry")
        .unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert!(
        !app.screen()
            .matches("id:collection-pattern-refresh-error")
            .unwrap()
    );
    assert!(app.shows("3"));
    app.press("id:collection-pattern-filter-done").unwrap();
    app.wait_for("1 / 3").unwrap();
    app.press("id:collection-pattern-filter-blocked").unwrap();
    app.wait_for("No matching items").unwrap();
    app.press("Clear filters").unwrap();
    app.wait_for("Alpha task").unwrap();

    // 8. InspectorPattern 36pt header ruler & AgentActivityPattern 6pt canonical StatusDot.
    let inspector_header_h = app
        .screen()
        .layout("id:inspector-header")
        .unwrap()
        .unwrap()
        .bounds
        .size
        .height;
    assert!(
        inspector_header_h >= px(36.0),
        "InspectorPattern header height must respect 36pt ruler, got {inspector_header_h:?}"
    );

    let dot_bounds = app
        .screen()
        .layout("id:activity-dot")
        .unwrap()
        .unwrap()
        .bounds;
    assert_eq!(
        dot_bounds.size.width,
        px(6.0),
        "AgentActivity StatusDot width must be 6pt"
    );
    assert_eq!(
        dot_bounds.size.height,
        px(6.0),
        "AgentActivity StatusDot height must be 6pt"
    );

    // 9. PatternActionBar empty-actions lock release: emptying Bar 1 (without unmounting)
    //    hands primary ownership to sibling Bar 2; restoring Bar 1 then demotes Bar 1.
    assert!(app.shows("siblingViolations:1"));
    assert!(app.shows("siblingLastDemoted:Bar 2 Primary"));
    app.press("id:empty-bar1-btn").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert!(
        app.shows("siblingViolations:1"),
        "Emptying Bar 1 must release primary slot cleanly so Bar 2 claims it without a new violation"
    );
    app.press("id:restore-bar1-btn").unwrap();
    app.wait_for("text:siblingViolations:2").unwrap();
    assert!(
        app.shows("siblingLastDemoted:Bar 1 Primary"),
        "After Bar 2 took over the primary slot, restoring Bar 1 must demote Bar 1 Primary"
    );

    // 10. BrowserToolCard queued payload maps to queued (not completed) and preserves Open CTA.
    assert!(
        app.screen().matches("label:Queued page: Queued").unwrap(),
        "Queued BrowserToolCard must expose Queued status accessibility label"
    );
    assert!(
        app.screen()
            .matches("id:queued-browser-card >> label:Queued")
            .unwrap(),
        "Queued BrowserToolCard StatusDot must expose Queued accessibility label"
    );
    assert!(
        !app.screen()
            .matches("label:Queued page: Completed")
            .unwrap(),
        "Queued BrowserToolCard must not report Completed status"
    );
    app.press("id:queued-browser-card >> Open queued").unwrap();
    app.wait_for("text:queuedOpen:1:https://queued.example.com/")
        .unwrap();
    app.press("id:queued-browser-card >> Open queued").unwrap();
    app.wait_for("text:queuedOpen:2:https://queued.example.com/")
        .unwrap();

    // 11. SettingsPattern leave confirmation dialog ignores Escape while saving=true.
    app.press("id:open-saving-leave-btn").unwrap();
    app.wait_for("id:saving-leave-dialog").unwrap();
    app.press_key("Escape").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert!(
        app.screen().matches("id:saving-leave-dialog").unwrap(),
        "Pressing Escape must not dismiss SettingsPattern leave dialog while saving=true"
    );
}
