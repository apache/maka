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
fn agent_and_baka_attachments_open_fullscreen_gallery_directly_with_zoom_reset_and_focus() {
    let mut app = gallery_app();

    dispatch_attachment_load(&mut app, "Open attachment user-shot.png", 320, 200);
    dispatch_image_load(&mut app, "First shot", 360, 220);
    dispatch_image_load(&mut app, "Linked badge", 100, 100);
    dispatch_image_load(&mut app, "Second shot", 360, 220);
    dispatch_image_load(&mut app, "Baka chart", 300, 180);
    dispatch_attachment_load(&mut app, "Open attachment artifact-shot.png", 280, 180);

    app.wait_for("role:button[View full image: First shot]")
        .unwrap();

    // 1. Clicking user image attachment opens full-screen ImageViewer gallery directly without Stage inline preview.
    app.press("role:button[Open attachment user-shot.png]")
        .unwrap();
    wait_for_viewer_meta(&mut app, "1 / 5");
    assert!(app.shows("user-shot.png"));
    assert!(
        app.screen()
            .layout("id:image-preview-footer")
            .unwrap()
            .is_none()
    );

    // 2. Step right across repeated Markdown image sources without stalling.
    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "2 / 5 · 360 × 220 · 100%");
    assert!(app.shows("First shot"));

    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "3 / 5 · 360 × 220 · 100%");
    assert!(app.shows("Second shot"));

    // 3. Zoom in on the repeated image, then step right to Baka chart and verify zoom resets.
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

    // 4. Step right to Baka artifact attachment (5 / 5); further Right stays cleanly at boundary.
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

    // 5. Escape closes full-screen viewer and restores keyboard focus to the attachment button.
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "5 / 5");
    app.press_key("space").unwrap();
    wait_for_viewer_meta(&mut app, "1 / 5");
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "1 / 5");

    // 6. Clicking a Baka artifact attachment opens full-screen gallery directly at 5 / 5.
    app.press("role:button[Open attachment artifact-shot.png]")
        .unwrap();
    wait_for_viewer_meta(&mut app, "5 / 5");
    app.press_key("left").unwrap();
    wait_for_viewer_meta(&mut app, "4 / 5 · 300 × 180 · 100%");
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "4 / 5");

    // 7. Clicking a repeated Markdown image opens gallery directly at its exact occurrence (3 / 5) and restores focus on close.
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
fn fullscreen_gallery_tracks_new_images_clamps_deletions_and_skips_broken_image() {
    let mut app = gallery_app();
    app.send_host_event("set-agent-image-count", serde_json::json!(1))
        .unwrap();
    dispatch_attachment_load(&mut app, "Open attachment user-shot.png", 320, 200);
    app.press("role:button[Open attachment user-shot.png]")
        .unwrap();
    app.wait_for("role:button[Close full screen image]")
        .unwrap();
    assert!(!app.shows("1 / 1"));

    app.send_host_event("set-agent-image-count", serde_json::json!(2))
        .unwrap();
    wait_for_viewer_meta(&mut app, "1 / 2");
    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "2 / 2");

    app.send_host_event("set-agent-image-count", serde_json::json!(3))
        .unwrap();
    wait_for_viewer_meta(&mut app, "2 / 3");
    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "3 / 3");

    app.send_host_event("set-agent-image-count", serde_json::json!(2))
        .unwrap();
    wait_for_viewer_meta(&mut app, "2 / 2");
    assert!(app.shows("First shot"));

    // Simulate a broken image error in full-screen viewer, then step back cleanly.
    let selector = "role:dialog >> role:image[First shot]";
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
    app.wait_for("role:button[Retry image]").unwrap();
    app.press_key("left").unwrap();
    wait_for_viewer_meta(&mut app, "1 / 2");
    assert!(!app.shows("Broken image"));
    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "1 / 2");
}

#[test]
fn gallery_stays_idle_when_closed_works_with_hidden_conversation_and_blocks_stage_shortcuts() {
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

    // Open full-screen gallery directly from attachment, then hide Conversation.
    app.press("role:button[Open attachment user-shot.png]")
        .unwrap();
    wait_for_viewer_meta(&mut app, "1 / 5");
    assert!(app.shows("user-shot.png"));

    app.send_host_event("set-conversation-visible", serde_json::json!(false))
        .unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();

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

    // Stepping works while conversation is hidden; closing releases gallery and re-enables shortcuts.
    app.press_key("right").unwrap();
    wait_for_viewer_meta(&mut app, "2 / 5");
    assert!(app.shows("First shot"));

    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "2 / 5");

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

    // Ctrl+` resumes firing once the modal viewer is dismissed.
    app.press_key("ctrl+`").unwrap();
    app.wait_for("text:term-toggles:1").unwrap();

    // Opening the same image URI from a non-gallery source opens single-image viewer without stale gallery session.
    app.send_host_event("open-non-gallery-same-uri", serde_json::json!(null))
        .unwrap();
    app.wait_for("role:button[Close full screen image]")
        .unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert!(
        !app.screen()
            .texts()
            .into_iter()
            .any(|t| t.contains("1 / 5")),
        "non-gallery open must open single-image viewer without stale gallery session"
    );
    app.press_key("escape").unwrap();
}

#[test]
fn local_file_image_link_opens_fullscreen_image_viewer_directly() {
    let mut app = gallery_app();

    app.send_host_event(
        "open-link",
        serde_json::json!("file:///work/maka/local-shot.png"),
    )
    .unwrap();
    app.wait_for("role:button[Close full screen image]")
        .unwrap();
    app.wait_for("text:local-shot.png").unwrap();
    dispatch_image_load(&mut app, "local-shot.png", 640, 480);
    wait_for_viewer_meta(&mut app, "640 × 480");
    assert!(
        app.screen()
            .layout("id:compact-stage-header")
            .unwrap()
            .is_none(),
        "opening a local image link must not open the Stage sidebar"
    );

    app.press_key("escape").unwrap();
    wait_for_viewer_closed(&mut app, "640 × 480");
}

#[test]
fn disguised_png_file_link_falls_back_to_stage_current_file() {
    let mut app = gallery_app();

    app.send_host_event(
        "open-link",
        serde_json::json!("file:///work/maka/disguised.png"),
    )
    .unwrap();
    app.wait_for("text:not actually a png").unwrap();
    assert!(
        app.screen()
            .layout("role:button[Close full screen image]")
            .unwrap()
            .is_none(),
        "disguised non-image file must dismiss ImageViewer and fall back to Stage CurrentFile"
    );
}

#[test]
fn remote_https_image_link_opens_fullscreen_viewer_with_open_in_browser_action() {
    let mut app = gallery_app();

    // Fail the first asset:/remote-image/ resolution so we exercise the real Retry button path.
    app.send_host_event("fail-next-remote-resolves", serde_json::json!(1))
        .unwrap();
    app.send_host_event(
        "open-link",
        serde_json::json!("https://cdn.example.com/remote-chart.png"),
    )
    .unwrap();
    app.wait_for("role:button[Close full screen image]")
        .unwrap();
    app.wait_for("text:remote-chart.png").unwrap();
    app.wait_for("text:transient proxy timeout").unwrap();
    app.wait_for("text:remote-resolves:1").unwrap();
    app.wait_for("text:last-resolve-uri:asset:/remote-image/remote-chart")
        .unwrap();
    app.wait_for("role:button[Retry image]").unwrap();
    app.wait_for("role:button[Open in browser]").unwrap();

    // Clicking Retry remounts the image entry with #retry=1 and re-invokes resolveImageUri.
    app.press("role:button[Retry image]").unwrap();
    app.wait_for("text:remote-resolves:2").unwrap();
    app.wait_for("text:last-resolve-uri:asset:/remote-image/remote-chart#retry=1")
        .unwrap();
    app.wait_for_gone("text:transient proxy timeout", Duration::from_secs(2))
        .unwrap();
    dispatch_image_load(&mut app, "remote-chart.png", 800, 600);
    wait_for_viewer_meta(&mut app, "cdn.example.com · 800 × 600");

    app.press("role:button[Open in browser]").unwrap();
    app.wait_for("text:opened-browser:https://cdn.example.com/remote-chart.png")
        .unwrap();

    app.press_key("escape").unwrap();
    app.wait_for_gone(
        "role:button[Close full screen image]",
        Duration::from_secs(2),
    )
    .unwrap();

    // Reopening the same failed remote image in a new viewer instance must advance
    // the retry token monotonically (#retry=2, never reusing #retry=1).
    app.send_host_event("fail-next-remote-resolves", serde_json::json!(1))
        .unwrap();
    app.send_host_event(
        "open-link",
        serde_json::json!("https://cdn.example.com/remote-chart.png"),
    )
    .unwrap();
    app.wait_for("text:transient proxy timeout").unwrap();
    app.wait_for("text:last-resolve-uri:asset:/remote-image/remote-chart")
        .unwrap();
    app.press("role:button[Retry image]").unwrap();
    app.wait_for("text:last-resolve-uri:asset:/remote-image/remote-chart#retry=2")
        .unwrap();
    dispatch_image_load(&mut app, "remote-chart.png", 800, 600);
    wait_for_viewer_meta(&mut app, "cdn.example.com · 800 × 600");
    app.press_key("escape").unwrap();
    app.wait_for_gone(
        "role:button[Close full screen image]",
        Duration::from_secs(2),
    )
    .unwrap();

    // Retrying image A inside a multi-image gallery must not leak A's #retry=<n> token to image B.
    app.send_host_event("fail-next-remote-resolves", serde_json::json!(1))
        .unwrap();
    app.send_host_event("open-remote-gallery", serde_json::json!(null))
        .unwrap();
    app.wait_for("text:transient proxy timeout").unwrap();
    app.press("role:button[Retry image]").unwrap();
    app.wait_for("text:last-resolve-uri:asset:/remote-image/remote-chart#retry=3")
        .unwrap();
    dispatch_image_load(&mut app, "remote-chart.png", 800, 600);
    wait_for_viewer_meta(&mut app, "1 / 2 · cdn.example.com · 800 × 600");

    app.press_key("right").unwrap();
    app.wait_for("text:last-resolve-uri:asset:/remote-image/remote-chart-b")
        .unwrap();
    dispatch_image_load(&mut app, "remote-chart-b.png", 640, 480);
    wait_for_viewer_meta(&mut app, "2 / 2 · cdn.example.com · 640 × 480");
    app.press_key("escape").unwrap();
    app.wait_for_gone(
        "role:button[Close full screen image]",
        Duration::from_secs(2),
    )
    .unwrap();
}

#[test]
fn direct_image_open_cancels_pending_slow_link_preview() {
    let mut app = gallery_app();

    // Start a slow openLink A, then immediately supersede it with direct openImage B.
    app.send_host_event(
        "open-link",
        serde_json::json!("file:///work/maka/slow-link.png"),
    )
    .unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    app.send_host_event("open-non-gallery-same-uri", serde_json::json!(null))
        .unwrap();
    app.wait_for("role:button[Close full screen image]")
        .unwrap();
    app.wait_for("text:user-shot.png").unwrap();

    // Close B, then let stale slow link A resolve: it must not reopen the viewer or Stage.
    app.press_key("escape").unwrap();
    app.wait_for_gone(
        "role:button[Close full screen image]",
        Duration::from_secs(2),
    )
    .unwrap();
    app.send_host_event("resolve-slow-link", serde_json::json!(null))
        .unwrap();
    app.run_for(Duration::from_millis(80)).unwrap();
    assert!(
        app.screen()
            .layout("role:button[Close full screen image]")
            .unwrap()
            .is_none(),
        "superseded slow link must not reopen ImageViewer after direct image closed"
    );

    // Superseding a slow link that later rejects must not report a stale error.
    app.send_host_event(
        "open-link",
        serde_json::json!("file:///work/maka/slow-link.png"),
    )
    .unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    app.send_host_event("open-non-gallery-same-uri", serde_json::json!(null))
        .unwrap();
    app.wait_for("role:button[Close full screen image]")
        .unwrap();
    app.send_host_event("reject-slow-link", serde_json::json!(null))
        .unwrap();
    app.run_for(Duration::from_millis(60)).unwrap();
    assert!(app.shows("reported-errors:0"));
    app.press_key("escape").unwrap();
    app.wait_for_gone(
        "role:button[Close full screen image]",
        Duration::from_secs(2),
    )
    .unwrap();
}

#[test]
fn dismissing_local_image_viewer_cancels_stream_and_suppresses_late_fallback_during_exit_animation()
{
    let mut app = gallery_app();

    app.send_host_event(
        "open-link",
        serde_json::json!("file:///work/maka/slow-disguised.png"),
    )
    .unwrap();
    app.wait_for("role:button[Close full screen image]")
        .unwrap();
    app.wait_for("text:slow-disguised.png").unwrap();

    // Press Escape to start the 150ms exit animation: stream must close immediately via onDismiss.
    app.press_key("escape").unwrap();
    app.wait_for("text:stream-closes:1").unwrap();

    // Settle the in-flight non-image read while the exit animation is still running.
    app.send_host_event("settle-slow-disguised", serde_json::json!(null))
        .unwrap();
    app.wait_for_gone(
        "role:button[Close full screen image]",
        Duration::from_secs(2),
    )
    .unwrap();
    app.run_for(Duration::from_millis(120)).unwrap();
    assert!(
        !app.shows("late slow disguised body"),
        "late non-image result arriving during exit animation must not open Stage"
    );
    assert!(
        app.screen()
            .layout("id:compact-stage-header")
            .unwrap()
            .is_none(),
        "Stage header must remain closed after dismissed viewer"
    );
}

#[test]
fn directory_with_image_extension_falls_back_to_directory_preview_while_missing_file_stays_in_error()
 {
    let mut app = gallery_app();

    // A directory named demo.png falls back to Stage DirectoryPreview instead of staying on an error.
    app.send_host_event("open-link", serde_json::json!("file:///work/maka/demo.png"))
        .unwrap();
    app.wait_for("text:nested.txt").unwrap();
    assert!(
        app.screen()
            .layout("role:button[Close full screen image]")
            .unwrap()
            .is_none(),
        "directory fallback must dismiss ImageViewer"
    );

    // A missing .png file stays in the ImageViewer error state instead of falling back to Stage.
    app.send_host_event(
        "open-link",
        serde_json::json!("file:///work/maka/missing.png"),
    )
    .unwrap();
    app.wait_for("role:button[Close full screen image]")
        .unwrap();
    app.wait_for("text:This file no longer exists.").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone(
        "role:button[Close full screen image]",
        Duration::from_secs(2),
    )
    .unwrap();
}

#[test]
fn floating_baka_viewer_tracks_focusable_guards_generations_and_uses_single_pass_fallback() {
    let mut app = gallery_app();
    app.send_host_event("set-mode", serde_json::json!("floating"))
        .unwrap();
    app.wait_for("role:button[Open attachment user-shot.png]")
        .unwrap();
    assert!(app.shows("floating-focusable:false"));

    // 1. Opening an attachment in floating Baka marks the floating window focusable,
    //    and Escape closes the viewer and releases focusable state.
    dispatch_attachment_load(&mut app, "Open attachment user-shot.png", 320, 200);
    app.press("role:button[Open attachment user-shot.png]")
        .unwrap();
    app.wait_for("role:button[Close full screen image]")
        .unwrap();
    app.wait_for("text:floating-focusable:true").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone(
        "role:button[Close full screen image]",
        Duration::from_secs(2),
    )
    .unwrap();
    app.wait_for("text:floating-focusable:false").unwrap();

    // 2. Clicking a disguised .png link in floating Baka resolves once, reads imageOnly once,
    //    and delegates directly via workspace.openResolvedFile (never calling workspace.openLink).
    app.press("text:Disguised File").unwrap();
    app.wait_for("text:ws-open-resolved:1").unwrap();
    app.run_for(Duration::from_millis(60)).unwrap();
    assert!(app.shows("ws-open-link:0"));
    assert!(app.shows("host-open-link:1"));
    assert!(app.shows("image-only-reads:1"));
    assert!(app.shows("floating-focusable:false"));

    // 3. Superseding a pending slow link with previewImage drops the stale link when it resolves.
    app.press("text:Slow File").unwrap();
    app.run_for(Duration::from_millis(30)).unwrap();
    app.press("role:button[Open attachment user-shot.png]")
        .unwrap();
    app.wait_for("role:button[Close full screen image]")
        .unwrap();
    app.wait_for("text:floating-focusable:true").unwrap();
    app.send_host_event("resolve-slow-link", serde_json::json!(null))
        .unwrap();
    app.run_for(Duration::from_millis(60)).unwrap();
    assert!(
        !app.shows("local-shot.png"),
        "stale slow link must not replace the active floating ImageViewer"
    );
    app.press_key("escape").unwrap();
    app.wait_for_gone(
        "role:button[Close full screen image]",
        Duration::from_secs(2),
    )
    .unwrap();
    app.wait_for("text:floating-focusable:false").unwrap();

    // 4. Unmounting floating Baka while a slow link is pending suppresses the catch fallback.
    app.press("text:Slow File").unwrap();
    app.run_for(Duration::from_millis(30)).unwrap();
    app.send_host_event("set-mode", serde_json::json!("agent"))
        .unwrap();
    app.run_for(Duration::from_millis(30)).unwrap();
    app.send_host_event("reject-slow-link", serde_json::json!(null))
        .unwrap();
    app.run_for(Duration::from_millis(60)).unwrap();
    assert!(app.shows("ws-open-link:0"));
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

    // Native desktop asset:/ui-image/ path (no resolveImageUri): error -> Retry remounts a fresh <Image>
    // with a #retry=1 URI to bypass NSH's 30s failure cache and recover cleanly on load.
    app.send_host_event("set-resource-desktop-asset", serde_json::json!(null))
        .unwrap();
    let selector = "role:image[desktop-asset.png]";
    app.wait_for(selector).unwrap();
    let first_id = app.screen().id(selector).unwrap();
    app.engine().control().dispatch_event(
        first_id,
        EventKind::Error,
        EventPayload::Error {
            message: "desktop asset decode failed".into(),
        },
    );
    app.wait_for("text:desktop asset decode failed").unwrap();
    app.wait_for("role:button[Retry image]").unwrap();
    app.press("role:button[Retry image]").unwrap();
    app.wait_for_gone("text:desktop asset decode failed", Duration::from_secs(2))
        .unwrap();
    app.wait_for(selector).unwrap();
    let retry_id = app.screen().id(selector).unwrap();
    assert_ne!(
        retry_id, first_id,
        "Retry must mount a fresh <Image> node with the #retry=1 URI"
    );
    dispatch_image_load(&mut app, "desktop-asset.png", 512, 384);
    wait_for_viewer_meta(&mut app, "512 × 384 · 100%");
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
