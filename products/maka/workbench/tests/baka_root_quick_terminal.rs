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
fn baka_and_root_resource_pane_open_interact_and_close_isolated_quick_terminal() {
    let mut app = quick_terminal_app("en", ColorScheme::Light);

    // 1. Baka Launchpad inside real ResourcePane: Quick terminal visible, workspace tools hidden.
    app.wait_for("role:button[Quick terminal · Local only]")
        .unwrap();
    assert!(app.shows("Notes"));
    assert!(app.shows("Product Studio"));
    assert!(!app.shows("Files"));
    assert!(!app.shows("Changes"));
    assert!(!app.shows("Agent commands"));

    // 2. Production Root scope (mounted sessions() = [], explicit botSession = bot-session-1):
    //    Quick terminal is reachable, launches real PersonalTerminals -> Terminal with humanOnly: true and no cwd,
    //    and hides model-visible PTYs on the same session.
    app.press("role:button[mode:root]").unwrap();
    app.wait_for("role:button[Quick terminal · Local only]")
        .unwrap();
    app.press("role:button[Quick terminal · Local only]")
        .unwrap();
    app.wait_for("text:start:bot-session-1:human=true:cwd=none")
        .unwrap();
    app.wait_for("text:watch:bot-session-1:true").unwrap();
    app.wait_for("text:shells:user-pty-1").unwrap();
    assert!(!app.shows("model-on-bot"));

    // 3. Closing the Quick terminal tab stops the human-only PTY and removes the section.
    app.press("role:button[action:closeRootTerminals]").unwrap();
    app.wait_for("text:stop:user-pty-1:human=true").unwrap();
    app.wait_for("text:sections:launchpad").unwrap();

    // 4. Re-open via root toggleTerminal(null), then drop botSession -> closeSection still removes the tab.
    app.press("role:button[action:toggleRootTerminal]").unwrap();
    app.wait_for("text:sections:launchpad,terminals").unwrap();
    app.press("role:button[toggle:botReady]").unwrap();
    app.press("role:button[action:closeRootTerminals]").unwrap();
    app.wait_for("text:sections:launchpad").unwrap();
    app.press("role:button[toggle:botReady]").unwrap();

    // 5. Remote root (localFolderPicker = false): Quick terminal card hides and toggleTerminal(null) no-ops.
    app.press("role:button[toggle:localHost]").unwrap();
    app.wait_for("text:Host:remote").unwrap();
    assert!(!app.shows("Quick terminal"));
    app.press("role:button[action:toggleRootTerminal]").unwrap();
    assert!(app.shows("sections:launchpad"));
    app.press("role:button[toggle:localHost]").unwrap();
    app.wait_for("role:button[Quick terminal · Local only]")
        .unwrap();

    // 6. Root scope without any Bot session: never borrows a regular session.
    app.press("role:button[mode:root-no-bot]").unwrap();
    assert!(app.shows("Notes"));
    assert!(!app.shows("Quick terminal"));
    assert!(!app.shows("Files"));

    // 7. Regular workspace session shows workspace tools without duplicate Quick terminal.
    app.press("role:button[mode:regular]").unwrap();
    app.wait_for("role:button[Files]").unwrap();
    assert!(app.shows("Terminal"));
    assert!(app.shows("Agent commands"));
    assert!(app.shows("Changes"));
    assert!(!app.shows("Quick terminal"));

    // 8. Async botSession resolution while Terminal tab is already open on unchanged sessionId:
    //    humanOnly flips false -> true and watchList follow effect restarts automatically.
    app.press("role:button[mode:baka]").unwrap();
    app.press("role:button[toggle:botReady]").unwrap();
    app.wait_for("role:button[Terminal]").unwrap();
    app.press("role:button[Terminal]").unwrap();
    app.wait_for("text:watch:bot-session-1:false").unwrap();
    app.press("role:button[toggle:botReady]").unwrap();
    app.wait_for("text:watch:bot-session-1:true").unwrap();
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
