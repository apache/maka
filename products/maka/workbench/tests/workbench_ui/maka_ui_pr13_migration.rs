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
struct Pr13MigrationTestHost;

#[nsh_core::element::class]
impl Pr13MigrationTestHost {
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

fn start_pr13_migration_fixture(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(Pr13MigrationTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-pr13/maka-ui-pr13-migration.tsx")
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
fn pr13_wave9_migrated_room_composer_review_and_spec_components_work_end_to_end_in_quickjs() {
    let mut app = start_pr13_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr13-migration-root").unwrap();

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

    // 2. Sidebar room selection & SidebarToggle interaction
    app.press("label:Release Readiness").unwrap();
    app.wait_for("text:room:room-rel|sb:1|rx:1:2,0:1|q:2|fq:none|del:0|jn:none")
        .unwrap();

    // 3. RoomReactionStrip toggles reaction count cleanly
    app.press("label:🚀 1").unwrap();
    app.wait_for("text:room:room-rel|sb:1|rx:1:2,1:2|q:2|fq:none|del:0|jn:none")
        .unwrap();

    // 4. DraftQuotes focuses quote for inline note editing
    app.press("text:RoomWorkspace.tsx:1320").unwrap();
    app.wait_for("text:room:room-rel|sb:1|rx:1:2,1:2|q:2|fq:0|del:0|jn:none")
        .unwrap();

    // 5. ReviewBatchBar expands note list, jumps to note, and sends review batch
    app.press("text:1 review note").unwrap();
    app.wait_for("text:Verify opposite-polarity dark sidebar isolation on composer tray.")
        .unwrap();
    app.press("label:Send review").unwrap();
    app.wait_for("text:room:room-rel|sb:1|rx:1:2,1:2|q:2|fq:none|del:1|jn:none")
        .unwrap();

    // 6. SpecProblem expands error details and raw source cleanly
    app.press("text:Show error details").unwrap();
    app.wait_for("text:Unexpected token in card layout block at line 14.")
        .unwrap();
}

#[test]
fn pr13_wave9_paper_light_dark_sidebar_polarity_isolation() {
    let mut app = start_pr13_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr13-migration-root").unwrap();

    app.press("id:theme-paper-mixed").unwrap();
    app.wait_for("text:theme:paper-mixed|dark:0|hc:0|term:0")
        .unwrap();

    let probe = app
        .screen()
        .match_texts("id:pr13-style-probe")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();

    let mut canvas_hex = "";
    let mut sheet_hex = "";
    let mut group_hex = "";
    let mut tray_bg = "";
    let mut sb_sel_rest = "";
    let mut sb_sel_hover = "";
    let mut sb_sel_press = "";
    let mut sb_sel_text = "";
    let mut sb_unsel_text = "";
    let mut uses_sheet = "";
    for part in probe.split('|') {
        if let Some(v) = part.strip_prefix("canvas:") {
            canvas_hex = v;
        } else if let Some(v) = part.strip_prefix("sheet:") {
            sheet_hex = v;
        } else if let Some(v) = part.strip_prefix("group:") {
            group_hex = v;
        } else if let Some(v) = part.strip_prefix("trayBg:") {
            tray_bg = v;
        } else if let Some(v) = part.strip_prefix("sbSelRest:") {
            sb_sel_rest = v;
        } else if let Some(v) = part.strip_prefix("sbSelHover:") {
            sb_sel_hover = v;
        } else if let Some(v) = part.strip_prefix("sbSelPress:") {
            sb_sel_press = v;
        } else if let Some(v) = part.strip_prefix("sbSelText:") {
            sb_sel_text = v;
        } else if let Some(v) = part.strip_prefix("sbUnselText:") {
            sb_unsel_text = v;
        } else if let Some(v) = part.strip_prefix("usesSheet:") {
            uses_sheet = v;
        }
    }

    assert_eq!(canvas_hex.to_lowercase(), "#101010");
    assert_eq!(
        uses_sheet, "1",
        "Paper Light #101010 dark sidebar must resolve sidebarSelectedUsesSheet=true"
    );
    assert_eq!(
        sb_sel_rest.to_lowercase(),
        sheet_hex.to_lowercase(),
        "Selected Room row on Paper Light #101010 must use surfaces.sheet.background"
    );
    assert_ne!(
        sb_sel_hover.to_lowercase(),
        "#101010",
        "Selected Room row hover on Paper Light #101010 must stay opaque light"
    );
    assert_ne!(
        sb_sel_press.to_lowercase(),
        "#101010",
        "Selected Room row press on Paper Light #101010 must stay opaque light"
    );
    assert_ne!(
        sb_sel_text.to_lowercase(),
        sb_unsel_text.to_lowercase(),
        "Selected Room row foreground ({sb_sel_text}) must isolate polarity from dark-canvas unselected foreground ({sb_unsel_text})"
    );
    assert_eq!(
        tray_bg.to_lowercase(),
        group_hex.to_lowercase(),
        "Main-panel Composer tray must use light group background rather than inheriting dark sidebar #101010"
    );
}

#[test]
fn pr13_wave9_vertical_button_stacking_and_compact_heights_stay_stable() {
    let mut app = start_pr13_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr13-migration-root").unwrap();

    // 1. DraftQuotes multi-child vertical Button stacks label above excerpt within tray bounds
    let quote_label = app
        .screen()
        .layout("text:RoomWorkspace.tsx:1320")
        .unwrap()
        .unwrap()
        .bounds;
    let quote_excerpt = app
        .screen()
        .layout(
            "text:Keep selected sidebar rows on opaque sheet fills across rest, hover, and press.",
        )
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        quote_excerpt.origin.y > quote_label.origin.y,
        "DraftQuotes excerpt must stack below quote label: label={quote_label:?}, excerpt={quote_excerpt:?}"
    );

    // 2. Selected and unselected sidebar room rows keep identical 30px height
    let row_sel = app
        .screen()
        .layout("label:Design System Wave 9")
        .unwrap()
        .unwrap()
        .bounds;
    let row_unsel = app
        .screen()
        .layout("label:Release Readiness")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        (row_sel.size.height - px(30.0)).abs() <= px(0.5),
        "Selected room row must stay 30px tall: {row_sel:?}"
    );
    assert!(
        (row_unsel.size.height - px(30.0)).abs() <= px(0.5),
        "Unselected room row must stay 30px tall: {row_unsel:?}"
    );

    // 3. Expanded ReviewBatchBar note button stacks file/line caption above comment text vertically
    app.press("text:1 review note").unwrap();
    app.wait_for("text:Verify opposite-polarity dark sidebar isolation on composer tray.")
        .unwrap();
    let note_loc = app
        .screen()
        .layout("text:packages/maka-ui/src/components/recipes.ts · Line 2171")
        .unwrap()
        .unwrap()
        .bounds;
    let note_body = app
        .screen()
        .layout("text:Verify opposite-polarity dark sidebar isolation on composer tray.")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        note_body.origin.y > note_loc.origin.y,
        "ReviewBatchBar note body must stack below file/line caption: loc={note_loc:?}, body={note_body:?}"
    );

    // 4. RoomMembersModal member info button stacks name, role/backend, and shared rooms vertically within bounds
    app.press("label:Open room members").unwrap();
    app.wait_for("text:Also in 2 rooms").unwrap();
    let member_btn = app
        .screen()
        .layout("label:Design Reviewer")
        .unwrap()
        .unwrap()
        .bounds;
    let member_name = app
        .screen()
        .layout("text:Design Reviewer")
        .unwrap()
        .unwrap()
        .bounds;
    let member_role = app
        .screen()
        .layout("text:Reviewer · Claude")
        .unwrap()
        .unwrap()
        .bounds;
    let member_shared = app
        .screen()
        .layout("text:Also in 2 rooms")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        member_role.origin.y > member_name.origin.y,
        "RoomMembersModal role/backend must stack below member name: name={member_name:?}, role={member_role:?}"
    );
    assert!(
        member_shared.origin.y > member_role.origin.y,
        "RoomMembersModal shared rooms caption must stack below role/backend: role={member_role:?}, shared={member_shared:?}"
    );
    assert!(
        member_role.origin.x + member_role.size.width
            <= member_btn.origin.x + member_btn.size.width + px(0.5),
        "RoomMembersModal role/backend must stay within member button right edge: btn={member_btn:?}, role={member_role:?}"
    );
    assert!(
        member_shared.origin.x + member_shared.size.width
            <= member_btn.origin.x + member_btn.size.width + px(0.5),
        "RoomMembersModal shared rooms caption must stay within member button right edge: btn={member_btn:?}, shared={member_shared:?}"
    );
}

#[test]
fn pr13_wave9_terminal_live_retheme_keeps_zero_shadows_and_flat_radii() {
    let mut app = start_pr13_migration_fixture(Idiom::Terminal);
    app.wait_for("id:pr13-migration-root").unwrap();
    app.wait_for("text:theme:light|dark:1|hc:0|term:1").unwrap();

    for (button_id, expected_theme) in [
        ("id:theme-dark", "text:theme:dark|dark:1|hc:0|term:1"),
        (
            "id:theme-paper-mixed",
            "text:theme:paper-mixed|dark:1|hc:0|term:1",
        ),
        (
            "id:theme-high-contrast",
            "text:theme:high-contrast|dark:1|hc:0|term:1",
        ),
    ] {
        app.press(button_id).unwrap();
        app.wait_for(expected_theme).unwrap();
        let probe = app
            .screen()
            .match_texts("id:pr13-style-probe")
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        assert!(
            probe.contains("trayBg:none"),
            "Terminal mode must keep composer tray empty ({button_id}): {probe}"
        );
        assert!(
            probe.contains("richRadius:0"),
            "Terminal mode must flatten rich tooltip radius to 0 ({button_id}): {probe}"
        );
        assert!(
            probe.contains("richShadow:none"),
            "Terminal mode must omit rich tooltip shadows ({button_id}): {probe}"
        );
        assert!(
            probe.contains("raisedShadow:none"),
            "Terminal mode must omit raised control shadows ({button_id}): {probe}"
        );
        assert!(
            probe.contains("usesSheet:0"),
            "Terminal mode must keep sidebarSelectedUsesSheet=false ({button_id}): {probe}"
        );
        assert!(
            probe.contains("displayLh:16"),
            "Terminal mode must keep 16pt display cell lineHeight ({button_id}): {probe}"
        );
    }
}
