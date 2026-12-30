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
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[test]
fn markdown_file_editor_renders_gfm_table_and_toggles_to_source_on_click() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let sets = vec![
        nsh_base::registry(),
        maka_workbench::bindings::ui_registry(),
    ];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir.join("tests/fixtures/markdown-file-editor-tables.tsx"),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        ..Default::default()
    })
    .unwrap();
    let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport: Size::new(px(640.0), px(480.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap();

    // Initially unfocused: rendered GFM table cells and task checkboxes appear;
    // raw delimiter row and thematic break syntax are hidden.
    app.wait_for("text:Alice").unwrap();
    app.wait_for("text:Score").unwrap();
    let initial_len = {
        let initial_texts = app.screen().texts();
        assert!(
            !initial_texts.iter().any(|t| t.contains("| :--- |")),
            "raw delimiter row should be hidden while table is rendered: {initial_texts:?}"
        );
        assert!(
            !initial_texts.iter().any(|t| t.trim() == "---"),
            "horizontal rule source should be hidden while unfocused: {initial_texts:?}"
        );
        assert!(
            initial_texts.iter().any(|t| t.contains('☐'))
                && initial_texts.iter().any(|t| t.contains('☑')),
            "task list checkboxes should render in preview mode: {initial_texts:?}"
        );
        initial_texts
            .iter()
            .find(|t| t.starts_with("Length: "))
            .map(|s| s.to_string())
            .expect("initial length label")
    };

    // Clicking on the rendered table enters editable raw Markdown source mode.
    app.press("text:Alice").unwrap();
    app.wait_for("text:| :--- | ---: | :---: |").unwrap();

    // Typing inside the active table emits onChange losslessly.
    app.press_char("X").unwrap();
    app.wait_for("text:X| Name | Score | Status |").unwrap();
    let edited_texts = app.screen().texts();
    assert!(
        edited_texts
            .iter()
            .find(|t| t.starts_with("Length: "))
            .is_some_and(|len| len != &initial_len),
        "typing in active table should emit onChange: {edited_texts:?}"
    );

    // Undo restores exact original table source.
    app.press_key("cmd+z").unwrap();
    app.wait_for(&format!("text:{initial_len}")).unwrap();

    // Clicking outside blurs the editor, emits Save, and restores rendered table mode.
    app.press("role:button[Blur editor]").unwrap();
    app.wait_for("text:Saves: 1").unwrap();
    app.wait_for("text:Alice").unwrap();
    let blurred_texts = app.screen().texts();
    assert!(
        !blurred_texts.iter().any(|t| t.contains("| :--- |")),
        "raw delimiter row should hide again after blur: {blurred_texts:?}"
    );
}
