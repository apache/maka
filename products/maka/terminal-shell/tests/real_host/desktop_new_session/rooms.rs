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

use super::*;

async fn room_messages(desktop: &Desktop, room: &str, count: usize) -> Vec<Value> {
    desktop
        .wait("Room posts did not arrive", async {
            loop {
                let history = desktop
                    .client
                    .query(
                        "agent",
                        "history",
                        json!({
                            "sessionId":room,"position":{"kind":"tail"}
                        }),
                    )
                    .await
                    .unwrap();
                let posts = history["page"]["items"].as_array().unwrap();
                if posts.len() >= count {
                    return posts.clone();
                }
                tokio::task::yield_now().await;
            }
        })
        .await
}

pub(super) async fn focus_room(desktop: &Desktop) {
    desktop.control("Mention a session").await;
    desktop
        .retry(
            "the requested editor was not ready for text input",
            || desktop.platform.text_input_target().is_some(),
            || {
                if let [mention] = desktop.controls("Mention a session").as_slice() {
                    desktop.press_at(point(mention.center().x, mention.top() - px(18.)));
                }
            },
        )
        .await;
}

pub(super) async fn desktop_room_mention_keys_preserve_editor_focus() {
    let fixture = Fixture::open().await;
    let client = fixture.client().await;
    let mut candidates = Vec::new();
    for title in [
        "Focus candidate A",
        "Focus candidate B",
        "Focus candidate C",
    ] {
        let created = mutate(
            &client,
            "create",
            json!({
                "title": title, "labels": [],
                "workspace": {"kind": "session", "sessionId": fixture.session},
                "backend": {
                    "kind": "model",
                    "connectionId": fixture.selection["connectionId"],
                    "modelId": fixture.selection["modelId"],
                }
            }),
        )
        .await;
        assert_eq!(created["kind"], "created", "{created}");
        candidates.push((title, created["session"]["id"].as_str().unwrap().to_owned()));
    }
    let room = mutate(
        &client,
        "create",
        json!({
            "kind": "room", "title": "Mention focus room", "labels": [],
            "workspace": {"kind": "session", "sessionId": fixture.session},
        }),
    )
    .await;
    assert_eq!(room["kind"], "created", "{room}");
    let room_id = room["session"]["id"].as_str().unwrap();
    client.close().await.unwrap();

    let gate = ReplyGate::list(fixture.directory.path(), fixture.address.clone());
    let desktop = Desktop::open(&fixture, &gate.address).await;
    desktop.control("Mention focus room").await;
    desktop.press("Rooms").await;
    desktop
        .until("Room stayed visible after collapsing Rooms", || {
            desktop
                .controls("Mention focus room")
                .is_empty()
                .then_some(())
        })
        .await;
    desktop.control("Open conversation Focus candidate A").await;
    desktop.press("Rooms").await;
    desktop.press("Mention focus room").await;
    focus_room(&desktop).await;
    let editor = desktop.platform.text_input_target().unwrap();
    let editor_node = editor.node();

    desktop.press("Mention a session").await;
    desktop.target_after(Some(editor)).await;
    desktop.key("escape", false);

    for (keys, expected) in [
        (&["up"][..], 0),
        (&["down"][..], 1),
        (&["down", "down", "down"][..], 2),
    ] {
        let mut editor = desktop
            .until("focus did not return to the room editor", || {
                desktop
                    .platform
                    .text_input_target()
                    .filter(|target| target.node() == editor_node)
            })
            .await;
        if expected == 0 {
            desktop.replace_text("@").await;
            desktop.control("NSH real Agent").await;
            gate.arm();
        }
        desktop.key("a", true);
        desktop.pump();
        assert!(
            desktop
                .platform
                .apply_composition(&editor, "@Focus", "", None, false)
                .unwrap()
        );
        desktop
            .wait(
                "the typed mention query did not reach the room draft",
                super::super::support::wait_draft(&desktop.client, room_id, "@Focus"),
            )
            .await;
        if expected == 0 {
            desktop.held(&gate).await;
            desktop
                .until("the previous query's mention remained selectable", || {
                    desktop.controls("NSH real Agent").is_empty().then_some(())
                })
                .await;
            desktop.key("enter", false);
            // The history RPC can beat the editor's key handler. Drain Enter
            // before the held results make the first candidate selectable.
            let drained = Rc::new(std::cell::Cell::new(None));
            let done = drained.clone();
            desktop
                .platform
                .pause_input(Box::new(move |result| done.set(Some(result))));
            desktop
                .until("the editor did not process Enter during search", || {
                    drained.take()
                })
                .await
                .unwrap();
            desktop.platform.resume_input();
            // Pausing revokes the input admission, not the editor's focus.
            editor = desktop.platform.text_input_target().unwrap();
            assert_eq!(editor.node(), editor_node);
            assert!(
                room_messages(&desktop, room_id, 0).await.is_empty(),
                "Enter sent the pending mention query"
            );
            gate.release();
        }
        let mut rows = Vec::new();
        for (title, id) in &candidates {
            rows.push((f32::from(desktop.control(title).await.top()), title, id));
        }
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));

        for key in keys {
            desktop.key(key, false);
            desktop.pump();
            assert_eq!(desktop.platform.text_input_target().as_ref(), Some(&editor));
        }
        desktop.key("enter", false);
        let (_, title, id) = rows[expected];
        let mention = format!("[@{title}](maka://session/{id}) ");
        desktop
            .wait(
                "the keyboard-selected mention did not reach the room draft",
                super::super::support::wait_draft(&desktop.client, room_id, &mention),
            )
            .await;
    }
    let message = "Send after leaving mention search";
    desktop.type_text(message).await;
    desktop
        .wait(
            "the replacement text did not reach the room draft before search",
            super::super::support::wait_draft(&desktop.client, room_id, message),
        )
        .await;
    let button = desktop.control("Mention a session").await;
    let editor = desktop.platform.text_input_target().unwrap();
    desktop.press_at(button.center());
    desktop.target_after(Some(editor)).await;
    desktop.replace_text("Focus").await;
    desktop.control(candidates[0].0).await;
    desktop.press_at(point(button.center().x, button.top() - px(18.)));
    desktop
        .until(
            "clicking back did not focus the room editor and close mention search",
            || {
                desktop
                    .platform
                    .text_input_target()
                    .filter(|target| target.node() == editor_node)
                    .filter(|_| desktop.controls(candidates[0].0).is_empty())
            },
        )
        .await;
    assert!(
        room_messages(&desktop, room_id, 0).await.is_empty(),
        "a mention was sent before the explicit submit"
    );
    desktop.key("enter", false);
    let posts = room_messages(&desktop, room_id, 1).await;
    assert_eq!(
        posts.len(),
        1,
        "only the explicit send should post a message"
    );
    assert_eq!(posts[0]["content"]["text"], message);

    desktop.close().await;
    fixture.finish().await;
}

async fn reply_at(desktop: &Desktop, position: nsh_terminal::Point<nsh_terminal::Pixels>) {
    let inline = desktop.controls("Reply to message");
    desktop.click_at(position, MouseButton::Right);
    let menu = desktop
        .until("message context menu did not offer Reply", || {
            desktop
                .controls("Reply to message")
                .into_iter()
                .find(|bounds| !inline.contains(bounds))
        })
        .await;
    desktop.press_at(menu.center());
}

pub(super) async fn desktop_room_reply_wakes_an_agent_without_mixing_drafts() {
    let mut fixture = Fixture::open_with_configuration(
        Options {
            session_tools: true,
            ..Options::default()
        },
        |config, _| config["agent"]["toolDiscovery"] = json!(false),
    )
    .await;
    let client = fixture.client().await;
    let reviewer = mutate(
        &client,
        "create",
        json!({
            "title":"Room reviewer","labels":[],
            "workspace":{"kind":"session","sessionId":fixture.session},
            "backend":{
                "kind":"model",
                "connectionId":fixture.selection["connectionId"],
                "modelId":fixture.selection["modelId"]
            }
        }),
    )
    .await;
    assert_eq!(reviewer["kind"], "created", "{reviewer}");
    fixture.session = reviewer["session"]["id"].as_str().unwrap().into();
    client.close().await.unwrap();
    let mut desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1120),
            nsh_terminal::DevicePixels(900),
        ),
        nsh_core::platform::Appearance::Dark,
    )
    .await;
    desktop.press("Open conversation Room reviewer").await;
    desktop.press("Focus message composer").await;
    desktop.type_text("PRIVATE_AGENT_DRAFT").await;
    let trigger = desktop.control("Create or join a room").await;
    let new_chat = desktop.control("New conversation").await;
    assert!(trigger.bottom() <= new_chat.top());
    let previous = desktop.platform.text_input_target();
    desktop.press_at(trigger.center());
    let join = desktop.control("Join room").await;
    let menu_item = desktop.control("New room").await;
    assert!(menu_item.bottom() <= join.top());
    desktop.press_at(menu_item.center());
    desktop.target_after(previous).await;
    desktop.type_text("Release review").await;
    desktop.key("enter", false);
    desktop.control("Mention a session").await;
    let room = desktop
        .sessions()
        .await
        .into_iter()
        .find(|session| session["kind"] == "room")
        .unwrap();
    let room = room["id"].as_str().unwrap();
    focus_room(&desktop).await;
    let reviewer = format!("\\u005b@Room reviewer](maka://session/{})", fixture.session);
    let remote = format!(
        "\\u005b@Remote](maka://root/{}/session/other)",
        "a".repeat(64)
    );
    let report = format!(
        "The patch is ready.\n\n> A2 · Sales · report.xlsx\n> 2 [\"{reviewer}\"]\n\n\
         > **Data rows 1 · Columns 1,2 · sales.csv**\n\
         > sales.csv · Data rows 1 · Columns 1,2 · [\"{reviewer}\",\"{remote}\"] · Preview values\n\
         > 1 [\"{remote}\",\"\\u005b@Reviewer](maka://role/reviewer)\"]\n\n\
         > **Agreement.docx**\n> {reviewer}\n> {remote}\n> \\u005b@Reviewer](maka://role/reviewer)\n\n\
         > **Terms.pdf · Page 2**\n> {reviewer}\n> {remote}\n> \\u005b@Reviewer](maka://role/reviewer)"
    );
    desktop.type_text(&report).await;
    let bytes = STANDARD.decode(PNG).unwrap();
    desktop.paste_image(&bytes).await;
    desktop.control("Remove attachment image.png").await;
    desktop.press("Send message").await;
    let first = room_messages(&desktop, room, 1).await.remove(0);
    assert_eq!(first["content"]["text"], report);
    assert_eq!(first["mentions"], json!([]));
    assert_eq!(first["deliveries"], json!([]));
    assert_eq!(
        first["content"]["attachments"],
        json!([{
            "name": "image.png",
            "mimeType": "image/png",
            "bytes": bytes.len(),
            "kind": "image",
        }])
    );
    assert_eq!(fixture.request_count(), 0);
    desktop.artifact("room-default-profile");
    desktop.press("Open settings").await;
    desktop.press("Settings section General").await;
    desktop.press("Edit personalization").await;
    desktop.type_text("Ada").await;
    desktop.press("Change avatar").await;
    desktop.press("Green").await;
    desktop.artifact("room-avatar-choice");
    desktop.press("Save this preference").await;
    desktop.control("Edit personalization").await;
    let preferences = desktop
        .client
        .query("settings", "assistantPreferences", json!({}))
        .await
        .unwrap();
    assert_eq!(preferences["displayName"], "Ada");
    assert_eq!(preferences["avatar"], "green");
    desktop.press("Back to app").await;

    let reply = desktop.control("Reply to message").await;
    reply_at(
        &desktop,
        point(reply.left() - px(64.), reply.bottom() + px(16.)),
    )
    .await;
    focus_room(&desktop).await;
    desktop.paste("Please review @").await;
    desktop.press("Room reviewer").await;
    desktop.press("Open conversation Room reviewer").await;
    desktop.press("Focus message composer").await;
    desktop.expect_text("PRIVATE_AGENT_DRAFT").await;
    desktop.press("Release review").await;
    desktop.control("Cancel reply").await;
    desktop = desktop
        .restart(&fixture, nsh_core::platform::Appearance::Dark)
        .await;
    desktop.press("Release review").await;
    desktop.control("Cancel reply").await;
    focus_room(&desktop).await;
    let expected_draft = format!(
        "Please review [@Room reviewer](maka://session/{}) ",
        fixture.session
    );
    desktop.expect_text(&expected_draft).await;
    desktop.press("Send message").await;
    let posts = room_messages(&desktop, room, 2).await;
    assert_eq!(posts[1]["author"]["kind"], "human");
    assert_eq!(posts[1]["replyTo"], first["id"]);
    assert_eq!(posts[1]["mentions"], json!([fixture.session]));
    assert_eq!(
        posts[1]["deliveries"][0]["kind"], "accepted",
        "{}",
        posts[1]
    );

    let request = desktop.request(&mut fixture).await;
    let input = request.body.to_string();
    assert!(
        input.contains("Please review") && input.contains("The patch is ready."),
        "{input}"
    );
    assert!(input.contains(room), "Room return address missing: {input}");
    assert!(
        !input.contains("PRIVATE_AGENT_DRAFT"),
        "unsubmitted draft leaked: {input}"
    );
    let read = json!({"sessionId":room,"messageId":posts[1]["id"],"anchor":"before"});
    let message = request.body["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(
        message.contains("The user mentioned you in a Room."),
        "{message}"
    );
    assert!(
        message.contains(&format!("SessionRead({read})")),
        "{message}"
    );
    request.tool_call("SessionRead", read).await;
    let request = desktop.request(&mut fixture).await;
    let result = request.body["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(result["role"], "tool");
    let result: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
    assert_eq!(result["transcript"]["kind"], "room", "{result}");
    assert_eq!(
        result["transcript"]["items"][0]["id"], first["id"],
        "{result}"
    );
    let room_reply = format!(
        "[@Reviewer](maka://session/{}) reviewed in the room.",
        fixture.session
    );
    request
        .tool_call(
            "SessionSend",
            json!({
                "sessionId":room,"replyTo":posts[1]["id"],"message":room_reply
            }),
        )
        .await;
    let final_reply = desktop.request(&mut fixture).await;
    let posts = room_messages(&desktop, room, 3).await;
    assert_eq!(posts.len(), 3);
    assert_eq!(
        posts[2]["author"]["execution"]["sessionId"],
        fixture.session
    );
    assert_eq!(posts[2]["replyTo"], posts[1]["id"]);
    let reply = desktop
        .until("agent reply did not reach the Room timeline", || {
            let replies = desktop.controls("Reply to message");
            (replies.len() == 3).then(|| *replies.last().unwrap())
        })
        .await;
    desktop.click_at(
        point(reply.left() - px(64.), reply.bottom() + px(16.)),
        MouseButton::Right,
    );
    let copy = desktop.control("Copy message").await;
    let copied = desktop
        .copy_at("agent reply was not readable in the Room", copy.center())
        .await;
    assert_eq!(copied, room_reply);
    // Interactive Telegram-style reactions: click a quick reaction and open the full EmojiPicker popover.
    let fire = *desktop.controls("🔥").last().unwrap();
    desktop.press_at(fire.center());
    desktop.control("🔥 1").await;
    desktop
        .wait("reaction did not persist in Room history", async {
            loop {
                let latest = room_messages(&desktop, room, 3).await;
                if latest[2]["reactions"]
                    .as_array()
                    .is_some_and(|list| list.iter().any(|r| r["emoji"] == "🔥"))
                {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
    let add_react = desktop
        .until("trailing Add reaction button did not appear", || {
            let btns = desktop.controls("Add reaction");
            // 3 hover-bar triggers + 1 trailing pill trigger (leftmost/bottommost on the reacted message)
            (btns.len() == 4).then(|| {
                btns.into_iter()
                    .min_by(|a, b| a.left().0.total_cmp(&b.left().0))
                    .unwrap()
            })
        })
        .await;
    desktop.press_at(add_react.center());
    desktop.control("smileysEmotion").await;
    // Let the 140ms popover entrance transition settle before capturing the screenshot.
    let settle = std::time::Instant::now();
    desktop
        .until("popover entrance settle", || {
            (settle.elapsed() >= Duration::from_millis(260)).then_some(())
        })
        .await;
    desktop.artifact("room-emoji-picker");
    desktop.press_at(add_react.center());
    desktop
        .until("emoji picker popover did not close", || {
            desktop.controls("smileysEmotion").is_empty().then_some(())
        })
        .await;
    let quote = *desktop.controls("View replied message").last().unwrap();
    desktop.press_at(point(quote.left() + px(20.), quote.bottom() + px(15.)));
    // In wide desktop layout, clicking an Agent mention opens that Agent in a live side pane
    // while keeping the Room mounted alongside it.
    let _side_close = desktop.control("Close side pane").await;
    let side_composer = desktop.control("Focus message composer").await;
    let room_mention = desktop.control("Mention a session").await;
    assert!(room_mention.center().x < side_composer.center().x);
    desktop.artifact("room-agent-side-split");
    desktop.press("Close side pane").await;
    desktop.control("Mention a session").await;
    desktop
        .press("Open conversation Room reviewer · Working")
        .await;
    desktop.control("Trajectory").await;
    desktop.press("Focus message composer").await;
    let summary = "Release review · You mentioned this session · Please review @Room reviewer";
    assert!(desktop.controls(summary).is_empty());
    desktop.press("Trajectory").await;
    desktop.press("Inspect User").await;
    desktop
        .press("Release review · You mentioned this session")
        .await;
    desktop.press(summary).await;
    desktop
        .control("Release review · You mentioned this session")
        .await;
    desktop
        .press("Open source conversation beside this one")
        .await;
    let _split = desktop.control("Close side pane").await;
    let _mention = desktop.control("Mention a session").await;
    desktop
        .until("Room history did not appear in the right pane", || {
            (desktop.controls("Reply to message").len() == 3).then_some(())
        })
        .await;
    desktop.artifact("room-source-split");
    desktop.press("Close side pane").await;
    final_reply.finish().await;
    fixture.idle(&desktop.client, &fixture.session).await;
    desktop.press("Focus message composer").await;
    desktop.expect_text("PRIVATE_AGENT_DRAFT").await;
    // Closing the docked Trajectory inspector restores the sidebar that
    // auto-collapsed at 1120px width.
    desktop.press("Close record details").await;
    let row = desktop
        .until("restored sidebar did not uncover NSH real Agent", || {
            let [row] = desktop.controls("Open conversation NSH real Agent")[..] else {
                return None;
            };
            let [composer] = desktop.controls("Focus message composer")[..] else {
                return None;
            };
            (composer.left() > row.right()).then_some(row)
        })
        .await;
    desktop.click_at(row.center(), MouseButton::Right);
    desktop.press("Open to the side").await;
    desktop
        .until("agent split did not show the conversation composer", || {
            (desktop.controls("Focus message composer").len() == 2).then_some(())
        })
        .await;
    desktop.press("Close side pane").await;
    desktop.close().await;
    fixture.finish().await;
}

pub(super) async fn desktop_room_scheduled_messages_panel_and_editor() {
    let fixture = Fixture::open().await;
    let client = fixture.client().await;
    let helper = mutate(
        &client,
        "create",
        json!({
            "title": "Release helper", "labels": [],
            "workspace": {"kind": "session", "sessionId": fixture.session},
            "backend": {
                "kind": "model",
                "connectionId": fixture.selection["connectionId"],
                "modelId": fixture.selection["modelId"],
            },
        }),
    )
    .await;
    assert_eq!(helper["kind"], "created", "{helper}");
    let helper_id = helper["session"]["id"].as_str().unwrap().to_owned();
    let room = mutate(
        &client,
        "create",
        json!({
            "kind": "room", "title": "Release planning group", "labels": [],
            "workspace": {"kind": "session", "sessionId": fixture.session},
        }),
    )
    .await;
    assert_eq!(room["kind"], "created", "{room}");
    let room_id = room["session"]["id"].as_str().unwrap().to_owned();
    let added = mutate(
        &client,
        "roomManage",
        json!({
            "sessionId": room_id,
            "action": {"kind": "add_members", "memberSessionIds": [helper_id]},
        }),
    )
    .await;
    assert!(added.is_object(), "{added}");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let blocked_room = mutate(
        &client,
        "create",
        json!({
            "kind": "room", "title": "Blocked planning group", "labels": [],
            "workspace": {"kind": "session", "sessionId": fixture.session},
            "layout": {
                "primary": "watch",
                "spaces": [
                    {"id": "watch", "package": "maka.notes", "entry": "main", "config": {}, "authority": "home"}
                ],
                "bindings": [],
            },
        }),
    )
    .await;
    assert_eq!(blocked_room["kind"], "created", "{blocked_room}");
    let blocked_room_id = blocked_room["session"]["id"].as_str().unwrap().to_owned();
    let blocked = mutate(
        &client,
        "schedule",
        json!({
            "kind": "create",
            "input": {
                "timezone": "UTC",
                "misfire": "skip",
                "task": {
                    "title": "Blocked release reminder",
                    "intentBody": "This Room has no Chat mounted.",
                    "schedule": {"kind": "once", "runAt": now + 3_600_000},
                    "effect": {"kind": "room_message", "roomId": blocked_room_id},
                },
            },
        }),
    )
    .await;
    assert_eq!(blocked["kind"], "committed", "{blocked}");
    let blocked_task = blocked["taskId"].as_str().unwrap().to_owned();
    let revision = blocked["revision"].as_u64().unwrap();
    let triggered = mutate(
        &client,
        "schedule",
        json!({"kind": "trigger_now", "taskId": blocked_task, "revision": revision}),
    )
    .await;
    assert_eq!(triggered["kind"], "committed", "{triggered}");
    for _ in 0..200 {
        let detail = client
            .query(
                "agent",
                "schedules",
                json!({"kind": "get", "taskId": blocked_task}),
            )
            .await
            .unwrap();
        if detail["detail"]["task"]["runs"][0]["outcome"] == "blocked" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    client.close().await.unwrap();

    let desktop = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1280),
            nsh_terminal::DevicePixels(900),
        ),
        nsh_core::platform::Appearance::Dark,
    )
    .await;
    desktop
        .press_until("Release planning group", "Mention a session")
        .await;
    desktop.press("Scheduled").await;
    desktop.control("New").await;
    let previous = desktop.platform.text_input_target();
    desktop.press("New").await;
    desktop.control("Save").await;
    desktop.target_after(previous).await;
    desktop
        .type_text("Please review the release checklist before standup.")
        .await;
    desktop.control("@Release helper").await;
    desktop.press("@Release helper").await;
    let settle = std::time::Instant::now();
    desktop
        .until("scheduled message editor settle", || {
            (settle.elapsed() >= Duration::from_millis(350)).then_some(())
        })
        .await;
    desktop.artifact("room-schedule-editor");
    desktop.press("Save").await;
    desktop
        .until(
            "created scheduled message did not appear in the Room panel",
            || {
                (desktop.controls("Save").is_empty() && !desktop.controls("Pause").is_empty())
                    .then_some(())
            },
        )
        .await;
    let settle = std::time::Instant::now();
    desktop
        .until("Room scheduled tab indicator settle", || {
            (settle.elapsed() >= Duration::from_millis(350)).then_some(())
        })
        .await;
    desktop.artifact("room-scheduled-panel");

    desktop.press("Pause").await;
    desktop
        .until(
            "pausing the scheduled message did not update the Room panel",
            || (!desktop.controls("Resume").is_empty()).then_some(()),
        )
        .await;
    desktop.press("Resume").await;
    desktop
        .until(
            "resuming the scheduled message did not update the Room panel",
            || {
                (desktop.controls("Resume").is_empty() && !desktop.controls("Pause").is_empty())
                    .then_some(())
            },
        )
        .await;

    let previous = desktop.platform.text_input_target();
    desktop.press("Edit").await;
    desktop.control("Save").await;
    desktop.target_after(previous).await;
    desktop
        .type_text("Updated release checklist after standup.")
        .await;
    desktop.press("Save").await;
    desktop
        .until(
            "saving the scheduled message edit did not close the editor",
            || {
                (desktop.controls("Save").is_empty() && !desktop.controls("Pause").is_empty())
                    .then_some(())
            },
        )
        .await;
    let previous = desktop.platform.text_input_target();
    desktop.press("Edit").await;
    desktop.control("Save").await;
    desktop.target_after(previous).await;
    desktop
        .expect_text("Updated release checklist after standup.")
        .await;
    desktop.press("Cancel").await;
    desktop
        .until(
            "scheduled message editor did not close after cancel",
            || desktop.controls("Save").is_empty().then_some(()),
        )
        .await;

    desktop.press("Delete").await;
    desktop.control("Cancel").await;
    desktop.press("Delete").await;
    desktop
        .until("deleting the scheduled message did not remove it", || {
            (desktop.controls("Delete").is_empty()
                && desktop.controls("Edit").is_empty()
                && desktop.controls("Pause").is_empty())
            .then_some(())
        })
        .await;

    let previous = desktop.platform.text_input_target();
    desktop.press("New").await;
    desktop.control("Save").await;
    desktop.target_after(previous).await;
    desktop
        .type_text("Weekly release reminder for the group.")
        .await;
    desktop.press("Save").await;
    desktop
        .until(
            "second scheduled message did not appear in the Room panel",
            || {
                (desktop.controls("Save").is_empty() && !desktop.controls("Pause").is_empty())
                    .then_some(())
            },
        )
        .await;

    desktop.press("Automations").await;
    desktop.control("New automation").await;
    desktop.control("Active").await;
    let settle = std::time::Instant::now();
    desktop
        .until("Automations overview settle", || {
            (settle.elapsed() >= Duration::from_millis(800)).then_some(())
        })
        .await;
    desktop.artifact("automations-room-scheduled-overview");
    desktop.press("Finished").await;
    desktop.control("Blocked release reminder").await;
    let settle = std::time::Instant::now();
    desktop
        .until("Automations blocked row settle", || {
            (settle.elapsed() >= Duration::from_millis(350)).then_some(())
        })
        .await;
    desktop.artifact("automations-room-scheduled-blocked");
    desktop.close().await;

    let light = Desktop::open_at(
        &fixture,
        &fixture.address,
        size(
            nsh_terminal::DevicePixels(1280),
            nsh_terminal::DevicePixels(900),
        ),
        nsh_core::platform::Appearance::Light,
    )
    .await;
    light
        .press_until("Release planning group", "Mention a session")
        .await;
    light.press("Scheduled (1)").await;
    light.control("Pause").await;
    let settle = std::time::Instant::now();
    light
        .until("light Room scheduled tab settle", || {
            (settle.elapsed() >= Duration::from_millis(350)).then_some(())
        })
        .await;
    light.artifact("room-scheduled-panel-light");
    light.close().await;
    fixture.finish().await;
}

pub(super) async fn desktop_room_default_responder_switches_routes_and_renders() {
    let room_reply = "Default Agent routed reply.";
    let mut fixture = Fixture::open_with_configuration(
        Options {
            session_tools: true,
            ..Options::default()
        },
        |config, _| config["agent"]["toolDiscovery"] = json!(false),
    )
    .await;
    let client = fixture.client().await;
    let mut members = Vec::new();
    for title in ["Room reviewer", "Release helper"] {
        let created = mutate(
            &client,
            "create",
            json!({
                "title": title,
                "labels": [],
                "workspace": {"kind": "session", "sessionId": fixture.session},
                "backend": {
                    "kind": "model",
                    "connectionId": fixture.selection["connectionId"],
                    "modelId": fixture.selection["modelId"],
                }
            }),
        )
        .await;
        assert_eq!(created["kind"], "created", "{created}");
        members.push(created["session"]["id"].as_str().unwrap().to_owned());
    }
    let room = mutate(
        &client,
        "create",
        json!({
            "kind": "room",
            "title": "Release review",
            "labels": [],
            "workspace": {"kind": "session", "sessionId": fixture.session},
        }),
    )
    .await;
    assert_eq!(room["kind"], "created", "{room}");
    let room_id = room["session"]["id"].as_str().unwrap().to_owned();
    let added = mutate(
        &client,
        "roomManage",
        json!({
            "sessionId": room_id,
            "action": {"kind": "add_members", "memberSessionIds": members},
        }),
    )
    .await;
    assert_eq!(added["kind"], "members_added", "{added}");
    let seed = mutate(
        &client,
        "send",
        json!({
            "sessionId": room_id,
            "message": "Kickoff checklist is ready for review.",
        }),
    )
    .await;
    assert_eq!(seed["kind"], "posted", "{seed}");
    client.close().await.unwrap();

    let reviewer_id = members[0].clone();
    let helper_id = members[1].clone();
    let gate = ReplyGate::list(fixture.directory.path(), fixture.address.clone());
    let dimensions = size(
        nsh_terminal::DevicePixels(1080),
        nsh_terminal::DevicePixels(700),
    );
    async fn settle(desktop: &Desktop) {
        let start = std::time::Instant::now();
        desktop
            .until("overlay settle", || {
                (start.elapsed() >= Duration::from_millis(280)).then_some(())
            })
            .await;
    }

    for (theme_name, appearance) in [
        ("light", nsh_core::platform::Appearance::Light),
        ("dark", nsh_core::platform::Appearance::Dark),
    ] {
        let client = fixture.client().await;
        mutate(
            &client,
            "roomManage",
            json!({
                "sessionId": room_id,
                "action": {"kind": "set_default_responder", "memberSessionId": null},
            }),
        )
        .await;
        client.close().await.unwrap();

        let desktop = Desktop::open_at(&fixture, &gate.address, dimensions, appearance).await;
        let room_row = desktop
            .until("Release review row did not appear", || {
                desktop
                    .controls("Release review")
                    .into_iter()
                    .next()
                    .or_else(|| {
                        desktop
                            .controls("Release review, unread")
                            .into_iter()
                            .next()
                    })
            })
            .await;
        desktop.press_at(room_row.center());
        desktop.control("Default Agent").await;
        settle(&desktop).await;
        desktop.artifact(&format!("room-default-owner-unset-{theme_name}"));

        desktop.press("Default Agent").await;
        let none_opt = desktop.control("No default Agent").await;
        settle(&desktop).await;
        desktop.artifact(&format!("room-default-owner-dropdown-{theme_name}"));

        let reviewer_opt = desktop
            .until("Room reviewer option did not appear", || {
                desktop
                    .controls("Room reviewer")
                    .into_iter()
                    .find(|control| {
                        control.left() >= none_opt.left() - px(20.0)
                            && control.top() >= none_opt.bottom()
                    })
            })
            .await;
        desktop.press_at(reviewer_opt.center());
        desktop.control("Default: Room reviewer").await;
        settle(&desktop).await;
        desktop.artifact(&format!("room-default-owner-set-{theme_name}"));

        if theme_name == "light" {
            focus_room(&desktop).await;
            desktop.paste("Check the release notes").await;
            desktop.expect_text("Check the release notes").await;
            desktop.press("Send message").await;
            let posts = room_messages(&desktop, &room_id, 2).await;
            assert_eq!(posts[1]["mentions"].as_array().unwrap().len(), 0);
            assert_eq!(posts[1]["deliveries"][0]["sessionId"], reviewer_id);

            let request = desktop.request(&mut fixture).await;
            request
                .tool_call(
                    "SessionSend",
                    json!({
                        "sessionId": room_id,
                        "replyTo": posts[1]["id"],
                        "message": room_reply,
                    }),
                )
                .await;
            let mut final_reply = desktop.request(&mut fixture).await;
            final_reply.delta("Posted reply to room.").await;
            final_reply.finish().await;

            let posts = room_messages(&desktop, &room_id, 3).await;
            assert_eq!(posts[2]["content"]["text"], room_reply);
            settle(&desktop).await;
            desktop.artifact("room-default-owner-routed-light");
        }

        focus_room(&desktop).await;
        let mention_btn = desktop.control("Mention a session").await;
        desktop.press_at(mention_btn.center());
        let helper_opt = desktop
            .until("Release helper mention option did not appear", || {
                desktop
                    .controls("Release helper")
                    .into_iter()
                    .find(|control| {
                        control.left() >= mention_btn.left() - px(40.0)
                            && control.bottom() <= mention_btn.top()
                            && control.top() >= mention_btn.top() - px(280.0)
                    })
            })
            .await;
        desktop.press_at(helper_opt.center());
        let expected_mention = format!("[@Release helper](maka://session/{helper_id}) ");
        desktop
            .wait(
                "the selected mention did not reach the room draft",
                super::super::support::wait_draft(&desktop.client, &room_id, &expected_mention),
            )
            .await;
        desktop.paste("please check the changelog").await;
        desktop
            .wait(
                "the mention override text did not reach the room draft",
                super::super::support::wait_draft(
                    &desktop.client,
                    &room_id,
                    &format!("{expected_mention}please check the changelog"),
                ),
            )
            .await;
        settle(&desktop).await;
        desktop.artifact(&format!("room-default-owner-overridden-{theme_name}"));

        desktop.key("a", true);
        desktop.key("backspace", false);
        desktop
            .wait(
                "clearing the mention override draft did not persist",
                super::super::support::wait_draft(&desktop.client, &room_id, ""),
            )
            .await;
        settle(&desktop).await;

        desktop.press("Room members").await;
        desktop.control("Remove as default Agent").await;
        settle(&desktop).await;
        desktop.artifact(&format!("room-default-members-modal-{theme_name}"));
        desktop.key("escape", false);
        desktop.close().await;
    }

    if std::env::var_os("MAKA_UI_ARTIFACT_DIR").is_some() {
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap()
            .to_path_buf();
        let preview_entry = fixture.directory.path().join("guest-default-preview.tsx");
        let workbench_app = repo_root.join("products/maka/workbench/app");
        let maka_ui = repo_root.join("packages/maka-ui/src/index.ts");
        let preview_tsx = format!(
            r#"import {{ mount, View }} from 'nsh';
import {{ Window }} from 'nsh/desktop';
import {{ HostProvider }} from '{app}/host';
import {{ currentLocale }} from '{app}/locale';
import {{ installWorkbenchLocaleCatalog }} from '{app}/localeCatalog';
import {{ useResolvedTheme }} from '{ui}';
import {{ RoomComposer }} from '{app}/RoomComposer';

function Preview() {{
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');
  const host = {{
    session: () => null,
    query: async () => ({{ revision: 0, roles: [], writableLocations: [] }}),
    control: async () => ({{ operationId: 'op', reply: {{ receipt: {{ kind: 'recorded', outcome: {{ kind: 'returned', result: {{ kind: 'success', value: {{}} }} }} }} }} }}),
    subscribe: async () => ({{ next: () => new Promise(() => {{}}), close: async () => {{}} }}),
  }} as any;
  const members = [
    {{ sessionId: 'human', title: 'Owner', workspacePath: '', activity: 'idle', archived: false, unavailable: false }},
    {{ sessionId: 'agent_1', title: 'Room reviewer', workspacePath: '', activity: 'idle', archived: false, unavailable: false }},
  ];
  const guest = {{
    activity: 'idle' as const,
    sessionId: 'maka://root/home/session/room_1',
    membershipId: 'm_guest_1',
    title: 'Release review',
    hostName: 'Home Mac',
    homeRootId: 'a'.repeat(64),
    roomId: 'room_1',
    mode: 'collaborate' as const,
    name: 'Guest Alice',
  }};
  return (
    <HostProvider value={{host}}>
      <View style={{{{ flex: 1, backgroundColor: useResolvedTheme().colors.background, justifyContent: 'flex-end', padding: 24 }}}}>
        <RoomComposer
          guest={{guest}}
          sessionId={{guest.sessionId}}
          title={{() => 'Release review'}}
          members={{() => members}}
          defaultResponder={{() => 'agent_1'}}
          name={{(id) => (id === 'agent_1' ? 'Room reviewer' : id)}}
          resolveNames={{async () => {{}}}}
          message={{() => undefined}}
          searchSessions={{async () => []}}
          openAgent={{() => {{}}}}
          posted={{async () => {{}}}}
          preview={{() => {{}}}}
          attach={{() => {{}}}}
        />
      </View>
    </HostProvider>
  );
}}
mount(() => (<Window id="main" title="Guest Room"><Preview /></Window>));
"#,
            app = workbench_app.to_string_lossy().replace('\\', "/"),
            ui = maka_ui.to_string_lossy().replace('\\', "/"),
        );
        std::fs::write(&preview_entry, preview_tsx).unwrap();
        let out_dir = fixture.directory.path().join("guest-default-preview-out");
        let source = tokio::task::spawn_blocking(move || {
            let compiled =
                maka_ui_build::compile(&preview_entry, &out_dir, Some(&repo_root)).unwrap();
            std::fs::read_to_string(compiled.module).unwrap()
        })
        .await
        .unwrap();
        for (theme_name, appearance) in [
            ("light", nsh_core::platform::Appearance::Light),
            ("dark", nsh_core::platform::Appearance::Dark),
        ] {
            let desktop = Desktop::open_config(
                &fixture,
                &gate.address,
                size(
                    nsh_terminal::DevicePixels(760),
                    nsh_terminal::DevicePixels(260),
                ),
                appearance,
                Some((source.clone(), "en", "Mention a session")),
            )
            .await;
            settle(&desktop).await;
            desktop.artifact(&format!("room-default-guest-readonly-{theme_name}"));
            desktop.close().await;
        }
    }

    fixture.finish().await;
}
