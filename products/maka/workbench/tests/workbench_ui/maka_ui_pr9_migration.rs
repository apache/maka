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
struct Pr9MigrationTestHost;

#[nsh_core::element::class]
impl Pr9MigrationTestHost {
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

fn start_pr9_migration_fixture(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(Pr9MigrationTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-pr9/maka-ui-pr9-migration.tsx")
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
fn pr9_wave5_migrated_notes_web_nsh_and_leaf_components_work_end_to_end_in_quickjs() {
    let mut app = start_pr9_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr9-migration-root").unwrap();

    // 1. Live theme switching across Light -> Dark -> Paper #101010 Dark Sidebar -> High Contrast -> Light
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

    // 2. NotesReviewBar Accept & Undo buttons
    app.wait_for("text:note:design/wave5-spec|outline:1|heading:84|acc:0|rej:0|ask:0|open:0")
        .unwrap();
    app.press("label:Accept").unwrap();
    app.wait_for("text:note:design/wave5-spec|outline:1|heading:84|acc:1|rej:0|ask:0|open:0")
        .unwrap();
    app.press("label:Undo").unwrap();
    app.wait_for("text:note:design/wave5-spec|outline:1|heading:84|acc:1|rej:1|ask:0|open:0")
        .unwrap();

    // 3. NotesBubbleMenu Ask Agent button
    app.press("label:Ask Agent").unwrap();
    app.wait_for("text:note:design/wave5-spec|outline:1|heading:84|acc:1|rej:1|ask:1|open:0")
        .unwrap();

    // 4. NotesOutlinePanel heading jump & close
    app.press("id:pr9-outline-wrap >> label:Sheet Surface Recipe")
        .unwrap();
    app.wait_for("text:note:design/wave5-spec|outline:1|heading:160|acc:1|rej:1|ask:1|open:0")
        .unwrap();

    // 5. NotesToolCard opens note & NotesTasksView filter switching
    app.wait_for("text:Audit Paper Light dark sidebar contrast")
        .unwrap();
    app.press("label:Completed").unwrap();
    app.wait_for("text:Verify translucent editor selection cell")
        .unwrap();
    app.press("label:Incomplete").unwrap();
    app.wait_for("text:Audit Paper Light dark sidebar contrast")
        .unwrap();

    // 6. Web-NSH AttachmentPicker & Leaf components mounted
    app.wait_for("text:Attach file").unwrap();
    app.wait_for("text:Copy code block").unwrap();
    app.wait_for("text:resolveSheetStyle(theme, { radius: 12 })")
        .unwrap();
}

#[test]
fn pr9_wave5_editor_theme_and_bare_layout_invariants_hold_in_desktop() {
    let mut app = start_pr9_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr9-migration-root").unwrap();

    // 1. buildNotesEditorStyles selectedCell & marks.highlight must use translucent alpha (#rrggbbaa)
    let probe = app
        .screen()
        .match_texts("id:pr9-editor-probe")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let mut parts = probe.split('|');
    let cell_hex = parts.next().unwrap().strip_prefix("cell:").unwrap();
    let hl_hex = parts.next().unwrap().strip_prefix("hl:").unwrap();
    let code_r: f32 = parts
        .next()
        .unwrap()
        .strip_prefix("codeR:")
        .unwrap()
        .parse()
        .unwrap();

    for (label, hex) in [("selectedCell", cell_hex), ("marks.highlight", hl_hex)] {
        assert_eq!(
            hex.len(),
            9,
            "Desktop editor {label} must carry an alpha channel (#rrggbbaa), got {hex}"
        );
        let alpha = u8::from_str_radix(&hex[7..9], 16).unwrap();
        assert!(
            alpha > 0 && alpha < 0xff,
            "Desktop editor {label} must be translucent (0 < alpha < 255), got {hex} (alpha={alpha})"
        );
    }
    assert!(
        code_r > 0.0,
        "Desktop codeBlockStyles borderRadius should be > 0, got {code_r}"
    );

    // 2. NotesTasksView bare vertical button must stack task text ABOVE source note metadata
    let task_text = app
        .screen()
        .layout("text:Lock notes/** and web-nsh/** in ratchet")
        .unwrap()
        .unwrap();
    let source_meta = app
        .screen()
        .layout("id:pr9-tasks-card >> text:Wave 5 Migration Spec >> nth=0")
        .unwrap()
        .unwrap();
    assert!(
        task_text.bounds.origin.y < source_meta.bounds.origin.y,
        "NotesTasksView bare button must stack task text above metadata tags: task={:?}, tag={:?}",
        task_text.bounds,
        source_meta.bounds
    );
}

#[test]
fn pr9_wave5_migrated_surfaces_render_cleanly_in_terminal_idiom() {
    let mut app = start_pr9_migration_fixture(Idiom::Terminal);
    app.wait_for("id:pr9-migration-root").unwrap();
    app.wait_for("text:theme:light|dark:1|hc:0|term:1").unwrap();

    // Terminal mode: codeBlockStyles radius is 0 and Accept button corner radii are 0
    let probe = app
        .screen()
        .match_texts("id:pr9-editor-probe")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert!(
        probe.ends_with("|codeR:0"),
        "Terminal codeBlockStyles borderRadius must be 0, got {probe}"
    );

    let accept_style = app.screen().view_style("label:Accept").unwrap().unwrap();
    assert_eq!(
        accept_style.corner_radii,
        [px(0.0); 4],
        "NotesReviewBar Accept button must use 0 borderRadius in terminal idiom"
    );
}

#[test]
fn pr9_wave5_inline_link_chip_updates_colors_live_on_theme_switch_without_remount() {
    let mut app = start_pr9_migration_fixture(Idiom::Desktop);
    app.wait_for("id:notes-inline-link-chip-live").unwrap();

    let read_chip_probe = |app: &nsh_testing::Headless| -> (String, String, String) {
        let raw = app
            .screen()
            .match_texts("id:pr9-chip-probe")
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        let mut parts = raw.split('|');
        let key = parts
            .next()
            .unwrap()
            .strip_prefix("chipKey:")
            .unwrap()
            .to_string();
        let mounts = parts
            .next()
            .unwrap()
            .strip_prefix("mounts:")
            .unwrap()
            .to_string();
        let icon = parts
            .next()
            .unwrap()
            .strip_prefix("icon:")
            .unwrap()
            .to_string();
        (key, mounts, icon)
    };

    let (light_key, light_mounts, light_icon) = read_chip_probe(&app);
    let light_style = app
        .screen()
        .view_style("id:notes-inline-link-chip-live")
        .unwrap()
        .unwrap();
    assert_eq!(light_mounts, "1", "chip should mount once initially");

    // Switch to Dark theme: stableLinkChipKey and mount count stay identical while live colors update.
    app.press("label:Dark").unwrap();
    app.wait_for("text:theme:dark|dark:1|hc:0|term:0").unwrap();
    let (dark_key, dark_mounts, dark_icon) = read_chip_probe(&app);
    let dark_style = app
        .screen()
        .view_style("id:notes-inline-link-chip-live")
        .unwrap()
        .unwrap();
    assert_eq!(dark_key, light_key, "stableLinkChipKey must stay unchanged");
    assert_eq!(
        dark_mounts, "1",
        "chip must not remount across theme switches"
    );
    assert_ne!(
        dark_style.background_color, light_style.background_color,
        "inline link chip background_color must update live on Light -> Dark"
    );
    assert_ne!(
        dark_style.border_colors, light_style.border_colors,
        "inline link chip border_colors must update live on Light -> Dark"
    );
    assert_ne!(
        dark_icon, light_icon,
        "inline link chip icon color must update live on Light -> Dark"
    );

    // Switch to Paper Light (#101010 dark sidebar): stableLinkChipKey stays identical while colors & radii update.
    app.press("label:Paper #101010").unwrap();
    app.wait_for("text:theme:paper-mixed|dark:0|hc:0|term:0")
        .unwrap();
    let (paper_key, paper_mounts, paper_icon) = read_chip_probe(&app);
    let paper_style = app
        .screen()
        .view_style("id:notes-inline-link-chip-live")
        .unwrap()
        .unwrap();
    assert_eq!(
        paper_key, light_key,
        "stableLinkChipKey must stay unchanged"
    );
    assert_eq!(
        paper_mounts, "1",
        "chip must not remount on Paper Light switch"
    );
    assert_ne!(
        paper_style.background_color, dark_style.background_color,
        "inline link chip background_color must update live on Dark -> Paper Light"
    );
    assert_ne!(
        paper_style.border_colors, dark_style.border_colors,
        "inline link chip border_colors must update live on Dark -> Paper Light"
    );
    assert_ne!(
        paper_icon, dark_icon,
        "inline link chip icon color must update live on Dark -> Paper Light"
    );
    assert_ne!(
        paper_style.corner_radii, light_style.corner_radii,
        "inline link chip borderRadius must update live for Paper look"
    );
}
