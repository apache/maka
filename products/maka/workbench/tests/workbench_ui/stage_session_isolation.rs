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
    EventKind, EventPayload, PayloadValue, Point, Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::{Callback, px},
    time::Clock,
};

use crate::pdf_bridge;

#[nsh_core::element::class]
struct StageIsolationHost;

#[nsh_core::element::class]
impl StageIsolationHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn register_space_web_assets(
        &self,
        space_id: String,
        _entry: String,
        _files: nsh_core::JsonValue,
    ) -> String {
        space_id
    }

    pub fn unregister_space_web_assets(&self, _mount_id: String) {}

    pub fn refresh_directory(&self) {}

    pub fn watch_foreground(&self, _callback: Callback<bool>) {}

    pub fn notify_network_change(&self) {}

    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        vec![]
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn stage_isolation_app() -> nsh_testing::Headless {
    session_app("stage-session-isolation.tsx")
}

pub(super) fn session_app(fixture: &str) -> nsh_testing::Headless {
    session_app_with_clock(fixture, Clock::system())
}

fn session_app_with_clock(fixture: &str, clock: Clock) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(StageIsolationHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures")
            .join(fixture)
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
        viewport: Size::new(px(720.0), px(1080.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        clock,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

fn ask_about_cell(app: &mut nsh_testing::Headless) {
    app.wait_for("text:APAC").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Explain")
        .unwrap();
}

#[test]
fn room_watch_keeps_the_live_webview_until_the_primary_space_changes() {
    let mut app = session_app("room-split.tsx");
    app.wait_for("text:reads:1 connections:0").unwrap();
    app.press("role:button[Poker]").unwrap();
    let poker = "id:room-plugin-webview-poker";
    app.wait_for(poker).unwrap();
    let first = app.screen().id(poker).unwrap();
    app.press("role:button[Poker]").unwrap();
    app.wait_for("text:reads:3 connections:1").unwrap();
    assert_eq!(app.screen().id(poker).unwrap(), first);

    app.press("role:button[Arena]").unwrap();
    app.wait_for("id:room-plugin-webview-arena").unwrap();
    app.press("role:button[Poker]").unwrap();
    app.wait_for(poker).unwrap();
    app.wait_for("text:reads:5 connections:3").unwrap();
    let current = app.screen().id(poker).unwrap();
    assert_ne!(current, first);
    app.engine().control().dispatch_event(
        first,
        EventKind::Error,
        EventPayload::Map(vec![("message", PayloadValue::Str("cancelled".into()))]),
    );
    app.engine().control().dispatch_event(
        current,
        EventKind::Message,
        EventPayload::Map(vec![(
            "data",
            PayloadValue::Str(r#"{"__makaSpaceBridge":1,"kind":"ready"}"#.into()),
        )]),
    );
    app.wait_for("text:poker5:ready").unwrap();
    app.press("role:button[Chat only]").unwrap();
    app.wait_for_gone(poker, std::time::Duration::from_secs(2))
        .unwrap();
}

#[test]
fn deploying_a_new_room_package_replaces_only_its_live_webview() {
    let mut app = session_app("room-split.tsx");
    app.wait_for("text:reads:1 connections:0").unwrap();
    app.press("role:button[Poker]").unwrap();
    let poker = "id:room-plugin-webview-poker";
    app.wait_for(poker).unwrap();
    let first = app.screen().id(poker).unwrap();
    app.press("role:button[Deploy]").unwrap();
    app.wait_for("text:reads:2 connections:2").unwrap();
    app.wait_for(poker).unwrap();
    let updated = app.screen().id(poker).unwrap();
    assert_ne!(updated, first);

    app.press("role:button[Deploy]").unwrap();
    app.wait_for("text:reads:2 connections:3").unwrap();
    app.wait_for(poker).unwrap();
    let rebuilt = app.screen().id(poker).unwrap();
    assert_ne!(rebuilt, updated);

    app.press("role:button[Deploy]").unwrap();
    app.press("role:button[Poker]").unwrap();
    app.wait_for("text:reads:3 connections:3").unwrap();
    assert_eq!(app.screen().id(poker).unwrap(), rebuilt);
}

#[test]
fn room_split_opens_attachments_and_links_in_the_room_stage() {
    let mut app = session_app("room-split.tsx");
    app.set_viewport(Size::new(px(1280.), px(900.))).unwrap();
    app.press("role:button[Room main]").unwrap();
    app.press("role:button[Open side room]").unwrap();
    let attachment = "role:button[Open attachment notes.txt]";
    app.wait_for(attachment).unwrap();
    assert!(!app.screen().matches("text:Room stage visible").unwrap());
    app.press(attachment).unwrap();
    app.wait_for("text:Room stage visible").unwrap();
    app.press("role:button[Close room stage]").unwrap();
    app.wait_for_gone("text:Room stage visible", std::time::Duration::from_secs(2))
        .unwrap();
    app.press_at("text:Guide >> nth=1", Point::new(px(12.), px(10.)))
        .unwrap();
    app.wait_for("text:Resolved from room-a").unwrap();
    app.wait_for("text:Room stage visible").unwrap();
}

#[test]
fn room_split_flush_waits_for_its_own_draft_write() {
    let mut app = session_app("room-split.tsx");
    app.wait_for("text:reads:1 connections:0").unwrap();
    app.type_text("id:room-message-input", "X").unwrap();
    app.wait_for("text:room-a X").unwrap();
    app.press("role:button[Flush]").unwrap();
    app.wait_for("text:Flushing").unwrap();
    app.press("role:button[Finish save]").unwrap();
    app.wait_for("text:Flushed room-a X").unwrap();
    app.wait_for("text:Split room").unwrap();
}

#[test]
fn joined_room_split_opens_the_qualified_room_in_main() {
    let mut app = session_app("room-split.tsx");
    app.wait_for("text:Split room").unwrap();
    app.press("role:button[Joined]").unwrap();
    app.wait_for("text:Joined room").unwrap();
    app.wait_for("text:Watching joined room").unwrap();
    app.press("role:button[Open in main pane]").unwrap();
    app.wait_for("text:Joined room in main").unwrap();
}

#[test]
fn an_unmounted_room_split_allows_only_current_navigation() {
    let mut app = session_app("room-split.tsx");
    app.wait_for("text:Split room").unwrap();
    app.press("role:button[Rooms]").unwrap();
    app.wait_for("text:Rooms active").unwrap();
    assert!(app.screen().layout("text:Split room").unwrap().is_none());
    app.press("role:button[Superseded switch]").unwrap();
    app.wait_for("text:Switch cancelled").unwrap();
    app.press("role:button[Switch computer]").unwrap();
    app.wait_for("text:Other computer").unwrap();
}

#[test]
fn overlapping_switches_share_one_question_and_only_the_latest_can_leave() {
    let mut app = stage_isolation_app();
    app.wait_for("role:button[Open Workbook]").unwrap();
    app.press("role:button[Open Workbook]").unwrap();
    ask_about_cell(&mut app);
    app.press("role:button[Supersede switch]").unwrap();
    app.press("role:button[Discard]").unwrap();
    app.wait_for("text:Cancelled navigation").unwrap();
    app.wait_for("text:Explain").unwrap();
    app.press("role:button[Switch twice]").unwrap();
    app.press("role:button[Keep editing]").unwrap();
    app.wait_for("text:false,false").unwrap();
    app.wait_for("text:Explain").unwrap();
    app.press("role:button[Switch twice]").unwrap();
    app.press("role:button[Discard]").unwrap();
    app.wait_for("text:false,true").unwrap();
}

#[test]
fn hidden_workspace_only_shows_the_leave_confirmation() {
    let mut app = stage_isolation_app();
    app.wait_for("role:button[Open Workbook]").unwrap();
    app.press("role:button[Open Workbook]").unwrap();
    ask_about_cell(&mut app);
    app.press("role:button[Leave hidden workspace]").unwrap();
    app.wait_for("role:button[Keep editing]").unwrap();
    assert!(
        app.screen()
            .layout("text:Hidden preview overlay")
            .unwrap()
            .is_none()
    );
    app.press("role:button[Keep editing]").unwrap();
    app.wait_for("text:Retained workspace").unwrap();
    app.wait_for("text:Explain").unwrap();
    app.wait_for("text:Hidden preview overlay").unwrap();
}

#[test]
fn a_side_card_stays_mounted_through_workbook_fullscreen() {
    let mut app = stage_isolation_app();
    app.set_viewport(Size::new(px(1440.), px(900.))).unwrap();
    app.wait_for("role:button[Open with side card]").unwrap();
    app.press("role:button[Open with side card]").unwrap();
    app.wait_for("text:Side question").unwrap();
    ask_about_cell(&mut app);
    app.press("role:button[Fullscreen workbook]").unwrap();
    app.wait_for("role:button[Restore workbook]").unwrap();
    app.wait_for("text:Explain").unwrap();
    app.press("role:button[Restore workbook]").unwrap();
    app.wait_for("text:Side question").unwrap();
    app.wait_for("text:Explain").unwrap();
}

#[test]
fn a_pending_workbook_submission_cannot_cross_the_leave_confirmation() {
    for action in ["Send", "Add to draft"] {
        let mut app = stage_isolation_app();
        app.wait_for("role:button[Open Workbook]").unwrap();
        app.press("role:button[Open Workbook]").unwrap();
        app.wait_for("text:APAC").unwrap();
        app.press("role:button[Delay verification]").unwrap();
        app.press("text:APAC").unwrap();
        app.press_key("enter").unwrap();
        app.type_text("label:Ask about these cells…", "Pending")
            .unwrap();
        app.press(&format!("role:button[{action}]")).unwrap();
        app.press("role:button[Leave and retain pane]").unwrap();
        app.wait_for("role:button[Keep editing]").unwrap();
        app.press("role:button[Keep editing]").unwrap();
        app.wait_for("text:Pending").unwrap();
        app.wait_for(
            "text:handoff:scope=session-a:active=file:report.xlsx:ro=true:ext=none:delivered=none",
        )
        .unwrap();
        app.press(&format!("role:button[{action}]")).unwrap();
        app.wait_for("text:handoff:scope=session-a:active=file:report.xlsx:ro=true:ext=none:delivered=session-a:A1 · Sales · report.xlsx").unwrap();
    }
}

#[test]
fn viewing_a_workbook_reply_keeps_the_receiving_side_and_file_visible() {
    let mut app = stage_isolation_app();
    app.set_viewport(Size::new(px(1000.), px(900.))).unwrap();
    app.wait_for("role:button[Open in Workbench]").unwrap();
    app.press("role:button[Open in Workbench]").unwrap();
    app.wait_for("text:Docked workbook").unwrap();
    app.press("role:button[Fullscreen workbook]").unwrap();
    app.wait_for("text:APAC").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Ask")
        .unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for("role:button[View conversation]").unwrap();
    app.press("role:button[View conversation]").unwrap();
    app.wait_for("text:Receiving session").unwrap();
    app.wait_for("text:APAC").unwrap();
    for selector in ["text:Receiving session", "text:APAC"] {
        let item = app.screen().layout(selector).unwrap().unwrap();
        assert!(!item.hidden && !item.clipped, "{item:?}");
    }
    app.set_viewport(Size::new(px(1200.), px(900.))).unwrap();
    app.wait_for("role:button[Conversation]").unwrap();
    app.wait_for("text:Receiving session").unwrap();
    app.set_viewport(Size::new(px(1000.), px(900.))).unwrap();
    app.press("role:button[Prepare to leave]").unwrap();
    app.wait_for("text:Ready to leave").unwrap();
    app.wait_for("text:Receiving session").unwrap();
}

#[test]
fn escape_in_a_workbook_dialog_returns_to_the_grid_after_confirming() {
    let mut app = stage_isolation_app();
    app.wait_for("role:button[Open in Workbench]").unwrap();
    app.press("role:button[Open in Workbench]").unwrap();
    app.wait_for("text:Workbook dialog").unwrap();
    app.wait_for("text:APAC").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Keep this")
        .unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("role:button[Keep editing]").unwrap();
    app.press("role:button[Keep editing]").unwrap();
    app.wait_for("text:Keep this").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("role:button[Discard]").unwrap();
    app.press("role:button[Discard]").unwrap();
    app.wait_for_gone(
        "role:button[Show excerpt]",
        std::time::Duration::from_secs(2),
    )
    .unwrap();
    app.wait_for("text:APAC").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("role:button[Show excerpt]").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone(
        "role:button[Show excerpt]",
        std::time::Duration::from_secs(2),
    )
    .unwrap();
    app.wait_for("text:Workbook dialog").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("text:Workbook dialog").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("text:Workbook dialog", std::time::Duration::from_secs(2))
        .unwrap();
}

#[test]
fn narrowing_an_unfocused_workbook_keeps_its_question_in_the_dialog() {
    let mut app = stage_isolation_app();
    app.set_viewport(Size::new(px(1200.), px(900.))).unwrap();
    app.wait_for("role:button[Open in Workbench]").unwrap();
    app.press("role:button[Open in Workbench]").unwrap();
    app.wait_for("text:Docked workbook").unwrap();
    app.wait_for("text:APAC").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Keep this")
        .unwrap();
    app.press("role:button[Conversation]").unwrap();
    app.set_viewport(Size::new(px(720.), px(900.))).unwrap();
    app.wait_for("text:Workbook dialog").unwrap();
    app.wait_for("text:Keep this").unwrap();
    app.wait_for("role:button[Show excerpt]").unwrap();
}

#[test]
fn leaving_a_retained_pane_clears_only_confirmed_workbook_questions() {
    let mut app = stage_isolation_app();
    app.wait_for("role:button[Open Workbook]").unwrap();
    app.press("role:button[Open Workbook]").unwrap();
    app.wait_for("text:APAC").unwrap();
    for text in ["", "Explain"] {
        app.press("text:APAC").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("role:button[Show excerpt]").unwrap();
        if !text.is_empty() {
            app.type_text("label:Ask about these cells…", text).unwrap();
            app.press("role:button[Leave and retain pane]").unwrap();
            app.wait_for("role:button[Keep editing]").unwrap();
            app.press("role:button[Keep editing]").unwrap();
            app.wait_for("text:Explain").unwrap();
            app.wait_for("role:button[Show excerpt]").unwrap();
        }
        app.press("role:button[Leave and retain pane]").unwrap();
        if !text.is_empty() {
            app.wait_for("role:button[Discard]").unwrap();
            app.press("role:button[Discard]").unwrap();
        }
        app.wait_for_gone(
            "role:button[Show excerpt]",
            std::time::Duration::from_secs(2),
        )
        .unwrap();
        app.wait_for("text:APAC").unwrap();
    }
}

#[test]
fn leaving_the_only_workbook_owner_requires_explicit_discard() {
    let mut app = stage_isolation_app();
    app.wait_for("role:button[Open Workbook]").unwrap();
    app.press("role:button[Open Workbook]").unwrap();
    app.wait_for("text:APAC").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("role:button[Add to draft]").unwrap();
    app.type_text("label:Ask about these cells…", "Explain")
        .unwrap();
    app.press("role:button[Switch to B]").unwrap();
    app.wait_for("text:Discard the unsent question?").unwrap();
    app.press("role:button[Keep editing]").unwrap();
    app.wait_for("text:Explain").unwrap();
    app.press("role:button[Switch to B]").unwrap();
    app.press("role:button[Discard]").unwrap();
    app.wait_for("text:state:opened=switched:shown=false:full=false:tabs=0:owner=none:ctxA=null:ctxB=null:ctxAny=null").unwrap();
}

#[test]
fn explicit_unadmitted_stage_session_is_rejected_and_active_context_is_session_scoped() {
    let mut app = stage_isolation_app();
    app.wait_for(
        "text:state:opened=none:shown=false:full=false:tabs=0:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Explicit background sessionId must not hijack an admitted session's Stage.
    app.press("role:button[Open Background Stage]").unwrap();
    app.wait_for(
        "text:state:opened=false:shown=false:full=false:tabs=0:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Omitted sessionId falls back cleanly to the admitted session (docked, not fullscreen).
    app.press("role:button[Open Default Stage]").unwrap();
    app.wait_for(
        "text:state:opened=true:shown=true:full=false:tabs=1:owner=session-a:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Stage activeContext published on session-a must not leak to split-screen session-b.
    app.press("role:button[Publish Context A]").unwrap();
    app.wait_for(
        "text:state:opened=true:shown=true:full=false:tabs=1:owner=session-a:ctxA=secret-from-a:ctxB=null:ctxAny=secret-from-a",
    )
    .unwrap();
}

#[test]
fn root_scoped_stage_opens_without_session_while_workspace_stage_remains_blocked() {
    let mut app = stage_isolation_app();
    app.wait_for(
        "text:state:opened=none:shown=false:full=false:tabs=0:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Clear all admitted sessions (e.g. blank new-conversation screen).
    app.press("role:button[Clear Sessions]").unwrap();
    app.wait_for(
        "text:state:opened=cleared:shown=false:full=false:tabs=0:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Explicit background sessionId must still be rejected even when no sessions are admitted.
    app.press("role:button[Open Background Stage]").unwrap();
    app.wait_for(
        "text:state:opened=false:shown=false:full=false:tabs=0:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Workspace-owned Stage (files/changes/terminals) remains blocked without a session.
    app.press("role:button[Open Workspace Stage]").unwrap();
    app.wait_for(
        "text:state:opened=false:shown=false:full=false:tabs=0:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Non-workspace plugin Stage opens fullscreen in root scope (owner=none), publishes context
    // only for unscoped readers (never leaking into session-a/session-b).
    app.press("role:button[Open Default Stage]").unwrap();
    app.wait_for(
        "text:state:opened=true:shown=true:full=true:tabs=1:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    app.press("role:button[Publish Context A]").unwrap();
    app.wait_for(
        "text:state:opened=true:shown=true:full=true:tabs=1:owner=none:ctxA=null:ctxB=null:ctxAny=secret-from-a",
    )
    .unwrap();

    // Opening a second root tab keeps both tabs in root scope.
    app.press("role:button[Open Second Stage]").unwrap();
    app.wait_for(
        "text:state:opened=true:shown=true:full=true:tabs=2:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Selecting a session exits fullscreen so the conversation becomes visible beside the root tabs.
    app.press("role:button[Restore Session A]").unwrap();
    app.wait_for(
        "text:state:opened=restored:shown=true:full=false:tabs=2:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Opening another card from inside the root pane stays in root scope and preserves existing root tabs.
    app.press("role:button[Open Third Root Stage]").unwrap();
    app.wait_for(
        "text:state:opened=true:shown=true:full=false:tabs=3:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Going Back in history stays in root scope and keeps all root tabs instead of switching to session-a.
    app.press("role:button[Go Back]").unwrap();
    app.wait_for(
        "text:state:opened=back:shown=true:full=false:tabs=3:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();
    app.press("role:button[Go Back]").unwrap();
    app.wait_for(
        "text:state:opened=back:shown=true:full=false:tabs=3:owner=none:ctxA=null:ctxB=null:ctxAny=secret-from-a",
    )
    .unwrap();

    // Toggling Stage from session-a hides the shown root Stage cleanly instead of wiping its tabs.
    app.press("role:button[Toggle Session A Stage]").unwrap();
    app.wait_for(
        "text:state:opened=toggled:shown=false:full=false:tabs=3:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();
}

#[test]
fn stage_handoff_isolates_prompt_delivery_and_opens_attachments_and_remote_images() {
    let mut app = stage_isolation_app();
    app.wait_for("text:handoff:scope=none:active=none:none:ro=none:ext=none:delivered=none")
        .unwrap();

    // Open session-a Stage, then prompt session-a: delivery succeeds for the active scope.
    app.press("role:button[Open Default Stage]").unwrap();
    app.wait_for(
        "text:handoff:scope=session-a:active=stage:Artideck:ro=none:ext=none:delivered=none",
    )
    .unwrap();
    app.press("role:button[Prompt Session A]").unwrap();
    app.wait_for(
        "text:handoff:scope=session-a:active=stage:Artideck:ro=none:ext=none:delivered=session-a:README.md#L2",
    )
    .unwrap();

    // Unadmitted background session attachment must be rejected without changing active scope.
    app.press("role:button[Open Background Attachment]")
        .unwrap();
    app.wait_for(
        "text:handoff:scope=session-a:active=stage:Artideck:ro=none:ext=none:delivered=session-a:README.md#L2",
    )
    .unwrap();

    // Opening a session-b non-image attachment switches Stage to session-b with a read-only file tab.
    app.press("role:button[Open Attachment B]").unwrap();
    app.wait_for(
        "text:handoff:scope=session-b:active=file:notes.md:ro=true:ext=none:delivered=session-a:README.md#L2",
    )
    .unwrap();

    // Stale prompt delivery targeting session-a must be rejected while Stage is scoped to session-b.
    app.press("role:button[Prompt Session A]").unwrap();
    app.wait_for(
        "text:state:opened=promptA=false:shown=true:full=false:tabs=1:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Opening a safe HTTPS remote image link in session-b opens an image preview tab with externalUrl fallback.
    app.press("role:button[Open Remote Image B]").unwrap();
    app.wait_for(
        "text:handoff:scope=session-b:active=image:chart.png:ro=none:ext=https://cdn.example.com/chart.png:delivered=session-a:README.md#L2",
    )
    .unwrap();

    // Non-image attachment:<opaque-id> Markdown link resolves real filename via attachmentDescriptor
    // and opens the real DocxDocumentView (never falling back to Binary with an opaque ID title).
    app.press("role:button[Open Docx Attachment Link]").unwrap();
    app.wait_for(
        "text:handoff:scope=session-b:active=file:architecture.docx:ro=true:ext=none:delivered=session-a:README.md#L2",
    )
    .unwrap();
    app.wait_for("text:Rendered from opaque attachment link.")
        .unwrap();
    app.press("role:button[Ask about this file]").unwrap();
    app.wait_for(
        "text:handoff:scope=session-b:active=file:architecture.docx:ro=true:ext=none:delivered=session-b:Attachment",
    )
    .unwrap();

    // Viewer error state (encrypted .docx) must not show the Ask button.
    app.press("role:button[Open Encrypted Docx Attachment Link]")
        .unwrap();
    app.wait_for(
        "text:handoff:scope=session-b:active=file:locked.docx:ro=true:ext=none:delivered=session-b:Attachment",
    )
    .unwrap();
    app.wait_for(
        "text:This Word document is password-protected or encrypted and cannot be previewed.",
    )
    .unwrap();
    assert!(
        app.press("role:button[Ask about this file]").is_err(),
        "Ask button must be hidden in docx_error state"
    );
}

#[test]
fn opening_another_stage_respects_the_current_workbook_question() {
    let mut app = stage_isolation_app();
    app.wait_for("role:button[Open Workbook]").unwrap();
    app.press("role:button[Open Workbook]").unwrap();
    app.wait_for("text:APAC").unwrap();
    app.press("text:APAC").unwrap();
    app.press_key("enter").unwrap();
    app.type_text("label:Ask about these cells…", "Explain")
        .unwrap();
    app.press("role:button[Open Default Stage]").unwrap();
    app.wait_for("text:Discard the unsent question?").unwrap();
    app.press("role:button[Keep editing]").unwrap();
    app.wait_for("text:Explain").unwrap();
    app.wait_for("role:button[Show excerpt]").unwrap();
    app.press("role:button[Open Default Stage]").unwrap();
    app.press("role:button[Discard]").unwrap();
    app.wait_for(
        "text:handoff:scope=session-a:active=stage:Artideck:ro=none:ext=none:delivered=none",
    )
    .unwrap();
}

#[test]
fn docx_reads_from_the_source_session_and_delivers_only_to_the_display_session() {
    let mut app = stage_isolation_app();
    app.wait_for("role:button[Shared DOCX]").unwrap();
    app.press("role:button[Shared DOCX]").unwrap();
    app.wait_for("text:Payment terms").unwrap();
    app.drag(
        "text:Payment terms",
        Point::new(px(-340.), px(0.)),
        Default::default(),
    )
    .unwrap();
    app.press("role:button[Ask about selected text in shared.docx]")
        .unwrap();
    app.type_text("label:Ask about this text…", "Explain")
        .unwrap();
    app.press("role:button[Open Default Stage]").unwrap();
    app.wait_for("text:Discard the unsent question?").unwrap();
    app.press("role:button[Keep editing]").unwrap();
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for("text:handoff:scope=session-b:active=file:shared.docx:ro=true:ext=none:delivered=session-b:shared.docx").unwrap();
}

#[test]
fn pdf_reads_from_the_source_session_and_delivers_only_to_the_display_session() {
    let mut app = stage_isolation_app();
    app.wait_for("role:button[Shared PDF]").unwrap();
    app.press("role:button[Shared PDF]").unwrap();
    pdf_bridge::ready(&mut app);
    pdf_bridge::post(&mut app, pdf_bridge::selection(1, 1, 2));
    app.press("role:button[Ask about selected text in shared.pdf · Page 2]")
        .unwrap();
    app.type_text("label:Ask about this text…", "Explain")
        .unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for("text:handoff:scope=session-b:active=file:shared.pdf:ro=true:ext=none:delivered=session-b:shared.pdf · Page 2").unwrap();
}

#[test]
fn reopening_a_closing_stage_keeps_the_live_pdf_viewer() {
    let mut app = session_app_with_clock(
        "stage-session-isolation.tsx",
        Clock::manual(std::time::SystemTime::UNIX_EPOCH),
    );
    app.set_viewport(Size::new(px(1440.), px(900.))).unwrap();
    app.press("role:button[Open PDF in Workbench]").unwrap();
    pdf_bridge::ready(&mut app);
    let viewer = pdf_bridge::viewer_id(&app);
    app.pause_clock().unwrap();
    app.press("role:button[Hide workspace]").unwrap();
    app.run_for(std::time::Duration::from_millis(120)).unwrap();
    app.press("role:button[Show workspace]").unwrap();
    app.resume_clock().unwrap();
    app.wait_for("role:button[Hide workspace]").unwrap();
    assert_eq!(pdf_bridge::viewer_id(&app), viewer);
    pdf_bridge::post(&mut app, pdf_bridge::selection(1, 1, 2));
    app.wait_for("role:button[Ask about selected text in shared.pdf · Page 2]")
        .unwrap();
}

#[test]
fn pdf_asks_in_the_preview_dialog_and_keeps_the_quote_when_redocked() {
    let mut app = stage_isolation_app();
    app.set_viewport(Size::new(px(720.), px(900.))).unwrap();
    app.press("role:button[Open PDF in Workbench]").unwrap();
    pdf_bridge::ready(&mut app);
    let range = serde_json::json!({
        "start": {"run": 12, "offset": 0, "left": "22.41%", "top": "63.33%"},
        "end": {"run": 12, "offset": 22, "left": "22.41%", "top": "63.33%"}
    });
    let mut selection = pdf_bridge::selection(1, 1, 2);
    selection["range"] = range.clone();
    pdf_bridge::post(&mut app, selection);
    app.press("role:button[Ask about selected text in shared.pdf · Page 2]")
        .unwrap();
    app.type_text("label:Ask about this text…", "Keep this")
        .unwrap();
    let viewer = pdf_bridge::viewer_id(&app);
    for (width, pane, seq) in [
        (1200., "text:Docked workbook", 2),
        (720., "text:Workbook dialog", 3),
    ] {
        app.set_viewport(Size::new(px(width), px(900.))).unwrap();
        app.wait_for(pane).unwrap();
        assert_eq!(pdf_bridge::viewer_id(&app), viewer);
        assert!(!app.screen().matches("text:Loading PDF preview…").unwrap());
        pdf_bridge::post(&mut app, pdf_bridge::selection(1, seq, 3));
        app.wait_for("text:Quoted · shared.pdf · Page 2").unwrap();
        app.wait_for("text:Keep this").unwrap();
    }
    app.clear_commands();
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for("text:session-a:shared.pdf · Page 2").unwrap();
    pdf_bridge::wait_command(
        &mut app,
        serde_json::json!({"type":"release","docId":1,"seq":1}),
    );
}

#[test]
fn leaving_a_retained_pdf_clears_the_matching_viewer_selection() {
    let mut app = stage_isolation_app();
    app.set_viewport(Size::new(px(1200.), px(900.))).unwrap();
    app.press("role:button[Open PDF in Workbench]").unwrap();
    pdf_bridge::ready(&mut app);
    pdf_bridge::post(&mut app, pdf_bridge::selection(1, 1, 2));
    pdf_bridge::post(
        &mut app,
        serde_json::json!({"type":"dock","docId":1,"seq":1}),
    );
    let ask = "role:button[Ask about selection · shared.pdf · Page 2]";
    app.wait_for(ask).unwrap();
    app.press("role:button[Prepare to leave]").unwrap();
    app.wait_for("text:Ready to leave").unwrap();
    pdf_bridge::wait_command(
        &mut app,
        serde_json::json!({"type":"clear_selection","docId":1,"seq":1}),
    );
    assert!(!app.screen().matches(ask).unwrap());
    pdf_bridge::post(&mut app, pdf_bridge::selection(1, 2, 3));
    app.press("role:button[Ask about selected text in shared.pdf · Page 3]")
        .unwrap();
    app.wait_for("text:Quoted · shared.pdf · Page 3").unwrap();
}
