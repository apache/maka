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

use std::time::Duration;

use nsh_core::{
    EventKind, EventPayload, Size,
    platform::{Environment, Idiom, Os},
    prelude::{DevicePixels, px},
};

use super::quick_settings_navigation::fixture_app_with;

fn compact_stage_app() -> nsh_testing::Headless {
    fixture_app_with(
        "tests/fixtures/compact-stage-image-preview.tsx",
        Size::new(px(460.0), px(720.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            reduce_motion: true,
            ..Environment::default()
        },
        false,
    )
}

fn dispatch_image_load(app: &mut nsh_testing::Headless, label: &str, width: i32, height: i32) {
    let selector = format!("role:image[{label}]");
    app.wait_for(&selector).unwrap();
    let id = app.screen().id(&selector).unwrap();
    app.engine().control().dispatch_event(
        id,
        EventKind::Load,
        EventPayload::Image(Size::new(DevicePixels(width), DevicePixels(height))),
    );
}

#[test]
fn compact_stage_switcher_left_anchors_disambiguates_images_and_keeps_popover_open_on_close() {
    let mut app = compact_stage_app();

    app.send_host_event(
        "open-image",
        serde_json::json!({ "uri": "data:image/png;base64,shot-1" }),
    )
    .unwrap();
    app.send_host_event(
        "open-image",
        serde_json::json!({ "uri": "data:image/png;base64,shot-2" }),
    )
    .unwrap();
    app.send_host_event(
        "open-image",
        serde_json::json!({ "uri": "data:image/png;base64,shot-3" }),
    )
    .unwrap();
    app.send_host_event(
        "open-image",
        serde_json::json!({
            "uri": "data:image/png;base64,long-a",
            "title": "Screenshot 2026-12-29 at 18.37.54.png"
        }),
    )
    .unwrap();
    app.send_host_event(
        "open-image",
        serde_json::json!({
            "uri": "data:image/png;base64,long-b",
            "title": "Screenshot 2026-12-29 at 18.37.54.png"
        }),
    )
    .unwrap();

    app.wait_for("id:compact-stage-switcher").unwrap();

    assert!(
        app.screen()
            .layout("role:button[New tab]")
            .unwrap()
            .is_none()
    );
    let details_tab = app
        .screen()
        .layout("id:baka-panel-details")
        .unwrap()
        .unwrap()
        .bounds;
    let divider = app
        .screen()
        .layout("id:baka-panel-header-divider")
        .unwrap()
        .unwrap()
        .bounds;
    let switcher = app
        .screen()
        .layout("id:compact-stage-switcher")
        .unwrap()
        .unwrap()
        .bounds;
    let more = app
        .screen()
        .layout("role:button[More]")
        .unwrap()
        .unwrap()
        .bounds;

    assert!(divider.left() > details_tab.right());
    assert!(switcher.left() > divider.right());
    assert!(
        switcher.right() < more.left() - px(40.0),
        "switcher must stay content-sized with drag room on the right: switcher={switcher:?}, more={more:?}"
    );
    assert_eq!(switcher.size.height, px(28.0));
    assert_eq!(more.size.height, px(28.0));
    assert_eq!(details_tab.size.height, px(28.0));

    app.press("id:compact-stage-switcher").unwrap();
    app.wait_for("id:compact-stage-switcher-popup").unwrap();
    let popup = app
        .screen()
        .layout("id:compact-stage-switcher-popup")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        (popup.left().0 - switcher.left().0).abs() <= 10.0,
        "popup must anchor near switcher left edge: popup={popup:?}, switcher={switcher:?}"
    );

    app.wait_for("role:button[Original image #1]").unwrap();
    app.wait_for("role:button[Original image #2]").unwrap();
    app.wait_for("role:button[Original image #3]").unwrap();
    app.wait_for("role:button[Screenshot 2026-12-29 at 18.37.54.png #1]")
        .unwrap();
    app.wait_for("role:button[Screenshot 2026-12-29 at 18.37.54.png #2]")
        .unwrap();
    app.wait_for("role:button[New tab…]").unwrap();

    let active_row = app
        .screen()
        .layout(
            "id:compact-stage-switcher-popup >> role:button[Screenshot 2026-12-29 at 18.37.54.png #2]",
        )
        .unwrap()
        .unwrap()
        .bounds;
    let check = app
        .screen()
        .layout("id:compact-stage-selected-check")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        check.left() > active_row.center().x,
        "selected checkmark must sit in trailing lane: check={check:?}, row={active_row:?}"
    );

    app.press("role:button[Close Original image #2]").unwrap();
    app.wait_for_gone(
        "role:button[Close Original image #3]",
        Duration::from_secs(1),
    )
    .unwrap();
    assert!(
        app.screen()
            .layout("id:compact-stage-switcher-popup")
            .unwrap()
            .is_some(),
        "popover must stay open after closing an inactive tab"
    );

    app.press("role:button[Close Screenshot 2026-12-29 at 18.37.54.png #2]")
        .unwrap();
    app.wait_for_gone(
        "role:button[Close Screenshot 2026-12-29 at 18.37.54.png #2]",
        Duration::from_secs(1),
    )
    .unwrap();
    assert!(
        app.screen()
            .layout("id:compact-stage-switcher-popup")
            .unwrap()
            .is_some(),
        "popover must stay open after closing active tab while other tabs remain"
    );

    app.send_host_event("set-fullscreen", serde_json::json!(true))
        .unwrap();
    app.wait_for("role:tab[Preview Original image #1]").unwrap();
    app.wait_for("role:tab[Preview Original image #2]").unwrap();
    app.wait_for("role:button[Close Original image #1]")
        .unwrap();
    app.send_host_event("set-fullscreen", serde_json::json!(false))
        .unwrap();
    app.wait_for("id:compact-stage-switcher").unwrap();

    app.press("id:compact-stage-switcher").unwrap();
    app.wait_for("id:compact-stage-switcher-popup").unwrap();
    app.press("role:button[Close Screenshot 2026-12-29 at 18.37.54.png]")
        .unwrap();
    app.press("role:button[Close Original image #2]").unwrap();
    app.wait_for("role:button[Close Original image]").unwrap();
    assert!(
        app.screen()
            .layout("id:compact-stage-switcher-popup")
            .unwrap()
            .is_some(),
        "popover must still stay open when one tab remains"
    );
    app.press("role:button[Close Original image]").unwrap();
    app.wait_for_gone("id:compact-stage-switcher-popup", Duration::from_secs(1))
        .unwrap();

    app.send_host_event("open-empty-stage", serde_json::json!(null))
        .unwrap();
    app.wait_for("id:compact-stage-switcher").unwrap();
    app.press("id:compact-stage-switcher").unwrap();
    app.wait_for("id:compact-stage-switcher-popup").unwrap();
    app.wait_for("role:button[New tab…]").unwrap();
    assert!(
        app.screen()
            .layout("id:compact-stage-new-tab-separator")
            .unwrap()
            .is_none()
    );
}

#[test]
fn image_preview_keeps_fixed_footer_controls_caps_small_images_and_hides_local_header() {
    let mut app = compact_stage_app();

    app.send_host_event(
        "open-image",
        serde_json::json!({ "uri": "data:image/png;base64,tall-shot", "title": "capture.png" }),
    )
    .unwrap();
    app.wait_for("id:image-preview-footer").unwrap();
    assert!(!app.shows("Image preview"));
    assert!(
        app.screen()
            .layout("role:button[Open in browser]")
            .unwrap()
            .is_none()
    );

    let footer_before = app
        .screen()
        .layout("id:image-preview-footer")
        .unwrap()
        .unwrap()
        .bounds;
    assert_eq!(footer_before.size.height, px(32.0));

    dispatch_image_load(&mut app, "capture.png", 780, 1688);
    app.wait_for("text:780 × 1688").unwrap();
    let footer_after = app
        .screen()
        .layout("id:image-preview-footer")
        .unwrap()
        .unwrap()
        .bounds;
    assert_eq!(footer_before, footer_after);
    assert!(!app.shows("780 × 1688 · capture.png"));

    let zoom_before = app
        .screen()
        .texts()
        .into_iter()
        .find(|t| t.ends_with('%'))
        .expect("zoom percentage must be rendered")
        .to_owned();
    assert_ne!(zoom_before, "100%");

    app.press("id:image-preview-zoom-toggle").unwrap();
    app.wait_for("id:image-preview-zoom-toggle >> text:100%")
        .unwrap();
    app.press("id:image-preview-zoom-toggle").unwrap();
    app.wait_for(&format!(
        "id:image-preview-zoom-toggle >> text:{zoom_before}"
    ))
    .unwrap();

    app.press_key("1").unwrap();
    app.wait_for("id:image-preview-zoom-toggle >> text:100%")
        .unwrap();
    app.press_key("plus").unwrap();
    app.wait_for("id:image-preview-zoom-toggle >> text:125%")
        .unwrap();
    app.press_key("minus").unwrap();
    app.wait_for("id:image-preview-zoom-toggle >> text:100%")
        .unwrap();
    app.press_key("0").unwrap();
    app.wait_for(&format!(
        "id:image-preview-zoom-toggle >> text:{zoom_before}"
    ))
    .unwrap();

    app.send_host_event("set-blocked", serde_json::json!(true))
        .unwrap();
    app.press_key("1").unwrap();
    app.press_key("plus").unwrap();
    assert!(app.shows(&zoom_before));
    app.send_host_event("set-blocked", serde_json::json!(false))
        .unwrap();

    app.send_host_event(
        "open-image",
        serde_json::json!({ "uri": "data:image/png;base64,tiny-icon", "title": "icon.png" }),
    )
    .unwrap();
    dispatch_image_load(&mut app, "icon.png", 100, 100);
    app.wait_for("text:100 × 100").unwrap();
    app.wait_for("id:image-preview-zoom-toggle >> text:100%")
        .unwrap();

    app.send_host_event(
        "open-remote-image",
        serde_json::json!({
            "uri": "data:image/png;base64,remote-chart",
            "title": "chart.png",
            "externalUrl": "https://cdn.example.com/chart.png",
            "hostname": "cdn.example.com"
        }),
    )
    .unwrap();
    app.wait_for("text:cdn.example.com").unwrap();
    app.wait_for("role:button[Open in browser]").unwrap();
}
