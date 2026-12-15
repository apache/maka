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
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
    Size,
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

fn start_demo() -> nsh_testing::Headless {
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
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    config.clock = nsh_engine::Clock::manual(std::time::SystemTime::now());
    nsh_testing::Headless::start(config).unwrap()
}

#[test]
fn wait_skips_fast_first_chunk_and_stream_surfaces_settle_cleanly() {
    let mut app = start_demo();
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
    app.wait_for("text:/Smooth Paced AI Streaming/").unwrap();
    app.wait_for("text:/settled=true/").unwrap();
    app.wait_for("text:/reduced motion/").unwrap();

    // Once settled, no inline animation attachment placeholders (U+FFFC) remain.
    let settled_texts = app.screen().texts();
    assert!(
        settled_texts.iter().all(|t| !t.contains('\u{FFFC}')),
        "expected all animated units to settle into plain text, got: {settled_texts:?}"
    );
}
