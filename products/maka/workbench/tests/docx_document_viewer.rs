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
struct DocxViewerTestHost;

#[nsh_core::element::class]
impl DocxViewerTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_docx_viewer_app(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(DocxViewerTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/docx-document-viewer.tsx")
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
    let viewport = Size::new(px(720.0), px(540.0));
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport,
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

#[test]
fn docx_opens_with_native_markdown_headings_table_truncation_and_error_states() {
    let mut app = start_docx_viewer_app(Idiom::Desktop);

    // Rich DOCX renders metadata bar, headings, prose, lists, and GFM table natively.
    app.wait_for("text:Ada Lovelace · 42 words · 6 paragraphs")
        .unwrap();
    app.wait_for("text:/Q4 Architecture Plan/").unwrap();
    app.wait_for("text:/OOXML Parser/").unwrap();
    app.wait_for("text:/Stage Preview/").unwrap();

    // Refresh updates rendered document and word count.
    app.press("role:button[Reload DOCX]").unwrap();
    app.wait_for("text:Ada Lovelace · 55 words · 7 paragraphs")
        .unwrap();
    app.wait_for("text:/Updated after external edit in Word/")
        .unwrap();

    // Truncated DOCX shows warning callout and Truncated indicator in status bar.
    app.press("role:button[Open Truncated DOCX]").unwrap();
    app.wait_for("text:Grace Hopper · 52,000 words · 420 paragraphs · Truncated")
        .unwrap();
    app.wait_for(
        "text:This Word document was truncated for preview. Open in the default app to view the full document.",
    )
    .unwrap();
    app.wait_for("text:/Executive summary excerpt/").unwrap();

    // Empty DOCX renders friendly empty message.
    app.press("role:button[Open Empty DOCX]").unwrap();
    app.wait_for("text:This Word document has no readable text.")
        .unwrap();

    // Encrypted DOCX renders friendly password-protected notice.
    app.press("role:button[Open Encrypted DOCX]").unwrap();
    app.wait_for(
        "text:This Word document is password-protected or encrypted and cannot be previewed.",
    )
    .unwrap();

    // Corrupt DOCX renders friendly corruption notice.
    app.press("role:button[Open Corrupt DOCX]").unwrap();
    app.wait_for(
        "text:This Word document appears to be corrupted or unreadable. Try opening it in the default app.",
    )
    .unwrap();

    // Oversized XML DOCX renders friendly too-large notice.
    app.press("role:button[Open Oversize XML DOCX]").unwrap();
    app.wait_for(
        "text:This Word document is too large to preview safely. Open it in the default app instead.",
    )
    .unwrap();
}

#[test]
fn docx_renders_safely_in_terminal_idiom() {
    let mut app = start_docx_viewer_app(Idiom::Terminal);

    app.wait_for("text:Ada Lovelace · 42 words · 6 paragraphs")
        .unwrap();
    app.wait_for("text:/Q4 Architecture Plan/").unwrap();
    app.wait_for("text:/OOXML Parser/").unwrap();

    app.press("role:button[Open Truncated DOCX]").unwrap();
    app.wait_for(
        "text:This Word document was truncated for preview. Open in the default app to view the full document.",
    )
    .unwrap();
}
