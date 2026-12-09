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
    InboxFinalStatus, Incoming, MAX_OUTBOX_ATTEMPTS, MAX_RETAINED_REJECTED_INBOX,
    MAX_RETAINED_TERMINAL_INBOX, MAX_UNACKED_TERMINAL_FEEDBACK, OutboxAckOutcome, OutboxAckResult,
    OutboxPullResult, PAYLOAD_LIMIT_BYTES, Pair, PairingDecision, ProactiveTargets, Remove, Save,
    Updated,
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
    }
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

    // Approve Alice, Bob, and Eve; Eve never sends an inbound message so she has no reply_target.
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
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected approved pairing for {sender}");
        };
        rev = revision;
    }

    // No sender has an established reply_target yet, so proactive targets are empty.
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

    // Alice sends her first message while bot-s1 already has historical sequences 1..=10.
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
            .channel_inbox_bind_turn(dep, ch, generation, alice_seq, "turn-alice-1".into())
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

    // Inbound turn is recorded in installation inbound state, so proactive routing skips seq 11.
    let inbound_state = store
        .channel_installation_inbound_state(
            dep,
            inst.clone(),
            "bot-s1".into(),
            vec!["turn-alice-1".into(), "turn-proactive-1".into()],
        )
        .await
        .unwrap();
    assert!(!inbound_state.has_unsubmitted);
    assert!(inbound_state.unresolved_dispatched.is_empty());
    assert!(inbound_state.known_inbound_turns.contains("turn-alice-1"));
    assert!(
        !inbound_state
            .known_inbound_turns
            .contains("turn-proactive-1")
    );

    // Pull & ack Alice's inbound reply with next_reply_target rotation, then ack feedback
    // (which clears channel_inbox.reply_target to '{}').
    let OutboxPullResult::Ready { items, .. } = store
        .channel_outbox_pull(dep, PROVIDER_A.into(), ch, generation, 10)
        .await
        .unwrap()
    else {
        panic!("expected ready");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].inbox_sequence, alice_seq);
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

    // Advance past inbound seq 11, then Bob joins at head 12 (unanchored until anchored at 12).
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
    // Anchor Bob at cursor 12 without overwriting Alice's cursor 11.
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

    // Proactive seq 12 must reach Alice (cursor 11 < 12) with her rotated tok-a2,
    // NOT Bob (anchored at 12) and NOT Eve (no reply_target).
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
    // Proactive seq 13 reaches both Alice and Bob (still not Eve).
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
    // Re-enqueuing seq 12 and 13 is a strict no-op (cursor already at 13 + unique index).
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

    // Reopen store to verify durability across restart.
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
    assert_eq!(items[0].inbox_sequence, 0);
    assert_eq!(items[0].sender_id, "alice");
    assert_eq!(items[0].text, "proactive for alice only");
    assert_eq!(
        items[0].reply_target,
        json!({ "chat": "conv-alice", "token": "tok-a2" })
    );
    assert_eq!(items[1].inbox_sequence, 0);
    assert_eq!(items[1].sender_id, "alice");
    assert_eq!(items[1].text, "proactive for both");
    assert_eq!(items[2].inbox_sequence, 0);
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

    // Replacing the Bot session (bot-s2 starting at sequence 1) re-anchors cleanly without
    // colliding with bot-s1's sequences.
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

    // Verify channel_inbox_turn index is used for inbound turn lookups.
    let conn =
        rusqlite::Connection::open(dir.path().join("root/configuration-rust.sqlite")).unwrap();
    let plan: Vec<String> = conn
        .prepare(
            "EXPLAIN QUERY PLAN SELECT EXISTS(
                 SELECT 1 FROM channel_inbox i
                 JOIN channel_accounts a ON a.id = i.account_id
                 WHERE i.session_id = ? AND i.turn_id = ?
                   AND a.deployment = ? AND a.installation = ? AND a.deleted = 0
             )",
        )
        .unwrap()
        .query_map(
            rusqlite::params![
                "bot-s1",
                "turn-alice-1",
                dep.to_string(),
                serde_json::to_string(&inst).unwrap()
            ],
            |r| r.get::<_, String>(3),
        )
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    let plan_text = plan.join(" | ");
    assert!(
        plan_text.contains("channel_inbox_turn"),
        "expected channel_inbox_turn index in query plan, got: {plan_text}"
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

    // Disabling the account closes pending proactive outbox items and clears proactive cursors.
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

    // Re-enabling sees the pairing unanchored so the bridge anchors to the current head (e.g. 20)
    // and never floods messages 7..=20 that occurred while disabled.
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

    // Denying the sender immediately closes the pending proactive item and clears reply_target.
    let Updated::Applied { .. } = store
        .pair_channel(
            dep,
            Pair {
                id: ch,
                expected_revision: rev4,
                conversation_id: "conv-1".into(),
                sender_id: "user-1".into(),
                decision: PairingDecision::Denied,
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
