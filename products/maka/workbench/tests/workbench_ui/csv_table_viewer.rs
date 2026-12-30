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

use crate::table_pointer;
use table_pointer::{center, select_cell};

#[nsh_core::element::class]
struct CsvViewerTestHost;

#[nsh_core::element::class]
impl CsvViewerTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_csv_viewer_app(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(CsvViewerTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/csv-table-viewer.tsx")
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
    let viewport = Size::new(px(720.0), px(540.0));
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
fn csv_opens_as_table_by_default_switches_to_source_and_preserves_mode_on_reload() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);
    let gone_timeout = Duration::from_secs(5);

    // Opening sales.csv without anchor defaults to Table view.
    app.wait_for("text:3 rows × 2 columns · Comma").unwrap();
    app.wait_for("text:Region").unwrap();
    app.wait_for("text:APAC").unwrap();

    // External reload while in Table view stays in Table view and refreshes data.
    app.press("role:button[Reload CSV]").unwrap();
    app.wait_for("text:NORDICS").unwrap();
    app.wait_for("text:3 rows × 2 columns · Comma").unwrap();

    // Switching to Source hides the table footer and shows the code editor.
    app.press("role:tab[Source]").unwrap();
    app.wait_for_gone("text:3 rows × 2 columns · Comma", gone_timeout)
        .unwrap();

    // External reload while in Source view keeps Source view active.
    app.press("role:button[Reload CSV]").unwrap();
    app.wait_for_gone("text:3 rows × 2 columns · Comma", gone_timeout)
        .unwrap();

    // Switching back to Table shows the reloaded contents.
    app.press("role:tab[Table]").unwrap();
    app.wait_for("text:3 rows × 2 columns · Comma").unwrap();
    app.wait_for("text:EMEA").unwrap();

    // Pressing Find while in Table view safely switches to Source without touching a stale editorRef.
    app.press("role:button[Find in file]").unwrap();
    app.wait_for_gone("text:3 rows × 2 columns · Comma", gone_timeout)
        .unwrap();
    app.press("role:button[Close find]").unwrap();

    // Opening a CSV with an explicit line anchor defaults to Source view and toggles Table -> Source cleanly.
    app.press("role:button[Open Anchored CSV]").unwrap();
    app.wait_for_gone("text:3 rows × 2 columns · Comma", gone_timeout)
        .unwrap();
    app.press("role:tab[Table]").unwrap();
    app.wait_for("text:3 rows × 2 columns · Comma").unwrap();
    app.press("role:tab[Source]").unwrap();
    app.wait_for_gone("text:3 rows × 2 columns · Comma", gone_timeout)
        .unwrap();

    // Opening a CSV with rawSource=true (e.g., from an external plugin's openRawFile) stays in Source view.
    app.press("role:button[Open Raw CSV]").unwrap();
    app.wait_for_gone("text:3 rows × 2 columns · Comma", gone_timeout)
        .unwrap();

    // Opening a > 2 MiB CSV defaults to Source view; users can still opt into Table on demand.
    app.press("role:button[Open Oversize CSV]").unwrap();
    app.wait_for_gone("text:2 rows × 2 columns · Comma", gone_timeout)
        .unwrap();
    app.press("role:tab[Table]").unwrap();
    app.wait_for("text:2 rows × 2 columns · Comma").unwrap();
    app.wait_for("text:BIG").unwrap();

    // Opening an empty CSV renders the empty table state cleanly.
    app.press("role:button[Open Empty CSV]").unwrap();
    app.wait_for("text:This table file is empty.").unwrap();
    app.wait_for("text:0 rows × 0 columns · Comma").unwrap();

    // Opening a CSV exceeding the column limit shows a truncation banner with one-click Source switch.
    app.press("role:button[Open Wide CSV]").unwrap();
    app.wait_for(
        "text:Showing the first 200 columns (5 more omitted). Switch to Source to view the full file.",
    )
    .unwrap();
    app.press("role:button[View source]").unwrap();
    app.wait_for_gone("text:2 rows × 200 columns · Comma", gone_timeout)
        .unwrap();
}

#[test]
fn undoing_a_line_deletion_keeps_mixed_line_endings_clean_on_blur() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);
    app.wait_for("text:APAC").unwrap();
    app.press("role:button[Open Raw CSV]").unwrap();
    app.wait_for("label:Captured file text").unwrap();
    app.press("role:button[Find in file]").unwrap();
    app.press("role:button[Close find]").unwrap();
    app.press_keys(&["cmd+up", "down", "shift+down", "backspace"])
        .unwrap();
    app.wait_for("text:Modified raw CSV").unwrap();

    app.press_key("cmd+z").unwrap();
    app.press("role:button[Find in file]").unwrap();
    app.wait_for("role:button[Close find]").unwrap();
    assert!(app.shows("idle"), "undo must not save on blur");

    app.press("role:button[Close find]").unwrap();
    app.press_key("cmd+shift+z").unwrap();
    app.wait_for("text:Modified raw CSV").unwrap();
    app.press("role:button[Find in file]").unwrap();
    app.wait_for("text:Saved raw CSV").unwrap();
}

#[test]
fn csv_large_table_uses_pagination_window_and_scrolls_smoothly_in_quickjs() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);

    // Open 20,000-row CSV (~1.1 MiB) and verify windowed mount + scroll beyond the 320-row page window.
    app.wait_for("role:button[Open Paged CSV]").unwrap();
    app.press("role:button[Open Paged CSV]").unwrap();
    app.wait_for("text:20,001 rows × 8 columns · Comma")
        .unwrap();
    app.wait_for("text:acct_1").unwrap();

    // Scroll far down past the initial 320-row window and verify rows refill smoothly.
    app.wheel("text:acct_1", Point::new(px(0.0), px(28.0 * 596.0)))
        .unwrap();
    app.wait_for(r"text:/acct_[5-9]\d\d/").unwrap();
    app.wait_for("text:acct_600").unwrap();
    let background = |app: &nsh_testing::Headless| {
        app.screen()
            .view_style("role:cell[acct_600]")
            .unwrap()
            .unwrap()
            .background_color
    };
    let plain = background(&app);
    app.press("text:acct_600").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:Quoted · C601 · paged.csv").unwrap();
    let marked = background(&app);
    assert_ne!(marked, plain);
    app.wheel("text:acct_600", Point::new(px(0.0), px(28.0 * 500.0)))
        .unwrap();
    app.wait_for("text:acct_1100").unwrap();
    assert_eq!(
        app.screen()
            .view_style("role:cell[acct_1100]")
            .unwrap()
            .unwrap()
            .background_color,
        plain
    );
    app.wheel("text:acct_1100", Point::new(px(0.0), px(-28.0 * 500.0)))
        .unwrap();
    app.wait_for("text:acct_600").unwrap();
    assert_eq!(background(&app), marked);
    app.type_text("label:Ask about these cells…", "Check")
        .unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for(r#"text:send / Check / C601 · ["account"] · Preview values / 601 ["acct_600"]"#)
        .unwrap();
    assert_eq!(background(&app), plain);

    app.press("text:acct_600").unwrap();
    app.wait_for("text:Ask C601 ↵").unwrap();
    let column_x = |title| {
        app.screen()
            .layout(title)
            .unwrap()
            .unwrap()
            .bounds
            .center()
            .x
    };
    let dx = column_x("text:B") - column_x("text:C");
    app.drag("text:C", Point::new(dx, px(0.0)), Default::default())
        .unwrap();
    app.wait_for_gone("text:Ask C601 ↵", Duration::from_secs(2))
        .unwrap();
    app.press("text:acct_600").unwrap();
    app.press_key("shift+left").unwrap();
    app.press("text:Ask A,C · 601 ↵").unwrap();
    app.wait_for("role:button[Add to draft]").unwrap();
    assert_eq!(background(&app), marked);
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for(r#"text:insert /  / A,C · 601 · ["id","account"] · Preview values / 601 ["600","acct_600"]"#).unwrap();
}

#[test]
fn csv_header_is_the_first_selectable_row_and_shares_the_workbook_toolbar() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);
    let file = "role:button[Ask about this file]";
    let floating = "role:button[Ask about sales.csv · A1]";
    select_cell(&mut app, "label:CSV table", "text:Region");
    app.wait_for("text:Ask A1 ↵").unwrap();
    assert_eq!(app.screen().count(floating).unwrap(), 1);
    assert!(center(&app, floating).y > center(&app, file).y);
    app.press_key("shift+right").unwrap();
    app.press_key("shift+down").unwrap();
    app.wait_for("text:Ask A1:B2 ↵").unwrap();
    assert!(!app.screen().matches(floating).unwrap());
    assert_eq!(
        app.screen()
            .count("role:button[Ask about sales.csv · A1:B2]")
            .unwrap(),
        1
    );
    let source = center(&app, "role:tab[Source]");
    let ask = center(&app, "text:Ask A1:B2 ↵");
    let file = center(&app, file);
    let find = center(&app, "role:button[Find in file]");
    assert!(source.x < ask.x && ask.x < file.x && file.x < find.x);
    assert_eq!(ask.y, file.y);
    app.press("text:Ask A1:B2 ↵").unwrap();
    app.wait_for("text:Quoted · A1:B2 · sales.csv").unwrap();
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for(
        r#"text:insert /  / A1:B2 · Preview values / 1 ["Region","Revenue"] / 2 ["APAC","1250"]"#,
    )
    .unwrap();
}

#[test]
fn csv_file_and_cell_questions_remain_independent() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);
    app.wait_for("text:APAC").unwrap();
    app.wait_for("text:Ask about this file").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("shift+right").unwrap();
    app.wait_for("text:Ask A2:B2 ↵").unwrap();
    app.press("text:Ask about this file").unwrap();
    app.wait_for("text:File / sales.csv").unwrap();
    app.press("text:Ask A2:B2 ↵").unwrap();
    app.type_text("label:Ask about these cells…", "Compare")
        .unwrap();
    app.press("role:button[Ask about this file]").unwrap();
    app.wait_for("text:Compare").unwrap();
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for(r#"text:insert / Compare / A2:B2 · ["Region","Revenue"] · Preview values / 2 ["APAC","1250"]"#).unwrap();
}

#[test]
fn tsv_quotes_logical_records_with_displayed_headers_and_ragged_values() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);
    app.wait_for("role:button[Open TSV]").unwrap();
    app.press("role:button[Open TSV]").unwrap();
    app.wait_for("text:3 rows × 3 columns · Tab").unwrap();
    app.press("text:003").unwrap();
    app.press_key("shift+right").unwrap();
    app.press_key("shift+up").unwrap();
    app.wait_for("text:Ask about this file").unwrap();
    app.press("text:Ask B2:C3 ↵").unwrap();
    app.wait_for("text:Quoted · B2:C3 · amounts.tsv").unwrap();
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for(r#"text:insert /  / B2:C3 · ["Amount","Amount"] · Preview values / 2 ["001","002"] / 3 ["003",""]"#).unwrap();
}

#[test]
fn csv_replacements_invalidate_the_quote_but_keep_unsent_text() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);
    app.wait_for("text:APAC").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Compare")
        .unwrap();
    app.press("role:button[Edit CSV]").unwrap();
    app.wait_for("text:Select cells again to use your unsent question.")
        .unwrap();
    app.wait_for("text:Unsaved").unwrap();
    app.press("text:0007").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:Quoted · B2 · Unsaved preview values · sales.csv")
        .unwrap();
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for(
        r#"text:insert / Compare / B2 · ["Revenue"] · Unsaved preview values / 2 ["0007"]"#,
    )
    .unwrap();

    app.press("text:0007").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Keep after save")
        .unwrap();
    app.press_key("cmd+s").unwrap();
    app.wait_for("text:Select cells again to use your unsent question.")
        .unwrap();
    app.wait_for("text:0007").unwrap();
    app.press("text:0007").unwrap();
    app.press_key("enter").unwrap();
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for(
        r#"text:insert / Keep after save / B2 · ["Revenue"] · Preview values / 2 ["0007"]"#,
    )
    .unwrap();
}

#[test]
fn csv_find_protects_unsent_questions_and_source_still_quotes_physical_lines() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);
    let timeout = Duration::from_secs(2);
    app.wait_for("text:APAC").unwrap();
    app.press("text:APAC").unwrap();
    app.press("text:Ask A2 ↵").unwrap();
    app.type_text("label:Ask about these cells…", "Compare")
        .unwrap();
    app.press("role:button[Find in file]").unwrap();
    app.wait_for("text:Discard the unsent question?").unwrap();
    app.press("role:button[Keep editing]").unwrap();
    app.wait_for("text:Compare").unwrap();
    app.press("role:button[Find in file]").unwrap();
    app.press("role:button[Discard]").unwrap();
    app.wait_for("role:button[Close find]").unwrap();
    app.press("role:button[Close find]").unwrap();
    app.press_key("cmd+a").unwrap();
    app.wait_for("role:button[Ask about selection]").unwrap();
    app.press("role:button[Ask about selection]").unwrap();
    app.wait_for(r"text:/sales\.csv#L1-L3/").unwrap();
    app.press("role:tab[Table]").unwrap();
    app.wait_for("text:APAC").unwrap();
    app.wait_for_gone("role:button[Add to draft]", timeout)
        .unwrap();
    app.wait_for("role:button[Ask about this file]").unwrap();
    app.press("text:APAC").unwrap();
    app.wait_for("text:Ask A2 ↵").unwrap();
    app.press("role:button[Reload CSV]").unwrap();
    app.wait_for("text:NORDICS").unwrap();
    app.wait_for_gone("text:Ask A2 ↵", timeout).unwrap();
    app.wait_for("role:button[Ask about this file]").unwrap();
}

#[test]
fn csv_table_renders_safely_in_terminal_idiom() {
    let mut app = start_csv_viewer_app(Idiom::Terminal);
    let gone_timeout = Duration::from_secs(5);

    app.wait_for("text:3 rows × 2 columns · Comma").unwrap();
    app.wait_for("text:Region").unwrap();
    app.wait_for("text:APAC").unwrap();

    app.press("role:tab[Source]").unwrap();
    app.wait_for_gone("text:3 rows × 2 columns · Comma", gone_timeout)
        .unwrap();

    app.press("role:tab[Table]").unwrap();
    app.wait_for("text:3 rows × 2 columns · Comma").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("role:button[Add to draft]").unwrap();
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for(r#"text:insert /  / A2 · ["Region"] · Preview values / 2 ["APAC"]"#)
        .unwrap();
}

#[test]
fn csv_directory_hints_preserve_the_quote() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);
    app.wait_for("text:APAC").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Check")
        .unwrap();
    app.press("role:button[Sibling]").unwrap();
    app.wait_for("text:Sibling 1").unwrap();
    app.press("role:button[Add to draft]").unwrap();
    let accepted = r#"text:insert / Check / A2 · ["Region"] · Preview values / 2 ["APAC"]"#;
    app.wait_for(accepted).unwrap();
}

#[test]
fn csv_silent_replacements_block_delivery() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);
    app.wait_for("text:EU").unwrap();
    app.press("text:EU").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Keep")
        .unwrap();
    app.press("role:button[Replace CSV]").unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for("text:Select cells again to use your unsent question.")
        .unwrap();
    app.wait_for("text:Keep").unwrap();
    app.wait_for("text:idle").unwrap();
}

#[test]
fn csv_same_metadata_overwrites_block_submission_and_preserve_the_question() {
    for (external, value) in [(false, "1250"), (true, "10")] {
        for action in ["Send", "Add to draft"] {
            let mut app = start_csv_viewer_app(Idiom::Desktop);
            if external {
                app.wait_for("role:button[Open external]").unwrap();
                app.press("role:button[Open external]").unwrap();
            }
            let cell = format!("text:{value}");
            app.wait_for(&cell).unwrap();
            app.press(&cell).unwrap();
            app.press_key("enter").unwrap();
            app.type_text("label:Ask about these cells…", "Keep")
                .unwrap();
            app.press("role:button[Overwrite]").unwrap();
            app.press(&format!("role:button[{action}]")).unwrap();
            app.wait_for("text:Select cells again to use your unsent question.")
                .unwrap();
            app.wait_for("text:Keep").unwrap();
            app.wait_for("text:idle").unwrap();
        }
    }
}

#[test]
fn csv_conflict_revokes_the_quote_before_a_directory_hint() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);
    app.wait_for("text:APAC").unwrap();
    app.press("role:button[Edit CSV]").unwrap();
    app.wait_for("text:Unsaved").unwrap();
    app.press("text:Unsaved").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("label:Ask about these cells…").unwrap();
    app.press("role:button[Replace CSV]").unwrap();
    app.type_text("label:Ask about these cells…", "Keep")
        .unwrap();
    app.press_key("cmd+s").unwrap();
    app.wait_for("text:File changed on disk.").unwrap();
    app.wait_for("text:Select cells again to use your unsent question.")
        .unwrap();
    app.wait_for("text:Keep").unwrap();
    app.wait_for("text:idle").unwrap();
}

#[test]
fn csv_close_protects_text_entered_while_saving() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);
    app.wait_for("role:button[Open closing]").unwrap();
    app.press("role:button[Open closing]").unwrap();
    app.wait_for("role:button[Modify]").unwrap();
    app.wait_for("text:APAC").unwrap();
    app.press("role:button[Modify]").unwrap();
    app.wait_for("text:Edited").unwrap();
    app.press("text:Edited").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("label:Ask about these cells…").unwrap();
    app.press("role:button[Close]").unwrap();
    app.wait_for("role:button[Finish]").unwrap();
    app.type_text("label:Ask about these cells…", "Keep")
        .unwrap();
    app.press("role:button[Finish]").unwrap();
    app.wait_for("text:Discard the unsent question?").unwrap();
    app.press("role:button[Keep editing]").unwrap();
    app.wait_for("text:Keep").unwrap();
    app.wait_for("text:Edited").unwrap();
    app.press("role:button[Close]").unwrap();
    app.press("role:button[Discard]").unwrap();
    app.wait_for_gone("role:button[Modify]", Duration::from_secs(2))
        .unwrap();
}

#[test]
fn external_csv_checks_the_captured_file_even_if_the_path_reverts() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);
    app.wait_for("role:button[Swap]").unwrap();
    app.press("role:button[Swap]").unwrap();
    app.wait_for("text:Other").unwrap();
    app.wait_for("text:The workspace may have changed. Refresh for current contents.")
        .unwrap();
    app.wait_for("text:idle").unwrap();
}

#[test]
fn external_csv_requires_the_same_file_before_delivery() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);
    app.wait_for("role:button[Open external]").unwrap();
    app.press("role:button[Open external]").unwrap();
    app.wait_for("text:Item").unwrap();
    app.press("text:Item").unwrap();
    app.press_key("enter").unwrap();
    app.press("role:button[Add to draft]").unwrap();
    let accepted = r#"text:insert /  / A2 · ["Key"] · Preview values / 2 ["Item"]"#;
    app.wait_for(accepted).unwrap();
    app.press("text:10").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Check")
        .unwrap();
    app.press("role:button[Replace external]").unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for("text:Select cells again to use your unsent question.")
        .unwrap();
    app.wait_for("text:Check").unwrap();
    app.wait_for(accepted).unwrap();

    app.press("role:button[Open unverified]").unwrap();
    app.wait_for("text:Preview").unwrap();
    app.wait_for("text:The workspace may have changed. Refresh for current contents.")
        .unwrap();
    app.press("text:Preview").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for_gone("role:button[Add to draft]", Duration::from_secs(2))
        .unwrap();
    app.wait_for(accepted).unwrap();
}
