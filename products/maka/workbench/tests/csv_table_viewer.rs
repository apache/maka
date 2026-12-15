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
    app.wait_for("text:2 rows × 2 columns · Comma").unwrap();
    app.wait_for("text:Region").unwrap();
    app.wait_for("text:APAC").unwrap();

    // External reload while in Table view stays in Table view and refreshes data.
    app.press("role:button[Reload CSV]").unwrap();
    app.wait_for("text:NORDICS").unwrap();
    app.wait_for("text:2 rows × 2 columns · Comma").unwrap();

    // Switching to Source hides the table footer and shows the code editor.
    app.press("role:tab[Source]").unwrap();
    app.wait_for_gone("text:2 rows × 2 columns · Comma", gone_timeout)
        .unwrap();

    // External reload while in Source view keeps Source view active.
    app.press("role:button[Reload CSV]").unwrap();
    app.wait_for_gone("text:2 rows × 2 columns · Comma", gone_timeout)
        .unwrap();

    // Switching back to Table shows the reloaded contents.
    app.press("role:tab[Table]").unwrap();
    app.wait_for("text:2 rows × 2 columns · Comma").unwrap();
    app.wait_for("text:EMEA").unwrap();

    // Pressing Find while in Table view safely switches to Source without touching a stale editorRef.
    app.press("role:button[Find in file]").unwrap();
    app.wait_for_gone("text:2 rows × 2 columns · Comma", gone_timeout)
        .unwrap();
    app.press("role:button[Close find]").unwrap();

    // Opening a CSV with an explicit line anchor defaults to Source view and toggles Table -> Source cleanly.
    app.press("role:button[Open Anchored CSV]").unwrap();
    app.wait_for_gone("text:2 rows × 2 columns · Comma", gone_timeout)
        .unwrap();
    app.press("role:tab[Table]").unwrap();
    app.wait_for("text:2 rows × 2 columns · Comma").unwrap();
    app.press("role:tab[Source]").unwrap();
    app.wait_for_gone("text:2 rows × 2 columns · Comma", gone_timeout)
        .unwrap();

    // Opening a CSV with rawSource=true (e.g., from an external plugin's openRawFile) stays in Source view.
    app.press("role:button[Open Raw CSV]").unwrap();
    app.wait_for_gone("text:2 rows × 2 columns · Comma", gone_timeout)
        .unwrap();

    // Opening a > 2 MiB CSV defaults to Source view; users can still opt into Table on demand.
    app.press("role:button[Open Oversize CSV]").unwrap();
    app.wait_for_gone("text:1 rows × 2 columns · Comma", gone_timeout)
        .unwrap();
    app.press("role:tab[Table]").unwrap();
    app.wait_for("text:1 rows × 2 columns · Comma").unwrap();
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
    app.wait_for_gone("text:1 rows × 200 columns · Comma", gone_timeout)
        .unwrap();
}

#[test]
fn csv_large_table_uses_pagination_window_and_scrolls_smoothly_in_quickjs() {
    let mut app = start_csv_viewer_app(Idiom::Desktop);

    // Open 20,000-row CSV (~1.1 MiB) and verify windowed mount + scroll beyond the 320-row page window.
    app.wait_for("role:button[Open Paged CSV]").unwrap();
    app.press("role:button[Open Paged CSV]").unwrap();
    app.wait_for("text:20,000 rows × 8 columns · Comma")
        .unwrap();
    app.wait_for("text:acct_1").unwrap();

    // Scroll far down past the initial 320-row window and verify rows refill smoothly.
    app.wheel("text:acct_1", Point::new(px(0.0), px(28.0 * 600.0)))
        .unwrap();
    app.wait_for(r"text:/acct_[5-9]\d\d/").unwrap();
}

#[test]
fn csv_table_renders_safely_in_terminal_idiom() {
    let mut app = start_csv_viewer_app(Idiom::Terminal);
    let gone_timeout = Duration::from_secs(5);

    app.wait_for("text:2 rows × 2 columns · Comma").unwrap();
    app.wait_for("text:Region").unwrap();
    app.wait_for("text:APAC").unwrap();

    app.press("role:tab[Source]").unwrap();
    app.wait_for_gone("text:2 rows × 2 columns · Comma", gone_timeout)
        .unwrap();

    app.press("role:tab[Table]").unwrap();
    app.wait_for("text:2 rows × 2 columns · Comma").unwrap();
}
