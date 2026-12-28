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
struct MemoryToolCardsTestHost;

#[nsh_core::element::class]
impl MemoryToolCardsTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_cards(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(MemoryToolCardsTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/memory-tool-cards.tsx")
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
    let viewport = Size::new(px(760.0), px(3200.0));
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

fn wait_for_text_containing(app: &mut nsh_testing::Headless, needle: &str) {
    app.wait_until(
        &format!("text containing {needle:?}"),
        Duration::from_secs(3),
        |screen| screen.texts().into_iter().any(|t| t.contains(needle)),
    )
    .unwrap();
}

#[test]
fn memory_and_recall_tool_cards_render_all_actions_folding_and_errors() {
    let mut app = start_cards(Idiom::Desktop);

    // Collapsed add card uses backend localized title directly without prefetching ToolSource.
    app.wait_for("text:Add memory · Prefer concise deployment reports with commit SHAs")
        .unwrap();
    // Wait for an expanded card to settle first, then assert collapsed add never triggered agent.source.
    app.wait_for("text:Memory deleted").unwrap();
    assert!(
        !app.screen()
            .texts()
            .into_iter()
            .any(|t| t.contains("PREFETCHED_COLLAPSED_ADD")),
        "collapsed ManageMemory card must not eagerly fetch ToolSource"
    );

    // Failure card preserves submitted content and backend root-cause error without any confirmed Pinned badge.
    app.wait_for("text:Pin one more standing rule").unwrap();
    app.wait_for("text:pinned memory limit reached (20/20)")
        .unwrap();
    let pinned_before_expand = app
        .screen()
        .texts()
        .into_iter()
        .filter(|t| *t == "Pinned")
        .count();
    // Only the 2 pinned entries in mem-list should show the standalone Pinned badge (NOT mem-error).
    assert_eq!(
        pinned_before_expand, 2,
        "failed add(pinned: true) must not render confirmed Pinned badge"
    );

    // Expand add card and verify confirmed ID, Pinned badge, expiry, and counts without raw JSON dump.
    app.press("text:Add memory · Prefer concise deployment reports with commit SHAs")
        .unwrap();
    app.wait_for("text:m_9f3a2c10").unwrap();
    app.wait_for("text:Expires 2027-01-15").unwrap();
    app.wait_for("text:12 memories · 9 active · 3/20 pinned")
        .unwrap();

    // Update card shows confirmed unpinned status, cleared expiry, and updated content.
    app.wait_for("text:Unpinned").unwrap();
    app.wait_for("text:Expiration cleared").unwrap();
    app.wait_for("text:Use RUSTUP_TOOLCHAIN=1.101.0 for PR checks")
        .unwrap();

    // Delete card shows clean deletion receipt and updated counts.
    app.wait_for("text:m_deadbeef").unwrap();
    app.wait_for("text:11 memories · 7 active · 2/20 pinned")
        .unwrap();

    // List card shows 8 entries initially with a "Show 2 more" toggle.
    app.wait_for("text:List memories").unwrap();
    app.wait_for("text:Standing memory item #1").unwrap();
    app.wait_for("text:Added by you").unwrap();
    app.wait_for("role:button[Show 2 more]").unwrap();
    app.press("role:button[Show 2 more]").unwrap();
    app.wait_for("text:Standing memory item #10").unwrap();
    app.wait_for("role:button[Show fewer]").unwrap();

    // Recall card parses real production DurableToolProjection::Text (format: text), shows matched facts
    // and pagination cursors, and suppresses false unsearched-conversation / empty-passage messages.
    wait_for_text_containing(&mut app, "Memory cursor: #5 · Tool history cursor: #120");
    app.wait_for("text:Matched memories (1)").unwrap();
    wait_for_text_containing(
        &mut app,
        "[m_11223344 · Pinned] Use RUSTUP_TOOLCHAIN=1.101.0 for PR checks",
    );
    wait_for_text_containing(&mut app, "More memories available (Memory cursor: #9)");
    wait_for_text_containing(
        &mut app,
        "More tool history available (Tool history cursor: #88)",
    );
    let all_texts = app.screen().texts();
    assert!(
        !all_texts.iter().any(|t| t.contains("No matching passages")),
        "Recall with matched facts must not falsely show No matching passages"
    );
    assert!(
        !all_texts
            .iter()
            .any(|t| t.contains("Some conversations could not be searched")),
        "Recall paginated via tool_before without gaps must not show unsearched-conversations warning"
    );
}

#[test]
fn memory_tool_cards_fall_back_cleanly_in_terminal_idiom() {
    let mut app = start_cards(Idiom::Terminal);
    app.wait_for("text:Memory deleted").unwrap();
    wait_for_text_containing(&mut app, "[m_list0000 · Pinned] Standing memory item #1");
    app.wait_for("text:pinned memory limit reached (20/20)")
        .unwrap();
    app.wait_for("text:Matched memories (1)").unwrap();
}
