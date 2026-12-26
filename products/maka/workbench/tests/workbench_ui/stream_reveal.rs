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
    Size, ViewKind,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct StreamRevealHost;

#[nsh_core::element::class]
impl StreamRevealHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }
    pub fn refresh_directory(&self) {}
    pub fn notify_network_change(&self) {}
    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        vec![]
    }
}

fn start_demo(reduce_motion: bool) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(StreamRevealHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/stream-reveal.tsx")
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
        viewport: Size::new(px(900.0), px(720.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            reduce_motion,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    config.clock = nsh_engine::Clock::manual(std::time::SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.pause_clock().unwrap();
    app
}

#[test]
fn wait_skips_fast_first_chunk_and_stream_surfaces_settle_cleanly() {
    let mut app = start_demo(false);
    app.wait_for("role:button[Replay stream]").unwrap();

    // 1. Fast first chunk (<300ms) skips the wait figure completely.
    app.press("role:button[Fast first chunk]").unwrap();
    app.run_for(Duration::from_millis(80)).unwrap();
    assert_eq!(app.screen().matches("label:Thinking"), Ok(false));
    app.run_for(Duration::from_millis(260)).unwrap();
    assert_eq!(app.screen().matches("label:Thinking"), Ok(false));
    app.wait_for("text:/Instant reply/").unwrap();

    // 2. Slow first chunk (>300ms) reveals the wait indicator, then paces all surfaces to settled text.
    app.press("role:button[Replay stream]").unwrap();
    app.run_for(Duration::from_millis(150)).unwrap();
    assert_eq!(app.screen().matches("label:Thinking"), Ok(false));
    app.run_for(Duration::from_millis(350)).unwrap();
    let texts = app.screen().texts();
    assert!(
        app.screen().matches("label:Thinking") == Ok(true)
            || app.screen().matches("text:Thinking") == Ok(true),
        "expected Thinking wait indicator, on screen: {texts:?}"
    );

    // Advance through uneven bursts until all streams finish and settle.
    for _ in 0..45 {
        app.run_for(Duration::from_millis(200)).unwrap();
    }
    assert_eq!(app.screen().matches("label:Thinking"), Ok(false));
    app.wait_for("text:/steady pace/").unwrap();
    app.wait_for("text:/const target/").unwrap();
    app.wait_for("text:/Blur in/").unwrap();
    app.wait_for("text:/settled=true/").unwrap();

    // Once settled, no inline animation attachment placeholders (U+FFFC) remain.
    let settled_texts = app.screen().texts();
    assert!(
        settled_texts.iter().all(|t| !t.contains('\u{FFFC}')),
        "expected all animated units to settle into plain text, got: {settled_texts:?}"
    );
}

#[test]
fn unmounting_earlier_markdown_does_not_freeze_draining_reply() {
    let mut app = start_demo(false);
    app.wait_for("role:button[Owner handoff]").unwrap();
    app.press("role:button[Owner handoff]").unwrap();
    // Advance past the 200ms unmount of the initial host_owner while the second reply is still pacing.
    app.run_for(Duration::from_millis(220)).unwrap();
    assert_eq!(
        app.screen().matches("text:/finish after owner handoff!/"),
        Ok(false),
        "second reply should still be pacing at 220ms when first host unmounts"
    );
    for _ in 0..14 {
        app.run_for(Duration::from_millis(150)).unwrap();
    }
    app.wait_for("text:/finish after owner handoff!/").unwrap();
}

#[test]
fn fenced_code_block_and_following_text_appear_while_stream_stays_open() {
    let mut app = start_demo(false);
    app.wait_for("role:button[Live code fence]").unwrap();
    app.press("role:button[Live code fence]").unwrap();
    // At 120ms the appended code fence and trailing text must still be pacing rather than snapping in.
    app.run_for(Duration::from_millis(120)).unwrap();
    assert_eq!(
        app.screen()
            .matches("text:/After fence visible while open/"),
        Ok(false),
        "trailing text after code fence should still be pacing at 120ms"
    );
    for _ in 0..14 {
        app.run_for(Duration::from_millis(150)).unwrap();
    }
    app.wait_for("text:/let x = 1;/").unwrap();
    app.wait_for("text:/After fence visible while open/")
        .unwrap();
}

#[test]
fn running_terminal_decode_and_emoji_thinking_peek_settle_on_pause() {
    let mut app = start_demo(false);
    app.wait_for("role:button[Live pause and emoji]").unwrap();
    app.press("role:button[Live pause and emoji]").unwrap();
    for _ in 0..10 {
        app.run_for(Duration::from_millis(150)).unwrap();
    }
    app.wait_for("text:/listening port 8000/").unwrap();
    app.wait_for("text:/ABCDEF🔍!/").unwrap();
    let texts = app.screen().texts();
    assert!(
        texts
            .iter()
            .all(|t| !t.contains('\u{FFFD}') && !t.contains('\u{FFFC}')),
        "expected clean settled emoji and decoded digits without U+FFFD/U+FFFC: {texts:?}"
    );
}

#[test]
fn side_header_equal_length_replace_updates_under_reduced_motion_and_wait_reentry() {
    let mut app = start_demo(true);
    app.wait_for("role:button[Replace side title]").unwrap();
    app.wait_for("text:Side question").unwrap();
    app.press("role:button[Replace side title]").unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    app.wait_for("text:Title changes").unwrap();

    let mut live_app = start_demo(false);
    live_app.wait_for("role:button[Wait reentry]").unwrap();
    live_app.press("role:button[Wait reentry]").unwrap();
    for _ in 0..6 {
        live_app.run_for(Duration::from_millis(100)).unwrap();
    }
    assert!(
        live_app.screen().matches("label:Reentry thinking") == Ok(true)
            || live_app.screen().matches("text:Reentry thinking") == Ok(true),
        "expected wait indicator to recover when re-activated mid-exit: {:?}",
        live_app.screen().texts()
    );
}

#[test]
fn soft_edge_async_thinking_and_five_state_loader_transition_cleanly() {
    let mut app = start_demo(false);
    app.wait_for("role:button[SoftEdge async]").unwrap();
    let loader_row = app.screen().id("id:loader-row").unwrap();
    let initial_loader_canvas = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| {
            n.parent == loader_row
                && n.kind == ViewKind::Canvas
                && !n.hidden
                && n.bounds.size.width.0 > 0.0
        })
        .expect("expected visible AgentLoader Canvas inside loader-row")
        .id;

    app.press("role:button[SoftEdge async]").unwrap();
    // Mid-stream check: async SoftEdge must reveal visible non-transparent characters while still pacing.
    app.run_for(Duration::from_millis(320)).unwrap();
    assert_eq!(
        app.screen().matches("text:/戌亥/"),
        Ok(false),
        "long CJK thinking stream should still be pacing at 320ms"
    );
    let mid_alpha = app
        .screen()
        .span_style("text:异步")
        .map(|s| (s.color.0 & 0xff) as u8)
        .unwrap_or(0);
    assert!(
        mid_alpha > 0,
        "expected async SoftEdge thinking text to be visible (alpha > 0) mid-stream, got {mid_alpha}"
    );

    for _ in 0..12 {
        app.run_for(Duration::from_millis(150)).unwrap();
    }
    app.wait_for("text:/追加尾字/").unwrap();
    let settled_alpha = app
        .screen()
        .span_style("text:追加尾字")
        .map(|s| (s.color.0 & 0xff) as u8)
        .unwrap_or(0);
    assert!(
        settled_alpha >= 240,
        "expected settled SoftEdge trailing text to reach full opacity, got {settled_alpha}"
    );

    app.press("role:button[Cycle loader]").unwrap();
    for _ in 0..10 {
        app.run_for(Duration::from_millis(120)).unwrap();
    }
    app.wait_for("text:Loader: done").unwrap();
    let final_loader_canvas = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| {
            n.parent == loader_row
                && n.kind == ViewKind::Canvas
                && !n.hidden
                && n.bounds.size.width.0 > 0.0
        })
        .expect("expected AgentLoader Canvas inside loader-row after cycling to done")
        .id;
    assert_eq!(
        final_loader_canvas, initial_loader_canvas,
        "AgentLoader should preserve the same Canvas mount across state transitions"
    );
}

#[test]
fn single_number_replies_render_for_closed_and_finished_streaming_rows() {
    let mut app = start_demo(false);
    app.wait_for("role:button[Single number]").unwrap();
    app.press("role:button[Single number]").unwrap();

    // Closed historical row renders its lone digit immediately; streaming rows hold digits until closed.
    app.run_for(Duration::from_millis(80)).unwrap();
    app.wait_for("text:1").unwrap();
    assert_eq!(app.screen().matches("text:13"), Ok(false));
    assert_eq!(app.screen().matches("text:5"), Ok(false));

    for _ in 0..10 {
        app.run_for(Duration::from_millis(100)).unwrap();
    }
    app.wait_for("text:13").unwrap();
    app.wait_for("text:5").unwrap();
    let texts = app.screen().texts();
    assert!(
        texts.iter().all(|t| !t.contains('￼')),
        "expected finished numeric reply to settle into plain text, got: {texts:?}"
    );
}
