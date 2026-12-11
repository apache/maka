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
use std::time::Duration;

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct PdfViewerTestHost;

#[nsh_core::element::class]
impl PdfViewerTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_pdf_viewer_app(os: Os, idiom: Idiom, web_views: bool) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(PdfViewerTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/pdf-viewer.tsx")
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
    let viewport = Size::new(px(760.0), px(540.0));
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport,
        environment: Environment {
            os,
            idiom,
            web_views,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

#[test]
fn pdf_routes_via_range_read_renders_toolbar_error_states_and_cleans_up_on_desktop() {
    let mut app = start_pdf_viewer_app(Os::MacOs, Idiom::Desktop, true);
    let gone_timeout = Duration::from_secs(5);

    app.wait_for("text:1.50 MiB").unwrap();
    app.wait_for("text:Fit width").unwrap();
    app.wait_for("text:100%").unwrap();
    app.wait_for("text:fullReads=0").unwrap();

    app.press("role:button[Open in default app]").unwrap();
    app.wait_for("text:externalOpens=1").unwrap();

    app.press("role:button[Mark Stale]").unwrap();
    app.wait_for("text:This PDF changed on disk. Reload to view the latest version.")
        .unwrap();
    app.press("role:button[Reload]").unwrap();
    app.wait_for_gone(
        "text:This PDF changed on disk. Reload to view the latest version.",
        gone_timeout,
    )
    .unwrap();

    // Refresh failure must clear the loading overlay and surface a Retry callout.
    app.press("role:button[Fail Next Reload]").unwrap();
    app.wait_for("text:This PDF changed on disk. Reload to view the latest version.")
        .unwrap();
    app.press("role:button[Reload]").unwrap();
    app.wait_for("text:/Disk read failed/").unwrap();
    app.wait_for_gone("text:Loading PDF preview…", gone_timeout)
        .unwrap();
    app.press("role:button[Retry]").unwrap();
    app.wait_for_gone("text:/Disk read failed/", gone_timeout)
        .unwrap();

    // Watch failure must surface the error callout rather than a misleading stale banner.
    app.press("role:button[Fail Watch]").unwrap();
    app.wait_for("text:/Watcher disconnected/").unwrap();
    app.wait_for_gone(
        "text:This PDF changed on disk. Reload to view the latest version.",
        gone_timeout,
    )
    .unwrap();
    app.press("role:button[Retry]").unwrap();
    app.wait_for_gone("text:/Watcher disconnected/", gone_timeout)
        .unwrap();

    app.press("role:button[Open External PDF]").unwrap();
    app.wait_for(r"text:/^/tmp/shared/manual\.pdf$/").unwrap();

    app.press("role:button[Open Broken Runtime PDF]").unwrap();
    app.wait_for("text:Viewer runtime unavailable").unwrap();
    app.press("role:button[Reload PDF]").unwrap();
    app.wait_for_gone("text:Viewer runtime unavailable", gone_timeout)
        .unwrap();
    app.wait_for("text:Loading PDF preview…").unwrap();

    app.press("role:button[Open Empty PDF]").unwrap();
    app.wait_for("text:This PDF file is empty.").unwrap();

    app.press("role:button[Open Missing PDF]").unwrap();
    app.wait_for("text:This file no longer exists.").unwrap();

    app.press("role:button[Close Stage]").unwrap();
    app.wait_for("text:Stage Closed").unwrap();
    app.wait_for("text:fullReads=0").unwrap();
}

#[test]
fn pdf_degrades_gracefully_when_webview_is_unavailable_on_desktop() {
    let mut app = start_pdf_viewer_app(Os::Linux, Idiom::Desktop, false);

    app.wait_for("text:report.pdf").unwrap();
    app.wait_for("text:Format: PDF 1.7").unwrap();
    app.wait_for("text:Size: 1.50 MiB (1,572,864 bytes)")
        .unwrap();
    app.wait_for("text:PDF preview runtime is unavailable in this environment.")
        .unwrap();
    app.wait_for("text:viewerUrlCalls=0").unwrap();
    app.wait_for("text:fullReads=0").unwrap();

    app.press("role:button[Open in default app]").unwrap();
    app.wait_for("text:externalOpens=1").unwrap();
}

#[test]
fn pdf_renders_graceful_summary_card_in_terminal_mode() {
    let mut app = start_pdf_viewer_app(Os::MacOs, Idiom::Terminal, false);

    app.wait_for("text:report.pdf").unwrap();
    app.wait_for("text:Format: PDF 1.7").unwrap();
    app.wait_for("text:Size: 1.50 MiB (1,572,864 bytes)")
        .unwrap();
    app.wait_for(
        "text:Graphical PDF preview is unavailable in terminal mode. Open this file in Maka Desktop, Web, or an external PDF viewer.",
    )
    .unwrap();
    app.wait_for("text:viewerUrlCalls=0").unwrap();
    app.wait_for("text:fullReads=0").unwrap();

    app.press("role:button[Reload PDF]").unwrap();
    app.wait_for("text:report.pdf").unwrap();
}
