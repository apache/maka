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
struct ListParseHost;

#[nsh_core::element::class]
impl ListParseHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(ListParseHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/frontend-list-parse.tsx")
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
    let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport: Size::new(px(760.0), px(760.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(
            nsh_engine::Bundle::source(bundle.code)
                .with_capabilities_json(Some(r#"{"host":true}"#))
                .unwrap(),
        )
    })
    .unwrap();
    app.wait_for("id:parse-count").unwrap();
    app
}

#[test]
fn message_text_view_skips_duplicate_parse_and_list_cells_recycle_cleanly() {
    let mut app = start();

    // MessageTextView renders mixed disk + web Markdown without invoking TextView.parse from JS,
    // and native linkSchemes shows file actions only on disk links (not on https links).
    app.wait_for("text:parseCalls:0").unwrap();
    app.right_click("id:disk-link-only >> text:report >> nth=1")
        .unwrap();
    let disk_menu: Vec<String> = app
        .menu()
        .expect("disk link should open context menu")
        .into_iter()
        .map(|entry| entry.label)
        .collect();
    assert!(
        disk_menu.iter().any(|label| label.contains("Finder")),
        "expected Reveal in Finder on disk link menu, got {disk_menu:?}"
    );
    assert!(
        disk_menu.iter().any(|label| label.contains("default app")),
        "expected Open in default app on disk link menu, got {disk_menu:?}"
    );
    app.press_key("escape").unwrap();

    app.right_click("id:web-link-only >> text:site >> nth=1")
        .unwrap();
    let web_menu: Vec<String> = app
        .menu()
        .expect("web link should open context menu")
        .into_iter()
        .map(|entry| entry.label)
        .collect();
    assert!(
        web_menu.iter().any(|label| label == "Copy link"),
        "expected Copy link on web link menu, got {web_menu:?}"
    );
    assert!(
        !web_menu
            .iter()
            .any(|label| label.contains("Finder") || label.contains("default app")),
        "disk file actions must not appear on https links, got {web_menu:?}"
    );
    app.press_key("escape").unwrap();

    app.press("id:btn-swap-markdown").unwrap();
    app.wait_for("text:parseCalls:0").unwrap();

    // AgentTerminals initially shows running commands plus the Finished commands toggle.
    app.wait_for("role:button[Open terminal cargo test --workspace]")
        .unwrap();
    app.wait_for("role:button[Finished commands]").unwrap();

    // Finishing all running commands recycles slot 0 from 'entry' to 'finished'.
    app.press("id:btn-finish-running").unwrap();
    app.wait_for("role:button[Finished commands]").unwrap();
    app.press("role:button[Finished commands]").unwrap();
    app.wait_for("role:button[Open terminal cargo fmt --check]")
        .unwrap();

    // Adding a running command again recycles slot 0 back from 'finished' to 'entry'.
    app.press("id:btn-restore-running").unwrap();
    app.wait_for("role:button[Open terminal cargo build --release]")
        .unwrap();
    app.press("role:button[Open terminal cargo build --release]")
        .unwrap();
    app.wait_for("text:opened:cargo build --release").unwrap();

    // Initial MessageRow state: attachment A, real createTurnToc bound once to m-1 without
    // runaway effects or JS TextView.parse fallback.
    app.wait_for("text:First user message").unwrap();
    app.wait_for("text:alpha-spec.pdf").unwrap();
    app.wait_for("text:toc:m-1:binds=1:Shared Heading").unwrap();

    // Selecting text in MessageRow must NOT self-clear via the row-reset effect, and streaming
    // text updates on the same row key must preserve both selection and the existing TOC binding
    // (binds stays 1 and await scrollToBlock() returns true).
    app.wait_for("text:selection:none:floating=closed").unwrap();
    app.wait_for("text:tvMounts:1:tick=0").unwrap();
    app.press("id:btn-select-text").unwrap();
    app.wait_for("text:selection:Selected passage:floating=open")
        .unwrap();
    app.press("id:btn-stream-same-key").unwrap();
    app.wait_for("text:First assistant reply streamed").unwrap();
    app.wait_for("text:selection:Selected passage:floating=open")
        .unwrap();
    app.wait_for("text:toc:m-1:binds=1:Shared Heading").unwrap();

    // Incrementing scrollTick repeatedly must only dismiss the floating selection bar without
    // tearing down MessageRow or remounting its MarkdownBody TextView.
    app.press("id:btn-scroll-tick").unwrap();
    app.press("id:btn-scroll-tick").unwrap();
    app.press("id:btn-scroll-tick").unwrap();
    app.wait_for("text:tvMounts:1:tick=3").unwrap();
    app.wait_for("text:selection:Selected passage:floating=closed")
        .unwrap();
    app.wait_for("text:First assistant reply streamed").unwrap();
    app.wait_for("text:toc:m-1:binds=1:Shared Heading").unwrap();
    app.press("id:btn-toc-jump").unwrap();
    app.wait_for("text:tocJump:ok=true:m-1:Shared Heading")
        .unwrap();

    // Recycling List cells to a NEW row with the EXACT SAME heading clears selection, swaps
    // attachments without cross-message leakage, avoids runaway effects in real createTurnToc,
    // and resolves scrollToBlock() === true even when NSH deduplicates HeadingsChange.
    app.press("id:btn-swap-same-heading").unwrap();
    app.wait_for("text:Model request timed out").unwrap();
    app.wait_for("text:Recycled same heading reply").unwrap();
    app.wait_for("text:selection:none:floating=closed").unwrap();
    app.wait_for("text:beta-notes.txt").unwrap();
    app.wait_for_gone("text:alpha-spec.pdf", Duration::from_secs(2))
        .unwrap();
    app.wait_for("text:toc:m-3:binds=1:Shared Heading").unwrap();
    app.press("id:btn-toc-jump").unwrap();
    app.wait_for("text:tocJump:ok=true:m-3:Shared Heading")
        .unwrap();

    // Recycling to a row with a DIFFERENT heading updates real createTurnToc headings and jump
    // target cleanly, with zero JS TextView.parse fallback calls throughout.
    app.press("id:btn-swap-diff-heading").unwrap();
    app.wait_for("text:toc:m-6:binds=1:Beta Recycled Heading")
        .unwrap();
    app.press("id:btn-toc-jump").unwrap();
    app.wait_for("text:tocJump:ok=true:m-6:Beta Recycled Heading")
        .unwrap();
    app.wait_for("text:parseCalls:0").unwrap();

    // RoomComposer fail-closed send/flush: when draft save fails, flush() rejects and Send
    // aborts before reserveSend so a stale persisted draft is never sent.
    app.press("id:btn-room-edit-flush").unwrap();
    app.wait_for("text:roomFlush:rejected:reserves=0").unwrap();
    app.press("id:composer-fail-box >> role:button[Send message]")
        .unwrap();
    app.wait_for("text:disk full").unwrap();
    app.wait_for("text:roomFlush:rejected:reserves=0").unwrap();

    // Ordinary host RoomComposer send leave protection: calling flushForLeave() while a host
    // send is in flight waits for flush -> reserveSend (using the fresh revision) -> confirmSend
    // before resolving.
    app.press("id:btn-room-stage-send").unwrap();
    app.press("id:composer-send-box >> role:button[Send message]")
        .unwrap();
    app.press("id:btn-room-send-leave").unwrap();
    app.wait_for("text:sendLeave:waiting").unwrap();
    app.press("id:btn-room-release-send").unwrap();
    app.wait_for("text:sendLeave:done:rev=2:confirmed=true")
        .unwrap();
}
