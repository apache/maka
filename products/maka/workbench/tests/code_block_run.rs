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
struct CodeBlockRunTestHost;

#[nsh_core::element::class]
impl CodeBlockRunTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(CodeBlockRunTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/code-block-run.tsx")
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
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport: Size::new(px(900.0), px(720.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

#[test]
fn desktop_runs_stops_and_continues_a_shell_code_block_inline() {
    let mut app = start();
    app.wait_for("role:button[Run command]").unwrap();
    app.wait_for("text:/echo hello/").unwrap();
    app.wait_for(r#"text:/print\("hi"\)/"#).unwrap();
    assert_eq!(
        app.screen().count("role:button[Run command]").unwrap(),
        1,
        "only the shell code block should offer Run"
    );

    app.press("role:button[Run command]").unwrap();
    app.wait_for("text:Running").unwrap();
    app.wait_for("text:watch-1").unwrap();

    app.press("role:button[Finish run]").unwrap();
    app.wait_for("text:Completed").unwrap();
    app.wait_for("text:Exit 0").unwrap();
    app.wait_for("text:/hello/").unwrap();

    app.press("role:button[Continue]").unwrap();
    app.wait_for("text:/I ran this command in the workspace:/")
        .unwrap();
    app.wait_for("text:/Continue based on this result\\./")
        .unwrap();

    app.press("role:button[Run command]").unwrap();
    app.wait_for("text:Running").unwrap();
    app.wait_for("text:watch-2").unwrap();
    app.press("role:button[Stop]").unwrap();
    app.wait_for("text:Stopped").unwrap();
}
