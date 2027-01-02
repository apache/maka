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
    Point, Size,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use nsh_testing::DragOptions;

use super::quick_settings_navigation::fixture_app_with;

fn stage_app() -> nsh_testing::Headless {
    fixture_app_with(
        "tests/fixtures/computer-stage-tuck.tsx",
        Size::new(px(1000.0), px(700.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            reduce_motion: true,
            ..Environment::default()
        },
        true,
    )
}

fn wait_status(app: &mut nsh_testing::Headless, needle: &str) {
    app.wait_until(
        &format!("status containing {needle:?}"),
        Duration::from_secs(4),
        |screen| screen.texts().into_iter().any(|text| text.contains(needle)),
    )
    .unwrap();
}

#[test]
fn computer_stage_tucks_on_edge_drag_and_restores_on_click_or_pull() {
    let mut app = stage_app();
    app.wait_for("id:computer-stage-container").unwrap();
    wait_status(&mut app, "hidden=false|corner=top right");

    // Drag expanded card past the right window edge to tuck it.
    app.drag(
        "id:computer-stage-container",
        Point::new(px(110.0), px(60.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("id:computer-stage-tuck-handle").unwrap();
    wait_status(&mut app, "hidden=true|corner=top right");

    let handle_bounds = app
        .screen()
        .layout("id:computer-stage-tuck-handle")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        (handle_bounds.right().0 - 1000.0).abs() <= 1.5,
        "right tuck handle should sit flush with the right edge, got {:?}",
        handle_bounds
    );

    // Waiting and error states update the tucked handle accessibility semantics.
    app.press("id:toggle-waiting").unwrap();
    app.wait_for("role:button[Computer view waiting for your confirmation]")
        .unwrap();

    app.press("id:toggle-error").unwrap();
    app.wait_for("role:button[Computer live view needs attention]")
        .unwrap();

    // Clear error and waiting, slide handle to lower half along the right edge, then click to expand.
    app.press("id:toggle-error").unwrap();
    app.press("id:toggle-waiting").unwrap();
    app.wait_for("role:button[Expand computer view]").unwrap();
    app.drag(
        "id:computer-stage-tuck-container",
        Point::new(px(0.0), px(420.0)),
        DragOptions::default(),
    )
    .unwrap();
    wait_status(&mut app, "hidden=true|corner=bottom right");

    app.press("id:computer-stage-tuck-handle").unwrap();
    app.wait_for("id:computer-stage-container").unwrap();
    wait_status(&mut app, "hidden=false|corner=bottom right");

    // Drag expanded card all the way past the left edge to tuck on the left.
    app.drag(
        "id:computer-stage-container",
        Point::new(px(-800.0), px(-60.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("id:computer-stage-tuck-handle").unwrap();
    app.wait_until("left edge tuck", Duration::from_secs(4), |screen| {
        screen.texts().into_iter().any(|t| {
            t.contains("hidden=true|corner=bottom left")
                || t.contains("hidden=true|corner=top left")
        })
    })
    .unwrap();

    let left_bounds = app
        .screen()
        .layout("id:computer-stage-tuck-handle")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        left_bounds.left().0.abs() <= 1.5,
        "left tuck handle should sit flush with the left edge, got {:?}",
        left_bounds
    );

    // Resize viewport smaller and verify handle stays within visible vertical bounds.
    app.set_viewport(Size::new(px(640.0), px(360.0))).unwrap();
    app.run_for(Duration::from_millis(80)).unwrap();
    let resized_bounds = app
        .screen()
        .layout("id:computer-stage-tuck-handle")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(resized_bounds.left().0.abs() <= 1.5);
    assert!(
        resized_bounds.top().0 >= 0.0 && resized_bounds.bottom().0 <= 360.0,
        "resized tuck handle out of bounds: {:?}",
        resized_bounds
    );

    // Pull inward from the left edge to expand.
    app.drag(
        "id:computer-stage-tuck-container",
        Point::new(px(80.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("id:computer-stage-container").unwrap();
    wait_status(&mut app, "hidden=false");
}

#[test]
fn unpinned_hover_bridges_card_to_external_tuck_button_and_narrow_error_stays_intact() {
    let mut app = stage_app();
    app.wait_for("id:computer-stage-front-card").unwrap();
    wait_status(&mut app, "hidden=false|corner=top right");

    // Hover the unpinned front card, move across the 6px bridge into the toolbar, and press tuck.
    app.hover("id:computer-stage-front-card").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();

    let card_bounds = app
        .screen()
        .layout("id:computer-stage-front-card")
        .unwrap()
        .unwrap()
        .bounds;
    let bridge_bounds = app
        .screen()
        .layout("id:computer-stage-toolbar-bridge")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        bridge_bounds.top().0 <= card_bounds.bottom().0 + 0.5,
        "toolbar bridge top ({}) must meet card bottom ({}) with no pointer gap",
        bridge_bounds.top().0,
        card_bounds.bottom().0
    );

    app.hover("id:computer-stage-toolbar-bridge").unwrap();
    app.hover("id:computer-stage-tuck-button").unwrap();
    app.press("id:computer-stage-tuck-button").unwrap();
    app.wait_for("id:computer-stage-tuck-handle").unwrap();
    wait_status(&mut app, "hidden=true|corner=top right");

    // Restore, enter error state, shrink to a narrow 288pt split pane, and confirm actions remain visible.
    app.press("id:computer-stage-tuck-handle").unwrap();
    app.wait_for("id:computer-stage-container").unwrap();
    app.press("id:toggle-error").unwrap();
    app.wait_for("id:computer-stage-retry-button").unwrap();
    app.set_viewport(Size::new(px(288.0), px(640.0))).unwrap();
    app.run_for(Duration::from_millis(80)).unwrap();

    let retry_bounds = app
        .screen()
        .layout("id:computer-stage-retry-button")
        .unwrap()
        .unwrap()
        .bounds;
    let tuck_bounds = app
        .screen()
        .layout("id:computer-stage-tuck-button")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        retry_bounds.left().0 >= 0.0 && retry_bounds.right().0 <= 288.5,
        "retry button clipped in 288pt narrow pane: {:?}",
        retry_bounds
    );
    assert!(
        tuck_bounds.left().0 >= 0.0 && tuck_bounds.right().0 <= 288.5,
        "tuck button clipped in 288pt narrow pane: {:?}",
        tuck_bounds
    );

    // Pure vertical drag in the 288pt error pane must snap to bottom right instead of mis-tucking.
    app.drag(
        "id:computer-stage-container",
        Point::new(px(0.0), px(340.0)),
        DragOptions::default(),
    )
    .unwrap();
    wait_status(&mut app, "hidden=false|corner=bottom right");
}
