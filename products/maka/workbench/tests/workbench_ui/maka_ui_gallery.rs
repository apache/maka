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

fn start_gallery_headless() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.join("../../..");
    let sets = vec![nsh_base::registry()];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: repo_root
            .join("packages/maka-ui/src/gallery/entry.tsx")
            .canonicalize()
            .unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(repo_root),
        ..Default::default()
    })
    .unwrap();
    let mut config = nsh_engine::EngineConfig {
        viewport: Size::new(px(1280.0), px(2000.0)),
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
fn standalone_design_gallery_mounts_switches_themes_and_verifies_patterns_in_quickjs() {
    let mut app = start_gallery_headless();
    app.wait_for("id:gallery-root").unwrap();
    app.wait_for("id:gallery-section-overview").unwrap();
    assert!(app.shows("WCAG PASS"));
    assert!(app.shows("Maka Design"));

    // 1. Live Look preset switching, Dark mode, High Contrast, and Mixed Dark Sidebar polarity.
    app.press("id:overview-look-morandi").unwrap();
    app.wait_for("text:morandi · light").unwrap();
    assert!(app.shows("WCAG PASS"));

    app.press("id:gallery-scheme-dark").unwrap();
    app.wait_for("text:morandi · dark").unwrap();
    assert!(app.shows("WCAG PASS"));

    app.press("id:gallery-scheme-light").unwrap();
    app.press("id:overview-look-paper").unwrap();
    app.press("id:gallery-sidebar-charcoal").unwrap();
    app.wait_for("text:Sidebar: charcoal").unwrap();
    assert!(app.shows("WCAG PASS"));

    app.press("id:gallery-high-contrast-toggle").unwrap();
    app.wait_for("text:HC On").unwrap();
    app.wait_for("text:AAA 7:1").unwrap();
    assert!(app.shows("WCAG PASS"));
    app.press("id:gallery-high-contrast-toggle").unwrap();
    app.wait_for("text:HC Off").unwrap();
    app.wait_for("text:AA 4.5:1").unwrap();

    // Selecting the contrast Look with manual HC toggle OFF must still surface HC On + AAA 7:1.
    app.press("id:overview-look-contrast").unwrap();
    app.wait_for("text:contrast · light").unwrap();
    app.wait_for("text:HC On").unwrap();
    app.wait_for("text:AAA 7:1").unwrap();
    assert!(app.shows("WCAG PASS"));
    app.press("id:overview-look-paper").unwrap();
    app.wait_for("text:paper · light").unwrap();
    app.wait_for("text:HC Off").unwrap();
    app.wait_for("text:AA 4.5:1").unwrap();

    // 2. Foundations section: per-surface contrast matrix & concentric radius geometry.
    app.press("id:gallery-nav-foundations").unwrap();
    app.wait_for("id:gallery-section-foundations").unwrap();
    assert!(
        app.screen()
            .matches("id:scenario-foundation.surface-contrast")
            .unwrap()
    );
    assert!(
        app.screen()
            .matches("id:scenario-foundation.concentric-radii")
            .unwrap()
    );
    assert!(
        app.screen()
            .matches("id:scenario-foundation.typography-ruler")
            .unwrap()
    );

    // 3. Recipes section: 7-level surface hierarchy & mixed-polarity chrome.
    app.press("id:gallery-nav-recipes").unwrap();
    app.wait_for("id:gallery-section-recipes").unwrap();
    assert!(
        app.screen()
            .matches("id:scenario-recipe.surface-hierarchy")
            .unwrap()
    );
    assert!(
        app.screen()
            .matches("id:scenario-recipe.mixed-polarity-chrome")
            .unwrap()
    );
    assert!(
        app.screen()
            .matches("id:scenario-recipe.capsule-fade")
            .unwrap()
    );

    // 4. Components section: orthogonal Button matrix, selection controls, delayed loading & runtime contract.
    app.press("id:gallery-nav-components").unwrap();
    app.wait_for("id:gallery-section-components").unwrap();
    assert!(app.screen().matches("id:btn-matrix-danger-quiet").unwrap());
    assert!(
        app.screen()
            .matches("id:scenario-runtime.plugin-ui-contract")
            .unwrap()
    );

    // Verify 300ms delayed loading button locks width in Components section.
    let btn_idle_w = app
        .screen()
        .layout("id:gallery-delayed-loading-btn")
        .unwrap()
        .unwrap()
        .bounds
        .size
        .width;
    app.press("id:gallery-delayed-loading-toggle").unwrap();
    app.run_for(Duration::from_millis(350)).unwrap();
    let btn_loading_w = app
        .screen()
        .layout("id:gallery-delayed-loading-btn")
        .unwrap()
        .unwrap()
        .bounds
        .size
        .width;
    assert_eq!(
        btn_loading_w, btn_idle_w,
        "Gallery delayed loading button must keep exact width while spinner is visible"
    );

    // 5. Task Patterns section: interactive Settings draft, ChoiceApproval, AsyncAction width-lock, Destructive Undo.
    app.press("id:gallery-nav-patterns").unwrap();
    app.wait_for("id:gallery-section-patterns").unwrap();

    app.press("id:gallery-settings-stage-edit").unwrap();
    app.wait_for("id:gallery-settings-dirty-bar").unwrap();

    app.press("id:gallery-choice-approve").unwrap();
    app.wait_for("text:approved:sandbox").unwrap();

    let async_idle_w = app
        .screen()
        .layout("id:gallery-async-btn")
        .unwrap()
        .unwrap()
        .bounds
        .size
        .width;
    app.press("id:gallery-async-btn").unwrap();
    app.run_for(Duration::from_millis(310)).unwrap();
    let async_loading_w = app
        .screen()
        .layout("id:gallery-async-btn")
        .unwrap()
        .unwrap()
        .bounds
        .size
        .width;
    assert_eq!(
        async_loading_w, async_idle_w,
        "Gallery AsyncActionPattern button width must stay locked during loading"
    );

    // Live Inspector audit readout reflects actual audited pairs (not a stale constant).
    assert!(app.shows("84 PASS"));
    assert!(!app.shows("64 PASS"));

    app.press("id:gallery-undo-trigger").unwrap();
    app.wait_for("id:gallery-undo-bar").unwrap();
    assert!(app.shows("Thread archived"));
    assert!(app.shows("Archived (Undo active)"));

    // Once the Undo window expires, the trigger button must sync out of the active Undo label.
    app.run_for(Duration::from_millis(6500)).unwrap();
    app.wait_for("text:Archive Thread (Committed)").unwrap();
    assert!(!app.shows("Archived (Undo active)"));

    // Unsaved draft navigation guard: attempting to leave Patterns opens the leave modal.
    app.press("id:gallery-nav-overview").unwrap();
    app.wait_for("id:gallery-settings-leave-dialog").unwrap();
    assert!(
        app.screen().matches("id:gallery-section-patterns").unwrap(),
        "Leave guard must keep Patterns mounted while confirmation dialog is open"
    );

    // Keep editing closes the modal (after overlayExit transition) and preserves the staged dirty draft.
    app.press("id:gallery-settings-leave-dialog-stay").unwrap();
    app.run_for(Duration::from_millis(300)).unwrap();
    assert!(
        !app.screen()
            .matches("id:gallery-settings-leave-dialog")
            .unwrap(),
        "Keep editing must close the leave dialog"
    );
    assert!(app.screen().matches("id:gallery-section-patterns").unwrap());
    assert!(
        app.screen()
            .matches("id:gallery-settings-dirty-bar")
            .unwrap(),
        "Keep editing must preserve staged draft changes"
    );

    // Discard changes confirms navigation to Overview.
    app.press("id:gallery-nav-overview").unwrap();
    app.wait_for("id:gallery-settings-leave-dialog").unwrap();
    app.press("id:gallery-settings-leave-dialog-discard")
        .unwrap();
    app.wait_for("id:gallery-section-overview").unwrap();

    // Save and leave commits staged changes and proceeds to Anti-Patterns.
    app.press("id:gallery-nav-patterns").unwrap();
    app.wait_for("id:gallery-section-patterns").unwrap();
    app.press("id:gallery-settings-stage-edit").unwrap();
    app.wait_for("id:gallery-settings-dirty-bar").unwrap();
    app.press("id:gallery-nav-antipatterns").unwrap();
    app.wait_for("id:gallery-settings-leave-dialog").unwrap();
    app.press("id:gallery-settings-leave-dialog-save").unwrap();

    // 6. Layer 5 Anti-Patterns Lab: verify live Single Primary CTA violation telemetry.
    app.wait_for("id:gallery-section-antipatterns").unwrap();
    app.wait_for("text:Caught: demoted:Export Copy").unwrap();
    assert!(app.shows("Caught: demoted:Export Copy"));
}
