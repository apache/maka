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
    app.wait_for("id:image-preview-footer >> text:5/5").unwrap();
    app.press_key("space").unwrap();
    wait_for_viewer_meta(&mut app, "5 / 5");
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "5 / 5");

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
fn stage_pages_by_occurrence_and_keeps_keyboard_focus_across_viewer_and_boundaries() {
    let mut app = gallery_app();
    dispatch_attachment_load(&mut app, "Open attachment user-shot.png", 320, 200);
    dispatch_image_load(&mut app, "First shot", 360, 220);
    dispatch_image_load(&mut app, "Second shot", 360, 220);
    app.press("role:button[Open attachment user-shot.png]")
        .unwrap();
    app.wait_for("id:image-preview-footer >> text:1/5").unwrap();
    app.press("role:button[Next image]").unwrap();
    app.wait_for("id:image-preview-footer >> text:2/5").unwrap();
    app.press("role:button[Previous image]").unwrap();
    app.wait_for("id:image-preview-footer >> text:1/5").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("id:image-preview-footer >> text:2/5").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("id:image-preview-footer >> text:3/5").unwrap();
    app.press("role:button[Open image full screen]").unwrap();
    wait_for_viewer_meta(&mut app, "3 / 5 · 360 × 220 · 100%");
    assert!(app.shows("Second shot"));
    app.press_key("left").unwrap();
    wait_for_viewer_meta(&mut app, "2 / 5 · 360 × 220 · 100%");
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "2 / 5");
    app.wait_for("id:image-preview-footer >> text:2/5").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("id:image-preview-footer >> text:3/5").unwrap();
    app.press_key("right").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("id:image-preview-footer >> text:5/5").unwrap();
    app.press_key("space").unwrap();
    wait_for_viewer_meta(&mut app, "5 / 5");
}

#[test]
fn fullscreen_keeps_the_gallery_when_the_stage_dialog_unmounts() {
    let mut app = gallery_app();
    app.send_host_event("set-docked", serde_json::json!(false))
        .unwrap();
    dispatch_attachment_load(&mut app, "Open attachment user-shot.png", 320, 200);
    app.press("role:button[Open attachment user-shot.png]")
        .unwrap();
    app.wait_for("id:image-preview-footer >> text:1/5").unwrap();
    app.press("role:button[Open image full screen]").unwrap();
    wait_for_viewer_meta(&mut app, "1 / 5");
    assert!(
        app.screen()
            .layout("id:image-preview-footer")
            .unwrap()
            .is_none()
    );
    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "2 / 5");
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "2 / 5");
    app.wait_for("id:image-preview-footer >> text:2/5").unwrap();
}

#[test]
fn stage_tracks_new_images_and_clamps_deleted_occurrences() {
    let mut app = gallery_app();
    app.send_host_event("set-agent-image-count", serde_json::json!(1))
        .unwrap();
    dispatch_attachment_load(&mut app, "Open attachment user-shot.png", 320, 200);
    app.press("role:button[Open attachment user-shot.png]")
        .unwrap();
    app.wait_for("id:image-preview-footer").unwrap();
    assert!(!app.shows("1/1"));
    app.send_host_event("set-agent-image-count", serde_json::json!(2))
        .unwrap();
    app.wait_for("id:image-preview-footer >> text:1/2").unwrap();
    app.press("role:button[Next image]").unwrap();
    app.wait_for("id:image-preview-footer >> text:2/2").unwrap();
    app.send_host_event("set-agent-image-count", serde_json::json!(3))
        .unwrap();
    app.wait_for("id:image-preview-footer >> text:2/3").unwrap();
    app.press("role:button[Next image]").unwrap();
    app.wait_for("id:image-preview-footer >> text:3/3").unwrap();
    app.send_host_event("set-agent-image-count", serde_json::json!(2))
        .unwrap();
    app.wait_for("id:image-preview-footer >> text:2/2").unwrap();
    app.press("role:button[Open image full screen]").unwrap();
    wait_for_viewer_meta(&mut app, "2 / 2");
    assert!(app.shows("First shot"));
}

#[test]
fn stage_can_skip_a_broken_image_and_recover_on_same_tab_reuse() {
    let mut app = gallery_app();
    dispatch_attachment_load(&mut app, "Open attachment user-shot.png", 320, 200);
    app.press("role:button[Open attachment user-shot.png]")
        .unwrap();
    for skip in [true, false] {
        app.press("role:button[Next image]").unwrap();
        app.wait_for("id:image-preview-footer >> text:2/5").unwrap();
        let selector = "id:stage-image-content >> role:image[First shot]";
        app.wait_for(selector).unwrap();
        let id = app.screen().id(selector).unwrap();
        app.engine().control().dispatch_event(
            id,
            EventKind::Error,
            EventPayload::Error {
                message: "Broken image".into(),
            },
        );
        app.wait_for("text:Broken image").unwrap();
        if skip {
            app.press("role:button[Next image]").unwrap();
            app.wait_for("id:image-preview-footer >> text:3/5").unwrap();
        }
        app.press("role:button[Open attachment user-shot.png]")
            .unwrap();
        app.wait_for("id:image-preview-footer >> text:1/5").unwrap();
        app.wait_for("id:stage-image-content >> role:image[user-shot.png]")
            .unwrap();
        assert!(!app.shows("Broken image"));
    }
}

#[test]
fn gallery_stays_idle_when_closed_works_with_hidden_conversation_clears_tab_reuse_and_blocks_stage_shortcuts()
 {
    let mut app = gallery_app();

    dispatch_attachment_load(&mut app, "Open attachment user-shot.png", 320, 200);
    dispatch_image_load(&mut app, "First shot", 360, 220);

    // Mutating conversation dependencies while closed must not invoke collectEntries.
    app.send_host_event("bump-idle-tick", serde_json::json!(null))
        .unwrap();
    app.send_host_event("bump-idle-tick", serde_json::json!(null))
        .unwrap();
    app.send_host_event("sync-collect-count", serde_json::json!(null))
        .unwrap();
    app.wait_for("text:collects:0").unwrap();

    // Open Stage inline preview, then hide Conversation (simulating Stage fullscreen / narrow dialog).
    app.press("role:button[Open attachment user-shot.png]")
        .unwrap();
    dispatch_image_load(&mut app, "user-shot.png", 320, 200);
    app.wait_for("text:320 × 200").unwrap();

    app.send_host_event("set-conversation-visible", serde_json::json!(false))
        .unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();

    // Stage's Open image full screen still opens the full 5-image gallery via resources.imageViewer().
    app.press("role:button[Open image full screen]").unwrap();
    wait_for_viewer_meta(&mut app, "1 / 5");
    assert!(app.shows("user-shot.png"));

    app.send_host_event("sync-collect-count", serde_json::json!(null))
        .unwrap();
    app.wait_until(
        "collectEntries ran after opening",
        Duration::from_secs(2),
        |screen| {
            screen
                .texts()
                .into_iter()
                .any(|t| t.starts_with("collects:") && t != "collects:0")
        },
    )
    .unwrap();

    // Stage Ctrl+` shortcut must be blocked while ImageViewer is open.
    app.press_key("ctrl+`").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert!(app.shows("term-toggles:0"));

    // Stepping works in Stage-hosted gallery; closing restores focus and re-enables Stage shortcuts.
    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "2 / 5");
    assert!(app.shows("First shot"));

    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "2 / 5");

    // The visible Stage preview still owns the gallery after Esc. Hide it before checking idle.
    app.send_host_event("hide-stage", serde_json::json!(true))
        .unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    app.send_host_event("sync-collect-count", serde_json::json!(null))
        .unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    let closed_collects = app
        .screen()
        .texts()
        .into_iter()
        .find(|t| t.starts_with("collects:"))
        .unwrap()
        .to_owned();
    app.send_host_event("bump-idle-tick", serde_json::json!(null))
        .unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    app.send_host_event("sync-collect-count", serde_json::json!(null))
        .unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert!(app.shows(&closed_collects));

    app.send_host_event("hide-stage", serde_json::json!(false))
        .unwrap();
    app.wait_for("id:image-preview-footer >> text:2/5").unwrap();
    // Ctrl+` resumes firing once the modal viewer is dismissed.
    app.press_key("ctrl+`").unwrap();
    app.wait_for("text:term-toggles:1").unwrap();

    // Reusing the same image URI tab from a non-gallery source clears stale gallery handoff.
    app.send_host_event("open-non-gallery-same-uri", serde_json::json!(null))
        .unwrap();
    dispatch_image_load(&mut app, "user-shot.png", 320, 200);
    app.wait_for("text:320 × 200").unwrap();
    assert!(
        app.screen()
            .layout("role:button[Next image]")
            .unwrap()
            .is_none()
    );
    app.press("role:button[Open image full screen]").unwrap();
    app.wait_for("role:button[Close full screen image]")
        .unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert!(
        !app.screen()
            .texts()
            .into_iter()
            .any(|t| t.contains("1 / 5")),
        "reused non-gallery tab must open single-image viewer without stale gallery session"
    );
    app.press_key("escape").unwrap();
}

#[test]
fn collapsed_details_preceding_repeated_images_keeps_deterministic_document_order() {
    let mut app = gallery_app();
    app.send_host_event("set-mode", serde_json::json!("details"))
        .unwrap();

    dispatch_image_load(&mut app, "Visible same", 360, 220);
    dispatch_image_load(&mut app, "Third same", 360, 220);

    // Even with <details> collapsed, clicking Third same opens document index 3 / 3 (not mount order 2 / 3).
    app.press("role:button[View full image: Third same]")
        .unwrap();
    wait_for_viewer_meta(&mut app, "3 / 3 · 360 × 220 · 100%");
    assert!(app.shows("Third same"));

    // Stepping left hits Visible same at 2 / 3 with its exact index-1 preloaded dimensions.
    app.press_key("left").unwrap();
    wait_for_viewer_meta(&mut app, "2 / 3 · 360 × 220 · 100%");
    assert!(app.shows("Visible same"));

    // Stepping left again reaches Hidden same inside the collapsed <details> at 1 / 3.
    app.press_key("left").unwrap();
    wait_for_viewer_meta(&mut app, "1 / 3");
    assert!(app.shows("Hidden same"));

    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "1 / 3");
}

#[test]
fn room_body_images_and_attachments_open_full_screen_gallery_restore_focus_and_handle_live_deletions()
 {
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

    // Zoom in on 2 / 2, then delete the 2nd message: viewer must clamp to 1 / 1 and reset zoom.
    app.press_key("plus").unwrap();
    app.wait_until("room viewer zoomed in", Duration::from_secs(2), |screen| {
        screen
            .texts()
            .into_iter()
            .any(|t| t.contains("2 / 2") && !t.contains("100%"))
    })
    .unwrap();

    app.send_host_event("remove-last-room-message", serde_json::json!(null))
        .unwrap();
    wait_for_viewer_meta(&mut app, "320 × 200 · 100%");
    assert!(app.shows("Room diagram"));

    // Deleting the last remaining image auto-closes the viewer.
    app.send_host_event("clear-room-messages", serde_json::json!(null))
        .unwrap();
    app.wait_until(
        "viewer auto-closed on empty list",
        Duration::from_secs(2),
        |screen| {
            !screen
                .texts()
                .into_iter()
                .any(|t| t.contains("Room diagram"))
        },
    )
    .unwrap();
}

#[test]
fn image_viewer_remounts_and_resets_when_same_id_resource_uri_or_version_changes() {
    let mut app = gallery_app();
    app.send_host_event("set-mode", serde_json::json!("resource"))
        .unwrap();

    dispatch_image_load(&mut app, "disk-img.png", 320, 200);
    wait_for_viewer_meta(&mut app, "320 × 200 · 100%");

    app.press_key("plus").unwrap();
    app.wait_until(
        "resource viewer zoomed in",
        Duration::from_secs(2),
        |screen| {
            screen
                .texts()
                .into_iter()
                .any(|t| t.contains("320 × 200") && !t.contains("100%"))
        },
    )
    .unwrap();

    app.send_host_event("bump-resource-version", serde_json::json!(null))
        .unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    dispatch_image_load(&mut app, "disk-img.png", 280, 180);
    wait_for_viewer_meta(&mut app, "280 × 180 · 100%");
}

#[test]
fn repeated_and_distinct_images_inside_tables_keep_document_order_after_body_images() {
    let mut app = gallery_app();
    app.send_host_event("set-mode", serde_json::json!("table"))
        .unwrap();

    dispatch_image_load(&mut app, "Body lead", 48, 24);
    dispatch_image_load(&mut app, "Table repeated", 48, 24);
    dispatch_image_load(&mut app, "Table distinct", 44, 22);
    dispatch_image_load(&mut app, "Table third", 48, 24);
    dispatch_image_load(&mut app, "Table fourth", 40, 20);
    dispatch_image_load(&mut app, "Body tail", 48, 24);

    // Clicking a repeated image inside a table after a body image opens 2 / 6 (not 1 / 6).
    app.press("role:button[View full image: Table repeated]")
        .unwrap();
    wait_for_viewer_meta(&mut app, "2 / 6 · 48 × 24 · 100%");
    assert!(app.shows("Table repeated"));

    app.press_key("left").unwrap();
    wait_for_viewer_meta(&mut app, "1 / 6 · 48 × 24 · 100%");
    assert!(app.shows("Body lead"));

    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "1 / 6");

    // Clicking a distinct-URI image inside the table joins the full gallery at 3 / 6
    // rather than failing ID lookup and falling back to single-image preview.
    app.press("role:button[View full image: Table distinct]")
        .unwrap();
    wait_for_viewer_meta(&mut app, "3 / 6 · 44 × 22 · 100%");
    assert!(app.shows("Table distinct"));

    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "4 / 6 · 48 × 24 · 100%");
    assert!(app.shows("Table third"));

    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "5 / 6 · 40 × 20 · 100%");
    assert!(app.shows("Table fourth"));

    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "6 / 6 · 48 × 24 · 100%");
    assert!(app.shows("Body tail"));

    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "6 / 6");
}

#[test]
fn streaming_list_and_streaming_table_images_keep_document_order_after_body_images() {
    let mut app = gallery_app();
    app.send_host_event("set-mode", serde_json::json!("streaming"))
        .unwrap();

    dispatch_image_load(&mut app, "Stream lead", 48, 24);
    dispatch_image_load(&mut app, "List first", 48, 24);
    dispatch_image_load(&mut app, "List second", 44, 22);
    dispatch_image_load(&mut app, "Grid first", 48, 24);
    dispatch_image_load(&mut app, "Grid second", 40, 20);

    // Clicking the second streaming list image opens 3 / 5 (not 1 / 5 or single-image fallback).
    app.press("role:button[View full image: List second]")
        .unwrap();
    wait_for_viewer_meta(&mut app, "3 / 5 · 44 × 22 · 100%");
    assert!(app.shows("List second"));

    app.press_key("left").unwrap();
    wait_for_viewer_meta(&mut app, "2 / 5 · 48 × 24 · 100%");
    assert!(app.shows("List first"));

    app.press_key("left").unwrap();
    wait_for_viewer_meta(&mut app, "1 / 5 · 48 × 24 · 100%");
    assert!(app.shows("Stream lead"));

    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "1 / 5");

    // Clicking the second streaming grid table image opens 5 / 5 and steps left to 4 / 5.
    app.press("role:button[View full image: Grid second]")
        .unwrap();
    wait_for_viewer_meta(&mut app, "5 / 5 · 40 × 20 · 100%");
    assert!(app.shows("Grid second"));

    app.press_key("left").unwrap();
    wait_for_viewer_meta(&mut app, "4 / 5 · 48 × 24 · 100%");
    assert!(app.shows("Grid first"));

    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "4 / 5");
}
