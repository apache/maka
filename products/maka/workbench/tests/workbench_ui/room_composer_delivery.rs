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
use std::time::Duration;

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

// Module-eval in app/locale.ts reads `host.systemLocale`, so the bundle needs a
// `maka/host` `host` value even though the fixture drives the composer through its
// own HostProvider stub.
#[nsh_core::element::class]
struct RoomComposerFixtureHost;

#[nsh_core::element::class]
impl RoomComposerFixtureHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn remote_mention_id() -> String {
    format!("maka://root/{}/session/remote_1", "b".repeat(64))
}

fn start_fixture() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(RoomComposerFixtureHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/room-composer-delivery.tsx")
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
        viewport: Size::new(px(960.0), px(720.0)),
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

fn wait_draft_restored(app: &mut nsh_testing::Headless) {
    // The composer renders the restoring shelf while the draft has not come back yet;
    // it may already be gone if the stub draft resolved before the first screen read.
    let _ = app.wait_for_within("text:Restoring attachment drafts…", Duration::from_secs(1));
    app.wait_for_gone("text:Restoring attachment drafts…", Duration::from_secs(3))
        .unwrap();
}

fn mention_and_wait_chip(app: &mut nsh_testing::Headless, id: &str, chip: &str) {
    app.send_host_event("fixture-mention", id.into()).unwrap();
    app.wait_for(&format!("text:@{chip}")).unwrap();
}

#[test]
fn working_remote_member_mention_surfaces_the_steer_queue_delivery_toggle() {
    let mut app = start_fixture();
    app.wait_for("text:Composer ready").unwrap();
    wait_draft_restored(&mut app);
    mention_and_wait_chip(&mut app, &remote_mention_id(), "Remote Builder");
    app.wait_for("text:Steer").unwrap();
}

#[test]
fn working_local_member_mention_surfaces_the_steer_queue_delivery_toggle() {
    let mut app = start_fixture();
    app.wait_for("text:Composer ready").unwrap();
    wait_draft_restored(&mut app);
    app.send_host_event("fixture-mode", "local-working".into())
        .unwrap();
    app.wait_for("text:Mode: local-working").unwrap();
    mention_and_wait_chip(&mut app, "local_1", "Local Builder");
    app.wait_for("text:Steer").unwrap();
}

#[test]
fn idle_remote_member_mention_keeps_the_delivery_toggle_hidden() {
    let mut app = start_fixture();
    app.wait_for("text:Composer ready").unwrap();
    wait_draft_restored(&mut app);
    app.send_host_event("fixture-mode", "remote-idle".into())
        .unwrap();
    app.wait_for("text:Mode: remote-idle").unwrap();
    mention_and_wait_chip(&mut app, &remote_mention_id(), "Remote Builder");
    assert!(
        !app.screen().shows("Steer") && !app.screen().shows("Queue"),
        "mentioning an idle member must not surface the delivery toggle"
    );
}

#[test]
fn archived_room_member_is_hidden_and_restored_in_room_inspector() {
    let mut app = start_fixture();
    app.wait_for("text:Composer ready").unwrap();
    wait_draft_restored(&mut app);

    app.send_host_event("fixture-mode", "archived-member".into())
        .unwrap();
    app.wait_for("text:Mode: archived-member").unwrap();
    app.wait_for("text:Local Builder").unwrap();
    assert!(
        !app.screen().shows("Archived Builder"),
        "archived member must be hidden from active Room members list"
    );

    app.send_host_event("fixture-mode", "restored-member".into())
        .unwrap();
    app.wait_for("text:Mode: restored-member").unwrap();
    app.wait_for("text:Archived Builder").unwrap();
}

#[test]
fn guest_room_renders_archived_host_agent_name_and_avatar_from_historical_participants() {
    let mut app = start_fixture();
    app.wait_for("text:Composer ready").unwrap();
    wait_draft_restored(&mut app);

    app.send_host_event("fixture-mode", "guest-archived-author".into())
        .unwrap();
    app.wait_for("text:Mode: guest-archived-author").unwrap();
    app.wait_for("text:Historical update before archive")
        .unwrap();
    app.wait_for("text:Room Nick · Home").unwrap();
    app.wait_for(&format!("text:avatar:{}", "a".repeat(64)))
        .unwrap();
    assert!(
        !app.screen().shows("Deleted session"),
        "guest view must resolve archived host agent name from historical participants"
    );
}

#[test]
fn default_responder_composer_picker_visibility_role_override_guest_and_members_modal() {
    let mut app = start_fixture();
    app.wait_for("text:Composer ready").unwrap();
    wait_draft_restored(&mut app);

    // No agent candidates: hide toolbar default button cleanly.
    app.send_host_event("fixture-mode", "empty-members".into())
        .unwrap();
    app.wait_for("text:Mode: empty-members").unwrap();
    assert!(
        !app.screen().shows("Default"),
        "toolbar default control must stay hidden when no candidate Agents exist"
    );

    // Owner with active local-working agent: pick Local Builder from dropdown -> surfaces Steer.
    app.send_host_event("fixture-mode", "local-working".into())
        .unwrap();
    app.wait_for("text:Mode: local-working").unwrap();
    app.wait_for("id:room-default-responder-button").unwrap();
    app.press("id:room-default-responder-button").unwrap();
    app.wait_for("id:room-default-responder-option-local_1")
        .unwrap();
    app.press("id:room-default-responder-option-local_1")
        .unwrap();
    app.wait_for("text:default:local_1").unwrap();
    app.wait_for("text:Default: Local Builder").unwrap();
    app.wait_for("text:Steer").unwrap();

    // Inserting an inline @role mention overrides the default Agent and suppresses its busy Steer toggle.
    app.send_host_event(
        "fixture-insert-text",
        "[@Reviewer](maka://role/reviewer) ".into(),
    )
    .unwrap();
    app.wait_for_gone("text:Steer", Duration::from_secs(2))
        .unwrap();

    // Clear default responder back to none.
    app.press("id:room-default-responder-button").unwrap();
    app.wait_for("id:room-default-responder-option-none")
        .unwrap();
    app.press("id:room-default-responder-option-none").unwrap();
    app.wait_for("text:default:none").unwrap();

    // Collaborate guest sees read-only pill; chat_only guest hides it.
    app.send_host_event("fixture-default", "local_1".into())
        .unwrap();
    app.send_host_event("fixture-mode", "guest-collab-default".into())
        .unwrap();
    app.wait_for("text:Mode: guest-collab-default").unwrap();
    app.wait_for("id:room-default-responder-readonly").unwrap();
    app.wait_for("text:Default: Local Builder").unwrap();

    app.send_host_event("fixture-mode", "guest-chat-only-default".into())
        .unwrap();
    app.wait_for("text:Mode: guest-chat-only-default").unwrap();
    assert!(
        !app.screen().shows("Default: Local Builder"),
        "chat_only guest must not see default Agent pill"
    );

    // Members modal shows Default badge and supports toggling default Agent.
    app.send_host_event("fixture-default", "".into()).unwrap();
    app.send_host_event("fixture-mode", "members-modal".into())
        .unwrap();
    app.wait_for("text:Mode: members-modal").unwrap();
    app.wait_for("id:room-member-default-local_1").unwrap();
    app.press("id:room-member-default-local_1").unwrap();
    app.wait_for("text:default:local_1").unwrap();
    app.wait_for("text:Default").unwrap();
    app.press("id:room-member-default-local_1").unwrap();
    app.wait_for("text:default:none").unwrap();
}
