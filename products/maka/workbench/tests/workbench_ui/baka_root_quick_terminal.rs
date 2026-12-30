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
fn changing_destination_preserves_the_same_terminal_without_a_second_shell_strip() {
    let mut app = quick_terminal_app("en", ColorScheme::Dark);
    app.wait_for("role:button[Quick terminal]").unwrap();
    app.press("role:button[Quick terminal]").unwrap();
    app.wait_for("id:terminal-cursor").unwrap();
    let surface = app.screen().id("id:terminal-surface").unwrap();
    assert!(!app.screen().matches("id:shell-strip").unwrap());
    app.press("role:button[Switch destination]").unwrap();
    app.press_key("enter").unwrap();
    assert!(!app.shows("control:user-pty-1:human=true:<CR>"));
    assert!(app.shows("watch-open:1"));
    app.press("role:button[Switch destination]").unwrap();
    app.wait_for("id:terminal-surface").unwrap();
    assert_eq!(app.screen().id("id:terminal-surface").unwrap(), surface);
    app.drag_and_hold(
        "id:terminal-canvas",
        nsh_core::prelude::point(px(0.), px(0.)),
        Default::default(),
    )
    .unwrap();
    app.drop_held().unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:control:user-pty-1:human=true:<CR>")
        .unwrap();
}

#[test]
fn baka_and_root_resource_pane_open_interact_and_close_isolated_quick_terminal() {
    let mut app = quick_terminal_app("en", ColorScheme::Light);

    // 1. Baka Launchpad inside real ResourcePane: Quick terminal visible, workspace tools hidden.
    app.wait_for("role:button[Quick terminal]").unwrap();
    assert!(!app.shows("Local only"));
    assert!(app.shows("Notes"));
    assert!(app.shows("Product Studio"));
    assert!(!app.shows("Files"));
    assert!(!app.shows("Changes"));
    assert!(!app.shows("Agent commands"));

    // 2. Production Root scope (mounted sessions() = [], explicit bakaSession = baka-session-1):
    //    Quick terminal is reachable, launches real PersonalTerminals -> Terminal with humanOnly: true and no cwd,
    //    accepts real keyboard input over a validated control receipt, and hides model-visible PTYs on the same session.
    app.press("role:button[mode:root]").unwrap();
    app.wait_for("role:button[Quick terminal]").unwrap();
    app.press("role:button[Quick terminal]").unwrap();
    app.wait_for("text:start:baka-session-1:human=true:cwd=none")
        .unwrap();
    app.wait_for("text:watch:baka-session-1:true").unwrap();
    app.wait_for("text:watch-open:1").unwrap();
    app.wait_for("text:shells:user-pty-1").unwrap();
    assert!(!app.shows("model-on-baka"));

    app.wait_for("id:terminal-cursor").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:control:user-pty-1:human=true:<CR>")
        .unwrap();
    assert!(!app.shows("Invalid terminal receipt."));

    // 3. Closing via the real ResourcePane UI tab close button stops the human-only PTY and removes the section.
    app.press("role:button[Close Quick terminal]").unwrap();
    app.wait_for("text:stop:user-pty-1:human=true").unwrap();
    app.wait_for("text:sections:launchpad").unwrap();
    app.wait_for("text:watch-open:0").unwrap();

    // 4. Re-open via root toggleTerminal(null), then drop bakaSession -> unavailable section collapses and stops watching.
    app.press("role:button[action:toggleRootTerminal]").unwrap();
    app.wait_for("text:sections:launchpad,terminals").unwrap();
    app.wait_for("text:watch-open:1").unwrap();
    app.press("role:button[toggle:bakaReady]").unwrap();
    app.wait_for("text:sections:launchpad").unwrap();
    app.wait_for("text:watch-open:0").unwrap();
    app.press("role:button[toggle:bakaReady]").unwrap();

    // 5. Remote root (localFolderPicker = false): Quick terminal card hides and toggleTerminal(null) no-ops.
    app.press("role:button[toggle:localHost]").unwrap();
    app.wait_for("text:Host:remote").unwrap();
    assert!(!app.shows("Quick terminal"));
    app.press("role:button[action:toggleRootTerminal]").unwrap();
    assert!(app.shows("sections:launchpad"));
    app.press("role:button[toggle:localHost]").unwrap();
    app.wait_for("role:button[Quick terminal]").unwrap();

    // 6. Root scope without any Baka session: never borrows a regular session.
    app.press("role:button[mode:root-no-baka]").unwrap();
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

    // 8. Async bakaSession resolution while Terminal tab is already open on unchanged sessionId (local Host):
    //    humanOnly flips false -> true and watchList follow effect restarts automatically.
    app.press("role:button[mode:baka]").unwrap();
    app.press("role:button[toggle:bakaReady]").unwrap();
    app.wait_for("role:button[Terminal]").unwrap();
    app.press("role:button[Terminal]").unwrap();
    app.wait_for("text:watch:baka-session-1:false").unwrap();
    app.wait_for("text:watch-open:1").unwrap();
    app.press("role:button[toggle:bakaReady]").unwrap();
    app.wait_for("text:watch:baka-session-1:true").unwrap();
    app.wait_for("text:watch-open:1").unwrap();
}

#[test]
fn remote_host_collapses_open_terminal_and_stops_watching_when_session_resolves_as_baka() {
    let mut app = quick_terminal_app("en", ColorScheme::Light);

    // Start on a remote Host where the mounted session has not yet resolved as the Baka.
    app.wait_for("role:button[toggle:localHost]").unwrap();
    app.press("role:button[toggle:localHost]").unwrap();
    app.wait_for("text:Host:remote").unwrap();
    app.press("role:button[toggle:bakaReady]").unwrap();
    app.wait_for("text:Baka:pending").unwrap();
    app.wait_for("role:button[Terminal]").unwrap();

    // Open the ordinary workspace Terminal tab and verify observation is active.
    app.press("role:button[Terminal]").unwrap();
    app.wait_for("text:sections:launchpad,terminals").unwrap();
    app.wait_for("text:watch:baka-session-1:false").unwrap();
    app.wait_for("text:watch-open:1").unwrap();

    // Resolve the same mounted session as the Baka on the remote Host:
    // the local-only guard must collapse the open terminals section, stop its watchList stream,
    // never start a humanOnly watch, and never relabel the tab as Quick terminal (local only).
    app.press("role:button[toggle:bakaReady]").unwrap();
    app.wait_for("text:Baka:ready").unwrap();
    app.wait_for("text:sections:launchpad").unwrap();
    app.wait_for("text:watch-open:0").unwrap();
    assert!(app.shows("watch:baka-session-1:false"));
    assert!(!app.shows("watch:baka-session-1:true"));
    assert!(!app.shows("Quick terminal"));
    assert!(!app.shows("Quick terminal (local only)"));
    assert!(app.shows("Notes"));
}

#[test]
fn baka_launchpad_quick_terminal_renders_localized_zh_cn_copy() {
    let mut app = quick_terminal_app("zh-CN", ColorScheme::Dark);

    app.wait_for("role:button[快捷终端]").unwrap();
    assert!(!app.shows("仅本机用户可见"));
    assert!(app.shows("Notes"));
    assert!(!app.shows("Files"));
    assert!(!app.shows("Changes"));
}
