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
struct QuickSplitHost;

#[nsh_core::element::class]
impl QuickSplitHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn refresh_directory(&self) {}

    pub fn notify_network_change(&self) {}

    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        vec![]
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn split_layout_app() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(QuickSplitHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/quick-launcher-split-layout.tsx")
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
    // Use a tall viewport (1200pt) so Launcher is never artificially constrained by
    // the test viewport and must enforce its own MAX_HEIGHT (560pt) layout cap.
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(720.0), px(1200.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    nsh_testing::Headless::start(config).unwrap()
}

macro_rules! layout {
    ($app:expr, $selector:expr) => {{
        let selector = $selector;
        $app.screen()
            .layout(selector)
            .unwrap_or_else(|err| panic!("layout query failed for {selector}: {err}"))
            .unwrap_or_else(|| panic!("no layout found for {selector}"))
    }};
}

#[test]
fn long_text_split_preview_stays_within_max_height_scrolls_and_keeps_fields_and_footer_visible() {
    let mut app = split_layout_app();
    app.wait_for("id:quick-preview-scroll").unwrap();
    app.wait_for("text:Clipboard format").unwrap();
    app.wait_for("role:button[Launcher actions]").unwrap();

    let frame = layout!(app, "id:quick-launcher-frame");
    let split = layout!(app, "id:quick-launcher-split");
    let preview_scroll = layout!(app, "id:quick-preview-scroll");
    let preview_text = layout!(app, "id:quick-preview-text");
    let fields = layout!(app, "id:quick-preview-fields");
    let footer_actions = layout!(app, "role:button[Launcher actions]");

    let frame_bottom = frame.bounds.origin.y + frame.bounds.size.height;

    // 1. Launcher stays strictly within MAX_HEIGHT (560pt) and split row locks to 360pt.
    assert!(
        frame.bounds.size.height <= px(560.0),
        "Launcher height {:?} exceeded MAX_HEIGHT 560",
        frame.bounds.size.height
    );
    assert!(
        (split.bounds.size.height.0 - 360.0).abs() <= 1.0,
        "Expected split row height ~360pt without banners, got {:?}",
        split.bounds.size.height
    );

    // 2. Right preview text overflows inside its bounded Scroll viewport and can scroll.
    assert!(
        preview_text.bounds.size.height > preview_scroll.bounds.size.height + px(200.0),
        "Expected long preview text ({:?}) to overflow preview scroll viewport ({:?})",
        preview_text.bounds.size.height,
        preview_scroll.bounds.size.height
    );
    assert!(
        preview_text.clipped,
        "Long preview text must be clipped by the bounded preview Scroll viewport"
    );
    let initial_text_y = preview_text.bounds.origin.y;
    app.scroll("id:quick-preview-scroll", px(160.0)).unwrap();
    let scrolled_text_y = layout!(app, "id:quick-preview-text").bounds.origin.y;
    assert!(
        scrolled_text_y < initial_text_y,
        "Scrolling quick-preview-scroll should move preview text upward (before={initial_text_y:?}, after={scrolled_text_y:?})"
    );

    // 3. Metadata fields and QuickFooter remain completely visible and unclipped inside frame.
    assert!(!fields.clipped, "Preview fields must not be clipped");
    assert!(
        fields.bounds.origin.y + fields.bounds.size.height <= frame_bottom + px(0.5),
        "Preview fields extend past Launcher frame bottom"
    );
    assert!(
        !footer_actions.clipped,
        "QuickFooter actions button must not be clipped"
    );
    assert!(
        footer_actions.bounds.origin.y + footer_actions.bounds.size.height
            <= frame_bottom + px(0.5),
        "QuickFooter extends past Launcher frame bottom"
    );
}

#[test]
fn split_preview_shrinks_under_problem_and_confirm_banners_without_clipping_quick_footer() {
    let mut app = split_layout_app();
    app.wait_for("id:quick-preview-scroll").unwrap();
    app.wait_for("role:button[Launcher actions]").unwrap();

    // 1. Show the problem() callout banner.
    app.press("id:trigger-problem").unwrap();
    app.wait_for(
        "text:Could not refresh clipboard history: network timeout while syncing cloud backup. Please retry shortly.",
    )
    .unwrap();

    // 2. Open the Launcher actions menu and select the destructive action to open confirm().
    app.press("role:button[Launcher actions]").unwrap();
    app.wait_for("text:Delete Entry…").unwrap();
    app.press("text:Delete Entry…").unwrap();
    app.wait_for("text:Delete this clipboard entry permanently? This cannot be undone.")
        .unwrap();

    let frame = layout!(app, "id:quick-launcher-frame");
    let split = layout!(app, "id:quick-launcher-split");
    let fields = layout!(app, "id:quick-preview-fields");
    let footer_actions = layout!(app, "role:button[Launcher actions]");
    let frame_bottom = frame.bounds.origin.y + frame.bounds.size.height;

    assert!(
        frame.bounds.size.height <= px(560.0),
        "Launcher height {:?} exceeded MAX_HEIGHT 560 with problem + confirm banners",
        frame.bounds.size.height
    );
    assert!(
        split.bounds.size.height < px(360.0),
        "Expected split row ({:?}) to shrink below 360pt to make room for problem + confirm banners",
        split.bounds.size.height
    );
    assert!(
        !fields.clipped,
        "Preview fields must remain unclipped when split row shrinks for problem + confirm banners"
    );
    assert!(
        !footer_actions.clipped,
        "QuickFooter must remain unclipped when problem + confirm banners are both visible"
    );
    assert!(
        footer_actions.bounds.size.height >= px(27.5),
        "QuickFooter actions button should keep its full 28pt height, got {:?}",
        footer_actions.bounds.size.height
    );
    assert!(
        footer_actions.bounds.origin.y + footer_actions.bounds.size.height
            <= frame_bottom + px(0.5),
        "QuickFooter ({:?}) was pushed past Launcher frame bottom ({frame_bottom:?})",
        footer_actions.bounds
    );
}
