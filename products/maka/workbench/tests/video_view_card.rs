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
struct VideoViewCardTestHost;

#[nsh_core::element::class]
impl VideoViewCardTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_video_view_card(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(VideoViewCardTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/video-view-card.tsx")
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
fn video_view_card_renders_timeline_filmstrip_badges_and_raw_toggle_on_desktop() {
    let mut app = start_video_view_card(Idiom::Desktop);

    app.wait_for("text:Inspect video · demo.mp4").unwrap();
    app.wait_for("text:1920×1080 · 4 frames").unwrap();
    app.wait_for("text:Audio").unwrap();
    app.wait_for("text:Codex Cloud").unwrap();
    app.wait_for("text:0:02 – 0:08 →").unwrap();
    app.wait_for("text:0:18").unwrap();
    app.wait_for("text:0:02").unwrap();
    app.wait_for("text:0:08").unwrap();

    // Expand the second (Local decoder) card and verify its metadata renders too.
    app.press("text:Inspect video · clip.mov").unwrap();
    app.wait_for("text:1280×720 · 2 frames").unwrap();
    app.wait_for("text:Local decoder").unwrap();
    app.wait_for("text:0:00 – 0:06").unwrap();
}

#[test]
fn video_view_card_renders_readable_sections_in_terminal_idiom() {
    let mut app = start_video_view_card(Idiom::Terminal);

    app.wait_for("text:Inspect video · demo.mp4").unwrap();
    app.wait_for("text:1920×1080 · 4 frames").unwrap();
    app.wait_for("text:0:02 – 0:08 / 0:18").unwrap();
}
