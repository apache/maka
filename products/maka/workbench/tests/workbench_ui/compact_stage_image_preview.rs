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
    Size,
    platform::{Environment, Idiom, Os},
    prelude::px,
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

#[test]
fn compact_stage_switcher_left_anchors_and_keeps_popover_open_on_close() {
    let mut app = compact_stage_app();

    for name in ["alpha.ts", "beta.ts", "gamma.ts"] {
        app.send_host_event("open-file", serde_json::json!(name))
            .unwrap();
    }

    app.wait_for("id:compact-stage-switcher").unwrap();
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
    app.wait_for("role:button[alpha.ts]").unwrap();
    app.wait_for("role:button[beta.ts]").unwrap();
    app.wait_for("role:button[gamma.ts]").unwrap();
    app.wait_for("role:button[New tab…]").unwrap();

    let active_row = app
        .screen()
        .layout("id:compact-stage-switcher-popup >> role:button[gamma.ts]")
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

    app.press("role:button[Close beta.ts]").unwrap();
    app.wait_for_gone("role:button[Close beta.ts]", Duration::from_secs(1))
        .unwrap();
    assert!(
        app.screen()
            .layout("id:compact-stage-switcher-popup")
            .unwrap()
            .is_some(),
        "popover must stay open after closing an inactive tab"
    );

    app.press("role:button[Close gamma.ts]").unwrap();
    app.wait_for_gone("role:button[Close gamma.ts]", Duration::from_secs(1))
        .unwrap();
    assert!(
        app.screen()
            .layout("id:compact-stage-switcher-popup")
            .unwrap()
            .is_some(),
        "popover must stay open after closing active tab while other tabs remain"
    );

    app.press("role:button[Close alpha.ts]").unwrap();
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
