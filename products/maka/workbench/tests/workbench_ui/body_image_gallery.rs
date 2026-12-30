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
    EventKind, EventPayload, Size, ViewKind,
    platform::{Environment, Idiom, Os},
    prelude::{DevicePixels, px},
};

use super::quick_settings_navigation::fixture_app_with;

fn gallery_app() -> nsh_testing::Headless {
    fixture_app_with(
        "tests/fixtures/body-image-gallery.tsx",
        Size::new(px(1100.0), px(1360.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            reduce_motion: true,
            ..Environment::default()
        },
        true,
    )
}

fn dispatch_selector_load(
    app: &mut nsh_testing::Headless,
    selector: &str,
    width: i32,
    height: i32,
) {
    app.wait_for(selector).unwrap();
    let id = app.screen().id(selector).unwrap();
    app.engine().control().dispatch_event(
        id,
        EventKind::Load,
        EventPayload::Image(Size::new(DevicePixels(width), DevicePixels(height))),
    );
    app.run_for(Duration::from_millis(50)).unwrap();
}

fn dispatch_image_load(app: &mut nsh_testing::Headless, label: &str, width: i32, height: i32) {
    dispatch_selector_load(app, &format!("role:image[{label}]"), width, height);
}

fn dispatch_attachment_load(
    app: &mut nsh_testing::Headless,
    button_label: &str,
    width: i32,
    height: i32,
) {
    let button_selector = format!("role:button[{button_label}]");
    app.wait_for(&button_selector).unwrap();
    let button_bounds = app
        .screen()
        .layout(&button_selector)
        .unwrap()
        .unwrap()
        .bounds;
    let image_id = app
        .screen()
        .layout_nodes()
        .iter()
        .find(|node| {
            node.kind == ViewKind::Image
                && node.bounds.left() >= button_bounds.left() - px(1.0)
                && node.bounds.top() >= button_bounds.top() - px(1.0)
                && node.bounds.right() <= button_bounds.right() + px(1.0)
                && node.bounds.bottom() <= button_bounds.bottom() + px(1.0)
        })
        .unwrap_or_else(|| panic!("missing image node inside {button_selector}"))
        .id;
    app.engine().control().dispatch_event(
        image_id,
        EventKind::Load,
        EventPayload::Image(Size::new(DevicePixels(width), DevicePixels(height))),
    );
    app.run_for(Duration::from_millis(50)).unwrap();
}

fn wait_for_viewer_meta(app: &mut nsh_testing::Headless, needle: &str) {
    app.wait_until(
        &format!("viewer shows {needle}"),
        Duration::from_secs(2),
        |screen| screen.texts().into_iter().any(|text| text.contains(needle)),
    )
    .unwrap();
}

fn wait_for_viewer_closed(app: &mut nsh_testing::Headless, needle: &str) {
    app.wait_until(
        &format!("viewer no longer shows {needle}"),
        Duration::from_secs(2),
        |screen| !screen.texts().into_iter().any(|text| text.contains(needle)),
    )
    .unwrap();
}

#[test]
fn agent_and_baka_attachments_preserve_stage_preview_and_handoff_to_gallery_with_zoom_reset_and_focus()
 {
    let mut app = gallery_app();

    // Load all mounted thumbnails & markdown images in the Agent + Baka view.
    dispatch_attachment_load(&mut app, "Open attachment user-shot.png", 320, 200);
    dispatch_image_load(&mut app, "First shot", 360, 220);
    dispatch_image_load(&mut app, "Linked badge", 100, 100);
    dispatch_image_load(&mut app, "Second shot", 360, 220);
    dispatch_image_load(&mut app, "Baka chart", 300, 180);
    dispatch_attachment_load(&mut app, "Open attachment artifact-shot.png", 280, 180);

    app.wait_for("role:button[View full image: First shot]")
        .unwrap();

    // 1. Clicking user image attachment must open Stage inline preview (#8987), NOT bypass Stage.
    app.press("role:button[Open attachment user-shot.png]")
        .unwrap();
    app.wait_for("id:image-preview-footer").unwrap();
    assert!(
        !app.shows("1 / 5"),
        "attachment click must open Stage inline preview instead of bypassing directly to full-screen viewer"
    );

    // Load the Stage inline image canvas so its Open full screen button activates.
    dispatch_image_load(&mut app, "user-shot.png", 320, 200);
    app.wait_for("text:320 × 200").unwrap();

    // 2. Clicking Stage's Open image full screen button hands off to the body-image gallery.
    app.press("role:button[Open image full screen]").unwrap();
    wait_for_viewer_meta(&mut app, "1 / 5");
    assert!(app.shows("user-shot.png"));

    // 3. Step right across repeated Markdown image sources without stalling.
    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "2 / 5 · 360 × 220 · 100%");
    assert!(app.shows("First shot"));

    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "3 / 5 · 360 × 220 · 100%");
    assert!(app.shows("Second shot"));

    // 4. Zoom in on the repeated image, then step right to Baka chart and verify zoom resets.
    let zoom_before_step = app
        .screen()
        .texts()
        .into_iter()
        .find(|t| t.contains("3 / 5"))
        .unwrap()
        .to_owned();
    app.press_key("plus").unwrap();
    app.wait_until("zoom increased", Duration::from_secs(2), |screen| {
        screen
            .texts()
            .into_iter()
            .any(|t| t.contains("3 / 5") && t != zoom_before_step)
    })
    .unwrap();

    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "4 / 5 · 300 × 180 · 100%");
    assert!(app.shows("Baka chart"));

    // 5. Step right to Baka artifact attachment (5 / 5); further Right stays cleanly at boundary.
    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "5 / 5");
    assert!(app.shows("artifact-shot.png"));
    app.press_key("right").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert!(
        app.screen()
            .texts()
            .into_iter()
            .any(|t| t.contains("5 / 5")),
        "stepping past the last image must stay on 5 / 5"
    );

    // 6. Escape closes full-screen viewer and restores keyboard focus to Stage's expand button.
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "5 / 5");
    app.press_key("space").unwrap();
    wait_for_viewer_meta(&mut app, "1 / 5");
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "1 / 5");

    // 7. Clicking a Baka artifact attachment also preserves Stage inline preview and hands off at 5 / 5.
    app.press("role:button[Open attachment artifact-shot.png]")
        .unwrap();
    dispatch_image_load(&mut app, "artifact-shot.png", 280, 180);
    app.wait_for("text:280 × 180").unwrap();
    app.press("role:button[Open image full screen]").unwrap();
    wait_for_viewer_meta(&mut app, "5 / 5");
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "5 / 5");

    // 8. Clicking a repeated Markdown image opens gallery directly at its exact occurrence (3 / 5) and restores focus on close.
    app.press("role:button[View full image: Second shot]")
        .unwrap();
    wait_for_viewer_meta(&mut app, "3 / 5 · 360 × 220 · 100%");
    app.press_key("left").unwrap();
    wait_for_viewer_meta(&mut app, "2 / 5 · 360 × 220 · 100%");
    app.press_key("left").unwrap();
    wait_for_viewer_meta(&mut app, "1 / 5");
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "1 / 5");
    app.press_key("space").unwrap();
    wait_for_viewer_meta(&mut app, "3 / 5 · 360 × 220 · 100%");
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "3 / 5");
}

#[test]
fn room_body_images_and_attachments_open_full_screen_gallery_and_restore_focus() {
    let mut app = gallery_app();
    app.send_host_event("set-mode", serde_json::json!("room"))
        .unwrap();

    dispatch_image_load(&mut app, "Room diagram", 320, 200);
    dispatch_attachment_load(&mut app, "Open attachment room-photo.jpg", 320, 200);

    // Clicking a Room image attachment opens the full-screen Room gallery directly at 2 / 2.
    app.press("role:button[Open attachment room-photo.jpg]")
        .unwrap();
    wait_for_viewer_meta(&mut app, "2 / 2");
    assert!(app.shows("room-photo.jpg"));

    // Step left to the Room Markdown image (1 / 2).
    app.press_key("left").unwrap();
    wait_for_viewer_meta(&mut app, "1 / 2");
    assert!(app.shows("Room diagram"));

    // Closing restores keyboard focus back to the Room attachment button.
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "1 / 2");
    app.press_key("space").unwrap();
    wait_for_viewer_meta(&mut app, "2 / 2");
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "2 / 2");
}
