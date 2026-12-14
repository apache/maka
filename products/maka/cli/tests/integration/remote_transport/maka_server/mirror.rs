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

use super::{
    CandidateFixture, Host, MakaServer, MakaServerClient, Sandbox, TlsTrust, command_for_in,
    invite_request, local_options, output,
};
use futures_util::FutureExt as _;
use http_body_util::{BodyExt as _, Full};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use maka_host_runtime::application::{host::Client, transport::Reply};
use maka_plugin_core::operation::{OperationCleanup, OperationOutcome, OperationResult, Receipt};
use maka_remote_transport::maka_server::{
    ApiError, HeartbeatRequest, InviteRole, MirrorActivity, MirrorApproval, MirrorApprovals,
    MirrorDelta, MirrorHistory, MirrorMessage, MirrorMessagePart, MirrorProject, MirrorPush,
    MirrorPushed, MirrorSession, MirrorSessionFilter, MirrorSessionKind, RegisteredRootId,
};
use serde_json::{Value, json};
use std::{
    convert::Infallible, future::Future, panic::AssertUnwindSafe, path::Path, sync::Arc,
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{Notify, mpsc},
    task::JoinSet,
};

const ADMIN: &str = "mirror-integration-admin";
const MAC_TEXT: &str = "orchardquill from the Mac";
const LINUX_TEXT: &str = "orchardquill from Linux";
const REPO: &str = "example.org/team/shared";
const DELETED: &str = "vanishingturn deleted plaintext punctuation #9382";
const EXCLUDED: &str = "vanishingturn opted out plaintext punctuation #7281";

#[tokio::test]
async fn transcript_pages_complete_messages_by_row_and_response_bytes() {
    let directory = tempfile::tempdir().unwrap();
    let mut options = local_options(directory.path());
    options.admin_token = Some(ADMIN.into());
    options.limits.mirror_transcript_rows = 3.try_into().unwrap();
    let byte_limit = 750;
    options.limits.mirror_transcript_bytes = byte_limit.try_into().unwrap();
    let (server, ready) = MakaServer::bind(options).await.unwrap();
    let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();
    let (root, token) = enroll_publisher(&client).await;

    let cursor = publish_history(
        &client,
        &token,
        None,
        "rows",
        vec![
            part("first", 1, 0, "first"),
            part("split", 4, 0, "hel"),
            part("split", 6, 3, "lo"),
            part("later", 9, 0, "later"),
            part("last", 11, 0, "last"),
        ],
    )
    .await;
    let first = client
        .mirror_transcript(ADMIN, &root, "rows", None, Some(1))
        .await
        .unwrap();
    assert_eq!(messages(&first), [("first", "first")]);
    let second = client
        .mirror_transcript(ADMIN, &root, "rows", first.next_cursor.as_ref(), Some(1))
        .await
        .unwrap();
    assert_eq!(messages(&second), [("split", "hello")]);
    let capped = client
        .mirror_transcript(ADMIN, &root, "rows", None, Some(30))
        .await
        .unwrap();
    assert_eq!(messages(&capped), [("first", "first"), ("split", "hello")]);
    assert_eq!(capped.next_cursor, second.next_cursor);
    let last = client
        .mirror_transcript(ADMIN, &root, "rows", second.next_cursor.as_ref(), None)
        .await
        .unwrap();
    assert_eq!(messages(&last), [("later", "later"), ("last", "last")]);
    assert!(last.next_cursor.is_none());

    // JSON escapes this one-byte character into six bytes.
    let escaped = "\u{0001}".repeat(32);
    let cursor = publish_history(
        &client,
        &token,
        Some(cursor),
        "bytes",
        vec![
            part("a", 1, 0, &escaped),
            part("b", 2, 0, &escaped),
            part("c", 3, 0, &escaped),
        ],
    )
    .await;
    let endpoint = reqwest::Url::parse(&format!(
        "{}/api/v1/mirror/sessions/{root}/bytes",
        ready.server_url.trim_end_matches('/')
    ))
    .unwrap();
    let http = reqwest::Client::new();
    let mut next = None;
    for message_id in ["a", "b", "c"] {
        let mut url = endpoint.clone();
        if let Some(cursor) = next {
            url.query_pairs_mut()
                .append_pair("cursor", &serde_json::to_string(&cursor).unwrap());
        }
        let body = http
            .get(url)
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert!(body.len() <= byte_limit);
        let page = serde_json::from_slice(&body).unwrap();
        assert_eq!(messages(&page), [(message_id, escaped.as_str())]);
        next = page.next_cursor;
        assert_eq!(next.is_none(), message_id == "c");
    }

    let cursor = publish_history(
        &client,
        &token,
        Some(cursor),
        "oversized",
        vec![
            part("short", 1, 0, "short"),
            part("oversized", 2, 0, &escaped.repeat(2)),
        ],
    )
    .await;
    let page = client
        .mirror_transcript(ADMIN, &root, "oversized", None, None)
        .await
        .unwrap();
    assert_eq!(messages(&page), [("short", "short")]);
    let error = client
        .mirror_transcript(ADMIN, &root, "oversized", page.next_cursor.as_ref(), None)
        .await
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<ApiError>().unwrap().status,
        reqwest::StatusCode::PAYLOAD_TOO_LARGE
    );

    // Other sessions' writes leave this cursor valid. A rewrite of its own history expires it.
    let same_page = client
        .mirror_transcript(ADMIN, &root, "rows", second.next_cursor.as_ref(), None)
        .await
        .unwrap();
    assert_eq!(messages(&same_page), messages(&last));
    publish_history(
        &client,
        &token,
        Some(cursor),
        "rows",
        vec![part("first", 1, 0, "edited")],
    )
    .await;
    let stale = client
        .mirror_transcript(ADMIN, &root, "rows", first.next_cursor.as_ref(), None)
        .await
        .unwrap_err();
    assert_eq!(
        stale.downcast_ref::<ApiError>().unwrap().status,
        reqwest::StatusCode::CONFLICT
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn revoked_host_cannot_change_mirror_and_retained_coverage_is_offline() {
    let directory = tempfile::tempdir().unwrap();
    let mut options = local_options(directory.path());
    options.admin_token = Some(ADMIN.into());
    let (server, ready) = MakaServer::bind(options).await.unwrap();
    let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();
    let (root, token) = enroll_publisher(&client).await;
    client
        .heartbeat(
            &token,
            &HeartbeatRequest {
                relay_urls: ready.relay_urls,
                capabilities: Vec::new(),
                since_revision: None,
            },
        )
        .await
        .unwrap();
    let cursor = publish_history(
        &client,
        &token,
        None,
        "revoked-session",
        vec![part("original", 1, 0, "revocationfixture")],
    )
    .await;
    let live = client
        .mirror_transcript(ADMIN, &root, "revoked-session", None, None)
        .await
        .unwrap();
    assert!(live.source_online);
    assert!(
        client
            .revoke_host(ADMIN, root.clone())
            .await
            .unwrap()
            .revoked
    );

    let update = MirrorPush::Update {
        previous_cursor: Some(cursor),
        cursor: uuid::Uuid::new_v4(),
        delta: Box::new(MirrorDelta {
            removed_session_ids: vec!["revoked-session".into()],
            ..Default::default()
        }),
    };
    let pushed = client.mirror_push(&token, &update).await.unwrap_err();
    let synced = client.mirror_sync(&token, Some(cursor)).await.unwrap_err();
    let read = client.mirror_projects(&token).await.unwrap_err();
    for error in [pushed, synced, read] {
        assert_eq!(
            error.downcast_ref::<ApiError>().unwrap().status,
            reqwest::StatusCode::UNAUTHORIZED
        );
    }

    let projects = client.mirror_projects(ADMIN).await.unwrap();
    let sessions = client
        .mirror_sessions(ADMIN, &MirrorSessionFilter::default())
        .await
        .unwrap();
    let search = client
        .mirror_search(ADMIN, "revocationfixture", None)
        .await
        .unwrap();
    let transcript = client
        .mirror_transcript(ADMIN, &root, "revoked-session", None, None)
        .await
        .unwrap();
    for coverage in [&projects.coverage, &sessions.coverage, &search.coverage] {
        let [source] = &coverage[..] else {
            panic!("expected one mirror source")
        };
        assert_eq!(source.root_id, root);
        assert_eq!(source.mirror_enabled, Some(true));
        assert!(!source.online);
    }
    let [project] = &projects.projects[..] else {
        panic!("expected mirrored project")
    };
    let [checkout] = &project.checkouts[..] else {
        panic!("expected mirrored checkout")
    };
    assert_eq!(checkout.project.project_id, "fixture-project");
    assert!(!checkout.source.online);
    let [session] = &sessions.sessions[..] else {
        panic!("expected mirrored session")
    };
    let [hit] = &search.hits[..] else {
        panic!("expected mirrored search hit")
    };
    assert_eq!(session.session.session_id, "revoked-session");
    assert_eq!(hit.session_id, "revoked-session");
    assert_eq!(messages(&transcript), [("original", "revocationfixture")]);
    assert!(!transcript.source_online);
    server.shutdown().await.unwrap();
}

async fn enroll_publisher(client: &MakaServerClient) -> (RegisteredRootId, String) {
    let invite = client
        .invite(ADMIN, &invite_request(InviteRole::Host))
        .await
        .unwrap();
    let root: RegisteredRootId = "a".repeat(64).parse().unwrap();
    let identity = maka_remote_pairing::DeviceIdentity::generate().unwrap();
    let host = client
        .join_host(&invite.token, &identity, root.clone(), "Publisher".into())
        .await
        .unwrap();
    (root, host.host_token)
}

pub(super) async fn publish_history(
    client: &MakaServerClient,
    token: &str,
    previous_cursor: Option<uuid::Uuid>,
    session: &str,
    messages: Vec<MirrorMessagePart>,
) -> uuid::Uuid {
    let cursor = uuid::Uuid::new_v4();
    let push = MirrorPush::Update {
        previous_cursor,
        cursor,
        delta: Box::new(MirrorDelta {
            projects: vec![MirrorProject {
                project_id: "fixture-project".into(),
                name: "Fixture Project".into(),
                path: None,
                repo_identity: None,
                updated_at_ms: 100,
            }],
            sessions: vec![MirrorSession {
                session_id: session.into(),
                project_id: Some("fixture-project".into()),
                title: "Fixture Session".into(),
                kind: MirrorSessionKind::Agent,
                activity: MirrorActivity::Idle,
                archived: false,
                pending_approvals_count: 0,
                updated_at_ms: 100,
            }],
            history: Some(MirrorHistory {
                session_id: session.into(),
                messages,
                truncate_after: None,
                source_digest: None,
            }),
            ..Default::default()
        }),
    };
    assert!(
        matches!(client.mirror_push(token, &push).await.unwrap(), MirrorPushed::Applied {cursor: accepted} if accepted == cursor)
    );
    cursor
}

pub(super) fn part(id: &str, sequence: u64, offset: u64, body: &str) -> MirrorMessagePart {
    MirrorMessagePart {
        offset,
        message: MirrorMessage {
            message_id: id.into(),
            sequence,
            role: "user".into(),
            body_text: body.into(),
            created_at_ms: None,
        },
    }
}

fn messages(
    transcript: &maka_remote_transport::maka_server::MirrorTranscript,
) -> Vec<(&str, &str)> {
    transcript
        .messages
        .iter()
        .map(|message| (message.message_id.as_str(), message.body_text.as_str()))
        .collect()
}

#[tokio::test]
async fn mirror_approval_snapshots_follow_the_host_cursor() {
    let directory = tempfile::tempdir().unwrap();
    let mut options = local_options(directory.path());
    options.admin_token = Some(ADMIN.into());
    let (server, ready) = MakaServer::bind(options).await.unwrap();
    let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();
    let (id, token) = enroll_publisher(&client).await;
    let cursor = uuid::Uuid::new_v4();
    let waiting = MirrorPush::Update {
        previous_cursor: None,
        cursor,
        delta: Box::new(MirrorDelta {
            sessions: vec![MirrorSession {
                session_id: "approval-session".into(),
                project_id: None,
                title: "Waiting for review".into(),
                kind: MirrorSessionKind::Agent,
                activity: MirrorActivity::Waiting,
                archived: false,
                pending_approvals_count: 1,
                updated_at_ms: 100,
            }],
            approvals: Some(MirrorApprovals {
                session_id: "approval-session".into(),
                entries: vec![MirrorApproval {
                    request_id: "request-one".into(),
                    summary: "Approve demo.run".into(),
                    created_at_ms: 99,
                }],
            }),
            ..Default::default()
        }),
    };
    for _ in 0..2 {
        assert!(
            matches!(client.mirror_push(&token, &waiting).await.unwrap(),
            MirrorPushed::Applied { cursor: accepted } if accepted == cursor)
        );
    }
    let transcript = client
        .mirror_transcript(ADMIN, &id, "approval-session", None, None)
        .await
        .unwrap();
    assert_eq!(transcript.entry.session.pending_approvals_count, 1);
    let [request] = &transcript.pending_approvals[..] else {
        panic!("{transcript:?}")
    };
    assert_eq!(
        (
            &*request.request_id,
            &*request.summary,
            request.created_at_ms
        ),
        ("request-one", "Approve demo.run", 99)
    );

    let next = uuid::Uuid::new_v4();
    let settled = MirrorPush::Update {
        previous_cursor: Some(cursor),
        cursor: next,
        delta: Box::new(MirrorDelta {
            approvals: Some(MirrorApprovals {
                session_id: "approval-session".into(),
                entries: Vec::new(),
            }),
            ..Default::default()
        }),
    };
    assert!(
        matches!(client.mirror_push(&token, &settled).await.unwrap(),
        MirrorPushed::Applied { cursor: accepted } if accepted == next)
    );
    assert!(
        matches!(client.mirror_push(&token, &waiting).await.unwrap(),
        MirrorPushed::CursorMismatch { cursor: Some(current) } if current == next)
    );
    let transcript = client
        .mirror_transcript(ADMIN, &id, "approval-session", None, None)
        .await
        .unwrap();
    assert_eq!(transcript.entry.session.pending_approvals_count, 0);
    assert!(transcript.pending_approvals.is_empty());
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn mirror_joined_host_quits_while_server_stalls_heartbeat_and_offline_notice() {
    let sandbox = Sandbox::new().await.unwrap();
    let mut fixture = CandidateFixture::new(sandbox.root.clone());
    let bin = crate::maka_executable();
    let server_dir = tempfile::tempdir().unwrap();
    let mut options = local_options(server_dir.path());
    options.admin_token = Some(ADMIN.into());
    let (server, ready) = MakaServer::bind(options).await.unwrap();
    let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();
    join(&bin, &sandbox, &client, "Stalled Host", true).await;
    server.shutdown().await.unwrap();

    let listener = TcpListener::bind(ready.api_http_addr.unwrap())
        .await
        .unwrap();
    let heartbeat = Arc::new(Notify::new());
    let offline = Arc::new(Notify::new());
    let _http = test_http(listener, {
        let heartbeat = heartbeat.clone();
        let offline = offline.clone();
        move |request| {
            let heartbeat = heartbeat.clone();
            let offline = offline.clone();
            async move {
                match request.uri().path() {
                    "/api/v1/hosts/heartbeat" => heartbeat.notify_one(),
                    "/api/v1/hosts/offline" => offline.notify_one(),
                    _ => {}
                }
                std::future::pending().await
            }
        }
    });
    let mut host = spawn_isolated(&bin, &sandbox);
    let outcome = AssertUnwindSafe(async {
        let (mut local, address) = host.ready().await.unwrap();
        assert!(address.starts_with(sandbox.directory.path()));
        tokio::time::timeout(Duration::from_secs(5), heartbeat.notified())
            .await
            .expect("Host sent an in-flight heartbeat");
        tokio::time::timeout(Duration::from_secs(3), host.quit(&mut local))
            .await
            .expect("stalled Server delayed local Host shutdown")
            .unwrap();
        assert!(!address.exists());
        tokio::time::timeout(Duration::from_secs(1), offline.notified())
            .await
            .expect("Host attempted its offline notice");
    })
    .catch_unwind()
    .await;
    host.cleanup().await.unwrap();
    assert!(fixture.cleanup());
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

#[tokio::test]
async fn mirror_keeps_offline_transcripts_purges_private_rows_and_rebuilds_from_live_hosts() {
    let a = Sandbox::new().await.unwrap();
    let b = Sandbox::new().await.unwrap();
    let mut mac_fixture = CandidateFixture::new(a.root.clone());
    let mut linux_fixture = CandidateFixture::new(b.root.clone());
    let server_dir = tempfile::tempdir().unwrap();
    let server_path = server_dir.path();
    let bin = crate::maka_executable();
    let mut options = local_options(server_path);
    options.admin_token = Some(ADMIN.into());
    let (server, ready) = MakaServer::bind(options).await.unwrap();
    let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();
    let (_proxy, proxy_addr, mut history_pushes) = observe_history_pushes(&client).await;
    let mac_api = MakaServerClient::new(&proxy_addr, TlsTrust::System).unwrap();
    let mac = join(&bin, &a, &mac_api, "Mac", false).await;
    let ((), ()) = tokio::join!(
        checkout(
            &a.workspace,
            "https://user:secret@example.org/team/shared.git?token=hidden"
        ),
        checkout(&b.workspace, "git@example.org:team/shared.git"),
    );
    let mut first = spawn_isolated(&bin, &a);
    let mut second = spawn_isolated(&bin, &b);
    let outcome =
        AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(150), async {
            let (first_ready, second_ready) = tokio::join!(first.ready(), second.ready());
            let (mut mac_client, mac_socket) = first_ready.unwrap();
            let (mut linux_client, linux_socket) = second_ready.unwrap();
            assert!(mac_socket.starts_with(a.directory.path()));
            assert!(linux_socket.starts_with(b.directory.path()));
            let linux = join(&bin, &b, &client, "Linux", false).await;
            let (mac_project, linux_project) = tokio::join!(
                project(&mac_client, &a.workspace),
                project(&linux_client, &b.workspace),
            );
            let (mac_room, linux_room) = tokio::join!(
                room(
                    &mac_client,
                    &a.workspace,
                    &mac_project,
                    "Mac notes",
                    false,
                    &[],
                    MAC_TEXT
                ),
                room(
                    &linux_client,
                    &b.workspace,
                    &linux_project,
                    "Linux notes",
                    false,
                    &[],
                    LINUX_TEXT
                ),
            );
            let private = room(
                &linux_client,
                &b.workspace,
                &linux_project,
                "secretincognito",
                true,
                &[],
                "orchardquill secretincognito",
            )
            .await;
            let opted_out = room(
                &linux_client,
                &b.workspace,
                &linux_project,
                "secretoptout",
                false,
                &["mirror:off"],
                "orchardquill secretoptout",
            )
            .await;
            let removed = room(
                &linux_client,
                &b.workspace,
                &linux_project,
                "Delete me",
                false,
                &[],
                DELETED,
            )
            .await;
            let later_private = room(
                &linux_client,
                &b.workspace,
                &linux_project,
                "Hide me later",
                false,
                &[],
                EXCLUDED,
            )
            .await;

            eventually(|| async {
                let search = client
                    .mirror_search(ADMIN, "orchardquill", None)
                    .await
                    .unwrap();
                let projects = client.mirror_projects(ADMIN).await.unwrap();
                let transient = client
                    .mirror_search(ADMIN, "vanishingturn", None)
                    .await
                    .unwrap();
                if !(search.hits.len() == 2
                    && projects
                        .projects
                        .first()
                        .is_some_and(|p| p.checkouts.len() == 2)
                    && transient.hits.len() == 2
                    && search.coverage.iter().all(|host| host.online))
                {
                    return None;
                }
                for id in [&linux_room, &removed, &later_private] {
                    let transcript = client
                        .mirror_transcript(ADMIN, &linux, id, None, None)
                        .await
                        .ok()?;
                    let last = transcript.messages.last()?;
                    if last
                        .created_at_ms
                        .is_some_and(|at| transcript.entry.session.updated_at_ms < at)
                    {
                        return None;
                    }
                }
                Some(())
            })
            .await;

            assert!(mirror_file_contains(server_path, DELETED).await);
            assert!(mirror_file_contains(server_path, EXCLUDED).await);

            let invite = client
                .invite(ADMIN, &invite_request(InviteRole::Device))
                .await
                .unwrap();
            let device = client
                .join_device(
                    &invite.token,
                    &maka_remote_pairing::DeviceIdentity::generate().unwrap(),
                    "Reader".into(),
                )
                .await
                .unwrap();
            let device_token = device.device_token;
            assert!(
                client
                    .mirror_search("invalid-token", "orchardquill", None)
                    .await
                    .is_err()
            );
            assert!(
                client
                    .mirror_push(
                        &device_token,
                        &maka_remote_transport::maka_server::MirrorPush::Disable {
                            previous_cursor: None
                        }
                    )
                    .await
                    .is_err()
            );

            let filter = MirrorSessionFilter {
                repo_identity: Some(REPO.into()),
                root_id: Some(linux.clone()),
                limit: Some(1),
                cursor: None,
            };
            let page = client
                .mirror_sessions(&device_token, &filter)
                .await
                .unwrap();
            assert_eq!(page.sessions.len(), 1);
            let global_filter = MirrorSessionFilter { limit: Some(1), ..Default::default() };
            let global = client.mirror_sessions(&device_token, &global_filter).await.unwrap();
            let revision = session_revision(&mac_client, &mac_room).await;
            let renamed = call(&mac_client, "metadata", json!({
                "sessionId": mac_room, "expectedRevision": revision,
                "title": "Mac notes renamed", "labels": [],
            })).await;
            assert_eq!(renamed["kind"], "committed", "{renamed}");
            eventually(|| async {
                let transcript = client.mirror_transcript(&device_token, &mac, &mac_room, None, None).await.unwrap();
                (transcript.entry.session.title == "Mac notes renamed").then_some(())
            }).await;
            let second_page = client
                .mirror_sessions(
                    &device_token,
                    &MirrorSessionFilter {
                        cursor: page.next_cursor.clone(),
                        repo_identity: filter.repo_identity.clone(),
                        root_id: filter.root_id.clone(),
                        ..filter
                    },
                )
                .await
                .unwrap();
            assert_eq!(second_page.sessions.len(), 1);
            assert_ne!(
                page.sessions[0].session.session_id,
                second_page.sessions[0].session.session_id
            );
            let stale_global = client.mirror_sessions(&device_token, &MirrorSessionFilter {
                cursor: global.next_cursor,
                ..global_filter
            }).await.unwrap_err();
            assert!(stale_global.to_string().contains("409"), "{stale_global}");
            let reordered = &second_page.sessions[0].session.session_id;
            post(&linux_client, reordered, "Moved up in the mirror timeline").await;
            eventually(|| async {
                let page = client.mirror_sessions(&device_token, &filter).await.unwrap();
                (page.sessions[0].session.session_id == *reordered).then_some(())
            }).await;
            let stale = client.mirror_sessions(&device_token, &MirrorSessionFilter {
                cursor: page.next_cursor,
                ..filter
            }).await.unwrap_err();
            assert!(stale.to_string().contains("409") && stale.to_string().contains("cursor expired"), "{stale}");

            for id in [&private, &opted_out] {
                assert!(
                    client
                        .mirror_transcript(&device_token, &linux, id, None, None)
                        .await
                        .unwrap_err()
                        .to_string()
                        .contains("404")
                );
            }
            for query in ["secretincognito", "secretoptout", "\" NEAR( : *"] {
                assert!(
                    client
                        .mirror_search(&device_token, query, None)
                        .await
                        .unwrap()
                        .hits
                        .is_empty()
                );
            }

            let revision = session_revision(&linux_client, &removed).await;
            let deletion = call(
                &linux_client,
                "changeSession",
                json!({
                    "sessionId":removed, "action":"remove", "expectedRevision":revision,
                }),
            )
            .await;
            assert_eq!(deletion["kind"], "removed", "{deletion}");
            let config = b.root.join("mirror.json");
            let updated = b.root.join("mirror.json.tmp");
            tokio::fs::write(
                &updated,
                serde_json::to_vec(&json!({"excludedSessionIds":[later_private]})).unwrap(),
            )
            .await
            .unwrap();
            tokio::fs::rename(updated, config).await.unwrap();
            eventually(|| async {
                let hits = client
                    .mirror_search(&device_token, "vanishingturn", None)
                    .await
                    .unwrap()
                    .hits;
                hits.is_empty().then_some(())
            })
            .await;
            assert!(!mirror_file_contains(server_path, DELETED).await);
            assert!(!mirror_file_contains(server_path, EXCLUDED).await);
            for id in [&removed, &later_private] {
                assert!(
                    client
                        .mirror_transcript(&device_token, &linux, id, None, None)
                        .await
                        .unwrap_err()
                        .to_string()
                        .contains("404")
                );
            }

            let revision_message = post(&linux_client, &linux_room, "outdatedquill").await;
            eventually(|| async {
                (!client.mirror_search(&device_token, "outdatedquill", None).await.unwrap().hits.is_empty())
                    .then_some(())
            }).await;
            let edit = call(&linux_client, "roomManage", json!({
                "sessionId": linux_room,
                "action": {"kind": "edit_message", "messageId": revision_message, "text": "editedquill"}
            })).await;
            assert_eq!(edit["kind"], "message_updated", "{edit}");
            assert_eq!(edit["message"]["content"]["text"], "editedquill");
            eventually(|| async {
                let old = client.mirror_search(&device_token, "outdatedquill", None).await.unwrap();
                let new = client.mirror_search(&device_token, "editedquill", None).await.unwrap();
                (old.hits.is_empty() && new.hits.len() == 1).then_some(())
            }).await;
            let delete = call(&linux_client, "roomManage", json!({
                "sessionId": linux_room,
                "action": {"kind": "delete_message", "messageId": revision_message}
            })).await;
            assert_eq!(delete["kind"], "message_updated", "{delete}");
            assert!(delete["message"]["deletedAt"].is_u64());
            eventually(|| async {
                let search = client.mirror_search(&device_token, "editedquill", None).await.unwrap();
                search.hits.is_empty().then_some(())
            }).await;

            let long = format!("{} endofhistory", "exact full body ".repeat(5000));
            while history_pushes.try_recv().is_ok() {}
            let topic = call(&mac_client, "roomManage", json!({
                "sessionId": mac_room, "action": {"kind": "set_topic", "topic": "New topic"}
            })).await;
            assert_eq!(topic, json!({"kind": "topic_updated", "topic": "New topic"}));
            let before = client.mirror_transcript(&device_token, &mac, &mac_room, None, None).await.unwrap();
            let reply = call(&mac_client, "send", json!({
                "sessionId": mac_room, "replyTo": before.messages[0].message_id, "message": long,
            })).await;
            assert_eq!(reply["kind"], "posted", "{reply}");
            let appended = reply["messageId"].as_str().unwrap();
            eventually(|| async {
                let transcript = client
                    .mirror_transcript(&device_token, &mac, &mac_room, None, None)
                    .await
                    .unwrap();
                (transcript.messages.len() == 2 && transcript.messages[1].body_text == long).then_some(())
            })
            .await;

            let parts: Vec<_> = std::iter::from_fn(|| history_pushes.try_recv().ok())
                .filter(|page| page.session_id == mac_room)
                .flat_map(|page| page.messages)
                .collect();
            assert_eq!(parts.len(), 2, "topic changes must not republish previous messages");
            assert!(parts.iter().all(|part| part.message.message_id == appended));

            first.retire(&mut mac_client, &mac_socket).await.unwrap();
            let projects = client.mirror_projects(&device_token).await.unwrap();
            let [project] = &projects.projects[..] else {
                panic!("{projects:?}")
            };
            assert_eq!(project.repo_identity.as_deref(), Some(REPO));
            assert_eq!(project.checkouts.len(), 2);
            assert!(
                project
                    .checkouts
                    .iter()
                    .any(|site| site.source.root_id == mac && !site.source.online)
            );
            assert!(
                project
                    .checkouts
                    .iter()
                    .any(|site| site.source.root_id == linux && site.source.online)
            );
            let transcript = client
                .mirror_transcript(&device_token, &mac, &mac_room, None, None)
                .await
                .unwrap();
            assert!(transcript.read_only_mirror);
            assert!(!transcript.source_online);
            assert!(transcript.last_synced_at_ms > 0);
            assert_eq!(
                transcript
                    .messages
                    .iter()
                    .map(|message| message.body_text.as_str())
                    .collect::<Vec<_>>(),
                [MAC_TEXT, &long]
            );
            let search = client
                .mirror_search(&device_token, "orchardquill", None)
                .await
                .unwrap();
            assert!(search.hits.iter().any(|hit| hit.root_id == mac
                && hit.session_id == mac_room
                && hit.kind == MirrorSessionKind::Room
                && hit.snippet.contains("[orchardquill]")));
            assert!(
                search
                    .hits
                    .iter()
                    .any(|hit| hit.root_id == linux && hit.session_id == linux_room)
            );
            assert!(search.coverage.iter().any(|host| host.root_id == mac
                && !host.online
                && host.last_synced_at_ms.is_some()));
            assert!(search.coverage.iter().any(|host| host.root_id == linux
                && host.online
                && host.last_synced_at_ms.is_some()));

            let mut search_cli = command_for_in(&bin, &b.home, &b.workspace, b.directory.path());
            search_cli.args([
                "server",
                "search",
                "--server",
                &client.server_url(),
                "--token",
                &device_token,
                "orchardquill",
            ]);
            assert_eq!(
                output(search_cli).await["hits"].as_array().unwrap().len(),
                2
            );

            server.shutdown().await.unwrap();
            let mut options = local_options(server_path);
            options.api_http = ready.api_http_addr;
            let (server, _) = MakaServer::bind(options).await.unwrap();
            let reopened = client.mirror_transcript(&device_token, &mac, &mac_room, None, None).await.unwrap();
            assert!(!reopened.source_online);
            assert_eq!(reopened.messages[1].body_text, long);
            server.shutdown().await.unwrap();
            tokio::fs::remove_file(server_path.join("mirror.sqlite"))
                .await
                .unwrap();
            let mut options = local_options(server_path);
            options.api_http = ready.api_http_addr;
            let (server, _) = MakaServer::bind(options).await.unwrap();
            eventually(|| async {
                let search = client
                    .mirror_search(&device_token, "orchardquill", None)
                    .await
                    .unwrap();
                (search.hits.len() == 1 && search.hits[0].session_id == linux_room).then_some(())
            })
            .await;
            let transcript = client
                .mirror_transcript(&device_token, &linux, &linux_room, None, None)
                .await
                .unwrap();
            assert_eq!(transcript.messages[0].body_text, LINUX_TEXT);
            assert!(
                client
                    .mirror_search(&device_token, "vanishingturn", None)
                    .await
                    .unwrap()
                    .hits
                    .is_empty()
            );

            assert!(mirror_file_contains(server_path, LINUX_TEXT).await);
            second.retire(&mut linux_client, &linux_socket).await.unwrap();
            assert_eq!(join(&bin, &b, &client, "Linux", true).await, linux);
            let sessions = client
                .mirror_sessions(&device_token, &MirrorSessionFilter::default())
                .await
                .unwrap();
            assert!(sessions.sessions.is_empty());
            assert!(!mirror_file_contains(server_path, LINUX_TEXT).await);
            assert!(
                sessions
                    .coverage
                    .iter()
                    .any(|host| host.root_id == linux && host.mirror_enabled == Some(false))
            );
            assert!(
                client
                    .mirror_search(&device_token, "orchardquill", None)
                    .await
                    .unwrap()
                    .hits
                    .is_empty()
            );
            server.shutdown().await.unwrap();
        }))
        .catch_unwind()
        .await;
    let (a_cleanup, b_cleanup) = tokio::join!(first.cleanup(), second.cleanup());
    a_cleanup.unwrap();
    b_cleanup.unwrap();
    assert!(mac_fixture.cleanup());
    assert!(linux_fixture.cleanup());
    match outcome {
        Ok(result) => result.expect("mirror integration timed out"),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[tokio::test]
async fn failing_session_does_not_starve_healthy_sessions_or_stall_sync() {
    let sandbox = Sandbox::new().await.unwrap();
    let mut fixture = CandidateFixture::new(sandbox.root.clone());
    let server_dir = tempfile::tempdir().unwrap();
    let bin = crate::maka_executable();
    let mut options = local_options(server_dir.path());
    options.admin_token = Some(ADMIN.into());
    let (server, ready) = MakaServer::bind(options).await.unwrap();
    let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();
    let _root_id = join(&bin, &sandbox, &client, "Mac", false).await;
    let invite = client
        .invite(ADMIN, &invite_request(InviteRole::Device))
        .await
        .unwrap();
    let device_token = client
        .join_device(
            &invite.token,
            &maka_remote_pairing::DeviceIdentity::generate().unwrap(),
            "Reader".into(),
        )
        .await
        .unwrap()
        .device_token;

    let mut host = spawn_isolated(&bin, &sandbox);
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(120), async {
        let (mut rpc, socket) = host.ready().await.unwrap();
        let proj = project(&rpc, &sandbox.workspace).await;
        let room_a = room(
            &rpc,
            &sandbox.workspace,
            &proj,
            "Room A",
            false,
            &[],
            "firstseed8027",
        )
        .await;
        let room_b = room(
            &rpc,
            &sandbox.workspace,
            &proj,
            "Room B",
            false,
            &[],
            "secondseed8027",
        )
        .await;

        let (bad_room, good_room, good_seed) = if room_a < room_b {
            (room_a, room_b, "secondseed8027")
        } else {
            (room_b, room_a, "firstseed8027")
        };

        host.retire(&mut rpc, &socket).await.unwrap();

        {
            let db_path = sandbox.root.join(maka_event_log::root::ROOT_DATABASE);
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            let updated = conn
                .execute(
                    "UPDATE agent_room_messages SET body_json = '{}', edited_at = at WHERE session = ?1",
                    rusqlite::params![&bad_room],
                )
                .unwrap();
            assert_eq!(updated, 1, "expected one room message row to corrupt");
        }
        let checkpoint_path = sandbox.root.join("mirror-sync-checkpoint.json");
        let _ = tokio::fs::remove_file(&checkpoint_path).await;

        host = spawn_isolated(&bin, &sandbox);
        let (mut rpc, socket) = host.ready().await.unwrap();

        eventually(|| async {
            let search = client
                .mirror_search(&device_token, good_seed, None)
                .await
                .unwrap();
            if search.hits.len() != 1 || search.hits[0].session_id != good_room {
                return None;
            }
            let bytes = tokio::fs::read(&checkpoint_path).await.ok()?;
            let cp: Value = serde_json::from_slice(&bytes).ok()?;
            let sessions = cp.get("sessions")?.as_object()?;
            let good_ready = sessions.get(&good_room).is_some_and(|v| !v.is_null());
            let bad_not_marked_complete = sessions.get(&bad_room).is_none_or(Value::is_null);
            (good_ready && bad_not_marked_complete).then_some(())
        })
        .await;

        let before_post = std::time::Instant::now();
        post(&rpc, &good_room, "fastdelta8027").await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let search = client
                    .mirror_search(&device_token, "fastdelta8027", None)
                    .await
                    .unwrap();
                if search.hits.len() == 1 && search.hits[0].session_id == good_room {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("healthy session update should not be stalled by 20s global backoff");
        assert!(
            before_post.elapsed() < Duration::from_secs(10),
            "healthy session update took {:?}",
            before_post.elapsed()
        );

        host.retire(&mut rpc, &socket).await.unwrap();
        host = spawn_isolated(&bin, &sandbox);
        let (mut rpc, socket) = host.ready().await.unwrap();
        post(&rpc, &good_room, "afterrestart8027").await;
        eventually(|| async {
            let search = client
                .mirror_search(&device_token, "afterrestart8027", None)
                .await
                .unwrap();
            (search.hits.len() == 1 && search.hits[0].session_id == good_room).then_some(())
        })
        .await;
        let bytes = tokio::fs::read(&checkpoint_path).await.unwrap();
        let cp: Value = serde_json::from_slice(&bytes).unwrap();
        let sessions = cp.get("sessions").unwrap().as_object().unwrap();
        assert!(sessions.get(&good_room).is_some_and(|v| !v.is_null()));
        assert!(sessions.get(&bad_room).is_none_or(Value::is_null));

        host.retire(&mut rpc, &socket).await.unwrap();
        server.shutdown().await.unwrap();
    }))
    .catch_unwind()
    .await;
    host.cleanup().await.unwrap();
    assert!(fixture.cleanup());
    match outcome {
        Ok(result) => result.expect("mirror isolation integration timed out"),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[tokio::test]
async fn lost_checkpoint_skips_unchanged_history_via_source_digest_and_syncs_later_edits() {
    let sandbox = Sandbox::new().await.unwrap();
    let mut fixture = CandidateFixture::new(sandbox.root.clone());
    let server_dir = tempfile::tempdir().unwrap();
    let bin = crate::maka_executable();
    let mut options = local_options(server_dir.path());
    options.admin_token = Some(ADMIN.into());
    let (server, ready) = MakaServer::bind(options).await.unwrap();
    let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();
    let (_proxy, proxy_addr, mut history_pushes, mut sync_replies) =
        observe_mirror_traffic(&client).await;
    let proxy_api = MakaServerClient::new(&proxy_addr, TlsTrust::System).unwrap();
    let root_id = join(&bin, &sandbox, &proxy_api, "Mac", false).await;
    let invite = client
        .invite(ADMIN, &invite_request(InviteRole::Device))
        .await
        .unwrap();
    let device_token = client
        .join_device(
            &invite.token,
            &maka_remote_pairing::DeviceIdentity::generate().unwrap(),
            "Reader".into(),
        )
        .await
        .unwrap()
        .device_token;

    let mut host = spawn_isolated(&bin, &sandbox);
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(120), async {
        let (mut rpc, socket) = host.ready().await.unwrap();
        let proj = project(&rpc, &sandbox.workspace).await;
        let unchanged_room = room(&rpc, &sandbox.workspace, &proj, "Stable Room", false, &[], "stablealpha").await;

        eventually(|| async {
            let search = client.mirror_search(&device_token, "stablealpha", None).await.unwrap();
            (search.hits.len() == 1 && search.hits[0].session_id == unchanged_room).then_some(())
        })
        .await;

        let mut saw_digest = false;
        while let Ok(push) = history_pushes.try_recv() {
            if push.session_id == unchanged_room && push.truncate_after.is_some() && push.source_digest.is_some() {
                saw_digest = true;
            }
        }
        assert!(saw_digest, "expected initial completed history push to carry source_digest");

        // Stop the Host and remove its local derived checkpoint to force inventory reconciliation.
        host.retire(&mut rpc, &socket).await.unwrap();
        let checkpoint_path = sandbox.root.join("mirror-sync-checkpoint.json");
        match tokio::fs::remove_file(&checkpoint_path).await {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => panic!("failed to remove mirror checkpoint: {err}"),
        }
        assert!(!checkpoint_path.exists());
        while history_pushes.try_recv().is_ok() {}
        while sync_replies.try_recv().is_ok() {}

        // Restart Host and create a second room; wait until the full reconciliation pass finishes
        // and persists a fresh checkpoint containing both rooms (proving all inventory digests were consumed).
        host = spawn_isolated(&bin, &sandbox);
        let (mut rpc, socket) = host.ready().await.unwrap();
        let fresh_room = room(&rpc, &sandbox.workspace, &proj, "Fresh Room", false, &[], "freshbeta").await;
        eventually(|| async {
            let search = client.mirror_search(&device_token, "freshbeta", None).await.unwrap();
            if search.hits.len() != 1 || search.hits[0].session_id != fresh_room {
                return None;
            }
            let bytes = tokio::fs::read(&checkpoint_path).await.ok()?;
            let cp: Value = serde_json::from_slice(&bytes).ok()?;
            let sessions = cp.get("sessions")?.as_object()?;
            (sessions.get(&unchanged_room).is_some_and(|v| !v.is_null())
                && sessions.get(&fresh_room).is_some_and(|v| !v.is_null()))
            .then_some(())
        })
        .await;

        let mut saw_inventory_digest = false;
        while let Ok(sync_reply) = sync_replies.try_recv() {
            if sync_reply
                .inventory
                .as_ref()
                .is_some_and(|inv| inv.history_digests.contains_key(&unchanged_room))
            {
                saw_inventory_digest = true;
            }
        }
        assert!(
            saw_inventory_digest,
            "expected restarted Host reconcile to receive inventory with unchanged_room history digest"
        );

        let mut restarted_pushes = Vec::new();
        while let Ok(push) = history_pushes.try_recv() {
            restarted_pushes.push(push);
        }
        assert!(
            restarted_pushes.iter().all(|p| p.session_id != unchanged_room),
            "unchanged room history should be skipped via source_digest after checkpoint loss: {restarted_pushes:?}"
        );
        assert!(
            restarted_pushes.iter().any(|p| p.session_id == fresh_room && p.source_digest.is_some()),
            "expected fresh room history push with source_digest"
        );

        // Editing the previously skipped room must still publish its updated transcript.
        post(&rpc, &unchanged_room, "editedgamma").await;
        eventually(|| async {
            let search = client.mirror_search(&device_token, "editedgamma", None).await.unwrap();
            (search.hits.len() == 1 && search.hits[0].session_id == unchanged_room).then_some(())
        })
        .await;
        let transcript = client
            .mirror_transcript(&device_token, &root_id, &unchanged_room, None, None)
            .await
            .unwrap();
        let bodies: Vec<&str> = transcript.messages.iter().map(|m| m.body_text.as_str()).collect();
        assert_eq!(bodies, vec!["stablealpha", "editedgamma"]);

        host.retire(&mut rpc, &socket).await.unwrap();
        server.shutdown().await.unwrap();
    }))
    .catch_unwind()
    .await;
    host.cleanup().await.unwrap();
    assert!(fixture.cleanup());
    match outcome {
        Ok(result) => result.expect("lost checkpoint mirror test timed out"),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

async fn observe_mirror_traffic(
    client: &MakaServerClient,
) -> (
    JoinSet<()>,
    String,
    mpsc::UnboundedReceiver<MirrorHistory>,
    mpsc::UnboundedReceiver<maka_remote_transport::maka_server::MirrorSync>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let upstream = client.server_url().trim_end_matches('/').to_owned();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let (send_hist, recv_hist) = mpsc::unbounded_channel();
    let (send_sync, recv_sync) = mpsc::unbounded_channel();
    let proxy = test_http(listener, move |request| {
        let upstream = upstream.clone();
        let http = http.clone();
        let send_hist = send_hist.clone();
        let send_sync = send_sync.clone();
        async move {
            let (mut parts, body) = request.into_parts();
            let bytes = body.collect().await.unwrap().to_bytes();
            let is_sync =
                parts.method == hyper::Method::GET && parts.uri.path() == "/api/v1/mirror/push";
            if parts.method == hyper::Method::POST
                && parts.uri.path() == "/api/v1/mirror/push"
                && let MirrorPush::Update { delta, .. } = serde_json::from_slice(&bytes).unwrap()
                && let Some(history) = delta.history
            {
                send_hist.send(history).unwrap();
            }
            parts.headers.remove(hyper::header::HOST);
            let response = http
                .request(parts.method, format!("{upstream}{}", parts.uri))
                .headers(parts.headers)
                .body(bytes)
                .send()
                .await
                .unwrap();
            let status = response.status();
            let resp_bytes = response.bytes().await.unwrap();
            if is_sync
                && status.is_success()
                && let Ok(sync) = serde_json::from_slice::<
                    maka_remote_transport::maka_server::MirrorSync,
                >(&resp_bytes)
            {
                let _ = send_sync.send(sync);
            }
            Response::builder()
                .status(status)
                .body(Full::new(resp_bytes))
                .unwrap()
        }
    });
    (proxy, address, recv_hist, recv_sync)
}

fn spawn_isolated(bin: &Path, sandbox: &Sandbox) -> Host {
    let command = command_for_in(
        bin,
        &sandbox.home,
        &sandbox.workspace,
        sandbox.directory.path(),
    );
    Host::spawn_command(command, &sandbox.root).unwrap()
}

async fn mirror_file_contains(path: &Path, text: &str) -> bool {
    let mut matched = false;
    for name in [
        "mirror.sqlite",
        "mirror.sqlite-wal",
        "mirror.sqlite-shm",
        "mirror.sqlite-journal",
    ] {
        let bytes = match tokio::fs::read(path.join(name)).await {
            Ok(bytes) => bytes,
            Err(error)
                if name != "mirror.sqlite" && error.kind() == std::io::ErrorKind::NotFound =>
            {
                continue;
            }
            Err(error) => panic!("read {name}: {error}"),
        };
        matched |= bytes
            .windows(text.len())
            .any(|window| window == text.as_bytes());
    }
    matched
}

async fn observe_history_pushes(
    client: &MakaServerClient,
) -> (JoinSet<()>, String, mpsc::UnboundedReceiver<MirrorHistory>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let upstream = client.server_url().trim_end_matches('/').to_owned();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let (send, receive) = mpsc::unbounded_channel();
    let proxy = test_http(listener, move |request| {
        let upstream = upstream.clone();
        let http = http.clone();
        let send = send.clone();
        async move {
            let (mut parts, body) = request.into_parts();
            let bytes = body.collect().await.unwrap().to_bytes();
            if parts.method == hyper::Method::POST
                && parts.uri.path() == "/api/v1/mirror/push"
                && let MirrorPush::Update { delta, .. } = serde_json::from_slice(&bytes).unwrap()
                && let Some(history) = delta.history
            {
                send.send(history).unwrap();
            }
            parts.headers.remove(hyper::header::HOST);
            let response = http
                .request(parts.method, format!("{upstream}{}", parts.uri))
                .headers(parts.headers)
                .body(bytes)
                .send()
                .await
                .unwrap();
            Response::builder()
                .status(response.status())
                .body(Full::new(response.bytes().await.unwrap()))
                .unwrap()
        }
    });
    (proxy, address, receive)
}

fn test_http<F>(
    listener: TcpListener,
    handle: impl Fn(Request<Incoming>) -> F + Clone + Send + Sync + 'static,
) -> JoinSet<()>
where
    F: Future<Output = Response<Full<Bytes>>> + Send + 'static,
{
    let mut server = JoinSet::new();
    server.spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                Some(result) = connections.join_next() => result.unwrap(),
                stream = listener.accept() => {
                    let (stream, _) = stream.unwrap();
                    let handle = handle.clone();
                    connections.spawn(async move {
                        let service = service_fn(move |request| {
                            let response = handle(request);
                            async move { Ok::<_, Infallible>(response.await) }
                        });
                        // Heartbeats are deliberately disconnected during the shutdown test.
                        let _ = http1::Builder::new().serve_connection(TokioIo::new(stream), service).await;
                    });
                }
            }
        }
    });
    server
}

async fn eventually<T, F: Future<Output = Option<T>>>(mut check: impl FnMut() -> F) -> T {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(result) = check().await {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("mirror state did not converge")
}

async fn join(
    bin: &Path,
    sandbox: &Sandbox,
    client: &MakaServerClient,
    name: &str,
    no_mirror: bool,
) -> RegisteredRootId {
    let invite = client
        .invite(ADMIN, &invite_request(InviteRole::Host))
        .await
        .unwrap();
    let mut command = command_for_in(
        bin,
        &sandbox.home,
        &sandbox.workspace,
        sandbox.directory.path(),
    );
    command
        .args([
            "host",
            "join",
            &client.server_url(),
            "--token",
            &invite.token,
            "--name",
            name,
            "--root",
        ])
        .arg(&sandbox.root);
    if no_mirror {
        command.arg("--no-mirror");
    }
    let reply = output(command).await;
    assert_eq!(reply["mirrorEnabled"], !no_mirror);
    serde_json::from_value(reply["rootId"].clone()).unwrap()
}

async fn checkout(path: &Path, remote: &str) {
    for args in [
        &["init", "--quiet"][..],
        &["remote", "add", "origin", remote],
    ] {
        let result = tokio::process::Command::new("git")
            .kill_on_drop(true)
            .current_dir(path)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(
            result.status.success(),
            "git fixture: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

async fn project(client: &Client, path: &Path) -> String {
    let result = call(
        client,
        "project",
        json!({"kind":"register","path":path,"expected":null}),
    )
    .await;
    assert_eq!(result["kind"], "committed", "{result}");
    result["project"]["reference"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn room(
    client: &Client,
    path: &Path,
    project_id: &str,
    title: &str,
    incognito: bool,
    labels: &[&str],
    text: &str,
) -> String {
    let result = call(
        client,
        "create",
        json!({
            "kind":"room", "title":title, "incognito":incognito, "automaticTitle":false,
            "labels":labels, "workspace":{"kind":"project","projectId":project_id,"path":path}
        }),
    )
    .await;
    assert_eq!(result["kind"], "created", "{result}");
    assert_eq!(result["session"]["incognito"], incognito);
    let id = result["session"]["id"].as_str().unwrap().to_owned();
    post(client, &id, text).await;
    id
}

async fn post(client: &Client, room: &str, text: &str) -> String {
    let result = call(client, "send", json!({"sessionId":room,"message":text})).await;
    assert_eq!(result["kind"], "posted", "{result}");
    result["messageId"].as_str().unwrap().to_owned()
}

async fn session_revision(client: &Client, id: &str) -> u64 {
    let result = call(
        client,
        "list",
        json!({
            "filter":"all", "position":{"kind":"at","cursor":id},
        }),
    )
    .await;
    result["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["id"] == id)
        .unwrap()["revision"]
        .as_u64()
        .unwrap()
}

async fn call(client: &Client, method: &str, input: Value) -> Value {
    let mut call = client
        .call("agent", method.into(), input, Default::default())
        .await
        .unwrap();
    call.start().await.unwrap();
    let mut reply = call.receive().await.unwrap();
    if matches!(reply, Reply::Prepared { .. }) {
        reply = call
            .confirm(json!({"purpose":"sync mirror fixture"}))
            .await
            .unwrap();
    }
    reply.cleanup().unwrap().as_ref().unwrap();
    match reply {
        Reply::Finished { result, .. } => result.unwrap(),
        Reply::Mutation { reply, .. } => match reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                cleanup: OperationCleanup::Confirmed,
                ..
            } => value,
            other => panic!("{method}: {other:?}"),
        },
        other => panic!("{method}: {other:?}"),
    }
}
