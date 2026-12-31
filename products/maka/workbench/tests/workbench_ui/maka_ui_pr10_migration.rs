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
struct Pr10MigrationTestHost;

#[nsh_core::element::class]
impl Pr10MigrationTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn start_pr10_migration_fixture(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(Pr10MigrationTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-pr10/maka-ui-pr10-migration.tsx")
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
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(1360.0), px(900.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    nsh_testing::Headless::start(config).unwrap()
}

#[test]
fn pr10_wave6_migrated_message_tool_and_markdown_components_work_end_to_end_in_quickjs() {
    let mut app = start_pr10_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr10-migration-root").unwrap();

    // 1. Live theme switching across Light -> Dark -> Paper #101010 -> High Contrast -> Light
    app.wait_for("text:theme:light|dark:0|hc:0|term:0").unwrap();
    app.press("id:theme-dark").unwrap();
    app.wait_for("text:theme:dark|dark:1|hc:0|term:0").unwrap();
    app.press("id:theme-paper-mixed").unwrap();
    app.wait_for("text:theme:paper-mixed|dark:0|hc:0|term:0")
        .unwrap();
    app.press("id:theme-high-contrast").unwrap();
    app.wait_for("text:theme:high-contrast|dark:0|hc:1|term:0")
        .unwrap();
    app.press("id:theme-light").unwrap();
    app.wait_for("text:theme:light|dark:0|hc:0|term:0").unwrap();

    // 2. Initial state probe
    app.wait_for("text:exp:0|sel:1|toc:h-overview|side:side-1|retry:0|dismiss:0|fwd:0")
        .unwrap();

    // 3. UserMessageBody Show more / Show less toggle
    app.press("label:Expand message").unwrap();
    app.wait_for("text:exp:1|sel:1|toc:h-overview|side:side-1|retry:0|dismiss:0|fwd:0")
        .unwrap();
    app.press("label:Collapse message").unwrap();
    app.wait_for("text:exp:0|sel:1|toc:h-overview|side:side-1|retry:0|dismiss:0|fwd:0")
        .unwrap();

    // 4. MarkdownToc heading selection
    app.press("id:pr10-toc-docked >> label:Jump to section: Tool Cards & Indicators")
        .unwrap();
    app.wait_for("text:exp:0|sel:1|toc:h-cards|side:side-1|retry:0|dismiss:0|fwd:0")
        .unwrap();

    // 5. SideNotes selection
    app.press("label:Side question: Check unread dot contrast")
        .unwrap();
    app.wait_for("text:exp:0|sel:1|toc:h-cards|side:side-2|retry:0|dismiss:0|fwd:0")
        .unwrap();

    // 6. PendingMessage Retry & Dismiss
    app.press("label:Retry message").unwrap();
    app.wait_for("text:exp:0|sel:1|toc:h-cards|side:side-2|retry:1|dismiss:0|fwd:0")
        .unwrap();
    app.press("label:Dismiss message status").unwrap();
    app.wait_for("text:exp:0|sel:1|toc:h-cards|side:side-2|retry:1|dismiss:1|fwd:0")
        .unwrap();

    // 7. MessageSelectionBar Forward + Clear selection + MessageSelectCheckbox toggle
    app.press("label:Forward to conversation").unwrap();
    app.wait_for("text:exp:0|sel:1|toc:h-cards|side:side-2|retry:1|dismiss:1|fwd:1")
        .unwrap();
    app.press("label:Clear selection").unwrap();
    app.wait_for("text:exp:0|sel:0|toc:h-cards|side:side-2|retry:1|dismiss:1|fwd:1")
        .unwrap();
    app.press("label:Select message").unwrap();
    app.wait_for("text:exp:0|sel:1|toc:h-cards|side:side-2|retry:1|dismiss:1|fwd:1")
        .unwrap();

    // 8. VoiceCallCard expands and loads transcript lines
    app.press("label:Voice call").unwrap();
    app.wait_for("text:Verified across all 40 themes.").unwrap();
}

#[test]
fn pr10_wave6_layout_and_translucent_selection_invariants_hold_in_desktop() {
    let mut app = start_pr10_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr10-migration-root").unwrap();

    // Switch to Paper Light #101010 dark sidebar and verify SideCardFrame stays on surfaces.group
    // (light surface) rather than colliding with the #101010 dark canvas sidebar.
    app.press("id:theme-paper-mixed").unwrap();
    app.wait_for("text:theme:paper-mixed|dark:0|hc:0|term:0")
        .unwrap();

    let probe = app
        .screen()
        .match_texts("id:pr10-style-probe")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let mut parts = probe.split('|');
    let sel_hex = parts.next().unwrap().strip_prefix("sel:").unwrap();
    let group_hex = parts.next().unwrap().strip_prefix("group:").unwrap();
    let canvas_hex = parts.next().unwrap().strip_prefix("canvas:").unwrap();

    // 1. Selection overlay color must remain translucent (#rrggbbaa) so message text stays legible
    assert_eq!(
        sel_hex.len(),
        9,
        "Desktop selection overlay must carry an alpha channel (#rrggbbaa), got {sel_hex}"
    );
    let alpha = u8::from_str_radix(&sel_hex[7..9], 16).unwrap();
    assert!(
        alpha > 0 && alpha < 0xff,
        "Desktop selection overlay must be translucent (0 < alpha < 255), got {sel_hex}"
    );

    // 2. Paper Light dark sidebar (#101010) must not leak into surfaces.group used by SideCardFrame
    assert_eq!(canvas_hex.to_lowercase(), "#101010");
    assert_ne!(
        group_hex.to_lowercase(),
        "#101010",
        "SideCardFrame surfaces.group must remain panel-polarity rather than dark canvas #101010"
    );

    // 3. CompactTocRail button must stack its tick bars vertically (height > width)
    let rail = app
        .screen()
        .layout("id:markdown-toc-rail")
        .unwrap()
        .unwrap();
    assert!(
        rail.bounds.size.height > rail.bounds.size.width,
        "CompactTocRail button must keep flexDirection: column so marks stack vertically: {:?}",
        rail.bounds
    );
}

#[test]
fn pr10_wave6_migrated_surfaces_render_cleanly_in_terminal_idiom() {
    let mut app = start_pr10_migration_fixture(Idiom::Terminal);
    app.wait_for("id:pr10-migration-root").unwrap();
    app.wait_for("text:theme:light|dark:1|hc:0|term:1").unwrap();
    app.wait_for("text:Side Question Card").unwrap();
    app.wait_for("text:Voice call").unwrap();
    app.wait_for("text:Maka Design System RFC #9112").unwrap();

    // Terminal composer field omits GUI boxShadow
    let probe = app
        .screen()
        .match_texts("id:pr10-style-probe")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert!(
        probe.ends_with("|shadow:0"),
        "Terminal resolveComposerFieldStyle must omit boxShadow, got {probe}"
    );
}
