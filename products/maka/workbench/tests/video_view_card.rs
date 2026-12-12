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
    EventKind, EventPayload, Size, ViewKind,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::{DevicePixels, px},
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
    let viewport = Size::new(px(720.0), px(820.0));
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

fn finish_loading_images(app: &mut nsh_testing::Headless) {
    // Headless nsh runs do not decode images, so deliver Image::onLoad directly to exercise preview clicks.
    app.wait_until("3 frame images mounted", Duration::from_secs(2), |screen| {
        screen
            .layout_nodes()
            .iter()
            .filter(|node| node.kind == ViewKind::Image)
            .count()
            >= 3
    })
    .unwrap();
    let image_ids: Vec<_> = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|node| node.kind == ViewKind::Image)
        .map(|node| node.id)
        .collect();
    let size = Size::new(DevicePixels(640), DevicePixels(360));
    let control = app.engine().control();
    for id in image_ids {
        control.dispatch_event(id, EventKind::Load, EventPayload::Image(size));
    }
    app.wait_until(
        "frame thumbnail button enabled",
        Duration::from_secs(2),
        |screen| {
            screen
                .enabled("role:button[Frame @0:02.033 · demo.mp4]")
                .unwrap_or(false)
        },
    )
    .unwrap();
}

#[test]
fn video_view_card_renders_timeline_filmstrip_viewer_metadata_error_and_raw_toggle_on_desktop() {
    let mut app = start_video_view_card(Idiom::Desktop);
    let gone = Duration::from_secs(2);

    app.wait_for("text:Inspect video · demo.mp4").unwrap();
    app.wait_for("text:1920×1080 · 3 frames").unwrap();
    app.wait_for("text:Audio").unwrap();
    app.wait_for("text:Codex Cloud").unwrap();
    app.wait_for("text:0:02 – 0:08 →").unwrap();
    app.wait_for("text:0:18").unwrap();
    app.wait_for("text:0:02").unwrap();
    app.wait_for("text:0:02.033").unwrap();
    app.wait_for("text:0:08").unwrap();

    finish_loading_images(&mut app);

    app.press("role:button[Bump fence]").unwrap();
    app.wait_for("text:fence=60").unwrap();

    app.press("role:button[Frame @0:02.033 · demo.mp4]")
        .unwrap();
    app.wait_for("text:2 / 3 · 640 × 360 · 100%").unwrap();
    app.wait_for("text:Frame @0:02.033 · demo.mp4").unwrap();
    app.press("role:button[Close full screen image]").unwrap();
    app.wait_for_gone("text:2 / 3 · 640 × 360 · 100%", gone)
        .unwrap();

    app.press("role:button[Toggle original tool details]")
        .unwrap();
    app.wait_for("text:Original arguments").unwrap();
    app.wait_for("text:Original result").unwrap();
    app.press("role:button[Toggle original tool details]")
        .unwrap();
    app.wait_for_gone("text:Original result", gone).unwrap();

    app.press("text:Inspect video · demo.mp4").unwrap();

    app.press("text:Inspect video · silent.mp4").unwrap();
    app.wait_for("text:1280×720 · 0:12.5").unwrap();
    app.wait_for("text:Local decoder").unwrap();
    app.wait_for_gone("text:No additional details", gone)
        .unwrap();

    app.press("text:Inspect video · broken.mov").unwrap();
    app.wait_for("text:ffmpeg exited with status 1").unwrap();
    app.wait_for_gone("text:No additional details", gone)
        .unwrap();
    app.wait_for_gone("text:Original result", gone).unwrap();
}

#[test]
fn video_view_card_renders_readable_sections_in_terminal_idiom() {
    let mut app = start_video_view_card(Idiom::Terminal);

    app.wait_for("text:Inspect video · demo.mp4").unwrap();
    app.wait_for("text:1920×1080 · 3 frames · Audio").unwrap();
    app.wait_for("text:0:02 – 0:08 / 0:18 →").unwrap();

    app.press("text:Inspect video · silent.mp4").unwrap();
    app.wait_for("text:1280×720 · 0:12.5").unwrap();
}
