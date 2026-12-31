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
struct Pr8MigrationTestHost;

#[nsh_core::element::class]
impl Pr8MigrationTestHost {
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

fn start_pr8_migration_fixture(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(Pr8MigrationTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-pr8-migration.tsx")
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
        viewport: Size::new(px(1360.0), px(860.0)),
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
fn pr8_wave4_migrated_viewers_find_bars_sidebar_and_leaf_components_work_end_to_end_in_quickjs() {
    let mut app = start_pr8_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr8-migration-root").unwrap();

    // 1. Live theme switching across Light -> Dark -> Paper Dark Sidebar -> High Contrast -> Light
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

    // 2. SidebarFoldRow on canvas toggles open/closed
    app.wait_for("text:fold:1|conv:1|convClosed:0|termClosed:0|refresh:0|local:0|guard:1")
        .unwrap();
    app.press("label:Toggle Maka Design System folder").unwrap();
    app.wait_for("text:fold:0|conv:1|convClosed:0|termClosed:0|refresh:0|local:0|guard:1")
        .unwrap();

    // 3. TokenCount toggles compact (124.6k) <-> exact (124,560)
    app.wait_for("text:124.6k").unwrap();
    app.press("label:Context tokens: 124.6k · Show exact token count")
        .unwrap();
    app.wait_for("text:124,560").unwrap();

    // 4. ConversationFindBar next/close & TerminalFindBar close
    app.wait_for("text:2/5").unwrap();
    app.press("id:conversation-find-next").unwrap();
    app.wait_for("text:3/5").unwrap();
    app.press("id:conversation-find-close").unwrap();
    app.press("id:terminal-find-close").unwrap();
    app.wait_for("text:fold:0|conv:2|convClosed:1|termClosed:1|refresh:0|local:0|guard:1")
        .unwrap();

    // 5. DocxDocumentView refresh button + SelectionQuestionGuard discard button
    app.wait_for("text:Wave 4 Migration Architecture Notes")
        .unwrap();
    app.press("label:Refresh current file").unwrap();
    app.wait_for("text:fold:0|conv:2|convClosed:1|termClosed:1|refresh:1|local:0|guard:1")
        .unwrap();
    app.press("label:Discard").unwrap();
    app.wait_for("text:fold:0|conv:2|convClosed:1|termClosed:1|refresh:1|local:0|guard:0")
        .unwrap();

    // 6. MediaViewer fallback & MirrorBrowser offline state
    app.wait_for("text:architecture-walkthrough.mp4").unwrap();
    app.wait_for("text:Mac Studio (Remote)").unwrap();
    app.press("label:This computer").unwrap();
    app.wait_for("text:fold:0|conv:2|convClosed:1|termClosed:1|refresh:1|local:1|guard:0")
        .unwrap();
}

#[test]
fn pr8_wave4_migrated_surfaces_render_cleanly_in_terminal_idiom() {
    let mut app = start_pr8_migration_fixture(Idiom::Terminal);
    app.wait_for("id:pr8-migration-root").unwrap();
    app.wait_for("text:theme:light|dark:1|hc:0|term:1").unwrap();
    app.wait_for("text:Wave 4 Migration Architecture Notes")
        .unwrap();
    app.wait_for("text:architecture-walkthrough.mp4").unwrap();
    app.wait_for("text:Mac Studio (Remote)").unwrap();
}
