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
struct MarkdownImageTestHost;

#[nsh_core::element::class]
impl MarkdownImageTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(MarkdownImageTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/markdown-image-layout.tsx")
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
        viewport: Size::new(px(3200.0), px(900.0)),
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

fn image_bounds_on(screen: &nsh_testing::Screen, label: &str) -> Option<(f32, f32)> {
    let node = screen.layout(&format!("role:image[{label}]")).ok()??;
    Some((node.bounds.size.width.0, node.bounds.size.height.0))
}

fn image_bounds(app: &nsh_testing::Headless, label: &str) -> (f32, f32) {
    image_bounds_on(app.screen(), label).unwrap_or_else(|| panic!("missing image {label}"))
}

fn assert_approx(actual: (f32, f32), expected: (f32, f32), label: &str) {
    assert!(
        (actual.0 - expected.0).abs() <= 2.0 && (actual.1 - expected.1).abs() <= 2.0,
        "{label}: expected ~{expected:?}, got {actual:?}"
    );
}

#[test]
fn inline_and_block_markdown_images_fit_their_containing_width() {
    let mut app = start();
    const SMALL: &[&str] = &["small-inline", "small-block", "bubble-small-block"];
    const MEDIUM: &[&str] = &["bubble-medium-block"];
    const ALL: &[&str] = &[
        "inline-in-list",
        "linked-inline",
        "small-inline",
        "consecutive-a",
        "consecutive-b",
        "block-in-list",
        "standalone-block",
        "linked-block",
        "small-block",
        "bubble-small-block",
        "bubble-medium-block",
        "bubble-wide-block",
    ];
    app.wait_until("all 12 images mounted", Duration::from_secs(3), |screen| {
        screen
            .layout_nodes()
            .iter()
            .filter(|n| n.kind == ViewKind::Image)
            .count()
            == ALL.len()
    })
    .unwrap();

    let control = app.engine().control();
    for label in ALL {
        let id = app.screen().id(&format!("role:image[{label}]")).unwrap();
        let size = if SMALL.contains(label) {
            Size::new(DevicePixels(160), DevicePixels(100))
        } else if MEDIUM.contains(label) {
            Size::new(DevicePixels(400), DevicePixels(220))
        } else {
            Size::new(DevicePixels(2400), DevicePixels(1600))
        };
        control.dispatch_event(id, EventKind::Load, EventPayload::Image(size));
    }

    app.wait_until("all images loaded", Duration::from_secs(3), |screen| {
        !screen.layout_nodes().iter().any(|node| {
            node.text
                .as_ref()
                .is_some_and(|text| text.text.text.contains("Loading image"))
        })
    })
    .unwrap();

    // At 600px container width (20px horizontal padding -> 560px body, 4px list paddingLeft -> ~535px list item).
    let list_block = image_bounds(&app, "block-in-list");
    assert_approx(list_block, (535.0, 357.0), "block-in-list");
    assert_approx(
        image_bounds(&app, "inline-in-list"),
        list_block,
        "inline-in-list",
    );
    assert_approx(
        image_bounds(&app, "linked-inline"),
        list_block,
        "linked-inline",
    );
    assert_approx(
        image_bounds(&app, "small-inline"),
        (160.0, 100.0),
        "small-inline",
    );
    assert_approx(
        image_bounds(&app, "consecutive-a"),
        (560.0, 373.0),
        "consecutive-a",
    );
    assert_approx(
        image_bounds(&app, "consecutive-b"),
        (560.0, 373.0),
        "consecutive-b",
    );
    assert_approx(
        image_bounds(&app, "standalone-block"),
        (560.0, 373.0),
        "standalone-block",
    );
    assert_approx(
        image_bounds(&app, "linked-block"),
        (560.0, 373.0),
        "linked-block",
    );
    assert_approx(
        image_bounds(&app, "small-block"),
        (160.0, 100.0),
        "small-block",
    );
    assert_approx(
        image_bounds(&app, "bubble-small-block"),
        (160.0, 100.0),
        "bubble-small-block",
    );
    assert_approx(
        image_bounds(&app, "bubble-medium-block"),
        (400.0, 220.0),
        "bubble-medium-block",
    );
    assert_approx(
        image_bounds(&app, "bubble-wide-block"),
        (409.0, 273.0),
        "bubble-wide-block",
    );

    // Narrowing container width re-clamps inline images alongside block images.
    app.press("role:button[Width 400]").unwrap();
    app.wait_until("narrowed to 400", Duration::from_secs(2), |screen| {
        image_bounds_on(screen, "inline-in-list").is_some_and(|(w, _)| w <= 350.0)
    })
    .unwrap();
    let narrow_list = image_bounds(&app, "block-in-list");
    assert_approx(narrow_list, (335.0, 223.0), "narrow block-in-list");
    assert_approx(
        image_bounds(&app, "inline-in-list"),
        narrow_list,
        "narrow inline-in-list",
    );
    assert_approx(
        image_bounds(&app, "linked-inline"),
        narrow_list,
        "narrow linked-inline",
    );
    assert_approx(
        image_bounds(&app, "small-inline"),
        (160.0, 100.0),
        "narrow small-inline",
    );
    assert_approx(
        image_bounds(&app, "bubble-small-block"),
        (160.0, 100.0),
        "narrow bubble-small-block",
    );
    assert_approx(
        image_bounds(&app, "bubble-medium-block"),
        (253.0, 139.0),
        "narrow bubble-medium-block",
    );
    assert_approx(
        image_bounds(&app, "bubble-wide-block"),
        (253.0, 169.0),
        "narrow bubble-wide-block",
    );

    // Widening past the natural 2400px width restores natural size without stretching.
    app.press("role:button[Width 3000]").unwrap();
    app.wait_until("widened to 3000", Duration::from_secs(2), |screen| {
        image_bounds_on(screen, "inline-in-list").is_some_and(|(w, _)| (w - 2400.0).abs() <= 2.0)
    })
    .unwrap();
    assert_approx(
        image_bounds(&app, "inline-in-list"),
        (2400.0, 1600.0),
        "wide inline-in-list",
    );
    assert_approx(
        image_bounds(&app, "small-inline"),
        (160.0, 100.0),
        "wide small-inline",
    );
}
