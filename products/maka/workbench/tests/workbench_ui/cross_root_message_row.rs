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
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct CrossRootMessageTestHost;

#[nsh_core::element::class]
impl CrossRootMessageTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_fixture() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(CrossRootMessageTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/cross-root-message-row.tsx")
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
    let viewport = Size::new(px(760.0), px(900.0));
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport,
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

fn wait_for_text_containing(app: &mut nsh_testing::Headless, needle: &str) {
    app.wait_until(
        &format!("text containing {needle:?}"),
        Duration::from_secs(3),
        |screen| screen.texts().into_iter().any(|t| t.contains(needle)),
    )
    .unwrap();
}

#[test]
fn cross_root_messages_render_as_activity_rows_with_sender_label_and_markdown_body() {
    let mut app = start_fixture();

    // Ordinary human message stays visible; cross_root rows lead with the root name and a short tail.
    app.wait_for("text:Check build status across the cluster.")
        .unwrap();
    app.wait_for("text:From Mac Studio · …d811817f").unwrap();
    app.wait_for("text:From Mac Studio · …ddf56d1f").unwrap();
    app.wait_for("text:From Mac Studio · build-runner").unwrap();
    app.wait_for("text:From Linux CI").unwrap();
    app.wait_for("text:From abcdef012345…").unwrap();

    // Long ma_<64>_<32> prefixes must not occupy the visible collapsed header text.
    assert!(
        !app.screen()
            .texts()
            .into_iter()
            .any(|t| t.contains("ma_8b708bb0"))
    );

    // Human user bubble stays right-aligned while cross_root rows render left-aligned as ActivityMessageRow.
    let human_bounds = app
        .screen()
        .layout("text:Check build status across the cluster.")
        .unwrap()
        .unwrap()
        .bounds;
    let cross_bounds = app
        .screen()
        .layout("text:From Mac Studio · …d811817f")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        human_bounds.origin.x.0 > cross_bounds.origin.x.0 + 150.0,
        "expected right-aligned human bubble ({:?}) and left-aligned cross_root activity row ({:?})",
        human_bounds,
        cross_bounds
    );
    // Long 240-char preview must shrink instead of squeezing the collapsed title below its natural width.
    let short_preview_bounds = app
        .screen()
        .layout("text:From Mac Studio · …ddf56d1f")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        cross_bounds.size.width.0 >= short_preview_bounds.size.width.0 - 4.0,
        "long preview squeezed cross_root title width: long_preview={:?}, short_preview={:?}",
        cross_bounds,
        short_preview_bounds
    );

    // Collapsed cross_root rows show a plain-text preview and hide the full Markdown body.
    assert!(
        !app.screen()
            .texts()
            .into_iter()
            .any(|t| t.contains("Release artifact ready for QA"))
    );

    // Expanding a cross_root row renders MarkdownBody without offering a local SenderLink.
    app.press("text:From Mac Studio · …d811817f").unwrap();
    wait_for_text_containing(&mut app, "42 unit tests passed");
    wait_for_text_containing(&mut app, "Release artifact ready for QA");
    let expanded_texts = app.screen().texts().join("\n");
    assert!(
        !expanded_texts.contains("**Build green**"),
        "cross_root expanded body must render as Markdown, not raw asterisks: {expanded_texts}"
    );
    assert!(
        !app.screen()
            .matches("role:button[Open source conversation beside this one]")
            .unwrap(),
        "cross_root row must not render a local SenderLink button"
    );

    // Expanding a root-only cross_root row also renders as Markdown.
    app.press("text:From Linux CI").unwrap();
    wait_for_text_containing(&mut app, "zero warnings");
    let root_only_texts = app.screen().texts().join("\n");
    assert!(
        !root_only_texts.contains("**zero warnings**"),
        "root-only cross_root body must render as Markdown, not raw asterisks: {root_only_texts}"
    );
}
