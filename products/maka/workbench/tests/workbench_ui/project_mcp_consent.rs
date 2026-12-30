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
struct ProjectMcpTestHost;

#[nsh_core::element::class]
impl ProjectMcpTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn start() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(ProjectMcpTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/project-mcp-consent.tsx")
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
        viewport: Size::new(px(760.0), px(540.0)),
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

fn all_text(app: &nsh_testing::Headless) -> String {
    app.screen()
        .layout_nodes()
        .into_iter()
        .filter_map(|n| n.text.as_ref().map(|t| t.text.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn authority_unavailable_opens_consent_card_hides_duplicate_wait_and_resumes_without_draft_notice()
{
    let mut app = start();
    app.wait_for("label:Enter authorityUnavailable without proposal")
        .unwrap();

    // Without a pending MCP proposal, the Composer shelfStatus must show the waiting line.
    app.press("label:Enter authorityUnavailable without proposal")
        .unwrap();
    app.wait_for("text:Waiting for access to be restored")
        .unwrap();

    // Once projectMcp returns an untrusted proposal, the approval card opens and suppresses the duplicate wait line.
    app.press("label:Enter authorityUnavailable").unwrap();
    app.wait_for("label:Trust & continue").unwrap();

    let text = all_text(&app);
    assert!(text.contains("Trust project MCP configuration?"), "{text}");
    assert!(text.contains("Skip & continue"), "{text}");
    assert!(
        !text.contains("Waiting for access to be restored"),
        "duplicate waiting banner must stay hidden while MCP consent card is open: {text}"
    );
    assert!(
        !text.contains("Your draft has not been sent."),
        "misleading draft notice must not appear: {text}"
    );

    // Trusting dismisses the card without showing any misleading draft prompt.
    app.press("label:Trust & continue").unwrap();
    app.wait_until("card dismissed", Duration::from_secs(5), |screen| {
        !screen.layout_nodes().iter().any(|n| {
            n.text
                .as_ref()
                .is_some_and(|t| t.text.text == "Trust & continue")
        })
    })
    .unwrap();

    let after = all_text(&app);
    assert!(
        after.contains("notice:none"),
        "resuming trust must not emit draft notice: {after}"
    );
    assert!(
        !after.contains("Send your draft when ready."),
        "misleading draft notice must not appear after trust: {after}"
    );

    // Triggering a nativeSteer send runs projectMcp preflight and surfaces normal confirm labels.
    app.press("label:Trigger nativeSteer").unwrap();
    app.wait_for("label:Trust configuration").unwrap();

    let steer_text = all_text(&app);
    assert!(
        steer_text.contains("steer:approval_required"),
        "{steer_text}"
    );
    assert!(steer_text.contains("Don't load"), "{steer_text}");
}
