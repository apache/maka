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

use crate::support;
use maka_config::ConfigurationStore;
use maka_config::channels::{
    Admission, BumpGeneration, CredentialAction, CredentialReadResult, FeedbackStage, FenceResult,
    InboxFinalStatus, Incoming, MAX_OUTBOX_ATTEMPTS, MAX_PENDING_PROACTIVE_MESSAGES,
    MAX_RETAINED_REJECTED_INBOX, MAX_RETAINED_TERMINAL_INBOX, MAX_UNACKED_TERMINAL_FEEDBACK,
    OutboxAckOutcome, OutboxAckResult, OutboxPullResult, PAYLOAD_LIMIT_BYTES, Pair,
    PairingDecision, ProactiveTargets, Remove, Save, Updated,
};
use maka_event_log::root::RootOwner;
use maka_plugin_core::composition::InstanceId;
use serde_json::json;
use std::{path::Path, sync::Arc};
use uuid::Uuid;

const PROVIDER_A: &str = "community.channel.alpha";
const PROVIDER_B: &str = "community.channel.beta";

async fn reopen(path: &Path) -> ConfigurationStore {
    let owner = Arc::new(RootOwner::open(&path.join("root"), &support::namespaces(path)).unwrap());
    ConfigurationStore::for_root(owner).await.unwrap()
}

fn save_req(id: Uuid, inst: InstanceId, rev: u64, cred: CredentialAction) -> Save {
    save_req_for(id, inst, PROVIDER_A, rev, cred)
}

fn save_req_for(
    id: Uuid,
    inst: InstanceId,
    provider: &str,
    rev: u64,
    cred: CredentialAction,
) -> Save {
    Save {
        id,
        expected_revision: rev,
        installation_id: inst,
        provider_package: provider.into(),
        channel_kind: "loopback.mock".into(),
        enabled: true,
        config: json!({ "mode": "loopback" }),
        credential: cred,
        reset_generation: false,
        reset_pairings: false,
    }
}

fn pair_req(id: Uuid, rev: u64, decision: PairingDecision) -> Pair {
    Pair {
        id,
        expected_revision: rev,
        conversation_id: "conv-1".into(),
        sender_id: "sender-1".into(),
        decision,
        proactive_enabled: None,
    }
}

async fn opt_in(
    store: &ConfigurationStore,
    dep: Uuid,
    ch: Uuid,
    rev: u64,
    conv: &str,
    sender: &str,
    enabled: bool,
) -> u64 {
    let Updated::Applied { revision, .. } = store
        .pair_channel(
            dep,
            Pair {
                id: ch,
                expected_revision: rev,
                conversation_id: conv.into(),
                sender_id: sender.into(),
                decision: PairingDecision::Approved,
                proactive_enabled: Some(enabled),
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected proactive toggle for {sender}");
    };
    revision
}

fn msg(ext_id: &str, text: &str) -> Incoming {
    Incoming {
        conversation_id: "conv-1".into(),
        sender_id: "sender-1".into(),
        external_message_id: ext_id.into(),
        text: text.into(),
        reply_target: json!({ "chat": "conv-1" }),
    }
}

#[tokio::test]
async fn inbound_idempotency_and_pairing_decisions_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigurationStore::for_root(support::root(dir.path()))
        .await
        .unwrap();
    let (dep, ch, inst) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        InstanceId(vec![Uuid::new_v4()]),
    );

    assert_eq!(
        store
            .save_channel(dep, save_req(ch, inst, 0, CredentialAction::Keep), None)
            .await
            .unwrap(),
        Updated::Applied {
            revision: 1,
            generation: 1
        }
    );
    assert_eq!(
        store
            .channel_admit(dep, PROVIDER_A.into(), ch, 1, msg("ext-0", "hi"))
            .await
            .unwrap(),
        Admission::PairingRequired
    );
    assert_eq!(
        store
            .channel_admit(dep, PROVIDER_A.into(), ch, 1, msg("ext-0", "hi"))
            .await
            .unwrap(),
        Admission::Duplicate
    );
    assert_eq!(
        store
            .channels(dep, Some("loopback.mock".into()))
            .await
            .unwrap()[0]
            .pairings[0]
            .decision,
        PairingDecision::Pending
    );

    assert_eq!(
        store
            .pair_channel(dep, pair_req(ch, 1, PairingDecision::Denied))
            .await
            .unwrap(),
        Updated::Applied {
            revision: 2,
            generation: 1
        }
    );
    store.close().await.unwrap();

    let store = reopen(dir.path()).await;
    assert_eq!(
        store.channels(dep, None).await.unwrap()[0].pairings[0].decision,
        PairingDecision::Denied
    );
    assert_eq!(
        store
            .channel_admit(dep, PROVIDER_A.into(), ch, 1, msg("ext-denied", "blocked"))
            .await
            .unwrap(),
        Admission::Denied
    );
    assert!(
        store
            .channel_pending_inbox(dep, ch, 1)
            .await
            .unwrap()
            .is_none()
    );

    assert_eq!(
        store
            .pair_channel(dep, pair_req(ch, 2, PairingDecision::Approved))
            .await
            .unwrap(),
        Updated::Applied {
            revision: 3,
            generation: 1
        }
    );
    // P0-3: approving a sender must allow immediate admission on the SAME generation without Revoked.
    assert!(matches!(
        store
            .channel_admit(dep, PROVIDER_A.into(), ch, 1, msg("ext-immediate", "works"))
            .await
            .unwrap(),
        Admission::Accepted {
            feedback_stage: FeedbackStage::Accepted,
            ..
        }
    ));

    assert_eq!(
        store
            .bump_channel_generation(
                dep,
                BumpGeneration {
                    id: ch,
                    expected_revision: 3
                }
            )
            .await
            .unwrap(),
        Updated::Applied {
            revision: 4,
            generation: 2
        }
    );
    store.close().await.unwrap();

    let store = reopen(dir.path()).await;
    let listed = store.channels(dep, None).await.unwrap();
    assert_eq!(listed[0].generation, 2);
    assert_eq!(listed[0].pairings[0].decision, PairingDecision::Approved);
    let admitted = store
        .channel_admit(dep, PROVIDER_A.into(), ch, 2, msg("ext-1", "hello"))
        .await
        .unwrap();
    assert!(matches!(
        admitted,
        Admission::Accepted {
            feedback_stage: FeedbackStage::Accepted,
            ..
        }
    ));
    // P2-3: Admission::Accepted serializes camelCase feedbackStage.
    let encoded = serde_json::to_value(&admitted).unwrap();
    assert_eq!(encoded["feedbackStage"], json!("accepted"));
    assert!(encoded.get("feedback_stage").is_none());

    assert_eq!(
        store
            .channel_admit(dep, PROVIDER_A.into(), ch, 2, msg("ext-1", "hello"))
            .await
            .unwrap(),
        Admission::Duplicate
    );
    store.close().await.unwrap();

    let store = reopen(dir.path()).await;
    assert_eq!(
        store
            .channel_admit(dep, PROVIDER_A.into(), ch, 2, msg("ext-1", "hello"))
            .await
            .unwrap(),
        Admission::Duplicate
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn vault_credential_isolation_and_rotation_bumps_generation() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigurationStore::for_root(support::root(dir.path()))
        .await
        .unwrap();
    let (dep, other_dep, ch, inst) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        InstanceId(vec![Uuid::new_v4()]),
    );
    let secret = "super-secret-channel-token-v1";

    assert_eq!(
        store
            .save_channel(
                dep,
                save_req(ch, inst.clone(), 0, CredentialAction::Replace),
                Some(secret.into())
            )
            .await
            .unwrap(),
        Updated::Applied {
            revision: 1,
            generation: 1
        }
    );
    let view = &store.channels(dep, None).await.unwrap()[0];
    assert!(view.credential_configured && !serde_json::to_string(view).unwrap().contains(secret));

    // P0-1: cross-provider and cross-deployment access are rejected with Revoked.
    assert_eq!(
        store
            .channel_credential_read(dep, PROVIDER_B.into(), ch, 1)
            .await
            .unwrap(),
        CredentialReadResult::Revoked
    );
    assert_eq!(
        store
            .channel_credential_read(other_dep, PROVIDER_A.into(), ch, 1)
            .await
            .unwrap(),
        CredentialReadResult::Revoked
    );
    assert_eq!(
        store
            .channel_credential_write(dep, PROVIDER_B.into(), ch, 1, Some("stolen".into()))
            .await
            .unwrap(),
        FenceResult::Revoked
    );
    assert!(
        store
            .channel_worker_accounts(dep, Some(PROVIDER_B.into()), None, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .save_channel(
                dep,
                save_req_for(ch, inst.clone(), PROVIDER_B, 1, CredentialAction::Keep),
                None
            )
            .await
            .unwrap(),
        Updated::Rejected
    );

    assert_eq!(
        store
            .channel_credential_read(dep, PROVIDER_A.into(), ch, 1)
            .await
            .unwrap(),
        CredentialReadResult::Found {
            secret: Some(secret.into()),
            generation: 1
        }
    );
    assert_eq!(
        store
            .channel_credential_write(dep, PROVIDER_A.into(), ch, 1, Some("rotated-v2".into()))
            .await
            .unwrap(),
        FenceResult::Applied
    );
    assert_eq!(
        store
            .channel_credential_read(dep, PROVIDER_A.into(), ch, 1)
            .await
            .unwrap(),
        CredentialReadResult::Found {
            secret: Some("rotated-v2".into()),
            generation: 1
        }
    );

    // P1-1: save_channel Replace and Delete must bump generation and fence stale workers.
    assert_eq!(
        store
            .save_channel(
                dep,
                save_req(ch, inst.clone(), 1, CredentialAction::Replace),
                Some("admin-rotated-v3".into())
            )
            .await
            .unwrap(),
        Updated::Applied {
            revision: 2,
            generation: 2
        }
    );
    assert_eq!(
        store
            .channel_credential_read(dep, PROVIDER_A.into(), ch, 1)
            .await
            .unwrap(),
        CredentialReadResult::StaleGeneration
    );
    assert_eq!(
        store
            .save_channel(dep, save_req(ch, inst, 2, CredentialAction::Delete), None)
            .await
            .unwrap(),
        Updated::Applied {
            revision: 3,
            generation: 3
        }
    );
    assert_eq!(
        store
            .channel_credential_read(dep, PROVIDER_A.into(), ch, 2)
            .await
            .unwrap(),
        CredentialReadResult::StaleGeneration
    );
    assert_eq!(
        store
            .channel_credential_read(dep, PROVIDER_A.into(), ch, 3)
            .await
            .unwrap(),
        CredentialReadResult::Found {
            secret: None,
            generation: 3
        }
    );

    assert_eq!(
        store
            .remove_channel(
                dep,
                Remove {
                    id: ch,
                    expected_revision: 3
                }
            )
            .await
            .unwrap(),
        Updated::Applied {
            revision: 4,
            generation: 4
        }
    );
    assert_eq!(
        store
            .channel_credential_read(dep, PROVIDER_A.into(), ch, 4)
            .await
            .unwrap(),
        CredentialReadResult::Revoked
    );
    store.close().await.unwrap();

    let conn =
        rusqlite::Connection::open(dir.path().join("root/configuration-rust.sqlite")).unwrap();
    let leaked: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM channel_accounts WHERE config LIKE '%secret%' OR COALESCE(status_detail, '') LIKE '%secret%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let vault_left: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM plugin_credentials WHERE package_id = 'maka.host.channels' AND scope_id = ?",
            [ch.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!((leaked, vault_left), (0, 0));
}

#[tokio::test]
async fn generation_fence_blocks_stale_workers() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigurationStore::for_root(support::root(dir.path()))
        .await
        .unwrap();
    let (dep, ch, inst) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        InstanceId(vec![Uuid::new_v4()]),
    );

    store
        .save_channel(
            dep,
            save_req(ch, inst, 0, CredentialAction::Replace),
            Some("tok".into()),
        )
        .await
        .unwrap();
    store
        .pair_channel(dep, pair_req(ch, 1, PairingDecision::Approved))
        .await
        .unwrap();
    let Admission::Accepted { sequence, .. } = store
        .channel_admit(dep, PROVIDER_A.into(), ch, 1, msg("m1", "ping"))
        .await
        .unwrap()
    else {
        panic!("expected accepted");
    };
    assert!(
        store
            .channel_outbox_enqueue(dep, ch, 1, sequence, 1, "pong".into())
            .await
            .unwrap()
    );
    assert_eq!(
        store
            .bump_channel_generation(
                dep,
                BumpGeneration {
                    id: ch,
                    expected_revision: 2
                }
            )
            .await
            .unwrap(),
        Updated::Applied {
            revision: 3,
            generation: 2
        }
    );

    assert_eq!(
        store
            .channel_status_report(dep, PROVIDER_A.into(), ch, 1, "running".into(), None)
            .await
            .unwrap(),
        FenceResult::StaleGeneration
    );
    assert_eq!(
        store
            .channel_credential_read(dep, PROVIDER_A.into(), ch, 1)
            .await
            .unwrap(),
        CredentialReadResult::StaleGeneration
    );
    assert_eq!(
        store
            .channel_credential_write(dep, PROVIDER_A.into(), ch, 1, Some("hijack".into()))
            .await
            .unwrap(),
        FenceResult::StaleGeneration
    );
    assert_eq!(
        store
            .channel_admit(dep, PROVIDER_A.into(), ch, 1, msg("m2", "stale"))
            .await
            .unwrap(),
        Admission::StaleGeneration
    );
    assert_eq!(
        store
            .channel_outbox_pull(dep, PROVIDER_A.into(), ch, 1, 10)
            .await
            .unwrap(),
        OutboxPullResult::StaleGeneration
    );
    assert_eq!(
        store
            .channel_outbox_ack(
                dep,
                PROVIDER_A.into(),
                ch,
                1,
                1,
                OutboxAckOutcome::Delivered,
                None,
                None
            )
            .await
            .unwrap(),
        OutboxAckResult::StaleGeneration
    );
    assert_eq!(
        store
            .channel_feedback_ack(dep, PROVIDER_A.into(), ch, 1, sequence)
            .await
            .unwrap(),
        FenceResult::StaleGeneration
    );
    assert_eq!(
        store
            .channel_status_report(dep, PROVIDER_A.into(), ch, 2, "running".into(), None)
            .await
            .unwrap(),
        FenceResult::Applied
    );
    assert_eq!(
        store
            .channel_credential_read(dep, PROVIDER_A.into(), ch, 2)
            .await
            .unwrap(),
        CredentialReadResult::Found {
            secret: Some("tok".into()),
            generation: 2
        }
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn deny_revokes_pending_inbox_and_outbox_and_backoff_delays_retries() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigurationStore::for_root(support::root(dir.path()))
        .await
        .unwrap();
    let (dep, ch, inst) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        InstanceId(vec![Uuid::new_v4()]),
    );

    store
        .save_channel(dep, save_req(ch, inst, 0, CredentialAction::Keep), None)
        .await
        .unwrap();
    store
        .pair_channel(dep, pair_req(ch, 1, PairingDecision::Approved))
        .await
        .unwrap();
    let Admission::Accepted { sequence, .. } = store
        .channel_admit(dep, PROVIDER_A.into(), ch, 1, msg("m1", "go"))
        .await
        .unwrap()
    else {
        panic!("expected accepted");
    };
    assert!(
        store
            .channel_outbox_enqueue(dep, ch, 1, sequence, 1, "r1".into())
            .await
            .unwrap()
    );
    assert!(
        store
            .channel_outbox_enqueue(dep, ch, 1, sequence, 1, "r1".into())
            .await
            .unwrap()
    );
    assert!(
        store
            .channel_outbox_enqueue(dep, ch, 1, sequence, 2, "r2".into())
            .await
            .unwrap()
    );
    assert!(
        store
            .channel_outbox_enqueue(dep, ch, 1, sequence, 3, "r3".into())
            .await
            .unwrap()
    );
    store.close().await.unwrap();

    let store = reopen(dir.path()).await;
    let OutboxPullResult::Ready { items, .. } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, 1, 10)
        .await
        .unwrap()
    else {
        panic!("expected ready");
    };
    assert_eq!(items.len(), 3);
    assert_eq!(
        store
            .channel_outbox_ack(
                dep,
                PROVIDER_A.into(),
                ch,
                1,
                items[0].id,
                OutboxAckOutcome::TerminalFailure,
                Some("bad_peer".into()),
                None
            )
            .await
            .unwrap(),
        OutboxAckResult::Updated {
            status: "failed_terminal".into(),
            attempts: 1,
            next_attempt_at: None,
        }
    );

    // P1-4: RetryableFailure sets next_attempt_at in the future and hides item from immediate pull.
    let retry_res = store
        .channel_outbox_ack(
            dep,
            PROVIDER_A.into(),
            ch,
            1,
            items[1].id,
            OutboxAckOutcome::RetryableFailure,
            Some("timeout".into()),
            None,
        )
        .await
        .unwrap();
    match &retry_res {
        OutboxAckResult::Updated {
            status,
            attempts,
            next_attempt_at,
        } => {
            assert_eq!(status, "pending");
            assert_eq!(*attempts, 1);
            assert!(next_attempt_at.is_some());
        }
        other => panic!("unexpected {other:?}"),
    }
    let encoded_retry = serde_json::to_value(&retry_res).unwrap();
    assert!(encoded_retry.get("nextAttemptAt").is_some());

    let OutboxPullResult::Ready {
        items: after_retry, ..
    } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, 1, 10)
        .await
        .unwrap()
    else {
        panic!("expected ready");
    };
    assert_eq!(after_retry.len(), 1);
    assert_eq!(after_retry[0].id, items[2].id);

    for attempt in 2..MAX_OUTBOX_ATTEMPTS {
        assert!(matches!(
            store
                .channel_outbox_ack(
                    dep,
                    PROVIDER_A.into(),
                    ch,
                    1,
                    items[1].id,
                    OutboxAckOutcome::RetryableFailure,
                    Some("timeout".into()),
                    None
                )
                .await
                .unwrap(),
            OutboxAckResult::Updated {
                status,
                attempts,
                next_attempt_at: Some(_),
            } if status == "pending" && attempts == attempt
        ));
    }
    assert_eq!(
        store
            .channel_outbox_ack(
                dep,
                PROVIDER_A.into(),
                ch,
                1,
                items[1].id,
                OutboxAckOutcome::RetryableFailure,
                Some("timeout".into()),
                None
            )
            .await
            .unwrap(),
        OutboxAckResult::Updated {
            status: "failed_terminal".into(),
            attempts: MAX_OUTBOX_ATTEMPTS,
            next_attempt_at: None,
        }
    );

    // P1-2: denying a previously approved sender immediately scrubs pending outbox & inbox.
    assert_eq!(
        store
            .pair_channel(dep, pair_req(ch, 2, PairingDecision::Denied))
            .await
            .unwrap(),
        Updated::Applied {
            revision: 3,
            generation: 1
        }
    );
    let OutboxPullResult::Ready {
        items: after_deny,
        feedback: fb_after_deny,
    } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, 1, 10)
        .await
        .unwrap()
    else {
        panic!("expected ready");
    };
    assert!(after_deny.is_empty());
    assert!(fb_after_deny.is_empty());
    assert!(
        store
            .channel_pending_inbox(dep, ch, 1)
            .await
            .unwrap()
            .is_none()
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn terminal_feedback_chunking_retention_watch_and_query_plan() {
    let dir = tempfile::tempdir().unwrap();
    let owner = support::root(dir.path());
    let writer = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    let reader = ConfigurationStore::for_root(owner).await.unwrap();
    let mut watch = reader.subscribe_changes().expect("watch receiver");
    watch.borrow_and_update();

    let (dep, ch, inst) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        InstanceId(vec![Uuid::new_v4()]),
    );
    writer
        .save_channel(dep, save_req(ch, inst, 0, CredentialAction::Keep), None)
        .await
        .unwrap();
    // P1-5: cross-store write on shared RootOwner immediately wakes watch subscriber.
    assert!(watch.has_changed().unwrap());
    watch.borrow_and_update();

    writer
        .pair_channel(dep, pair_req(ch, 1, PairingDecision::Approved))
        .await
        .unwrap();
    let Admission::Accepted { sequence, .. } = writer
        .channel_admit(dep, PROVIDER_A.into(), ch, 1, msg("big-1", "long reply"))
        .await
        .unwrap()
    else {
        panic!("expected accepted");
    };

    // P0-4: >64KiB UTF-8 text splits into valid UTF-8 chunks <= PAYLOAD_LIMIT_BYTES.
    let huge = "测试🔥".repeat(12_000);
    assert!(huge.len() > PAYLOAD_LIMIT_BYTES);
    assert!(
        writer
            .channel_outbox_enqueue(dep, ch, 1, sequence, 1, huge.clone())
            .await
            .unwrap()
    );
    assert!(
        writer
            .channel_inbox_advance(dep, ch, 1, sequence, 1, Some(InboxFinalStatus::Completed))
            .await
            .unwrap()
    );

    // P1-3: terminal Completed feedback stays visible with reply_target until acked.
    let OutboxPullResult::Ready { items, feedback } = writer
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, 1, 20)
        .await
        .unwrap()
    else {
        panic!("expected ready");
    };
    assert!(items.len() >= 2);
    assert!(items.iter().all(|i| i.text.len() <= PAYLOAD_LIMIT_BYTES));
    assert_eq!(
        items.iter().map(|i| i.text.as_str()).collect::<String>(),
        huge
    );
    assert_eq!(feedback.len(), 1);
    assert_eq!(feedback[0].sequence, sequence);
    assert_eq!(feedback[0].stage, FeedbackStage::Completed);
    assert_eq!(feedback[0].reply_target, json!({ "chat": "conv-1" }));

    assert_eq!(
        writer
            .channel_feedback_ack(dep, PROVIDER_A.into(), ch, 1, sequence)
            .await
            .unwrap(),
        FenceResult::Applied
    );
    let OutboxPullResult::Ready { feedback, .. } = writer
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, 1, 20)
        .await
        .unwrap()
    else {
        panic!("expected ready");
    };
    assert!(feedback.is_empty());

    // P2-1: stranger spam stays bounded at MAX_RETAINED_TERMINAL_INBOX.
    for i in 0..(MAX_RETAINED_TERMINAL_INBOX + 60) {
        let res = writer
            .channel_admit(
                dep,
                PROVIDER_A.into(),
                ch,
                1,
                Incoming {
                    conversation_id: "stranger-conv".into(),
                    sender_id: "stranger".into(),
                    external_message_id: format!("spam-{i}"),
                    text: "spam".into(),
                    reply_target: json!({}),
                },
            )
            .await
            .unwrap();
        assert_eq!(res, Admission::PairingRequired);
    }
    reader.close().await.unwrap();
    writer.close().await.unwrap();

    // P2-1 & P2-2: verify bounded terminal rows, STRICT tables, and indexed query plan.
    let conn =
        rusqlite::Connection::open(dir.path().join("root/configuration-rust.sqlite")).unwrap();
    let inbox_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM channel_inbox WHERE account_id = ?",
            [ch.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        inbox_count <= MAX_RETAINED_TERMINAL_INBOX + 2,
        "terminal inbox grew unbounded: {inbox_count}"
    );
    let plan: Vec<String> = conn
        .prepare(
            "EXPLAIN QUERY PLAN SELECT sequence FROM channel_inbox
             WHERE account_id = ? AND status IN ('queued', 'dispatched')
             ORDER BY sequence ASC LIMIT 1",
        )
        .unwrap()
        .query_map([ch.to_string()], |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    let plan_text = plan.join(" | ");
    assert!(
        plan_text.contains("channel_inbox_active") && !plan_text.contains("TEMP B-TREE"),
        "expected channel_inbox_active without temp B-tree, got: {plan_text}"
    );
}

#[tokio::test]
async fn reset_pairings_closes_pending_outbox_and_prevents_resurrection() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigurationStore::for_root(support::root(dir.path()))
        .await
        .unwrap();
    let (dep, ch, inst) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        InstanceId(vec![Uuid::new_v4()]),
    );
    let Updated::Applied {
        revision: rev1,
        generation,
    } = store
        .save_channel(
            dep,
            save_req(ch, inst.clone(), 0, CredentialAction::Keep),
            None,
        )
        .await
        .unwrap()
    else {
        panic!("expected save");
    };
    let Updated::Applied { revision: rev2, .. } = store
        .pair_channel(dep, pair_req(ch, rev1, PairingDecision::Approved))
        .await
        .unwrap()
    else {
        panic!("expected pair");
    };
    let Admission::Accepted { sequence, .. } = store
        .channel_admit(
            dep,
            PROVIDER_A.into(),
            ch,
            generation,
            msg("m-reset-1", "hi"),
        )
        .await
        .unwrap()
    else {
        panic!("expected accepted");
    };
    assert!(
        store
            .channel_outbox_enqueue(dep, ch, generation, sequence, 1, "secret reply".into())
            .await
            .unwrap()
    );

    // Save with reset_pairings: true and unchanged installation_id / channel_kind / config.
    let mut reset = save_req(ch, inst, rev2, CredentialAction::Keep);
    reset.reset_pairings = true;
    let Updated::Applied {
        revision: rev3,
        generation: gen_after_reset,
    } = store.save_channel(dep, reset, None).await.unwrap()
    else {
        panic!("expected reset_pairings save");
    };
    assert_eq!(gen_after_reset, generation);

    // Re-approving the same sender must never resurrect the pre-reset pending outbox row.
    assert!(matches!(
        store
            .pair_channel(dep, pair_req(ch, rev3, PairingDecision::Approved))
            .await
            .unwrap(),
        Updated::Applied { .. }
    ));
    let OutboxPullResult::Ready { items, feedback } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, generation, 20)
        .await
        .unwrap()
    else {
        panic!("expected ready");
    };
    assert!(
        items.is_empty(),
        "stale pre-reset outbox resurrected after re-approval: {items:?}"
    );
    assert!(feedback.is_empty());
    store.close().await.unwrap();

    // Plaintext on the closed outbox row must also be cleared in SQLite.
    let conn =
        rusqlite::Connection::open(dir.path().join("root/configuration-rust.sqlite")).unwrap();
    let (status, text): (String, String) = conn
        .query_row(
            "SELECT status, text FROM channel_outbox WHERE account_id = ?",
            [ch.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "failed_terminal");
    assert!(text.is_empty());
}

#[tokio::test]
async fn delivered_outbox_ack_propagates_next_reply_target_to_pending_peers() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigurationStore::for_root(support::root(dir.path()))
        .await
        .unwrap();
    let (dep, ch, inst) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        InstanceId(vec![Uuid::new_v4()]),
    );
    let Updated::Applied {
        revision: rev1,
        generation,
    } = store
        .save_channel(dep, save_req(ch, inst, 0, CredentialAction::Keep), None)
        .await
        .unwrap()
    else {
        panic!("expected save");
    };
    let Updated::Applied { revision: rev2, .. } = store
        .pair_channel(dep, pair_req(ch, rev1, PairingDecision::Approved))
        .await
        .unwrap()
    else {
        panic!("expected pair 1");
    };
    assert!(matches!(
        store
            .pair_channel(
                dep,
                Pair {
                    id: ch,
                    expected_revision: rev2,
                    conversation_id: "conv-other".into(),
                    sender_id: "sender-other".into(),
                    decision: PairingDecision::Approved,
                    proactive_enabled: None,
                },
            )
            .await
            .unwrap(),
        Updated::Applied { .. }
    ));

    let Admission::Accepted { sequence: seq1, .. } = store
        .channel_admit(
            dep,
            PROVIDER_A.into(),
            ch,
            generation,
            Incoming {
                conversation_id: "conv-1".into(),
                sender_id: "sender-1".into(),
                external_message_id: "rot-1".into(),
                text: "part1".into(),
                reply_target: json!({ "contextToken": "tok-v1" }),
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected accepted seq1");
    };
    let Admission::Accepted { sequence: seq2, .. } = store
        .channel_admit(
            dep,
            PROVIDER_A.into(),
            ch,
            generation,
            Incoming {
                conversation_id: "conv-other".into(),
                sender_id: "sender-other".into(),
                external_message_id: "rot-other".into(),
                text: "other".into(),
                reply_target: json!({ "contextToken": "tok-other" }),
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected accepted seq2");
    };

    // Enqueue two pending replies for (conv-1, sender-1) and one for an unrelated conversation.
    assert!(
        store
            .channel_outbox_enqueue(dep, ch, generation, seq1, 1, "chunk 1".into())
            .await
            .unwrap()
    );
    assert!(
        store
            .channel_outbox_enqueue(dep, ch, generation, seq1, 2, "chunk 2".into())
            .await
            .unwrap()
    );
    assert!(
        store
            .channel_outbox_enqueue(dep, ch, generation, seq2, 3, "other reply".into())
            .await
            .unwrap()
    );

    let OutboxPullResult::Ready { items, .. } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, generation, 20)
        .await
        .unwrap()
    else {
        panic!("expected ready");
    };
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].reply_target, json!({ "contextToken": "tok-v1" }));
    assert_eq!(items[1].reply_target, json!({ "contextToken": "tok-v1" }));

    let rotated = json!({ "contextToken": "tok-v2" });
    assert!(matches!(
        store
            .channel_outbox_ack(
                dep,
                PROVIDER_A.into(),
                ch,
                generation,
                items[0].id,
                OutboxAckOutcome::Delivered,
                None,
                Some(rotated.clone()),
            )
            .await
            .unwrap(),
        OutboxAckResult::Updated { status, .. } if status == "delivered"
    ));

    let OutboxPullResult::Ready {
        items: remaining, ..
    } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, generation, 20)
        .await
        .unwrap()
    else {
        panic!("expected ready");
    };
    assert_eq!(remaining.len(), 2);
    assert_eq!(remaining[0].id, items[1].id);
    assert_eq!(remaining[0].reply_target, rotated);
    assert_eq!(remaining[1].id, items[2].id);
    assert_eq!(
        remaining[1].reply_target,
        json!({ "contextToken": "tok-other" })
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn rejected_spam_preserves_legitimate_dedup_and_unacked_feedback_window_advances() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigurationStore::for_root(support::root(dir.path()))
        .await
        .unwrap();
    let (dep, ch, inst) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        InstanceId(vec![Uuid::new_v4()]),
    );
    let Updated::Applied {
        revision: rev1,
        generation,
    } = store
        .save_channel(dep, save_req(ch, inst, 0, CredentialAction::Keep), None)
        .await
        .unwrap()
    else {
        panic!("expected save");
    };
    assert!(matches!(
        store
            .pair_channel(dep, pair_req(ch, rev1, PairingDecision::Approved))
            .await
            .unwrap(),
        Updated::Applied { .. }
    ));

    // Scenario 1: Legitimate completed message (no outbox rows, unacked feedback) must survive
    // a flood of >512 unpaired/rejected messages without losing dedup or unacked feedback.
    let Admission::Accepted {
        sequence: legit_seq,
        ..
    } = store
        .channel_admit(
            dep,
            PROVIDER_A.into(),
            ch,
            generation,
            msg("legit-keep-1", "important"),
        )
        .await
        .unwrap()
    else {
        panic!("expected accepted legit");
    };
    assert!(
        store
            .channel_inbox_advance(
                dep,
                ch,
                generation,
                legit_seq,
                1,
                Some(InboxFinalStatus::Completed),
            )
            .await
            .unwrap()
    );

    for i in 0..(MAX_RETAINED_REJECTED_INBOX + 64) {
        let res = store
            .channel_admit(
                dep,
                PROVIDER_A.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "noisy-group".into(),
                    sender_id: format!("stranger-{i}"),
                    external_message_id: format!("reject-flood-{i}"),
                    text: "unpaired".into(),
                    reply_target: json!({}),
                },
            )
            .await
            .unwrap();
        assert_eq!(res, Admission::PairingRequired);
    }

    // Legitimate dedup record is still intact.
    assert_eq!(
        store
            .channel_admit(
                dep,
                PROVIDER_A.into(),
                ch,
                generation,
                msg("legit-keep-1", "important"),
            )
            .await
            .unwrap(),
        Admission::Duplicate
    );
    // Its unacked Completed feedback was not evicted by rejected rows.
    let OutboxPullResult::Ready { feedback, .. } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, generation, 20)
        .await
        .unwrap()
    else {
        panic!("expected ready");
    };
    assert_eq!(feedback.len(), 1);
    assert_eq!(feedback[0].sequence, legit_seq);
    assert_eq!(feedback[0].stage, FeedbackStage::Completed);

    // Scenario 2: A plugin that never calls channel_feedback_ack completes >32 messages;
    // older terminal feedback auto-expires so newer feedback (completed and active) is never clogged.
    let mut last_completed_seq = legit_seq;
    for i in 0..(MAX_UNACKED_TERMINAL_FEEDBACK + 15) {
        let Admission::Accepted { sequence, .. } = store
            .channel_admit(
                dep,
                PROVIDER_A.into(),
                ch,
                generation,
                msg(&format!("no-ack-{i}"), "hi"),
            )
            .await
            .unwrap()
        else {
            panic!("expected accepted no-ack-{i}");
        };
        assert!(
            store
                .channel_inbox_advance(
                    dep,
                    ch,
                    generation,
                    sequence,
                    1,
                    Some(InboxFinalStatus::Completed),
                )
                .await
                .unwrap()
        );
        last_completed_seq = sequence;
    }

    // Also admit one brand-new active message while 32 terminal feedback rows are unacked.
    let Admission::Accepted {
        sequence: active_seq,
        ..
    } = store
        .channel_admit(
            dep,
            PROVIDER_A.into(),
            ch,
            generation,
            msg("active-after-32", "still visible"),
        )
        .await
        .unwrap()
    else {
        panic!("expected accepted active");
    };

    let OutboxPullResult::Ready { feedback, .. } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, generation, 20)
        .await
        .unwrap()
    else {
        panic!("expected ready");
    };
    assert_eq!(feedback.len(), 32);
    assert_eq!(feedback.last().unwrap().sequence, active_seq);
    assert_eq!(feedback.last().unwrap().stage, FeedbackStage::Accepted);
    assert!(
        feedback.iter().any(|f| f.sequence == last_completed_seq),
        "latest completed feedback must not be clogged behind stale unacked rows"
    );
    assert!(
        !feedback.iter().any(|f| f.sequence == legit_seq),
        "oldest unacked terminal feedback should have been expired to free the window"
    );
    store.close().await.unwrap();

    // Verify rejected rows stayed bounded, expired feedback cleared reply_target, and reverse
    // feedback pull uses channel_inbox_feedback_unacked without a temp B-tree.
    let conn =
        rusqlite::Connection::open(dir.path().join("root/configuration-rust.sqlite")).unwrap();
    let rejected_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM channel_inbox WHERE account_id = ? AND status = 'rejected'",
            [ch.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        rejected_count <= MAX_RETAINED_REJECTED_INBOX,
        "rejected inbox grew unbounded: {rejected_count}"
    );
    let (expired_acked, expired_target): (i64, String) = conn
        .query_row(
            "SELECT feedback_acked, reply_target FROM channel_inbox WHERE sequence = ?",
            [legit_seq],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(expired_acked, 1);
    assert_eq!(expired_target, "{}");

    let fb_plan: Vec<String> = conn
        .prepare(
            "EXPLAIN QUERY PLAN SELECT sequence, conversation_id, sender_id, reply_target, feedback_stage, updated_at
             FROM channel_inbox
             WHERE account_id = ? AND feedback_acked = 0
             ORDER BY sequence DESC LIMIT 32",
        )
        .unwrap()
        .query_map([ch.to_string()], |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    let fb_plan_text = fb_plan.join(" | ");
    assert!(
        fb_plan_text.contains("channel_inbox_feedback_unacked")
            && !fb_plan_text.contains("TEMP B-TREE"),
        "expected channel_inbox_feedback_unacked without temp B-tree, got: {fb_plan_text}"
    );
}

#[tokio::test]
async fn proactive_cursor_anchoring_rotation_idempotency_and_session_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigurationStore::for_root(support::root(dir.path()))
        .await
        .unwrap();
    let (dep, ch, inst) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        InstanceId(vec![Uuid::new_v4()]),
    );
    let Updated::Applied {
        revision: rev1,
        generation,
    } = store
        .save_channel(
            dep,
            save_req(ch, inst.clone(), 0, CredentialAction::Keep),
            None,
        )
        .await
        .unwrap()
    else {
        panic!("expected applied save");
    };

    let mut rev = rev1;
    for (conv, sender) in [
        ("conv-alice", "alice"),
        ("conv-bob", "bob"),
        ("conv-eve", "eve"),
    ] {
        let Updated::Applied { revision, .. } = store
            .pair_channel(
                dep,
                Pair {
                    id: ch,
                    expected_revision: rev,
                    conversation_id: conv.into(),
                    sender_id: sender.into(),
                    decision: PairingDecision::Approved,
                    proactive_enabled: Some(true),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected approved pairing for {sender}");
        };
        rev = revision;
    }

    assert_eq!(
        store
            .channel_proactive_targets(dep, ch, generation, "bot-s1".into())
            .await
            .unwrap(),
        Some(ProactiveTargets {
            unanchored: 0,
            min_cursor: None,
        })
    );

    let Admission::Accepted {
        sequence: alice_seq,
        ..
    } = store
        .channel_admit(
            dep,
            PROVIDER_A.into(),
            ch,
            generation,
            Incoming {
                conversation_id: "conv-alice".into(),
                sender_id: "alice".into(),
                external_message_id: "alice-1".into(),
                text: "hello".into(),
                reply_target: json!({ "chat": "conv-alice", "token": "tok-a1" }),
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected alice accepted");
    };
    assert!(
        store
            .channel_inbox_prepare(dep, ch, generation, alice_seq, "bot-s1".into(), 10)
            .await
            .unwrap()
    );
    assert!(
        store
            .channel_inbox_submitted(
                dep,
                ch,
                generation,
                alice_seq,
                "bot-s1".into(),
                "m-alice-1".into(),
                10,
            )
            .await
            .unwrap()
    );
    assert!(
        store
            .channel_outbox_enqueue(dep, ch, generation, alice_seq, 11, "inbound reply".into())
            .await
            .unwrap()
    );
    assert!(
        store
            .channel_inbox_advance(
                dep,
                ch,
                generation,
                alice_seq,
                11,
                Some(InboxFinalStatus::Completed),
            )
            .await
            .unwrap()
    );

    let OutboxPullResult::Ready { items, .. } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, generation, 10)
        .await
        .unwrap()
    else {
        panic!("expected ready");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].inbox_sequence, Some(alice_seq));
    assert!(matches!(
        store
            .channel_outbox_ack(
                dep,
                PROVIDER_A.into(),
                ch,
                generation,
                items[0].id,
                OutboxAckOutcome::Delivered,
                None,
                Some(json!({ "chat": "conv-alice", "token": "tok-a2" })),
            )
            .await
            .unwrap(),
        OutboxAckResult::Updated { status, .. } if status == "delivered"
    ));
    assert_eq!(
        store
            .channel_feedback_ack(dep, PROVIDER_A.into(), ch, generation, alice_seq)
            .await
            .unwrap(),
        FenceResult::Applied
    );

    assert!(
        store
            .channel_proactive_advance(dep, ch, generation, "bot-s1".into(), 11)
            .await
            .unwrap()
    );
    assert!(matches!(
        store
            .channel_admit(
                dep,
                PROVIDER_A.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "conv-bob".into(),
                    sender_id: "bob".into(),
                    external_message_id: "bob-1".into(),
                    text: "hi bob".into(),
                    reply_target: json!({ "chat": "conv-bob", "token": "tok-b1" }),
                },
            )
            .await
            .unwrap(),
        Admission::Accepted { .. }
    ));
    assert_eq!(
        store
            .channel_proactive_targets(dep, ch, generation, "bot-s1".into())
            .await
            .unwrap(),
        Some(ProactiveTargets {
            unanchored: 1,
            min_cursor: Some(11),
        })
    );
    assert_eq!(
        store
            .channel_proactive_anchor(dep, ch, generation, "bot-s1".into(), 12)
            .await
            .unwrap(),
        Some(11)
    );

    assert!(
        store
            .channel_proactive_enqueue(
                dep,
                ch,
                generation,
                "bot-s1".into(),
                12,
                "proactive for alice only".into(),
            )
            .await
            .unwrap()
    );
    assert!(
        store
            .channel_proactive_enqueue(
                dep,
                ch,
                generation,
                "bot-s1".into(),
                13,
                "proactive for both".into(),
            )
            .await
            .unwrap()
    );
    assert!(
        store
            .channel_proactive_enqueue(
                dep,
                ch,
                generation,
                "bot-s1".into(),
                12,
                "proactive for alice only".into(),
            )
            .await
            .unwrap()
    );

    store.close().await.unwrap();
    let store = reopen(dir.path()).await;

    let OutboxPullResult::Ready { items, .. } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, generation, 20)
        .await
        .unwrap()
    else {
        panic!("expected ready after reopen");
    };
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].inbox_sequence, None);
    assert_eq!(items[0].sender_id, "alice");
    assert_eq!(items[0].text, "proactive for alice only");
    assert_eq!(
        items[0].reply_target,
        json!({ "chat": "conv-alice", "token": "tok-a2" })
    );
    assert_eq!(items[1].inbox_sequence, None);
    assert_eq!(items[1].sender_id, "alice");
    assert_eq!(items[1].text, "proactive for both");
    assert_eq!(items[2].inbox_sequence, None);
    assert_eq!(items[2].sender_id, "bob");
    assert_eq!(items[2].text, "proactive for both");
    assert_eq!(
        items[2].reply_target,
        json!({ "chat": "conv-bob", "token": "tok-b1" })
    );
    for item in &items {
        assert!(matches!(
            store
                .channel_outbox_ack(
                    dep,
                    PROVIDER_A.into(),
                    ch,
                    generation,
                    item.id,
                    OutboxAckOutcome::Delivered,
                    None,
                    None,
                )
                .await
                .unwrap(),
            OutboxAckResult::Updated { status, .. } if status == "delivered"
        ));
    }

    assert_eq!(
        store
            .channel_proactive_targets(dep, ch, generation, "bot-s2".into())
            .await
            .unwrap(),
        Some(ProactiveTargets {
            unanchored: 2,
            min_cursor: None,
        })
    );
    assert_eq!(
        store
            .channel_proactive_anchor(dep, ch, generation, "bot-s2".into(), 0)
            .await
            .unwrap(),
        Some(0)
    );
    assert!(
        store
            .channel_proactive_enqueue(
                dep,
                ch,
                generation,
                "bot-s2".into(),
                1,
                "new bot session proactive".into(),
            )
            .await
            .unwrap()
    );
    let OutboxPullResult::Ready { items, .. } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, generation, 20)
        .await
        .unwrap()
    else {
        panic!("expected ready for bot-s2");
    };
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|item| item.bot_outbox_sequence == 1));
    store.close().await.unwrap();

    let conn =
        rusqlite::Connection::open(dir.path().join("root/configuration-rust.sqlite")).unwrap();
    let fk_errors: Vec<String> = conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert!(
        fk_errors.is_empty(),
        "foreign key check failed: {fk_errors:?}"
    );
}

#[tokio::test]
async fn disabling_or_denying_revokes_proactive_delivery_and_resets_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigurationStore::for_root(support::root(dir.path()))
        .await
        .unwrap();
    let (dep, ch, inst) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        InstanceId(vec![Uuid::new_v4()]),
    );
    let Updated::Applied {
        revision: rev1,
        generation: gen1,
    } = store
        .save_channel(
            dep,
            save_req(ch, inst.clone(), 0, CredentialAction::Keep),
            None,
        )
        .await
        .unwrap()
    else {
        panic!("expected applied save");
    };
    let Updated::Applied { revision: rev2, .. } = store
        .pair_channel(
            dep,
            Pair {
                id: ch,
                expected_revision: rev1,
                conversation_id: "conv-1".into(),
                sender_id: "user-1".into(),
                decision: PairingDecision::Approved,
                proactive_enabled: Some(true),
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected approved");
    };
    assert!(matches!(
        store
            .channel_admit(
                dep,
                PROVIDER_A.into(),
                ch,
                gen1,
                Incoming {
                    conversation_id: "conv-1".into(),
                    sender_id: "user-1".into(),
                    external_message_id: "m-1".into(),
                    text: "hello".into(),
                    reply_target: json!({ "chat": "conv-1", "token": "tok-1" }),
                },
            )
            .await
            .unwrap(),
        Admission::Accepted { .. }
    ));
    assert_eq!(
        store
            .channel_proactive_anchor(dep, ch, gen1, "bot-s1".into(), 5)
            .await
            .unwrap(),
        Some(5)
    );
    assert!(
        store
            .channel_proactive_enqueue(dep, ch, gen1, "bot-s1".into(), 6, "pending alert".into())
            .await
            .unwrap()
    );

    let mut disable = save_req(ch, inst.clone(), rev2, CredentialAction::Keep);
    disable.enabled = false;
    let Updated::Applied {
        revision: rev3,
        generation: gen2,
    } = store.save_channel(dep, disable, None).await.unwrap()
    else {
        panic!("expected disable applied");
    };
    assert!(
        !store
            .channel_proactive_enqueue(dep, ch, gen2, "bot-s1".into(), 7, "blocked".into())
            .await
            .unwrap()
    );

    let Updated::Applied {
        revision: rev4,
        generation: gen3,
    } = store
        .save_channel(
            dep,
            save_req(ch, inst.clone(), rev3, CredentialAction::Keep),
            None,
        )
        .await
        .unwrap()
    else {
        panic!("expected re-enable applied");
    };
    let OutboxPullResult::Ready { items, .. } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, gen3, 10)
        .await
        .unwrap()
    else {
        panic!("expected ready after re-enable");
    };
    assert!(
        items.is_empty(),
        "pending proactive alert from before disable must have been closed"
    );
    assert_eq!(
        store
            .channel_proactive_targets(dep, ch, gen3, "bot-s1".into())
            .await
            .unwrap(),
        Some(ProactiveTargets {
            unanchored: 1,
            min_cursor: None,
        })
    );
    assert_eq!(
        store
            .channel_proactive_anchor(dep, ch, gen3, "bot-s1".into(), 20)
            .await
            .unwrap(),
        Some(20)
    );
    assert!(
        store
            .channel_proactive_enqueue(dep, ch, gen3, "bot-s1".into(), 21, "after re-enable".into())
            .await
            .unwrap()
    );

    let Updated::Applied { .. } = store
        .pair_channel(
            dep,
            Pair {
                id: ch,
                expected_revision: rev4,
                conversation_id: "conv-1".into(),
                sender_id: "user-1".into(),
                decision: PairingDecision::Denied,
                proactive_enabled: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected deny applied");
    };
    let OutboxPullResult::Ready { items, .. } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, gen3, 10)
        .await
        .unwrap()
    else {
        panic!("expected ready after deny");
    };
    assert!(items.is_empty());
    assert_eq!(
        store
            .channel_proactive_targets(dep, ch, gen3, "bot-s1".into())
            .await
            .unwrap(),
        Some(ProactiveTargets {
            unanchored: 0,
            min_cursor: None,
        })
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn migration_v10_to_v11_backfills_latest_valid_reply_target_and_preserves_autoincrement() {
    const MIGRATION_0010_SQL: &str = include_str!("../migrations/0010_channels.sql");

    let dir = tempfile::tempdir().unwrap();
    let owner = support::root(dir.path());
    let init = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    init.close().await.unwrap();

    let (dep, ch, inst) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        InstanceId(vec![Uuid::new_v4()]),
    );
    let db_path = dir.path().join("root/configuration-rust.sqlite");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             DROP TABLE channel_outbox;
             DROP TABLE channel_inbox;
             DROP TABLE channel_pairings;
             DROP TABLE channel_accounts;
             DELETE FROM _sqlx_migrations WHERE version = 11;",
        )
        .unwrap();
        conn.execute_batch(MIGRATION_0010_SQL).unwrap();

        conn.execute(
            "INSERT INTO channel_accounts(
                 id, deployment, installation, provider_package, revision, generation,
                 channel_kind, enabled, config, deleted, status, status_detail, updated_at
             ) VALUES(?, ?, ?, ?, 1, 1, 'loopback.mock', 1, '{}', 0, 'connected', NULL, 100)",
            rusqlite::params![
                ch.to_string(),
                dep.to_string(),
                serde_json::to_string(&inst).unwrap(),
                PROVIDER_A,
            ],
        )
        .unwrap();

        for (conv, sender, decision, reply_delivered) in [
            ("conv-pending", "u-pending", "approved", 0),
            ("conv-newer", "u-newer", "approved", 1),
            ("conv-tie", "u-tie", "approved", 1),
            ("conv-reapproved", "u-reapproved", "approved", 0),
            ("conv-failed", "u-failed", "approved", 0),
            ("conv-empty", "u-empty", "approved", 0),
            ("conv-denied", "u-denied", "denied", 0),
        ] {
            conn.execute(
                "INSERT INTO channel_pairings(
                     account_id, conversation_id, sender_id, decision, generation, reply_delivered, updated_at
                 ) VALUES(?, ?, ?, ?, 1, ?, 100)",
                rusqlite::params![ch.to_string(), conv, sender, decision, reply_delivered],
            )
            .unwrap();
        }

        conn.execute(
            "INSERT INTO channel_inbox(
                 sequence, account_id, generation, conversation_id, sender_id, external_message_id,
                 text, reply_target, operation_id, status, feedback_stage, feedback_acked, updated_at
             ) VALUES(1, ?, 1, 'conv-pending', 'u-pending', 'ext-1', '', '{}', ?, 'completed', 'completed', 1, 2500)",
            rusqlite::params![ch.to_string(), Uuid::new_v4().to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel_outbox(
                 id, account_id, generation, inbox_sequence, bot_outbox_sequence, chunk_index,
                 conversation_id, sender_id, reply_target, text, status, attempts, next_attempt_at, updated_at
             ) VALUES(10, ?, 1, 1, 1, 0, 'conv-pending', 'u-pending', ?, 'still queued', 'pending', 0, 0, 2000)",
            rusqlite::params![ch.to_string(), json!({ "tok": "pending-outbox" }).to_string()],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO channel_inbox(
                 sequence, account_id, generation, conversation_id, sender_id, external_message_id,
                 text, reply_target, operation_id, status, feedback_stage, feedback_acked, updated_at
             ) VALUES(2, ?, 1, 'conv-newer', 'u-newer', 'ext-2', 'hi', ?, ?, 'completed', 'completed', 0, 2000)",
            rusqlite::params![
                ch.to_string(),
                json!({ "tok": "newer-inbox" }).to_string(),
                Uuid::new_v4().to_string(),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel_outbox(
                 id, account_id, generation, inbox_sequence, bot_outbox_sequence, chunk_index,
                 conversation_id, sender_id, reply_target, text, status, attempts, next_attempt_at, updated_at
             ) VALUES(11, ?, 1, 2, 2, 0, 'conv-newer', 'u-newer', ?, '', 'delivered', 0, 1000, 1000)",
            rusqlite::params![ch.to_string(), json!({ "tok": "old-outbox" }).to_string()],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO channel_inbox(
                 sequence, account_id, generation, conversation_id, sender_id, external_message_id,
                 text, reply_target, operation_id, status, feedback_stage, feedback_acked, updated_at
             ) VALUES(3, ?, 1, 'conv-tie', 'u-tie', 'ext-3', 'hi', ?, ?, 'completed', 'completed', 0, 3000)",
            rusqlite::params![
                ch.to_string(),
                json!({ "tok": "inbox-same-ts" }).to_string(),
                Uuid::new_v4().to_string(),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel_outbox(
                 id, account_id, generation, inbox_sequence, bot_outbox_sequence, chunk_index,
                 conversation_id, sender_id, reply_target, text, status, attempts, next_attempt_at, updated_at
             ) VALUES(12, ?, 1, 3, 3, 0, 'conv-tie', 'u-tie', ?, '', 'delivered', 0, 3000, 3000)",
            rusqlite::params![ch.to_string(), json!({ "tok": "rotated-outbox" }).to_string()],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO channel_inbox(
                 sequence, account_id, generation, conversation_id, sender_id, external_message_id,
                 text, reply_target, operation_id, status, feedback_stage, feedback_acked, updated_at
             ) VALUES(6, ?, 1, 'conv-reapproved', 'u-reapproved', 'ext-6', '', '{}', ?, 'completed', 'completed', 1, 3500)",
            rusqlite::params![ch.to_string(), Uuid::new_v4().to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel_outbox(
                 id, account_id, generation, inbox_sequence, bot_outbox_sequence, chunk_index,
                 conversation_id, sender_id, reply_target, text, status, attempts, next_attempt_at, updated_at
             ) VALUES(15, ?, 1, 6, 6, 0, 'conv-reapproved', 'u-reapproved', ?, '', 'delivered', 0, 3500, 3500)",
            rusqlite::params![ch.to_string(), json!({ "tok": "stale-before-deny" }).to_string()],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO channel_inbox(
                 sequence, account_id, generation, conversation_id, sender_id, external_message_id,
                 text, reply_target, operation_id, status, feedback_stage, feedback_acked, updated_at
             ) VALUES(4, ?, 1, 'conv-failed', 'u-failed', 'ext-4', '', '{}', ?, 'completed', 'completed', 1, 4000)",
            rusqlite::params![ch.to_string(), Uuid::new_v4().to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel_outbox(
                 id, account_id, generation, inbox_sequence, bot_outbox_sequence, chunk_index,
                 conversation_id, sender_id, reply_target, text, status, attempts, next_attempt_at, updated_at
             ) VALUES(13, ?, 1, 4, 4, 0, 'conv-failed', 'u-failed', ?, '', 'failed_terminal', 1, 4000, 4000)",
            rusqlite::params![ch.to_string(), json!({ "tok": "dirty-failed" }).to_string()],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO channel_inbox(
                 sequence, account_id, generation, conversation_id, sender_id, external_message_id,
                 text, reply_target, operation_id, status, feedback_stage, feedback_acked, updated_at
             ) VALUES(5, ?, 1, 'conv-denied', 'u-denied', 'ext-5', '', '{}', ?, 'completed', 'completed', 1, 5000)",
            rusqlite::params![ch.to_string(), Uuid::new_v4().to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel_outbox(
                 id, account_id, generation, inbox_sequence, bot_outbox_sequence, chunk_index,
                 conversation_id, sender_id, reply_target, text, status, attempts, next_attempt_at, updated_at
             ) VALUES(14, ?, 1, 5, 5, 0, 'conv-denied', 'u-denied', ?, '', 'delivered', 0, 5000, 5000)",
            rusqlite::params![ch.to_string(), json!({ "tok": "denied-old" }).to_string()],
        )
        .unwrap();
    }

    let upgraded = ConfigurationStore::for_root(owner).await.unwrap();
    assert_eq!(
        upgraded
            .channel_proactive_targets(dep, ch, 1, "bot-upgrade".into())
            .await
            .unwrap(),
        Some(ProactiveTargets {
            unanchored: 0,
            min_cursor: None,
        }),
        "upgraded pairings must stay opted out of proactive delivery"
    );
    let mut rev = 1;
    for (conv, sender) in [
        ("conv-pending", "u-pending"),
        ("conv-newer", "u-newer"),
        ("conv-tie", "u-tie"),
        ("conv-reapproved", "u-reapproved"),
        ("conv-failed", "u-failed"),
        ("conv-empty", "u-empty"),
    ] {
        rev = opt_in(&upgraded, dep, ch, rev, conv, sender, true).await;
    }
    assert_eq!(
        upgraded
            .channel_proactive_targets(dep, ch, 1, "bot-upgrade".into())
            .await
            .unwrap(),
        Some(ProactiveTargets {
            unanchored: 3,
            min_cursor: None,
        })
    );
    assert_eq!(
        upgraded
            .channel_proactive_anchor(dep, ch, 1, "bot-upgrade".into(), 10)
            .await
            .unwrap(),
        Some(10)
    );
    assert!(
        upgraded
            .channel_proactive_enqueue(
                dep,
                ch,
                1,
                "bot-upgrade".into(),
                11,
                "post-upgrade proactive".into(),
            )
            .await
            .unwrap()
    );

    let OutboxPullResult::Ready { items, .. } = upgraded
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, 1, 20)
        .await
        .unwrap()
    else {
        panic!("expected ready after v10->v11 upgrade");
    };
    assert_eq!(items.len(), 4);
    assert_eq!(items[0].id, 10);
    assert_eq!(items[0].inbox_sequence, Some(1));
    assert_eq!(items[0].text, "still queued");

    let proactive_by_sender: std::collections::BTreeMap<&str, &serde_json::Value> = items[1..]
        .iter()
        .map(|item| {
            assert_eq!(item.inbox_sequence, None);
            assert!(item.id > 15);
            (item.sender_id.as_str(), &item.reply_target)
        })
        .collect();
    assert_eq!(proactive_by_sender.len(), 3);
    assert_eq!(
        proactive_by_sender["u-pending"],
        &json!({ "tok": "pending-outbox" })
    );
    assert_eq!(
        proactive_by_sender["u-newer"],
        &json!({ "tok": "newer-inbox" })
    );
    assert_eq!(
        proactive_by_sender["u-tie"],
        &json!({ "tok": "rotated-outbox" })
    );
    assert!(!proactive_by_sender.contains_key("u-reapproved"));
    assert!(!proactive_by_sender.contains_key("u-failed"));
    assert!(!proactive_by_sender.contains_key("u-empty"));
    assert!(!proactive_by_sender.contains_key("u-denied"));
    upgraded.close().await.unwrap();

    let dir_empty = tempfile::tempdir().unwrap();
    let owner_empty = support::root(dir_empty.path());
    let init_empty = ConfigurationStore::for_root(owner_empty.clone())
        .await
        .unwrap();
    init_empty.close().await.unwrap();

    let db_empty = dir_empty.path().join("root/configuration-rust.sqlite");
    {
        let conn = rusqlite::Connection::open(&db_empty).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             DROP TABLE channel_outbox;
             DROP TABLE channel_inbox;
             DROP TABLE channel_pairings;
             DROP TABLE channel_accounts;
             DELETE FROM _sqlx_migrations WHERE version = 11;",
        )
        .unwrap();
        conn.execute_batch(MIGRATION_0010_SQL).unwrap();

        conn.execute(
            "INSERT INTO channel_accounts(
                 id, deployment, installation, provider_package, revision, generation,
                 channel_kind, enabled, config, deleted, status, status_detail, updated_at
             ) VALUES(?, ?, ?, ?, 1, 1, 'loopback.mock', 1, '{}', 0, 'connected', NULL, 100)",
            rusqlite::params![
                ch.to_string(),
                dep.to_string(),
                serde_json::to_string(&inst).unwrap(),
                PROVIDER_A,
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel_pairings(
                 account_id, conversation_id, sender_id, decision, generation, reply_delivered, updated_at
             ) VALUES(?, 'conv-seq', 'u-seq', 'approved', 1, 0, 100)",
            rusqlite::params![ch.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel_inbox(
                 sequence, account_id, generation, conversation_id, sender_id, external_message_id,
                 text, reply_target, operation_id, status, feedback_stage, feedback_acked, updated_at
             ) VALUES(1, ?, 1, 'conv-seq', 'u-seq', 'ext-seq', 'hi', ?, ?, 'completed', 'completed', 0, 100)",
            rusqlite::params![
                ch.to_string(),
                json!({ "tok": "seq-tok" }).to_string(),
                Uuid::new_v4().to_string(),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel_outbox(
                 id, account_id, generation, inbox_sequence, bot_outbox_sequence, chunk_index,
                 conversation_id, sender_id, reply_target, text, status, attempts, next_attempt_at, updated_at
             ) VALUES(42, ?, 1, 1, 1, 0, 'conv-seq', 'u-seq', ?, '', 'delivered', 0, 100, 100)",
            rusqlite::params![ch.to_string(), json!({ "tok": "seq-tok" }).to_string()],
        )
        .unwrap();
        conn.execute("DELETE FROM channel_outbox", []).unwrap();
    }

    let upgraded_empty = ConfigurationStore::for_root(owner_empty).await.unwrap();
    opt_in(&upgraded_empty, dep, ch, 1, "conv-seq", "u-seq", true).await;
    assert_eq!(
        upgraded_empty
            .channel_proactive_anchor(dep, ch, 1, "bot-seq".into(), 0)
            .await
            .unwrap(),
        Some(0)
    );
    assert!(
        upgraded_empty
            .channel_proactive_enqueue(dep, ch, 1, "bot-seq".into(), 1, "monotonic id".into())
            .await
            .unwrap()
    );
    let OutboxPullResult::Ready { items, .. } = upgraded_empty
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, 1, 10)
        .await
        .unwrap()
    else {
        panic!("expected ready after empty-table upgrade");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].id, 43,
        "AUTOINCREMENT sequence must continue after 42 even when channel_outbox was empty at migration"
    );
    upgraded_empty.close().await.unwrap();
}

async fn opted_in_channel(
    dir: &Path,
    proactive: bool,
) -> (ConfigurationStore, Uuid, Uuid, u64, u64, i64) {
    let store = ConfigurationStore::for_root(support::root(dir))
        .await
        .unwrap();
    let (dep, ch) = (Uuid::new_v4(), Uuid::new_v4());
    let Updated::Applied {
        revision,
        generation,
    } = store
        .save_channel(
            dep,
            save_req(
                ch,
                InstanceId(vec![Uuid::new_v4()]),
                0,
                CredentialAction::Keep,
            ),
            None,
        )
        .await
        .unwrap()
    else {
        panic!("expected applied save");
    };
    let rev = opt_in(&store, dep, ch, revision, "conv-1", "sender-1", proactive).await;
    let Admission::Accepted { sequence, .. } = store
        .channel_admit(dep, PROVIDER_A.into(), ch, generation, msg("m-1", "hello"))
        .await
        .unwrap()
    else {
        panic!("expected accepted inbound");
    };
    (store, dep, ch, rev, generation, sequence)
}

async fn pending_items(
    store: &ConfigurationStore,
    dep: Uuid,
    ch: Uuid,
    generation: u64,
) -> Vec<maka_config::channels::OutboxItem> {
    let OutboxPullResult::Ready { items, .. } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, generation, 100)
        .await
        .unwrap()
    else {
        panic!("expected ready pull");
    };
    items
}

async fn proactive_targets(
    store: &ConfigurationStore,
    dep: Uuid,
    ch: Uuid,
    generation: u64,
) -> ProactiveTargets {
    store
        .channel_proactive_targets(dep, ch, generation, "bot-s1".into())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn proactive_delivery_is_opt_in_and_reanchors_after_toggle_or_reauth() {
    let dir = tempfile::tempdir().unwrap();
    let (store, dep, ch, rev, generation, inbound) = opted_in_channel(dir.path(), false).await;
    let unanchored = |unanchored| ProactiveTargets {
        unanchored,
        min_cursor: None,
    };

    assert_eq!(
        proactive_targets(&store, dep, ch, generation).await,
        unanchored(0)
    );
    assert!(
        store
            .channel_proactive_enqueue(dep, ch, generation, "bot-s1".into(), 1, "private".into())
            .await
            .unwrap()
    );
    assert!(pending_items(&store, dep, ch, generation).await.is_empty());

    let rev = opt_in(&store, dep, ch, rev, "conv-1", "sender-1", true).await;
    let listed = store.channels(dep, None).await.unwrap();
    assert!(listed[0].pairings[0].proactive_enabled);
    assert_eq!(
        proactive_targets(&store, dep, ch, generation).await,
        unanchored(1)
    );
    assert_eq!(
        store
            .channel_proactive_anchor(dep, ch, generation, "bot-s1".into(), 1)
            .await
            .unwrap(),
        Some(1)
    );
    assert!(
        store
            .channel_proactive_enqueue(dep, ch, generation, "bot-s1".into(), 2, "first".into())
            .await
            .unwrap()
    );
    let items = pending_items(&store, dep, ch, generation).await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].inbox_sequence, None);
    assert_eq!(items[0].reply_target, json!({ "chat": "conv-1" }));

    let rev = opt_in(&store, dep, ch, rev, "conv-1", "sender-1", false).await;
    assert!(pending_items(&store, dep, ch, generation).await.is_empty());
    assert_eq!(
        proactive_targets(&store, dep, ch, generation).await,
        unanchored(0)
    );

    let rev = opt_in(&store, dep, ch, rev, "conv-1", "sender-1", true).await;
    assert_eq!(
        proactive_targets(&store, dep, ch, generation).await,
        unanchored(1)
    );
    assert_eq!(
        store
            .channel_proactive_anchor(dep, ch, generation, "bot-s1".into(), 10)
            .await
            .unwrap(),
        Some(10)
    );
    for (seq, text) in [(9, "stale while off"), (11, "after re-enable")] {
        assert!(
            store
                .channel_proactive_enqueue(dep, ch, generation, "bot-s1".into(), seq, text.into())
                .await
                .unwrap()
        );
    }
    assert!(
        store
            .channel_outbox_enqueue(dep, ch, generation, inbound, 12, "inbound reply".into())
            .await
            .unwrap()
    );
    let texts: Vec<_> = pending_items(&store, dep, ch, generation)
        .await
        .into_iter()
        .map(|item| item.text)
        .collect();
    assert_eq!(texts, ["after re-enable", "inbound reply"]);

    assert_eq!(
        store
            .channel_credential_write(
                dep,
                PROVIDER_A.into(),
                ch,
                generation,
                Some("relogin".into())
            )
            .await
            .unwrap(),
        FenceResult::Applied
    );
    let items = pending_items(&store, dep, ch, generation).await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].inbox_sequence, Some(inbound));
    assert_eq!(
        proactive_targets(&store, dep, ch, generation).await,
        unanchored(1)
    );

    let Updated::Applied { revision: rev, .. } = store
        .pair_channel(dep, pair_req(ch, rev, PairingDecision::Denied))
        .await
        .unwrap()
    else {
        panic!("expected deny applied");
    };
    let mut denied_opt_in = pair_req(ch, rev, PairingDecision::Denied);
    denied_opt_in.proactive_enabled = Some(true);
    assert_eq!(
        store.pair_channel(dep, denied_opt_in).await.unwrap(),
        Updated::Rejected
    );
    let Updated::Applied { .. } = store
        .pair_channel(dep, pair_req(ch, rev, PairingDecision::Approved))
        .await
        .unwrap()
    else {
        panic!("expected re-approve applied");
    };
    let listed = store.channels(dep, None).await.unwrap();
    assert!(!listed[0].pairings[0].proactive_enabled);
    store.close().await.unwrap();
}

#[tokio::test]
async fn proactive_backlog_keeps_only_latest_messages_per_pairing() {
    let dir = tempfile::tempdir().unwrap();
    let (store, dep, ch, _, generation, _) = opted_in_channel(dir.path(), true).await;
    assert_eq!(
        store
            .channel_proactive_anchor(dep, ch, generation, "bot-s1".into(), 0)
            .await
            .unwrap(),
        Some(0)
    );
    let budget = u64::try_from(MAX_PENDING_PROACTIVE_MESSAGES).unwrap();
    let oversized = "x".repeat(PAYLOAD_LIMIT_BYTES + 1);
    for seq in 1..=budget + 3 {
        let text = if seq == 3 {
            oversized.clone()
        } else {
            format!("alert {seq}")
        };
        assert!(
            store
                .channel_proactive_enqueue(dep, ch, generation, "bot-s1".into(), seq, text)
                .await
                .unwrap()
        );
        let items = pending_items(&store, dep, ch, generation).await;
        let mut sequences: Vec<_> = items.iter().map(|item| item.bot_outbox_sequence).collect();
        sequences.dedup();
        let oldest = seq.saturating_sub(budget) + 1;
        assert_eq!(sequences, (oldest..=seq).collect::<Vec<_>>());
        let oversized_chunks = items
            .iter()
            .filter(|item| item.bot_outbox_sequence == 3)
            .count();
        assert_eq!(
            oversized_chunks,
            if (oldest..=seq).contains(&3) { 2 } else { 0 }
        );
    }
    store.close().await.unwrap();

    let conn =
        rusqlite::Connection::open(dir.path().join("root/configuration-rust.sqlite")).unwrap();
    let superseded: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM channel_outbox
             WHERE status = 'failed_terminal' AND last_error = 'proactive_superseded' AND text = ''",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(superseded, 4);
}

#[tokio::test]
async fn inbound_reply_uses_reply_target_rotated_by_proactive_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let (store, dep, ch, _, generation, inbound) = opted_in_channel(dir.path(), true).await;
    assert_eq!(
        store
            .channel_proactive_anchor(dep, ch, generation, "bot-s1".into(), 0)
            .await
            .unwrap(),
        Some(0)
    );
    assert!(
        store
            .channel_proactive_enqueue(dep, ch, generation, "bot-s1".into(), 1, "alert".into())
            .await
            .unwrap()
    );
    let proactive = pending_items(&store, dep, ch, generation).await;
    assert!(matches!(
        store
            .channel_outbox_ack(
                dep,
                PROVIDER_A.into(),
                ch,
                generation,
                proactive[0].id,
                OutboxAckOutcome::Delivered,
                None,
                Some(json!({ "chat": "conv-1", "token": "rotated" })),
            )
            .await
            .unwrap(),
        OutboxAckResult::Updated { status, .. } if status == "delivered"
    ));
    assert!(
        store
            .channel_outbox_enqueue(dep, ch, generation, inbound, 2, "in-flight reply".into())
            .await
            .unwrap()
    );
    let items = pending_items(&store, dep, ch, generation).await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].inbox_sequence, Some(inbound));
    assert_eq!(
        items[0].reply_target,
        json!({ "chat": "conv-1", "token": "rotated" })
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn channel_inbox_contains_operation_identifies_admitted_messages() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigurationStore::for_root(support::root(dir.path()))
        .await
        .unwrap();
    let dep = Uuid::new_v4();
    let ch = Uuid::new_v4();
    let inst = InstanceId(vec![Uuid::new_v4()]);
    store
        .save_channel(dep, save_req(ch, inst, 0, CredentialAction::Keep), None)
        .await
        .unwrap();
    store
        .pair_channel(dep, pair_req(ch, 1, PairingDecision::Approved))
        .await
        .unwrap();
    assert!(matches!(
        store
            .channel_admit(dep, PROVIDER_A.into(), ch, 1, msg("ext-prov-1", "hi"))
            .await
            .unwrap(),
        Admission::Accepted { .. }
    ));
    let pending = store
        .channel_pending_inbox(dep, ch, 1)
        .await
        .unwrap()
        .expect("pending inbox");
    assert!(
        store
            .channel_inbox_contains_operation(pending.operation_id)
            .await
            .unwrap()
    );
    assert!(
        !store
            .channel_inbox_contains_operation(Uuid::new_v4())
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn channels_summary_aggregates_counts_and_redacts_secrets_and_pii() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigurationStore::for_root(support::root(dir.path()))
        .await
        .unwrap();
    let dep = Uuid::new_v4();
    let other_dep = Uuid::new_v4();
    let inst = InstanceId(vec![Uuid::new_v4()]);

    let empty = store.channels_summary(dep).await.unwrap();
    assert!(!empty.configured);
    assert_eq!(empty.total_accounts, 0);
    assert_eq!(empty.enabled_accounts, 0);
    assert_eq!(empty.connected_accounts, 0);
    assert_eq!(empty.pending_pairings, 0);
    assert_eq!(empty.approved_pairings, 0);
    assert!(empty.by_kind.is_empty());

    let tg_connected = Uuid::new_v4();
    let tg_second_enabled = Uuid::new_v4();
    let tg_disabled = Uuid::new_v4();
    let wechat_connecting = Uuid::new_v4();
    let deleted_slack = Uuid::new_v4();
    let other_dep_feishu = Uuid::new_v4();

    let sensitive_config = json!({
        "token": "inline-config-token-111",
        "secret": "inline-config-secret-222",
        "apiBaseUrl": "https://internal-proxy.corp.local/v1",
        "webhookUrl": "https://hooks.internal.corp.local/secret-hook",
        "accountName": "Executive Private Bot",
        "displayName": "Alice Private Display"
    });

    let Updated::Applied {
        revision: tg_rev,
        generation: tg_gen,
    } = store
        .save_channel(
            dep,
            Save {
                id: tg_connected,
                expected_revision: 0,
                installation_id: inst.clone(),
                provider_package: PROVIDER_A.into(),
                channel_kind: "telegram".into(),
                enabled: true,
                config: sensitive_config.clone(),
                credential: CredentialAction::Replace,
                reset_generation: false,
                reset_pairings: false,
            },
            Some("vault-super-secret-token-999".into()),
        )
        .await
        .unwrap()
    else {
        panic!("expected applied save for telegram connected");
    };
    assert_eq!(
        store
            .channel_status_report(
                dep,
                PROVIDER_A.into(),
                tg_connected,
                tg_gen,
                "connected".into(),
                Some("https://status-detail-leak.internal/debug".into()),
            )
            .await
            .unwrap(),
        FenceResult::Applied
    );

    let Updated::Applied {
        revision: tg_rev, ..
    } = store
        .pair_channel(
            dep,
            Pair {
                id: tg_connected,
                expected_revision: tg_rev,
                conversation_id: "conv-secret-room-1".into(),
                sender_id: "sender-alice-pii".into(),
                decision: PairingDecision::Approved,
                proactive_enabled: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected applied approved pairing 1");
    };
    let Updated::Applied {
        revision: tg_rev, ..
    } = store
        .pair_channel(
            dep,
            Pair {
                id: tg_connected,
                expected_revision: tg_rev,
                conversation_id: "conv-secret-room-2".into(),
                sender_id: "sender-bob-pii".into(),
                decision: PairingDecision::Approved,
                proactive_enabled: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected applied approved pairing 2");
    };
    let Updated::Applied { .. } = store
        .pair_channel(
            dep,
            Pair {
                id: tg_connected,
                expected_revision: tg_rev,
                conversation_id: "conv-denied-room".into(),
                sender_id: "sender-denied-pii".into(),
                decision: PairingDecision::Denied,
                proactive_enabled: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected applied denied pairing");
    };
    assert!(matches!(
        store
            .channel_admit(
                dep,
                PROVIDER_A.into(),
                tg_connected,
                tg_gen,
                Incoming {
                    conversation_id: "conv-pending-tg".into(),
                    sender_id: "sender-pending-tg-pii".into(),
                    external_message_id: "ext-tg-pending".into(),
                    text: "hello".into(),
                    reply_target: json!({}),
                },
            )
            .await
            .unwrap(),
        Admission::PairingRequired
    ));

    let Updated::Applied {
        revision: tg2_rev,
        generation: tg2_gen,
    } = store
        .save_channel(
            dep,
            Save {
                id: tg_second_enabled,
                expected_revision: 0,
                installation_id: inst.clone(),
                provider_package: PROVIDER_A.into(),
                channel_kind: "telegram".into(),
                enabled: true,
                config: sensitive_config.clone(),
                credential: CredentialAction::Keep,
                reset_generation: false,
                reset_pairings: false,
            },
            None,
        )
        .await
        .unwrap()
    else {
        panic!("expected applied save for second telegram account");
    };
    let Updated::Applied {
        revision: tg2_rev, ..
    } = store
        .pair_channel(
            dep,
            Pair {
                id: tg_second_enabled,
                expected_revision: tg2_rev,
                conversation_id: "conv-tg2-approved".into(),
                sender_id: "sender-tg2-approved-pii".into(),
                decision: PairingDecision::Approved,
                proactive_enabled: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected applied approved pairing for second telegram account");
    };
    assert!(matches!(
        store
            .pair_channel(
                dep,
                Pair {
                    id: tg_second_enabled,
                    expected_revision: tg2_rev,
                    conversation_id: "conv-tg2-denied".into(),
                    sender_id: "sender-tg2-denied-pii".into(),
                    decision: PairingDecision::Denied,
                    proactive_enabled: None,
                },
            )
            .await
            .unwrap(),
        Updated::Applied { .. }
    ));
    assert!(matches!(
        store
            .channel_admit(
                dep,
                PROVIDER_A.into(),
                tg_second_enabled,
                tg2_gen,
                Incoming {
                    conversation_id: "conv-tg2-pending".into(),
                    sender_id: "sender-tg2-pending-pii".into(),
                    external_message_id: "ext-tg2-pending".into(),
                    text: "ping".into(),
                    reply_target: json!({}),
                },
            )
            .await
            .unwrap(),
        Admission::PairingRequired
    ));

    let Updated::Applied {
        revision: dis_rev,
        generation: dis_gen,
    } = store
        .save_channel(
            dep,
            Save {
                id: tg_disabled,
                expected_revision: 0,
                installation_id: inst.clone(),
                provider_package: PROVIDER_A.into(),
                channel_kind: "telegram".into(),
                enabled: true,
                config: sensitive_config.clone(),
                credential: CredentialAction::Keep,
                reset_generation: false,
                reset_pairings: false,
            },
            None,
        )
        .await
        .unwrap()
    else {
        panic!("expected applied initial save for telegram disabled");
    };
    let Updated::Applied {
        revision: dis_rev, ..
    } = store
        .pair_channel(
            dep,
            Pair {
                id: tg_disabled,
                expected_revision: dis_rev,
                conversation_id: "conv-disabled-approved".into(),
                sender_id: "sender-disabled-approved-pii".into(),
                decision: PairingDecision::Approved,
                proactive_enabled: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected applied approved pairing before disable");
    };
    assert!(matches!(
        store
            .channel_admit(
                dep,
                PROVIDER_A.into(),
                tg_disabled,
                dis_gen,
                Incoming {
                    conversation_id: "conv-disabled-pending".into(),
                    sender_id: "sender-disabled-pending-pii".into(),
                    external_message_id: "ext-disabled-pending".into(),
                    text: "hi".into(),
                    reply_target: json!({}),
                },
            )
            .await
            .unwrap(),
        Admission::PairingRequired
    ));
    assert!(matches!(
        store
            .save_channel(
                dep,
                Save {
                    id: tg_disabled,
                    expected_revision: dis_rev,
                    installation_id: inst.clone(),
                    provider_package: PROVIDER_A.into(),
                    channel_kind: "telegram".into(),
                    enabled: false,
                    config: sensitive_config.clone(),
                    credential: CredentialAction::Keep,
                    reset_generation: false,
                    reset_pairings: false,
                },
                None,
            )
            .await
            .unwrap(),
        Updated::Applied { .. }
    ));

    let Updated::Applied {
        generation: wc_gen, ..
    } = store
        .save_channel(
            dep,
            Save {
                id: wechat_connecting,
                expected_revision: 0,
                installation_id: inst.clone(),
                provider_package: PROVIDER_B.into(),
                channel_kind: "wechat.ilink".into(),
                enabled: true,
                config: sensitive_config.clone(),
                credential: CredentialAction::Replace,
                reset_generation: false,
                reset_pairings: false,
            },
            Some("wechat-ilink-secret-888".into()),
        )
        .await
        .unwrap()
    else {
        panic!("expected applied save for wechat");
    };
    assert_eq!(
        store
            .channel_status_report(
                dep,
                PROVIDER_B.into(),
                wechat_connecting,
                wc_gen,
                "connecting".into(),
                None,
            )
            .await
            .unwrap(),
        FenceResult::Applied
    );
    assert!(matches!(
        store
            .channel_admit(
                dep,
                PROVIDER_B.into(),
                wechat_connecting,
                wc_gen,
                Incoming {
                    conversation_id: "conv-pending-wc".into(),
                    sender_id: "sender-pending-wc-pii".into(),
                    external_message_id: "ext-wc-pending".into(),
                    text: "hi".into(),
                    reply_target: json!({}),
                },
            )
            .await
            .unwrap(),
        Admission::PairingRequired
    ));

    let Updated::Applied {
        revision: del_rev,
        generation: del_gen,
    } = store
        .save_channel(
            dep,
            Save {
                id: deleted_slack,
                expected_revision: 0,
                installation_id: inst.clone(),
                provider_package: PROVIDER_A.into(),
                channel_kind: "slack.socket".into(),
                enabled: true,
                config: json!({}),
                credential: CredentialAction::Keep,
                reset_generation: false,
                reset_pairings: false,
            },
            None,
        )
        .await
        .unwrap()
    else {
        panic!("expected applied save for deleted slack");
    };
    let Updated::Applied {
        revision: del_rev, ..
    } = store
        .pair_channel(
            dep,
            Pair {
                id: deleted_slack,
                expected_revision: del_rev,
                conversation_id: "conv-deleted-approved".into(),
                sender_id: "sender-deleted-approved-pii".into(),
                decision: PairingDecision::Approved,
                proactive_enabled: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected applied pairing for deleted slack");
    };
    assert!(matches!(
        store
            .channel_admit(
                dep,
                PROVIDER_A.into(),
                deleted_slack,
                del_gen,
                Incoming {
                    conversation_id: "conv-deleted-pending".into(),
                    sender_id: "sender-deleted-pending-pii".into(),
                    external_message_id: "ext-del-pending".into(),
                    text: "hi".into(),
                    reply_target: json!({}),
                },
            )
            .await
            .unwrap(),
        Admission::PairingRequired
    ));
    assert!(matches!(
        store
            .remove_channel(
                dep,
                Remove {
                    id: deleted_slack,
                    expected_revision: del_rev,
                },
            )
            .await
            .unwrap(),
        Updated::Applied { .. }
    ));

    let Updated::Applied {
        revision: other_rev,
        generation: other_gen,
    } = store
        .save_channel(
            other_dep,
            Save {
                id: other_dep_feishu,
                expected_revision: 0,
                installation_id: inst,
                provider_package: PROVIDER_A.into(),
                channel_kind: "feishu".into(),
                enabled: true,
                config: json!({}),
                credential: CredentialAction::Keep,
                reset_generation: false,
                reset_pairings: false,
            },
            None,
        )
        .await
        .unwrap()
    else {
        panic!("expected applied save for other deployment feishu");
    };
    assert!(matches!(
        store
            .pair_channel(
                other_dep,
                Pair {
                    id: other_dep_feishu,
                    expected_revision: other_rev,
                    conversation_id: "conv-other-approved".into(),
                    sender_id: "sender-other-approved-pii".into(),
                    decision: PairingDecision::Approved,
                    proactive_enabled: None,
                },
            )
            .await
            .unwrap(),
        Updated::Applied { .. }
    ));
    assert!(matches!(
        store
            .channel_admit(
                other_dep,
                PROVIDER_A.into(),
                other_dep_feishu,
                other_gen,
                Incoming {
                    conversation_id: "conv-other-pending".into(),
                    sender_id: "sender-other-pending-pii".into(),
                    external_message_id: "ext-other-pending".into(),
                    text: "hi".into(),
                    reply_target: json!({}),
                },
            )
            .await
            .unwrap(),
        Admission::PairingRequired
    ));

    let summary = store.channels_summary(dep).await.unwrap();
    assert!(summary.configured);
    assert_eq!(summary.total_accounts, 4);
    assert_eq!(summary.enabled_accounts, 3);
    assert_eq!(summary.connected_accounts, 1);
    assert_eq!(summary.pending_pairings, 3);
    assert_eq!(summary.approved_pairings, 3);
    assert_eq!(summary.by_kind.len(), 2);

    assert_eq!(summary.by_kind[0].channel_kind, "telegram");
    assert_eq!(summary.by_kind[0].account_count, 3);
    assert_eq!(summary.by_kind[0].enabled_count, 2);
    assert_eq!(summary.by_kind[0].connected_count, 1);
    assert_eq!(summary.by_kind[0].pending_pairings_count, 2);
    assert_eq!(summary.by_kind[0].approved_pairings_count, 3);

    assert_eq!(summary.by_kind[1].channel_kind, "wechat.ilink");
    assert_eq!(summary.by_kind[1].account_count, 1);
    assert_eq!(summary.by_kind[1].enabled_count, 1);
    assert_eq!(summary.by_kind[1].connected_count, 0);
    assert_eq!(summary.by_kind[1].pending_pairings_count, 1);
    assert_eq!(summary.by_kind[1].approved_pairings_count, 0);

    let serialized = serde_json::to_string(&summary).unwrap();
    for forbidden in [
        "token",
        "secret",
        "webhook",
        "apiBaseUrl",
        "senderId",
        "conversationId",
        "accountName",
        "displayName",
        "statusDetail",
        "internal-proxy.corp.local",
        "hooks.internal.corp.local",
        "status-detail-leak.internal",
        "Executive Private Bot",
        "Alice Private Display",
        "sender-alice-pii",
        "sender-bob-pii",
        "sender-pending-tg-pii",
        "sender-pending-wc-pii",
        "conv-secret-room",
        "conv-pending-",
        "vault-super-secret",
        "wechat-ilink-secret",
        "slack.socket",
        "feishu",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "channels summary leaked forbidden token/PII {forbidden:?}: {serialized}"
        );
    }
}
