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
    platform::{ColorScheme, Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct RuntimeSnapshotCardsTestHost {
    locale: String,
}

#[nsh_core::element::class]
impl RuntimeSnapshotCardsTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        self.locale.clone()
    }
}

fn start_cards(idiom: Idiom, locale: &str, color_scheme: ColorScheme) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    let locale_owned = locale.to_string();
    registry.value("host", move || {
        Instance::new(RuntimeSnapshotCardsTestHost {
            locale: locale_owned.clone(),
        })
    });
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/runtime-snapshot-tool-cards.tsx")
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
    let viewport = Size::new(px(720.0), px(2400.0));
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport,
        environment: Environment {
            os: Os::MacOs,
            idiom,
            color_scheme,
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
fn runtime_snapshot_tool_cards_render_summaries_sections_truncation_and_errors() {
    let mut app = start_cards(Idiom::Desktop, "en", ColorScheme::Light);

    wait_for_text_containing(
        &mut app,
        "2 need you · 1 in progress · 1 choice · 1 automation · 1 discovery · 1 goal · 2 todos",
    );
    app.wait_for("text:No active items · 2 completed todos")
        .unwrap();
    app.wait_for("text:6 · +5 more").unwrap();
    app.wait_for("text:Triage incoming release blockers")
        .unwrap();
    app.wait_for("text:Active goal omitted under snapshot budget")
        .unwrap();
    app.wait_for("text:Trimmed to fit snapshot budget").unwrap();
    app.wait_for("text:GetRuntimeSnapshot call cancelled")
        .unwrap();
    app.wait_for("text:Running tool").unwrap();
    wait_for_text_containing(&mut app, "external-acp-arg");
    wait_for_text_containing(&mut app, "external-acp-text-output");

    let texts = app.screen().texts();
    assert!(!texts.iter().any(|t| t.contains("schemaVersion")));
    assert!(!texts.iter().any(|t| *t == "{}"));
    assert!(!texts.iter().any(|t| *t == "FETCHED_ARGS_WITHOUT_ORIGINAL"));
    assert!(!texts.iter().any(|t| *t == "No additional details"));

    app.press("text:Check runtime snapshot >> nth=0").unwrap();
    app.wait_for("text:Confirm staging release rollout")
        .unwrap();
    wait_for_text_containing(&mut app, "Waiting for production deploy approval");
    wait_for_text_containing(&mut app, "≥14.2k / 80k tokens · Usage incomplete");
    app.wait_for("text:Nightly backup verification").unwrap();
    app.wait_for("text:Checksum mismatch on shard 3").unwrap();
    app.wait_for("text:Promote build 482 to production?")
        .unwrap();
    app.wait_for("text:Hourly cluster health check").unwrap();
    app.wait_for("text:Health endpoint timed out after 10s")
        .unwrap();
    app.wait_for("text:Release regression monitor").unwrap();
    app.wait_for("text:Ship runtime snapshot ToolCard with full test coverage")
        .unwrap();
    app.wait_for("text:Inspect light and dark visual contrast")
        .unwrap();
    assert!(
        !app.screen()
            .texts()
            .into_iter()
            .any(|t| t == "FETCHED_ARGS_WITHOUT_ORIGINAL" || t == "No additional details")
    );
}

#[test]
fn runtime_snapshot_tool_cards_render_zh_cn_dark_mode() {
    let mut app = start_cards(Idiom::Desktop, "zh-CN", ColorScheme::Dark);

    wait_for_text_containing(
        &mut app,
        "2 项待处理 · 1 项进行中 · 1 张选择卡 · 1 项自动化 · 1 项主动发现 · 1 个目标 · 2 项待办",
    );
    app.wait_for("text:当前无活跃事项 · 已完成 2 项待办")
        .unwrap();
    app.wait_for("text:6 · 另有 5 项").unwrap();
    app.wait_for("text:已按快照预算省略部分条目").unwrap();
    app.wait_for("text:GetRuntimeSnapshot call cancelled")
        .unwrap();

    app.press("text:查看运行态快照 >> nth=0").unwrap();
    app.wait_for("text:Confirm staging release rollout")
        .unwrap();
    app.wait_for("text:选择卡").unwrap();
    app.wait_for("text:自动化").unwrap();
    app.wait_for("text:主动发现").unwrap();
    app.wait_for("text:目标").unwrap();
    app.wait_for("text:待办").unwrap();
}

#[test]
fn runtime_snapshot_tool_cards_render_clean_sections_in_terminal_idiom() {
    let mut app = start_cards(Idiom::Terminal, "en", ColorScheme::Light);
    wait_for_text_containing(&mut app, "No active items · 2 completed todos");
    wait_for_text_containing(&mut app, "Triage incoming release blockers");
    wait_for_text_containing(&mut app, "GetRuntimeSnapshot call cancelled");
    wait_for_text_containing(&mut app, "external-acp-arg");
    wait_for_text_containing(&mut app, "external-acp-text-output");
}
