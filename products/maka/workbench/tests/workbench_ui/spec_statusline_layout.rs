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
struct StatusLineTestHost;

#[nsh_core::element::class]
impl StatusLineTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "zh-CN".into()
    }
}

fn start(idiom: Idiom, viewport: (f32, f32)) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(StatusLineTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/spec-statusline-layout.tsx")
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

fn box_bounds(app: &nsh_testing::Headless, test_id: &str) -> (f32, f32, f32, f32) {
    let node = app
        .screen()
        .layout(&format!("id:{test_id}"))
        .unwrap()
        .unwrap_or_else(|| panic!("missing testID {test_id}"));
    (
        node.bounds.origin.x.0,
        node.bounds.origin.y.0,
        node.bounds.size.width.0,
        node.bounds.size.height.0,
    )
}

#[test]
fn status_line_in_narrow_two_column_grid_keeps_label_readable_and_stays_inside_card() {
    let mut app = start(Idiom::Desktop, (800.0, 1200.0));
    app.wait_until("spec mounted", Duration::from_secs(3), |screen| {
        screen.layout_nodes().iter().any(|n| {
            n.text
                .as_ref()
                .is_some_and(|t| t.text.text == "API Gateway")
        })
    })
    .unwrap();

    // 2-column Grid in 640px container with gap 12 => each Card column is 314px wide.
    let (zh_x, _, zh_w, _) = box_bounds(&app, "narrow-zh");
    let left_col_right = zh_x + (zh_w - 12.0) / 2.0;
    let right_col_left = left_col_right + 12.0;

    for (label_text, detail_text, min_label_w) in [
        (
            "Maka Dive 原生插件",
            "已过 Helium 安全复审并挂进本机 Launchpad（rev 679，默认安全 Guide 态）",
            80.0_f32,
        ),
        (
            "2. 其余全自动",
            "#8680 与快捷终端 PR 后台都在自动收尾，不用你盯",
            50.0_f32,
        ),
    ] {
        let (lx, ly, lw, lh) = text_bounds(&app, label_text);
        let (dx, dy, dw, dh) = text_bounds(&app, detail_text);
        assert!(
            lw >= min_label_w && lh >= 16.0,
            "label {label_text:?} crushed: bounds=({lx}, {ly}, {lw}, {lh})"
        );
        assert!(
            lx + lw <= left_col_right + 0.5,
            "label {label_text:?} overflowed left card ({left_col_right}): right={}",
            lx + lw
        );
        assert!(
            dw >= 100.0 && dh >= 16.0,
            "detail {detail_text:?} collapsed: bounds=({dx}, {dy}, {dw}, {dh})"
        );
        assert!(
            dx + dw <= left_col_right + 0.5,
            "detail {detail_text:?} overflowed left card ({left_col_right}) toward right column ({right_col_left}): right={}",
            dx + dw
        );
        assert!(
            dx + dw < right_col_left,
            "detail {detail_text:?} collided with right card ({right_col_left}): right={}",
            dx + dw
        );
    }

    // English narrow 2-column Grid.
    let (en_x, _, en_w, _) = box_bounds(&app, "narrow-en");
    let en_left_right = en_x + (en_w - 12.0) / 2.0;
    let en_right_left = en_left_right + 12.0;
    for (label_text, detail_text, min_label_w) in [
        (
            "Maka Dive Plugin",
            "Passed Helium security review and mounted in local Launchpad (rev 679, default safe Guide mode)",
            80.0_f32,
        ),
        (
            "2. Rest Automated",
            "#8680 and quick terminal PR are finishing automatically in background",
            80.0_f32,
        ),
    ] {
        let (lx, _ly, lw, lh) = text_bounds(&app, label_text);
        let (dx, _dy, dw, dh) = text_bounds(&app, detail_text);
        assert!(
            lw >= min_label_w && lh >= 16.0,
            "EN label {label_text:?} crushed: width={lw}, height={lh}"
        );
        assert!(
            lx + lw <= en_left_right + 0.5,
            "EN label {label_text:?} overflowed left card ({en_left_right}): right={}",
            lx + lw
        );
        assert!(
            dx + dw <= en_left_right + 0.5 && dx + dw < en_right_left,
            "EN detail {detail_text:?} overflowed left card ({en_left_right}): right={}",
            dx + dw
        );
        assert!(
            dw >= 100.0 && dh >= 16.0,
            "EN detail {detail_text:?} collapsed: width={dw}, height={dh}"
        );
    }

    // Short label + short detail stays on a clean single line with detail trailing on the right.
    let (sx, sy, sw, _) = text_bounds(&app, "API Gateway");
    let (sdx, sdy, sdw, _) = text_bounds(&app, "Healthy · 12ms");
    assert!(
        (sy - sdy).abs() <= 2.0,
        "short StatusLine should stay single-line: label_y={sy}, detail_y={sdy}"
    );
    assert!(
        sdx > sx + sw + 4.0,
        "short StatusLine detail should trail label: label=({sx}, {sw}), detail=({sdx}, {sdw})"
    );
    let (wide_x, _, wide_w, _) = box_bounds(&app, "wide-single");
    assert!(
        sdx + sdw <= wide_x + wide_w + 0.5,
        "short StatusLine detail overflowed wide card"
    );

    // Long label + detail in wide card stays strictly inside card bounds without crushing either.
    let (llx, _, llw, llh) = text_bounds(
        &app,
        "Automated end-to-end verification pipeline with multi-region canary checks and rollback guard",
    );
    let (ldx, _, ldw, ldh) = text_bounds(&app, "Waiting for approval");
    assert!(
        llx + llw <= wide_x + wide_w + 0.5 && llh >= 16.0,
        "long label overflowed wide card: right={}, card_right={}",
        llx + llw,
        wide_x + wide_w
    );
    assert!(
        ldx + ldw <= wide_x + wide_w + 0.5 && ldw >= 60.0 && ldh >= 16.0,
        "detail after long label overflowed or collapsed: bounds=({ldx}, {ldw}, {ldh})"
    );
}

#[test]
fn status_line_stays_within_terminal_column_bounds() {
    let mut app = start(Idiom::Terminal, (760.0, 1200.0));
    app.wait_until("terminal spec mounted", Duration::from_secs(3), |screen| {
        screen.layout_nodes().iter().any(|n| {
            n.text
                .as_ref()
                .is_some_and(|t| t.text.text == "API Gateway")
        })
    })
    .unwrap();

    let (zh_x, _, zh_w, _) = box_bounds(&app, "narrow-zh");
    let left_col_right = zh_x + (zh_w - 12.0) / 2.0;

    let (lx, _, lw, _) = text_bounds(&app, "Maka Dive 原生插件");
    let (dx, _, dw, _) = text_bounds(
        &app,
        "已过 Helium 安全复审并挂进本机 Launchpad（rev 679，默认安全 Guide 态）",
    );
    assert!(lw >= 80.0, "terminal label crushed: width={lw}");
    assert!(
        lx + lw <= left_col_right + 0.5,
        "terminal label overflowed: right={}, col_right={left_col_right}",
        lx + lw
    );
    assert!(
        dx + dw <= left_col_right + 0.5,
        "terminal detail overflowed: right={}, col_right={left_col_right}",
        dx + dw
    );
}
