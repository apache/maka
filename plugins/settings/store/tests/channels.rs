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
    Incoming, MAX_OUTBOX_ATTEMPTS, OutboxAckOutcome, OutboxAckResult, OutboxPullResult, Pair,
    PairingDecision, Remove, Save, Updated,
};
use maka_event_log::root::RootOwner;
use maka_plugin_core::composition::InstanceId;
use serde_json::json;
use std::{path::Path, sync::Arc};
use uuid::Uuid;

async fn reopen(path: &Path) -> ConfigurationStore {
    let owner = Arc::new(RootOwner::open(&path.join("root"), &support::namespaces(path)).unwrap());
    ConfigurationStore::for_root(owner).await.unwrap()
}

fn save_req(id: Uuid, inst: InstanceId, rev: u64, cred: CredentialAction) -> Save {
    Save {
        id,
        expected_revision: rev,
        installation_id: inst,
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
            .channel_admit(ch, 1, 1, msg("ext-0", "hi"))
            .await
            .unwrap(),
        Admission::PairingRequired
    );
    assert_eq!(
        store
            .channel_admit(ch, 1, 1, msg("ext-0", "hi"))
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
            .channel_admit(ch, 1, 2, msg("ext-denied", "blocked"))
            .await
            .unwrap(),
        Admission::Denied
    );
    assert!(store.channel_pending_inbox(ch, 1).await.unwrap().is_none());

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
    assert!(matches!(
        store
            .channel_admit(ch, 2, 4, msg("ext-1", "hello"))
            .await
            .unwrap(),
        Admission::Accepted {
            feedback_stage: FeedbackStage::Accepted,
            ..
        }
    ));
    assert_eq!(
        store
            .channel_admit(ch, 2, 4, msg("ext-1", "hello"))
            .await
            .unwrap(),
        Admission::Duplicate
    );
    store.close().await.unwrap();

    let store = reopen(dir.path()).await;
    assert_eq!(
        store
            .channel_admit(ch, 2, 4, msg("ext-1", "hello"))
            .await
            .unwrap(),
        Admission::Duplicate
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn vault_credential_isolation_and_rotation() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigurationStore::for_root(support::root(dir.path()))
        .await
        .unwrap();
    let (dep, ch, inst) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        InstanceId(vec![Uuid::new_v4()]),
    );
    let secret = "super-secret-channel-token-v1";

    assert_eq!(
        store
            .save_channel(
                dep,
                save_req(ch, inst, 0, CredentialAction::Replace),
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
    assert_eq!(
        store.channel_credential_read(ch, 1, 1).await.unwrap(),
        CredentialReadResult::Found {
            secret: Some(secret.into()),
            generation: 1
        }
    );
    assert_eq!(
        store
            .channel_credential_write(ch, 1, 1, Some("rotated-v2".into()))
            .await
            .unwrap(),
        FenceResult::Applied
    );
    assert_eq!(
        store.channel_credential_read(ch, 1, 1).await.unwrap(),
        CredentialReadResult::Found {
            secret: Some("rotated-v2".into()),
            generation: 1
        }
    );
    assert_eq!(
        store
            .remove_channel(
                dep,
                Remove {
                    id: ch,
                    expected_revision: 1
                }
            )
            .await
            .unwrap(),
        Updated::Applied {
            revision: 2,
            generation: 2
        }
    );
    assert_eq!(
        store.channel_credential_read(ch, 2, 2).await.unwrap(),
        CredentialReadResult::Revoked
    );
    store.close().await.unwrap();

    let conn =
        rusqlite::Connection::open(dir.path().join("root/configuration-rust.sqlite")).unwrap();
    let leaked: i64 = conn
        .query_row("SELECT COUNT(*) FROM channel_accounts WHERE config LIKE '%secret%' OR COALESCE(status_detail, '') LIKE '%secret%'", [], |r| r.get(0))
        .unwrap();
    let vault_left: i64 = conn
        .query_row("SELECT COUNT(*) FROM plugin_credentials WHERE package_id = 'maka.host.channels' AND scope_id = ?", [ch.to_string()], |r| r.get(0))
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
        .channel_admit(ch, 1, 2, msg("m1", "ping"))
        .await
        .unwrap()
    else {
        panic!("expected accepted");
    };
    assert!(
        store
            .channel_outbox_enqueue(ch, 1, sequence, 1, "pong".into())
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
            .channel_status_report(ch, 1, "running".into(), None)
            .await
            .unwrap(),
        FenceResult::StaleGeneration
    );
    assert_eq!(
        store.channel_credential_read(ch, 1, 3).await.unwrap(),
        CredentialReadResult::StaleGeneration
    );
    assert_eq!(
        store
            .channel_credential_write(ch, 1, 3, Some("hijack".into()))
            .await
            .unwrap(),
        FenceResult::StaleGeneration
    );
    assert_eq!(
        store
            .channel_admit(ch, 1, 3, msg("m2", "stale"))
            .await
            .unwrap(),
        Admission::StaleGeneration
    );
    assert_eq!(
        store.channel_outbox_pull(ch, 1, 10).await.unwrap(),
        OutboxPullResult::StaleGeneration
    );
    assert_eq!(
        store
            .channel_outbox_ack(ch, 1, 1, OutboxAckOutcome::Delivered, None, None)
            .await
            .unwrap(),
        OutboxAckResult::StaleGeneration
    );
    assert_eq!(
        store
            .channel_status_report(ch, 2, "running".into(), None)
            .await
            .unwrap(),
        FenceResult::Applied
    );
    assert_eq!(
        store.channel_credential_read(ch, 2, 3).await.unwrap(),
        CredentialReadResult::Found {
            secret: Some("tok".into()),
            generation: 2
        }
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn outbox_restart_recovery_and_terminal_failure_stops_retries() {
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
        .channel_admit(ch, 1, 2, msg("m1", "go"))
        .await
        .unwrap()
    else {
        panic!("expected accepted");
    };
    assert!(
        store
            .channel_outbox_enqueue(ch, 1, sequence, 1, "r1".into())
            .await
            .unwrap()
    );
    assert!(
        store
            .channel_outbox_enqueue(ch, 1, sequence, 1, "r1".into())
            .await
            .unwrap()
    );
    assert!(
        store
            .channel_outbox_enqueue(ch, 1, sequence, 2, "r2".into())
            .await
            .unwrap()
    );
    assert!(
        store
            .channel_outbox_enqueue(ch, 1, sequence, 3, "r3".into())
            .await
            .unwrap()
    );
    store.close().await.unwrap();

    let store = reopen(dir.path()).await;
    let OutboxPullResult::Ready { items, .. } = store.channel_outbox_pull(ch, 1, 10).await.unwrap()
    else {
        panic!("expected ready");
    };
    assert_eq!(items.len(), 3);
    assert_eq!(
        store
            .channel_outbox_ack(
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
            attempts: 1
        }
    );
    for attempt in 1..MAX_OUTBOX_ATTEMPTS {
        assert_eq!(
            store
                .channel_outbox_ack(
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
                status: "pending".into(),
                attempts: attempt
            }
        );
    }
    assert_eq!(
        store
            .channel_outbox_ack(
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
            attempts: MAX_OUTBOX_ATTEMPTS
        }
    );
    assert_eq!(
        store
            .channel_outbox_ack(ch, 1, items[2].id, OutboxAckOutcome::Delivered, None, None)
            .await
            .unwrap(),
        OutboxAckResult::Updated {
            status: "delivered".into(),
            attempts: 0
        }
    );
    store.close().await.unwrap();

    let store = reopen(dir.path()).await;
    let OutboxPullResult::Ready { items, .. } = store.channel_outbox_pull(ch, 1, 10).await.unwrap()
    else {
        panic!("expected ready");
    };
    assert!(items.is_empty());
    assert!(store.channels(dep, None).await.unwrap()[0].pairings[0].reply_delivered);
    store.close().await.unwrap();
}
