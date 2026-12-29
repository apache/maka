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

use nsh_core::{Size, prelude::px};

fn open_scene(scene: &str) -> nsh_testing::Headless {
    let mut app = super::stage_session_isolation::session_app("panel-toggle-symmetry.tsx");
    app.set_viewport(Size::new(px(1280.), px(900.))).unwrap();
    let button = format!("role:button[Scene:{scene}]");
    app.wait_for(&button).unwrap();
    app.press(&button).unwrap();
    app
}

#[test]
fn workspace_files_pill_and_quick_terminal_toggle_in_place() {
    let mut app = open_scene("stage");
    let files_pill = "role:button[Browse workspace files]";
    app.wait_for(files_pill).unwrap();
    assert!(!app.screen().selected(files_pill).unwrap());
    app.wait_for("text:shown:false").unwrap();

    app.press(files_pill).unwrap();
    app.wait_for("text:shown:true").unwrap();
    app.wait_for("text:active:files").unwrap();
    assert!(app.screen().selected(files_pill).unwrap());

    app.press("role:button[Open Files One-way]").unwrap();
    app.wait_for("text:shown:true").unwrap();
    app.wait_for("text:active:files").unwrap();
    assert!(app.screen().selected(files_pill).unwrap());

    app.set_viewport(Size::new(px(420.), px(900.))).unwrap();
    app.wait_for("role:button[More]").unwrap();
    app.press("role:button[More]").unwrap();
    app.wait_for("role:menuitem[Browse workspace files]")
        .unwrap();
    app.press("role:menuitem[Browse workspace files]").unwrap();
    app.wait_for("text:shown:true").unwrap();
    app.wait_for("text:active:files").unwrap();

    app.set_viewport(Size::new(px(1280.), px(900.))).unwrap();
    app.wait_for(files_pill).unwrap();
    assert!(app.screen().selected(files_pill).unwrap());

    app.press(files_pill).unwrap();
    app.wait_for("text:shown:false").unwrap();
    assert!(!app.screen().selected(files_pill).unwrap());

    app.press("role:button[Open Launchpad]").unwrap();
    app.wait_for("text:shown:true").unwrap();
    app.wait_for("text:active:launchpad").unwrap();
    assert!(!app.screen().selected(files_pill).unwrap());

    app.press(files_pill).unwrap();
    app.wait_for("text:active:files").unwrap();
    assert!(app.screen().selected(files_pill).unwrap());

    app.press("role:button[Toggle Terminal]").unwrap();
    app.wait_for("text:active:terminals").unwrap();
    assert!(!app.screen().selected(files_pill).unwrap());

    app.press("role:button[Toggle Terminal]").unwrap();
    app.wait_for("text:shown:false").unwrap();

    app.press("role:button[Toggle Terminal]").unwrap();
    app.wait_for("text:shown:true").unwrap();
    app.wait_for("text:active:terminals").unwrap();

    app.press(files_pill).unwrap();
    app.wait_for("text:active:files").unwrap();
    assert!(app.screen().selected(files_pill).unwrap());

    app.press("role:button[Toggle Terminal]").unwrap();
    app.wait_for("text:active:terminals").unwrap();

    app.press("role:button[Toggle Terminal]").unwrap();
    app.wait_for("text:shown:false").unwrap();
}

#[test]
fn room_guest_connection_and_reconnecting_buttons_toggle_inspector() {
    let mut app = open_scene("room-guest");
    let link_btn = "role:button[Home · Direct · 42 ms]";
    app.wait_for(link_btn).unwrap();
    app.wait_for("role:tab[Members]").unwrap();
    assert!(!app.screen().selected(link_btn).unwrap());

    app.press(link_btn).unwrap();
    assert!(app.screen().selected(link_btn).unwrap());

    app.press(link_btn).unwrap();
    app.wait_for_gone("role:tab[Connection]", Duration::from_secs(2))
        .unwrap();
    assert!(!app.screen().selected(link_btn).unwrap());

    app.press(link_btn).unwrap();
    app.wait_for("role:tab[Connection]").unwrap();
    assert!(app.screen().selected(link_btn).unwrap());

    app.press("role:tab[Members]").unwrap();
    assert!(!app.screen().selected(link_btn).unwrap());

    app.press(link_btn).unwrap();
    assert!(app.screen().selected(link_btn).unwrap());
    app.press(link_btn).unwrap();
    app.wait_for_gone("role:tab[Connection]", Duration::from_secs(2))
        .unwrap();
    assert!(!app.screen().selected(link_btn).unwrap());

    app.press("role:button[Simulate Reconnecting]").unwrap();
    let reconnecting_btn = "role:button[Reconnecting…]";
    app.wait_for(reconnecting_btn).unwrap();
    assert!(!app.screen().selected(reconnecting_btn).unwrap());

    app.press(reconnecting_btn).unwrap();
    app.wait_for("role:tab[Connection]").unwrap();
    assert!(app.screen().selected(reconnecting_btn).unwrap());

    app.press(reconnecting_btn).unwrap();
    app.wait_for_gone("role:tab[Connection]", Duration::from_secs(2))
        .unwrap();
    assert!(!app.screen().selected(reconnecting_btn).unwrap());
}

#[test]
fn guest_own_avatar_highlights_and_toggles_local_side_pane() {
    let mut app = open_scene("room-guest");
    let own_avatar = "role:button[My Guest Agent · Guest agent] >> nth=0";
    let host_avatar = "role:button[Host Builder · Home] >> nth=0";
    app.wait_for(own_avatar).unwrap();
    assert!(!app.screen().selected(own_avatar).unwrap());
    assert!(!app.screen().matches("id:guest-side-pane").unwrap());

    app.press(own_avatar).unwrap();
    app.wait_for("id:guest-side-pane >> text:Side:local_guest_session")
        .unwrap();
    assert!(app.screen().selected(own_avatar).unwrap());

    app.press(own_avatar).unwrap();
    app.wait_for_gone("id:guest-side-pane", Duration::from_secs(2))
        .unwrap();
    assert!(!app.screen().selected(own_avatar).unwrap());

    app.press(host_avatar).unwrap();
    assert!(!app.screen().matches("id:guest-side-pane").unwrap());
    app.wait_for("text:@Host Builder · Home").unwrap();
}

#[test]
fn room_member_avatar_and_inspector_row_toggle_side_pane_without_breaking_guest_mentions() {
    let mut app = open_scene("room-members");
    let local_avatar = "role:button[Local Builder] >> nth=0";
    let local_inspector_row = "role:button[Local Builder] >> nth=1";
    let guest_avatar = "role:button[Guest Reviewer · Guest agent] >> nth=0";
    app.wait_for(local_inspector_row).unwrap();
    assert!(!app.screen().selected(local_avatar).unwrap());
    assert!(!app.screen().matches("id:room-side-pane").unwrap());

    app.press(local_avatar).unwrap();
    app.wait_for("id:room-side-pane >> text:Side:local_1")
        .unwrap();
    assert!(app.screen().selected(local_avatar).unwrap());

    app.press("role:button[Local Builder: Needs attention]")
        .unwrap();
    assert!(
        app.screen()
            .matches("id:room-side-pane >> text:Side:local_1")
            .unwrap()
    );
    app.press_at("text:Check Local", nsh_core::Point::new(px(12.), px(10.)))
        .unwrap();
    assert!(
        app.screen()
            .matches("id:room-side-pane >> text:Side:local_1")
            .unwrap()
    );

    app.press(local_avatar).unwrap();
    app.wait_for_gone("id:room-side-pane", Duration::from_secs(2))
        .unwrap();
    app.wait_for(local_inspector_row).unwrap();
    assert!(!app.screen().selected(local_avatar).unwrap());

    app.press(local_inspector_row).unwrap();
    app.wait_for("id:room-side-pane >> text:Side:local_1")
        .unwrap();
    assert!(app.screen().selected(local_avatar).unwrap());

    app.press(local_avatar).unwrap();
    app.wait_for_gone("id:room-side-pane", Duration::from_secs(2))
        .unwrap();
    app.wait_for(local_inspector_row).unwrap();
    assert!(!app.screen().selected(local_avatar).unwrap());

    app.press(guest_avatar).unwrap();
    assert!(!app.screen().matches("id:room-side-pane").unwrap());
    app.wait_for("text:@Guest Reviewer · Guest agent").unwrap();
}

#[test]
fn message_sources_button_toggles_inspector_and_tracks_selected_message() {
    let mut app = open_scene("sources");
    let older_btn = "role:button[Sources] >> nth=0";
    let latest_btn = "role:button[Sources] >> nth=1";
    app.wait_for(latest_btn).unwrap();
    assert!(!app.screen().selected(older_btn).unwrap());
    assert!(!app.screen().selected(latest_btn).unwrap());

    app.press(latest_btn).unwrap();
    app.wait_for("text:Latest Doc").unwrap();
    assert!(app.screen().selected(latest_btn).unwrap());
    assert!(!app.screen().selected(older_btn).unwrap());

    app.press(latest_btn).unwrap();
    app.wait_for_gone("text:Latest Doc", Duration::from_secs(2))
        .unwrap();
    assert!(!app.screen().selected(latest_btn).unwrap());

    app.press(older_btn).unwrap();
    app.wait_for("text:Older Doc").unwrap();
    assert!(app.screen().selected(older_btn).unwrap());
    assert!(!app.screen().selected(latest_btn).unwrap());

    app.press(latest_btn).unwrap();
    app.wait_for("text:Latest Doc").unwrap();
    assert!(app.screen().selected(latest_btn).unwrap());
    assert!(!app.screen().selected(older_btn).unwrap());

    app.press("role:tab[Workspace]").unwrap();
    app.wait_for_gone("text:Latest Doc", Duration::from_secs(2))
        .unwrap();
    assert!(!app.screen().selected(latest_btn).unwrap());

    app.press(latest_btn).unwrap();
    app.wait_for("text:Latest Doc").unwrap();
    assert!(app.screen().selected(latest_btn).unwrap());

    app.press(latest_btn).unwrap();
    app.wait_for_gone("text:Latest Doc", Duration::from_secs(2))
        .unwrap();
    assert!(!app.screen().selected(latest_btn).unwrap());
}
