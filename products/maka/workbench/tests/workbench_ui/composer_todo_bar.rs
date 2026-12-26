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
struct TodoBarTestHost;

#[nsh_core::element::class]
impl TodoBarTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start(idiom: Idiom, viewport: (f32, f32)) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(TodoBarTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/composer-todo-bar.tsx")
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
        viewport: Size::new(px(viewport.0), px(viewport.1)),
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

fn text_bounds(app: &nsh_testing::Headless, exact: &str) -> (f32, f32, f32, f32) {
    let node = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == exact))
        .unwrap_or_else(|| panic!("missing text node {exact:?}"));
    (
        node.bounds.origin.x.0,
        node.bounds.origin.y.0,
        node.bounds.size.width.0,
        node.bounds.size.height.0,
    )
}

#[test]
fn desktop_todo_bar_shows_identity_breathing_space_expanded_header_and_distinct_actions() {
    let mut app = start(Idiom::Desktop, (720.0, 640.0));
    app.wait_until("todo bar mounted", Duration::from_secs(3), |screen| {
        screen
            .matches("role:button[Expand task checklist (1/3)]")
            .unwrap_or(false)
    })
    .unwrap();

    // Collapsed bar shows explicit Tasks identity, active task preview, and 1/3 count.
    assert!(app.screen().matches("text:Tasks").unwrap());
    assert!(app.screen().matches("text:1/3").unwrap());
    assert!(
        app.screen()
            .matches("role:button[Hide task checklist]")
            .unwrap()
    );

    // Narrow viewport keeps breathing room between truncated active preview and 1/3 progress count.
    app.press("role:button[Toggle narrow width]").unwrap();
    app.wait_until(
        "narrow container applied",
        Duration::from_secs(2),
        |screen| {
            screen
                .layout("id:composer-tray-container")
                .ok()
                .flatten()
                .is_some_and(|node| node.bounds.size.width.0 <= 381.0)
        },
    )
    .unwrap();

    let (label_x, _, label_w, _) = text_bounds(&app, "Tasks");
    let (preview_x, _, preview_w, _) = text_bounds(
        &app,
        "Verify long active task title truncation keeps breathing room before progress count",
    );
    let (summary_x, _, _, _) = text_bounds(&app, "1/3");
    assert!(
        label_x + label_w < preview_x,
        "Tasks label must precede active preview: label_right={}, preview_x={preview_x}",
        label_x + label_w
    );
    assert!(
        preview_x + preview_w + 8.0 <= summary_x,
        "preview must leave breathing room before 1/3 counter: preview_right={}, summary_x={summary_x}",
        preview_x + preview_w
    );

    // Expand shows Task Checklist header, explicit completion progress, and flips toggle label.
    app.press("role:button[Expand task checklist (1/3)]")
        .unwrap();
    app.wait_until("checklist expanded", Duration::from_secs(3), |screen| {
        screen.matches("text:Task Checklist").unwrap_or(false)
            && screen.matches("text:1/3 completed").unwrap_or(false)
    })
    .unwrap();
    assert!(app.screen().matches("text:In progress").unwrap());
    assert!(
        app.screen()
            .matches("role:button[Collapse task checklist (1/3)]")
            .unwrap()
    );

    // Switching to zh-CN updates identity, header, progress summary, and action labels cleanly.
    app.press("role:button[Switch to zh-CN]").unwrap();
    app.wait_until("zh-CN copy rendered", Duration::from_secs(2), |screen| {
        screen.matches("text:任务清单").unwrap_or(false)
            && screen.matches("text:已完成 1/3").unwrap_or(false)
            && screen
                .matches("role:button[收起任务清单 (1/3)]")
                .unwrap_or(false)
    })
    .unwrap();
    assert!(app.screen().matches("text:任务").unwrap());
    assert!(app.screen().matches("text:进行中").unwrap());
    assert!(app.screen().matches("role:button[隐藏任务清单]").unwrap());

    // Collapse restores collapsed state, and dismiss hides the checklist bar completely.
    app.press("role:button[收起任务清单 (1/3)]").unwrap();
    app.wait_until("checklist collapsed", Duration::from_secs(2), |screen| {
        !screen.matches("text:任务清单").unwrap_or(true)
            && screen
                .matches("role:button[展开任务清单 (1/3)]")
                .unwrap_or(false)
    })
    .unwrap();

    app.press("role:button[隐藏任务清单]").unwrap();
    app.wait_until("checklist dismissed", Duration::from_secs(2), |screen| {
        !screen
            .matches("role:button[展开任务清单 (1/3)]")
            .unwrap_or(true)
    })
    .unwrap();
}

#[test]
fn terminal_idiom_todo_bar_renders_expands_and_dismisses_cleanly() {
    let mut app = start(Idiom::Terminal, (720.0, 640.0));
    app.wait_until(
        "terminal todo bar mounted",
        Duration::from_secs(3),
        |screen| {
            screen
                .matches("role:button[Expand task checklist (1/3)]")
                .unwrap_or(false)
        },
    )
    .unwrap();

    assert!(app.screen().matches("text:Tasks").unwrap());
    assert!(app.screen().matches("text:1/3").unwrap());

    app.press("role:button[Expand task checklist (1/3)]")
        .unwrap();
    app.wait_until(
        "terminal checklist expanded",
        Duration::from_secs(3),
        |screen| {
            screen.matches("text:Task Checklist").unwrap_or(false)
                && screen.matches("text:1/3 completed").unwrap_or(false)
                && screen
                    .matches("role:button[Collapse task checklist (1/3)]")
                    .unwrap_or(false)
        },
    )
    .unwrap();

    app.press("role:button[Hide task checklist]").unwrap();
    app.wait_until(
        "terminal checklist dismissed",
        Duration::from_secs(2),
        |screen| !screen.matches("text:Task Checklist").unwrap_or(true),
    )
    .unwrap();
}
