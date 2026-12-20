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
    Point, Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[path = "fixtures/table_pointer.rs"]
mod table_pointer;
use table_pointer::{center, select_cell};

#[nsh_core::element::class]
struct SpreadsheetViewerTestHost;

#[nsh_core::element::class]
impl SpreadsheetViewerTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_spreadsheet_viewer_app(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(SpreadsheetViewerTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/spreadsheet-viewer.tsx")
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
    let viewport = Size::new(px(760.0), px(540.0));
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

#[test]
fn workbook_shows_one_selection_action_and_moves_it_to_the_toolbar() {
    let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
    app.wait_for("role:button[Open Truncated Paged]").unwrap();
    app.press("role:button[Open Truncated Paged]").unwrap();
    let file = "role:button[Ask about this file]";
    let ask = "role:button[Ask about huge.xlsx · Data · A2]";
    select_cell(&mut app, "label:Spreadsheet table", "text:row_2");
    app.wait_for(ask).unwrap();
    assert_eq!(app.screen().count(ask).unwrap(), 1);
    assert!(center(&app, ask).y > center(&app, file).y);
    app.wait_for("text:Ask A2 ↵").unwrap();
    app.wheel("text:row_2", Point::new(px(0.), px(140.)))
        .unwrap();
    app.wait_for(ask).unwrap();
    assert_eq!(app.screen().count(ask).unwrap(), 1);
    assert_eq!(center(&app, ask).y, center(&app, file).y);
    app.press(ask).unwrap();
    app.wait_for("text:Quoted · A2 · Data · huge.xlsx").unwrap();
    assert!(!app.screen().matches(ask).unwrap());
    app.press("role:button[Cancel]").unwrap();
    select_cell(&mut app, "label:Spreadsheet table", "text:row_8");
    app.press("text:Ask A8 ↵").unwrap();
    app.wait_for("text:Quoted · A8 · Data · huge.xlsx").unwrap();
}

#[test]
fn workbook_ask_distinguishes_directory_hints_from_actual_changes() {
    let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
    app.wait_for("text:APAC").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Compare")
        .unwrap();
    app.press("role:button[Change sibling]").unwrap();
    app.wait_for("text:checks:1").unwrap();
    app.wait_for("role:button[Show excerpt]").unwrap();
    app.press("role:button[Replace file]").unwrap();
    app.wait_for("text:Select cells again to use your unsent question.")
        .unwrap();
    app.wait_for("text:Compare").unwrap();
    app.wait_for("text:idle").unwrap();
    app.press("role:button[Refresh]").unwrap();
    app.wait_for_gone("role:button[Refresh]", Duration::from_secs(2))
        .unwrap();
    app.press("text:EMEA").unwrap();
    app.press_key("enter").unwrap();
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for(
        r#"text:insert Compare quarterly.xlsx · Sales · A3 · Preview values / 3 ["EMEA"]"#,
    )
    .unwrap();
}

#[test]
fn editing_during_a_version_check_requires_a_new_submit() {
    let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
    app.wait_for("text:APAC").unwrap();
    app.press("role:button[Hold check]").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Compare")
        .unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for("text:checks:1").unwrap();
    app.type_text("label:Ask about these cells…", " regions")
        .unwrap();
    app.press("role:button[Resume check]").unwrap();
    app.wait_for("text:idle").unwrap();
    app.wait_for("text:Compare regions").unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for("text:checks:2").unwrap();
    app.wait_for(
        r#"text:send Compare regions quarterly.xlsx · Sales · A2 · Preview values / 2 ["APAC"]"#,
    )
    .unwrap();
}

#[test]
fn external_workbook_ask_rechecks_the_file_before_either_delivery_action() {
    for action in ["Send", "Add to draft"] {
        let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
        app.wait_for("text:APAC").unwrap();
        app.press("role:button[Open external]").unwrap();
        app.wait_for("text:/outside\\.xlsx/").unwrap();
        app.press("text:APAC").unwrap();
        app.press_key("enter").unwrap();
        app.type_text("label:Ask about these cells…", "Check")
            .unwrap();
        app.press("role:button[Replace file]").unwrap();
        app.press(&format!("role:button[{action}]")).unwrap();
        app.wait_for("text:Select cells again to use your unsent question.")
            .unwrap();
        app.wait_for("text:Check").unwrap();
        app.wait_for("text:idle").unwrap();
    }
}

#[test]
fn refresh_retries_failed_sheet_on_unchanged_workbook_and_blank_questions_can_be_dismissed() {
    let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
    app.wait_for("text:APAC").unwrap();
    app.press("role:button[Fail next sheet]").unwrap();
    app.press("role:button[Summary]").unwrap();
    app.wait_for("text:Could not load this sheet. Refresh to try again.")
        .unwrap();
    app.press("role:button[Refresh]").unwrap();
    app.wait_for("text:Grand Total").unwrap();
    app.press("text:Grand Total").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "   ")
        .unwrap();
    app.press("role:button[Cancel]").unwrap();
    app.wait_for_gone("role:button[Show excerpt]", Duration::from_secs(2))
        .unwrap();
    app.press("role:button[Sales]").unwrap();
    app.wait_for("text:APAC").unwrap();
}

#[test]
fn workbook_selection_captures_cells_before_focus_moves_and_requires_explicit_delivery() {
    let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
    let timeout = Duration::from_secs(2);
    app.wait_for("text:APAC").unwrap();
    app.press("role:button[Ask about this file]").unwrap();
    app.wait_for("text:file quarterly.xlsx").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("shift+right").unwrap();
    app.press_key("shift+down").unwrap();
    app.press("text:Ask A2:B3 ↵").unwrap();
    app.wait_for("text:Quoted · A2:B3 · Sales · quarterly.xlsx")
        .unwrap();
    app.type_text("label:Ask about these cells…", "Compare")
        .unwrap();
    app.press("text:2026-01-15").unwrap();
    app.wait_for("text:Quoted · A2:B3 · Sales · quarterly.xlsx")
        .unwrap();
    app.press("role:button[Toggle rejection]").unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for("text:Could not submit this question. Check the conversation and try again.")
        .unwrap();
    app.wait_for("text:Compare").unwrap();
    app.press("role:button[Toggle rejection]").unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for(r#"text:send Compare quarterly.xlsx · Sales · A2:B3 · Preview values / 2 ["APAC","128500"] / 3 ["EMEA","94200"]"#).unwrap();
    app.wait_for_gone("role:button[Show excerpt]", timeout)
        .unwrap();
}

#[test]
fn fullscreen_workbook_draft_keeps_the_quote_above_a_focused_usable_composer() {
    for (minimized, prefix) in [(false, ""), (true, "Check")] {
        let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
        app.wait_for("text:APAC").unwrap();
        app.press("role:button[Enter fullscreen]").unwrap();
        if minimized {
            app.press("role:button[Collapse conversation]").unwrap();
        }
        app.press("text:APAC").unwrap();
        app.press_key("shift+right").unwrap();
        app.press_key("shift+down").unwrap();
        app.press("text:Ask A2:B3 ↵").unwrap();
        app.wait_for("role:button[Add to draft]").unwrap();
        if !prefix.is_empty() {
            app.type_text("label:Ask about these cells…", prefix)
                .unwrap();
        }
        app.press("role:button[Add to draft]").unwrap();
        app.wait_for("role:button[Remove quote]").unwrap();
        let layout = |selector| {
            let view = app.screen().layout(selector).unwrap().unwrap();
            assert!(!view.hidden && !view.clipped, "{selector}: {view:?}");
            view.bounds
        };
        let quote = layout("role:button[Remove quote]");
        let input = layout("label:Message composer");
        let send = layout("role:button[Send message]");
        assert!(input.size.width > px(0.) && input.top() >= quote.bottom());
        assert!(
            send.left() >= input.right()
                && (input.top()..=input.bottom()).contains(&send.center().y)
        );
        app.press_key("x").unwrap();
        app.press("role:button[Send message]").unwrap();
        app.wait_for(&format!(
            "text:sent {prefix}x A2:B3 · Sales · quarterly.xlsx"
        ))
        .unwrap();
    }
}

#[test]
fn workbook_keyboard_ask_preserves_text_until_discard_and_room_only_inserts() {
    let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
    let timeout = Duration::from_secs(2);
    app.wait_for("text:APAC").unwrap();
    app.press("role:button[Room mode]").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("role:button[Add to Room draft]").unwrap();
    app.wait_for_gone("role:button[Send]", timeout).unwrap();
    app.type_text("label:Ask about these cells…", "Explain")
        .unwrap();
    app.press("role:button[Summary]").unwrap();
    app.wait_for("text:Discard the unsent question?").unwrap();
    app.press("role:button[Keep editing]").unwrap();
    app.wait_for("text:Explain").unwrap();
    app.press("role:button[Add to Room draft]").unwrap();
    app.wait_for(
        r#"text:insert Explain quarterly.xlsx · Sales · A2 · Preview values / 2 ["APAC"]"#,
    )
    .unwrap();
    app.press("role:button[Summary]").unwrap();
    app.wait_for("text:Grand Total").unwrap();
    app.wait_for_gone("role:button[Add to Room draft]", timeout)
        .unwrap();
}

#[test]
fn paged_workbook_ask_shows_preview_warning_and_escape_confirms_unsent_text() {
    let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
    app.wait_for("text:APAC").unwrap();
    app.press("role:button[Open Truncated Paged]").unwrap();
    app.wait_for("text:row_1").unwrap();
    app.wheel("text:row_1", Point::new(px(0.0), px(28.0 * 600.0)))
        .unwrap();
    app.wait_for("text:row_605").unwrap();
    app.press("text:row_605").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:Some cells may be shortened.").unwrap();
    app.press("role:button[Show excerpt]").unwrap();
    app.wait_for(r#"text:/605 \["row_605"\]/"#).unwrap();
    app.type_text("label:Ask about these cells…", "Explain")
        .unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("text:Discard the unsent question?").unwrap();
    app.press("role:button[Discard]").unwrap();
    app.wait_for_gone("role:button[Add to draft]", Duration::from_secs(2))
        .unwrap();
    app.wait_for("text:idle").unwrap();
}

#[test]
fn spreadsheet_multisheet_switching_empty_sheet_truncation_and_error_states() {
    let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
    let gone_timeout = Duration::from_secs(5);

    // Multi-sheet workbook opens on the first sheet (Sales).
    app.wait_for("text:3 rows × 3 columns · 4 sheets").unwrap();
    app.wait_for("text:APAC").unwrap();
    app.wait_for("text:2026-01-15").unwrap();

    // Switch to second sheet (Summary) via sheet tab pill.
    app.press("role:button[Summary]").unwrap();
    app.wait_for("text:2 rows × 2 columns · 4 sheets").unwrap();
    app.wait_for("text:Grand Total").unwrap();
    app.wait_for("text:222700").unwrap();
    app.wait_for_gone("text:APAC", gone_timeout).unwrap();

    // Switch to Empty sheet and verify clean empty state.
    app.press("role:button[Empty]").unwrap();
    app.wait_for("text:This sheet is empty.").unwrap();
    app.wait_for("text:0 rows × 0 columns · 4 sheets").unwrap();

    // Switch back to Sales (served from page cache).
    app.press("role:button[Sales]").unwrap();
    app.wait_for("text:APAC").unwrap();

    // P1-1: Start slow switch to SlowSheet, switch back to cached Sales before it settles,
    // then resolve the stale RPC: cached Sales must remain visible and never be overwritten.
    app.press("role:button[SlowSheet]").unwrap();
    app.wait_for("text:Loading sheet…").unwrap();
    app.press("role:button[Sales]").unwrap();
    app.wait_for_gone("text:Loading sheet…", gone_timeout)
        .unwrap();
    app.press("role:button[Resolve Slow Sheet]").unwrap();
    app.wait_for("text:APAC").unwrap();
    app.wait_for_gone("text:SLOW_PAYLOAD", gone_timeout)
        .unwrap();

    // P1-2: Start slow switch to SlowSheet, wheel-scroll the outgoing sheet while pending,
    // then resolve: pending switch must still complete cleanly onto SlowSheet.
    app.press("role:button[SlowSheet]").unwrap();
    app.wait_for("text:Loading sheet…").unwrap();
    app.wheel("text:APAC", Point::new(px(0.0), px(28.0 * 4.0)))
        .unwrap();
    app.press("role:button[Resolve Slow Sheet]").unwrap();
    app.wait_for("text:SLOW_PAYLOAD").unwrap();
    app.wait_for_gone("text:Loading sheet…", gone_timeout)
        .unwrap();

    // Open truncated 20,000-row paged sheet with cellsTruncated and verify combined banner + refill.
    app.press("role:button[Open Truncated Paged]").unwrap();
    app.wait_for(
        "text:Showing the first 20,000 rows (500 more omitted). Some cells exceeded the preview length limit and were shortened.",
    )
    .unwrap();
    app.wait_for("text:20,000 rows × 2 columns").unwrap();
    app.wait_for("text:row_1").unwrap();
    app.wheel("text:row_1", Point::new(px(0.0), px(28.0 * 600.0)))
        .unwrap();
    app.wait_for(r"text:/row_[5-9]\d\d/").unwrap();

    // Byte-capped 98-row/page sheet (2,000 rows): scrolling to middle (~row 500) and bottom
    // (~row 1970..2000) must dynamically adapt window size so rows stay visible instead of blanking.
    app.press("role:button[Open Byte Capped]").unwrap();
    app.wait_for("text:2,000 rows × 2 columns · 2 sheets")
        .unwrap();
    app.wait_for("text:wide_1").unwrap();
    app.wheel("text:wide_1", Point::new(px(0.0), px(28.0 * 510.0)))
        .unwrap();
    app.wait_for(r"text:/wide_5\d\d/").unwrap();
    app.wheel(
        r"text:/wide_5\d\d/ >> nth=0",
        Point::new(px(0.0), px(28.0 * 1550.0)),
    )
    .unwrap();
    app.wait_for("text:wide_2000").unwrap();

    // Switching to a sheet when the underlying file became absent triggers onRefresh() automatically.
    app.press("role:button[DeletedLater]").unwrap();
    app.wait_for("text:opened:0 refreshed:1").unwrap();

    // Open password-protected spreadsheet and verify friendly notice + Open in default app button.
    app.press("role:button[Open Locked Sheet]").unwrap();
    app.wait_for("text:This spreadsheet is password-protected and cannot be previewed.")
        .unwrap();
    app.wait_for("role:button[Open in default app]").unwrap();
}

#[test]
fn spreadsheet_viewer_renders_safely_in_terminal_idiom() {
    let mut app = start_spreadsheet_viewer_app(Idiom::Terminal);

    app.wait_for("text:3 rows × 3 columns · 4 sheets").unwrap();
    app.wait_for("text:APAC").unwrap();

    app.press("role:button[Summary]").unwrap();
    app.wait_for("text:Grand Total").unwrap();
    app.wait_for("text:2 rows × 2 columns · 4 sheets").unwrap();
}

#[test]
fn room_workbook_requires_the_attachment_until_the_draft_accepts_it() {
    let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
    app.wait_for("role:button[Open Room attachment]").unwrap();
    app.press("role:button[Open Room attachment]").unwrap();
    app.wait_for("text:APAC").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Check")
        .unwrap();
    app.press("role:button[Delete message]").unwrap();
    app.press("role:button[Add to Room draft]").unwrap();
    app.wait_for("text:Select cells again to use your unsent question.")
        .unwrap();
    app.wait_for("text:Check").unwrap();
    app.wait_for("text:idle").unwrap();
    app.press("role:button[Copy]").unwrap();
    assert_eq!(app.screen().clipboard(), Some("Check"));
}

#[test]
fn workbook_redocking_keeps_the_frozen_sheet_and_question() {
    let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
    app.wait_for("text:APAC").unwrap();
    app.press("role:button[Summary]").unwrap();
    app.wait_for("text:Grand Total").unwrap();
    app.press("text:Grand Total").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("role:button[Show excerpt]").unwrap();
    app.press("role:button[Redock]").unwrap();
    app.wait_for("text:Dialog").unwrap();
    app.wait_for("text:Grand Total").unwrap();
    app.type_text("label:Ask about these cells…", "Check")
        .unwrap();
    app.press("role:button[Redock]").unwrap();
    app.wait_for("text:Docked").unwrap();
    app.wait_for("text:Check").unwrap();
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for(
        r#"text:insert Check quarterly.xlsx · Summary · A2 · Preview values / 2 ["Grand Total"]"#,
    )
    .unwrap();
}

#[test]
fn a_file_change_during_submission_supersedes_the_older_range_read() {
    for action in ["Send", "Add to draft"] {
        let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
        app.wait_for("text:APAC").unwrap();
        app.press("role:button[Hold check]").unwrap();
        app.press("text:APAC").unwrap();
        app.press_key("enter").unwrap();
        app.type_text("label:Ask about these cells…", "Compare")
            .unwrap();
        app.press(&format!("role:button[{action}]")).unwrap();
        app.wait_for("text:checks:1").unwrap();
        app.press("role:button[Replace file]").unwrap();
        app.wait_for("text:checks:2").unwrap();
        app.press("role:button[Resume check]").unwrap();
        app.press("role:button[Resume check]").unwrap();
        app.wait_for("text:Select cells again to use your unsent question.")
            .unwrap();
        app.wait_for("text:Compare").unwrap();
        app.wait_for("text:idle").unwrap();
    }
}

#[test]
fn a_failed_row_fetch_preserves_the_frozen_workbook_excerpt() {
    let mut app = start_spreadsheet_viewer_app(Idiom::Desktop);
    app.wait_for("role:button[Open Truncated Paged]").unwrap();
    app.press("role:button[Open Truncated Paged]").unwrap();
    app.wait_for("text:row_1").unwrap();
    app.press("text:row_1").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Explain")
        .unwrap();
    app.press("role:button[Fail next sheet]").unwrap();
    app.wheel("text:row_1", Point::new(px(0.0), px(28.0 * 600.0)))
        .unwrap();
    app.wait_for("text:Could not load this sheet. Refresh to try again.")
        .unwrap();
    app.wait_for("role:button[Show excerpt]").unwrap();
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for(r#"text:insert Explain huge.xlsx · Data · A1 · Preview values · Some cells may be shortened. / 1 ["row_1"]"#).unwrap();
}
