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
use std::time::SystemTime;

use nsh_core::{
    Size,
    element::Instance,
    platform::{ColorScheme, Environment, Idiom, Lifecycle, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct QuickTerminalTestHost {
    locale: String,
}

#[nsh_core::element::class]
impl QuickTerminalTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        self.locale.clone()
    }
}

fn quick_terminal_app(locale: &str, color_scheme: ColorScheme) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let locale_owned = locale.to_owned();
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", move || {
        Instance::new(QuickTerminalTestHost {
            locale: locale_owned.clone(),
        })
    });
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/baka-root-quick-terminal.tsx")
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
    let mut config = nsh_engine::EngineConfig {
        viewport: Size::new(px(1120.0), px(700.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            lifecycle: Lifecycle::Active,
            color_scheme,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    nsh_testing::Headless::start(config).unwrap()
}

#[test]
fn baka_and_root_launchpad_expose_isolated_quick_terminal_without_workspace_tools() {
    let mut app = quick_terminal_app("en", ColorScheme::Light);

    // Baka mode: Quick terminal is visible with local-only detail; plugin stages remain visible;
    // workspace-files cards remain hidden; only ShellVisibility::User terminals appear;
    // openFile and askAgent callbacks stay blocked.
    app.wait_for("role:button[Quick terminal · Local only]")
        .unwrap();
    app.wait_for("text:visible:user-pty").unwrap();
    assert!(app.shows("Notes"));
    assert!(app.shows("Product Studio"));
    assert!(!app.shows("Files"));
    assert!(!app.shows("Changes"));
    assert!(!app.shows("Agent commands"));

    app.press("role:button[probe:openFile]").unwrap();
    app.wait_for("text:openFile:blocked").unwrap();
    app.press("role:button[probe:askAgent]").unwrap();
    app.wait_for("text:askAgent:blocked").unwrap();

    app.press("role:button[Quick terminal · Local only]")
        .unwrap();
    app.wait_for("text:opened:quick-terminal:baka").unwrap();

    // Root scope (sessionId = null, Bot session present): Quick terminal stays available and
    // keeps strict user-visibility isolation + blocked openFile/askAgent.
    app.press("role:button[mode:root]").unwrap();
    app.wait_for("role:button[Quick terminal · Local only]")
        .unwrap();
    app.wait_for("text:visible:user-pty").unwrap();
    assert!(!app.shows("Files"));
    assert!(!app.shows("Changes"));
    assert!(!app.shows("Agent commands"));
    app.press("role:button[probe:openFile]").unwrap();
    app.wait_for("text:openFile:blocked").unwrap();
    app.press("role:button[probe:askAgent]").unwrap();
    app.wait_for("text:askAgent:blocked").unwrap();

    app.press("role:button[Quick terminal · Local only]")
        .unwrap();
    app.wait_for("text:opened:quick-terminal:root").unwrap();

    // Root scope without a Bot session: must never borrow a regular workspace session;
    // Quick terminal is hidden while non-workspace plugin stages remain visible.
    app.press("role:button[mode:root-no-bot]").unwrap();
    app.wait_for("text:visible:none").unwrap();
    assert!(app.shows("Notes"));
    assert!(!app.shows("Quick terminal"));
    assert!(!app.shows("Files"));
    assert!(!app.shows("Changes"));
    assert!(!app.shows("Agent commands"));

    // Regular workspace session: standard workspace tools show, without duplicate Quick terminal,
    // showing only workspace (model-visible) terminals and allowing openFile/askAgent.
    app.press("role:button[mode:regular]").unwrap();
    app.wait_for("role:button[Files]").unwrap();
    app.wait_for("text:visible:workspace-pty").unwrap();
    assert!(app.shows("Terminal"));
    assert!(app.shows("Agent commands"));
    assert!(app.shows("Changes"));
    assert!(!app.shows("Quick terminal"));
    app.press("role:button[probe:openFile]").unwrap();
    app.wait_for("text:openFile:allowed").unwrap();
    app.press("role:button[probe:askAgent]").unwrap();
    app.wait_for("text:askAgent:allowed").unwrap();

    // Reactive botSession resolution while sessionId remains unchanged: toggling botReady off
    // and back on updates Launchpad visibility, terminal segregation, and callback guards live.
    app.press("role:button[mode:baka]").unwrap();
    app.wait_for("role:button[Quick terminal · Local only]")
        .unwrap();
    app.press("role:button[toggle:botReady]").unwrap();
    app.wait_for("role:button[Files]").unwrap();
    app.wait_for("text:visible:workspace-pty").unwrap();
    app.press("role:button[probe:openFile]").unwrap();
    app.wait_for("text:openFile:allowed").unwrap();

    app.press("role:button[toggle:botReady]").unwrap();
    app.wait_for("role:button[Quick terminal · Local only]")
        .unwrap();
    app.wait_for("text:visible:user-pty").unwrap();
    assert!(!app.shows("Files"));
    assert!(!app.shows("Changes"));
    assert!(!app.shows("Agent commands"));
    app.press("role:button[probe:openFile]").unwrap();
    app.wait_for("text:openFile:blocked").unwrap();
    app.press("role:button[probe:askAgent]").unwrap();
    app.wait_for("text:askAgent:blocked").unwrap();
}

#[test]
fn baka_launchpad_quick_terminal_renders_localized_zh_cn_copy() {
    let mut app = quick_terminal_app("zh-CN", ColorScheme::Dark);

    app.wait_for("role:button[快捷终端 · 仅本机用户可见]")
        .unwrap();
    assert!(app.shows("Notes"));
    assert!(!app.shows("Files"));
    assert!(!app.shows("Changes"));
}
