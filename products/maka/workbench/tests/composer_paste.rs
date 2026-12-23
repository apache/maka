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
    PasteEvent, Size,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

fn start_composer_paste(terminal_paste_paths: bool) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let sets = vec![
        nsh_base::registry(),
        maka_workbench::bindings::ui_registry(),
    ];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir.join("tests/fixtures/composer-paste.tsx"),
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
    let mut config = nsh_engine::EngineConfig {
        viewport: Size::new(px(600.0), px(400.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: if terminal_paste_paths {
                Idiom::Terminal
            } else {
                Idiom::Desktop
            },
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    if terminal_paste_paths {
        config.context = config.context.with(maka_workbench::TerminalPastePaths);
    }
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("role:button[Focus editor]").unwrap();
    app.press("role:button[Focus editor]").unwrap();
    app.wait_for("text:Editor focused").unwrap();
    app
}

#[test]
fn desktop_plain_text_paste_never_intercepts_secrets_or_paths_while_keeping_native_file_paste() {
    let mut app = start_composer_paste(false);

    app.paste(
        "label:Composer input",
        &PasteEvent::new("//88x45h=EY:507Zr4=Tkpw26xm6TQ9@"),
    )
    .unwrap();
    app.wait_for("text:Draft //88x45h=EY:507Zr4=Tkpw26xm6TQ9@")
        .unwrap();
    app.wait_for("text:PasteFiles none").unwrap();

    app.press("role:button[Clear editor]").unwrap();
    app.wait_for("text:Draft ").unwrap();
    app.press("role:button[Focus editor]").unwrap();

    app.paste("label:Composer input", &PasteEvent::new("/api/v1/users"))
        .unwrap();
    app.wait_for("text:Draft /api/v1/users").unwrap();
    app.wait_for("text:PasteFiles none").unwrap();

    let mut native_file = PasteEvent::default();
    native_file.uris = vec!["file:///tmp/real.png".into()];
    app.paste("label:Composer input", &native_file).unwrap();
    app.wait_for("text:PasteFiles 1: uris=file:///tmp/real.png fallback=none")
        .unwrap();
}

#[test]
fn terminal_paste_keeps_secrets_as_text_and_tags_path_guesses_with_fallback_text() {
    let mut app = start_composer_paste(true);

    app.paste(
        "label:Composer input",
        &PasteEvent::new("//88x45h=EY:507Zr4=Tkpw26xm6TQ9@"),
    )
    .unwrap();
    app.wait_for("text:Draft //88x45h=EY:507Zr4=Tkpw26xm6TQ9@")
        .unwrap();
    app.wait_for("text:PasteFiles none").unwrap();

    app.press("role:button[Clear editor]").unwrap();
    app.wait_for("text:Draft ").unwrap();
    app.press("role:button[Focus editor]").unwrap();

    app.paste("label:Composer input", &PasteEvent::new("'/tmp/a b.png'"))
        .unwrap();
    app.wait_for("text:PasteFiles 1: uris=file:///tmp/a%20b.png fallback='/tmp/a b.png'")
        .unwrap();
}
