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

//! Full-scenario forward-upgrade compatibility harness ("Time Capsule").
//!
//! Three execution modes:
//! - Default (no env vars): produces a fresh capsule with the current `maka`
//!   binary and immediately verifies cold upgrade, exhaustive deserialization,
//!   and live continuation against a copy of that capsule.
//! - Produce (`MAKA_COMPAT_PRODUCE_CAPSULE=<dir>`): runs the complex scenario
//!   using `MAKA_COMPAT_BIN` (or `CARGO_BIN_EXE_maka`) and seals the resulting
//!   State Root, isolated `$HOME`, portable checkpoint, and `capsule-manifest.json`
//!   into `<dir>`.
//! - Verify (`MAKA_COMPAT_VERIFY_CAPSULE=<dir>`): copies the historical capsule
//!   in `<dir>` into a temp directory, boots `MAKA_COMPAT_BIN` (or
//!   `CARGO_BIN_EXE_maka`) against the copied old State Root, and verifies:
//!     1. Cold startup and atomic schema/data migrations.
//!     2. Exhaustive read/deserialization sweep across every persisted domain.
//!     3. Live continuation (updating settings, continuing the old conversation
//!        with Code Mode reading pre-upgrade `SessionData`, posting to the old
//!        Room, Recall indexing, and clean SQLite integrity checks).
//!
//! Keep this scenario in sync whenever persisted tables, JSON payloads, or
//! core stateful features are added or changed.

#![cfg(unix)]

#[path = "support/activation_compat.rs"]
mod activation_compat;
#[path = "support/execution_compat.rs"]
mod execution_compat;
#[path = "support/host.rs"]
mod host;
#[path = "support/maka_server_compat.rs"]
mod maka_server_compat;

use futures_util::{FutureExt, future::BoxFuture};
use host::Host;
use maka_capabilities::call::{Attachments, ReadResource, ResourceEncoding};
use maka_config::{
    ConfigurationStore,
    access::{PeerAccessSync, PeerId},
};
use maka_event_log::root::{RootNamespaces, RootOwner};
use maka_host_runtime::application::{host::Client, transport::Reply};
use maka_mock_ai::{
    ControlPlaneConfig, FinishReason, MockAiBuilder, MockAiServer, ModelEntry, NormalizedRequest,
    Protocol, TurnContext, TurnPlan, Usage,
};
use maka_plugin_core::{
    contract::ResourceType,
    deployment::DeploymentRef,
    operation::{OperationCleanup, OperationOutcome, OperationResult, Receipt},
};
use maka_remote_client::{
    FleetRouter, OperationState, PendingOperationJournal, PreparedRootMutation, RemoteClientError,
    RootId, RootTransport,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    ops::Range,
    os::unix::fs::PermissionsExt,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::process::Command;
use uuid::Uuid;

const PRODUCE_ENV: &str = "MAKA_COMPAT_PRODUCE_CAPSULE";
const VERIFY_ENV: &str = "MAKA_COMPAT_VERIFY_CAPSULE";
const BIN_ENV: &str = "MAKA_COMPAT_BIN";
const ATTACHMENT_BYTES: &[u8] = "compat capsule attachment — 兼容性附件\n".as_bytes();
const COMPACTION_PROMPT: &str = "Preserve upgrade compatibility markers across restarts.";
const SESSION_SYSTEM_PROMPT: &str = "Preserve session system prompt markers across restarts.";

const COMPACT_MEMORY_INPUT: &str = "Use cobalt for this project's diagrams.";
const MANUAL_COMPACT_PROMPT: &str = "Produce the manual compatibility checkpoint.";
const AUTOMATIC_COMPACT_PROMPT: &str = "PR7-CUT";
const AUTOMATIC_CHECKPOINT: &str = "The model summary of the overflow compatibility checkpoint.";
const PRESET_NAME: &str = "Compat Reviewer";
const COMPAT_PEER_GRANT: &str = "compat-host-publication";
const COMPAT_PAIRING_HASH: [u8; 32] = [31; 32];
const COMPAT_MCP_OWNER: &str = "compat-mcp-owner";
const COMPAT_MCP_WORKSPACE: &str =
    "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const COMPAT_MCP_REVISION: &str =
    "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const COMPAT_MCP_NEXT_REVISION: &str =
    "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

const COMPAT_RELAY_TOKEN: &str = "compat-test-relay-token";

async fn save_compat_relay(
    settings: &ConfigurationStore,
    auth: maka_config::remote_access::RelayAuthUpdate,
) {
    use maka_config::remote_access::{RemoteAccessUpdate, RemoteRelayUpdate};
    let config = settings
        .update_remote_access(
            RemoteAccessUpdate {
                enabled: false,
                relay_only: true,
                relays: vec![RemoteRelayUpdate {
                    endpoint: maka_remote_pairing::RelayEndpoint {
                        url: "https://relay.example.test/".into(),
                        quic_port: Some(8443),
                        cert_sha256: None,
                    },
                    ca_der_path: None,
                    auth,
                }],
            },
            1,
        )
        .await
        .unwrap();
    assert!(
        !serde_json::to_string(&config)
            .unwrap()
            .contains(COMPAT_RELAY_TOKEN)
    );
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelShareCapsule {
    share_id: String,
    consumer_peer_id: String,
    source_id: String,
    source_share_id: String,
    source_key_file: String,
}

async fn seed_model_shares_compat(settings: &ConfigurationStore) -> ModelShareCapsule {
    use maka_agent_facts::configuration::policy::{
        ExternalAgentShareScope, ModelShareScope, ShareScope,
    };
    use maka_config::model_shares::{
        BeginConnectModelShareSource, ModelShareSourceState, NewModelShare, RedeemOutcome,
        summarize_scope,
    };
    use maka_remote_pairing::{DeviceIdentity, room_invite::RoomRoutes};

    let share_id = "0123456789abcdef0123456789abcdef".to_owned();
    let secret_hash = [0x42u8; 32];
    let scope = ShareScope {
        models: ModelShareScope::All,
        external_agents: ExternalAgentShareScope::None,
    };
    settings
        .create_model_share(NewModelShare {
            share_id: share_id.clone(),
            secret_hash,
            scope: scope.clone(),
            note: "compat-capsule-share".into(),
            invite_expires_at_ms: i64::MAX as u64,
            grant_expires_at_ms: None,
            token_limit: None,
            created_at_ms: 1_000,
        })
        .await
        .unwrap();
    let consumer_peer_id = DeviceIdentity::generate().unwrap().public_key().to_string();
    let redeemed = settings
        .redeem_model_share(
            share_id.clone(),
            secret_hash,
            consumer_peer_id.clone(),
            "CompatConsumer".into(),
            2_000,
        )
        .await
        .unwrap();
    assert!(matches!(redeemed, RedeemOutcome::Redeemed(_)));

    let provider_peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let source_share_id = "fedcba9876543210fedcba9876543210".to_owned();
    let pending = settings
        .begin_connect_model_share_source(BeginConnectModelShareSource {
            provider_peer_id: provider_peer,
            share_id: source_share_id.clone(),
            provider_root_id: "aa".repeat(32),
            provider_name: "CompatProvider".into(),
            note: "compat-capsule-source".into(),
            routes: RoomRoutes {
                relays: Vec::new(),
                direct_addrs: vec!["127.0.0.1:4242".parse().unwrap()],
            },
            scope_summary: summarize_scope(&scope),
            expires_at_ms: None,
            token_limit: None,
            tokens_used: 0,
            now_ms: 2_000,
        })
        .await
        .unwrap();
    assert_eq!(pending.state, ModelShareSourceState::Pending);

    ModelShareCapsule {
        share_id,
        consumer_peer_id,
        source_id: pending.source_id,
        source_share_id,
        source_key_file: pending.key_file,
    }
}

async fn verify_model_shares_compat(
    settings: &ConfigurationStore,
    capsule: Option<&ModelShareCapsule>,
    has_v16_migration: bool,
) {
    use maka_agent_facts::configuration::policy::{
        ExternalAgentShareScope, ModelShareScope, ShareScope,
    };
    use maka_config::model_shares::{
        BeginConnectModelShareSource, ModelShareSourceState, NewModelShare, RedeemOutcome,
        summarize_scope,
    };
    use maka_remote_pairing::{DeviceIdentity, room_invite::RoomRoutes};

    let scope = ShareScope {
        models: ModelShareScope::All,
        external_agents: ExternalAgentShareScope::None,
    };
    if has_v16_migration {
        assert!(
            capsule.is_some(),
            "capsule with configuration-rust.sqlite migration 16 must record model_share manifest"
        );
    }
    if let Some(cap) = capsule {
        // New capsules must retain their pre-upgrade redeemed share and pending source intact.
        let share = settings
            .get_model_share(cap.share_id.clone())
            .await
            .unwrap()
            .expect("pre-upgrade redeemed model share missing after upgrade");
        assert_eq!(
            share.consumer_peer_id.as_deref(),
            Some(cap.consumer_peer_id.as_str())
        );
        assert_eq!(share.note, "compat-capsule-share");
        assert_eq!((share.token_limit, share.tokens_used), (None, 0));
        assert!(share.redeemed_at_ms.is_some());
        assert!(share.revoked_at_ms.is_none());

        let other_peer = DeviceIdentity::generate().unwrap().public_key().to_string();
        let replay = settings
            .redeem_model_share(
                cap.share_id.clone(),
                [0x42u8; 32],
                other_peer,
                "Other".into(),
                3_000,
            )
            .await
            .unwrap();
        assert!(matches!(replay, RedeemOutcome::Denied(_)));

        let updated = settings
            .update_model_share(
                cap.share_id.clone(),
                Some(ShareScope {
                    models: ModelShareScope::Selected {
                        connection_ids: vec!["compat-conn".into()],
                        models: Vec::new(),
                    },
                    external_agents: ExternalAgentShareScope::None,
                }),
                Some("compat-updated".into()),
                None,
                Some(Some(100)),
                3_100,
            )
            .await
            .unwrap()
            .expect("share missing during update");
        assert_eq!(updated.note, "compat-updated");
        assert_eq!(
            settings
                .record_model_share_tokens(cap.share_id.clone(), 110)
                .await
                .unwrap(),
            (110, Some(100))
        );
        assert!(
            settings
                .revoke_model_share(cap.share_id.clone(), 3_200)
                .await
                .unwrap()
        );

        let src = settings
            .get_model_share_source(cap.source_id.clone())
            .await
            .unwrap()
            .expect("pre-upgrade pending model share source missing after upgrade");
        assert_eq!(src.share_id, cap.source_share_id);
        assert_eq!(src.key_file, cap.source_key_file);
        assert_eq!(src.state, ModelShareSourceState::Pending);
        assert_eq!(src.provider_root_id, "aa".repeat(32));
        assert_eq!(src.provider_name, "CompatProvider");
        assert_eq!(src.note, "compat-capsule-source");
        assert!(src.routes.relays.is_empty());
        assert_eq!(
            src.routes.direct_addrs,
            vec!["127.0.0.1:4242".parse().unwrap()]
        );
        assert_eq!(src.scope_summary, summarize_scope(&scope));
        assert_eq!(src.expires_at_ms, None);
        assert_eq!((src.token_limit, src.tokens_used), (None, 0));
        let activated = settings
            .sync_model_share_source(
                cap.source_id.clone(),
                maka_remote_pairing::model_share::ModelShareGrant {
                    provider_name: "CompatProvider".into(),
                    note: "compat-capsule-source".into(),
                    scope_summary: summarize_scope(&scope),
                    grant_expires_at_ms: None,
                    token_limit: Some(100),
                    tokens_used: 40,
                },
                Some(RoomRoutes {
                    relays: Vec::new(),
                    direct_addrs: vec!["127.0.0.1:4242".parse().unwrap()],
                }),
                3_300,
            )
            .await
            .unwrap()
            .expect("pending source missing on activate");
        assert_eq!(activated.state, ModelShareSourceState::Active);
        assert_eq!(
            (activated.token_limit, activated.tokens_used),
            (Some(100), 40)
        );
        assert_eq!(
            settings
                .remove_model_share_source(cap.source_id.clone())
                .await
                .unwrap()
                .as_deref(),
            Some(cap.source_key_file.as_str())
        );
        return;
    }

    // Historical capsules sealed before migration 0016 verify forward migration and table usability.
    let share_id = "0123456789abcdef0123456789abcdef".to_owned();
    let secret_hash = [0x42u8; 32];
    let created = settings
        .create_model_share(NewModelShare {
            share_id: share_id.clone(),
            secret_hash,
            scope: scope.clone(),
            note: "compat-share".into(),
            invite_expires_at_ms: i64::MAX as u64,
            grant_expires_at_ms: None,
            token_limit: None,
            created_at_ms: 1_000,
        })
        .await
        .unwrap();
    assert_eq!(created.share_id, share_id);
    let peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let redeemed = settings
        .redeem_model_share(share_id.clone(), secret_hash, peer, "Compat".into(), 2_000)
        .await
        .unwrap();
    assert!(matches!(redeemed, RedeemOutcome::Redeemed(_)));
    let provider_peer = DeviceIdentity::generate().unwrap().public_key().to_string();
    let src = settings
        .begin_connect_model_share_source(BeginConnectModelShareSource {
            provider_peer_id: provider_peer,
            share_id: "fedcba9876543210fedcba9876543210".into(),
            provider_root_id: "aa".repeat(32),
            provider_name: "CompatProvider".into(),
            note: "compat-source".into(),
            routes: RoomRoutes {
                relays: Vec::new(),
                direct_addrs: vec!["127.0.0.1:4242".parse().unwrap()],
            },
            scope_summary: summarize_scope(&scope),
            expires_at_ms: None,
            token_limit: None,
            tokens_used: 0,
            now_ms: 2_000,
        })
        .await
        .unwrap();
    assert!(settings.revoke_model_share(share_id, 2_200).await.unwrap());
    assert!(
        settings
            .remove_model_share_source(src.source_id)
            .await
            .unwrap()
            .is_some()
    );
}

async fn seed_pairing_invite(settings: &ConfigurationStore) {
    settings
        .create_host_peer_pairing_invite(
            maka_config::access::NewHostPeerPairingInvite {
                invite_id: "compat-pairing-invite".into(),
                secret_hash: COMPAT_PAIRING_HASH,
                host_grant: COMPAT_PEER_GRANT.into(),
                label: Some("Compat device".into()),
                expires_at_ms: i64::MAX as u64,
                created_at: "2026-09-12T00:00:00Z".into(),
            },
            0,
        )
        .await
        .unwrap();
}

async fn continue_room_invite(
    root: &Path,
    room: &str,
    seed: bool,
    redeem: bool,
    seed_wake: bool,
    expected_guest_wake_run_id: Option<&str>,
    expect_space_wake: bool,
) -> Option<String> {
    use maka_agent_state::room::{
        RoomStore,
        guest::{BeginJoin, Deny, Home},
        invite::{Invite, Redemption},
    };
    let db = root.join("runtime-rust.sqlite");
    let session = room.to_owned();
    let owner: maka_agent_facts::durable::RunOwner = tokio::task::spawn_blocking(move || {
        let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let owner: String = conn
            .query_row(
                "SELECT owner FROM agent_rooms WHERE session=?",
                [session],
                |r| r.get(0),
            )
            .unwrap();
        serde_json::from_str(&owner).unwrap()
    })
    .await
    .unwrap();
    let store = maka_transport::open_store(
        open_compat_root_owner(root).await,
        &maka_product_native::root_migrations(),
    )
    .await
    .unwrap();
    let data = store.data_writer().unwrap();
    let rooms = RoomStore::new(data.clone(), owner.clone());
    use maka_agent_facts::{
        durable::{
            BackendSpec, Budget, Fact, RunId, RunOrigin, RunSpec, SCHEMA_VERSION, Terminal,
            Trigger, UnixMillis,
        },
        execution::{CollaborationMode, ModelBinding},
        input::{DeliveredMessage, MessageInput, RunInput},
        language::Language,
        message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage},
        room::{RoomAuthor, RoomDeliveryState},
    };
    use maka_agent_state::{
        Admission, Change, ContentBlob, DriverDomain, Store,
        room::{
            Post,
            invite::{AgentHint, MemberEvent},
        },
    };
    let wake_id = "compat-room-wake";
    let peer = "compat-agent";
    if seed_wake {
        rooms
            .issue_invite(Invite {
                id: wake_id.into(),
                room: room.into(),
                hash: [48; 32],
                label: "Compat".into(),
                mode: "collaborate".into(),
                max_uses: 1,
                expires_at: i64::MAX as u64,
            })
            .await
            .unwrap();
    }
    let member = rooms
        .redeem(
            wake_id.into(),
            [48; 32],
            Redemption {
                peer: peer.into(),
                join_id: wake_id.into(),
                name: "Ada".into(),
                agent: Some(AgentHint {
                    session_id: "guest".into(),
                    title: "Worker".into(),
                }),
            },
        )
        .await
        .unwrap();
    let membership = rooms.membership(peer, &member).await.unwrap();
    let core = rooms.core(room).await.unwrap();
    assert_eq!(core.layout.primary.as_str(), "chat");
    assert_eq!(core.layout.spaces.len(), 1);
    let chat = &core.layout.spaces[0];
    assert_eq!(chat.id, core.layout.primary);
    assert_eq!(chat.package.as_str(), "maka.room.chat");
    assert_eq!(chat.entry, "main");
    assert_eq!(chat.config, json!({}));
    assert_eq!(serde_json::to_value(&chat.authority).unwrap(), "home");
    assert!(core.layout.bindings.is_empty());
    let binding = rooms.self_agent(peer, &member).await.unwrap().unwrap();
    assert_eq!(binding.title.as_deref(), Some("Worker"));
    assert_eq!(binding.session_hint.as_deref(), Some("guest"));
    let worker = core
        .actors
        .iter()
        .find(|a| a.principal.member.as_str() == member && a.name == "Worker")
        .unwrap();
    assert_ne!(worker.principal.actor.as_str(), "human");
    let guest_post_id = "compat-guest-agent-post";
    let guest_wake_session = "compat-guest-wake-target";
    let guest_wake_turn = "compat-guest-wake-turn";
    let space_origin = MessageOrigin::RoomSpace {
        room_id: room.into(),
        space_id: "table".into(),
        seat_id: format!("{member}:{}", worker.principal.actor.as_str()),
    };
    let seed_guest_agent_wake = || async {
        let (_, guest_author, _, _) = rooms
            .guest_post(
                peer.into(),
                member.clone(),
                true,
                "Compat guest agent wake".into(),
                vec![],
            )
            .await
            .unwrap();
        assert!(matches!(
            &guest_author,
            RoomAuthor::GuestAgent {
                display_name,
                owner_name: Some(owner_name),
                ..
            } if display_name == "Worker" && owner_name == "Ada"
        ));
        let guest_post = Post {
            session: room.into(),
            id: guest_post_id.into(),
            at: UnixMillis(1001),
            author: guest_author.clone(),
            content: "Compat guest agent wake".into(),
            reply_to: None,
            mentions: vec![],
            deliveries: vec![],
            published_evidence: vec![],
        };
        let first = data
            .write(rooms.post_statement(guest_post.clone()))
            .await
            .unwrap();
        let dup = data.write(rooms.post_statement(guest_post)).await.unwrap();
        assert_eq!(dup.sequence, first.sequence);

        store
            .create_session(
                guest_wake_session,
                guest_wake_session,
                &json!({"title": "Compat Guest Wake Target", "labels": [], "pinned": false}),
                1001,
            )
            .await
            .unwrap();
        let agent_store =
            Store::new(data.clone(), DriverDomain::new(data.clone()).unwrap()).unwrap();
        let input_text = MessageInput::from("Compat guest agent wake".to_string());
        let source_msg = RootSourceMessage {
            message: DeliveredMessage {
                message_id: guest_post_id.into(),
                submitted_content_digest: input_text.content_digest().unwrap(),
                content: input_text.clone(),
                origin: Some(MessageOrigin::Room {
                    root_id: None,
                    session_id: room.into(),
                    message_id: guest_post_id.into(),
                    author: guest_author,
                    reply_to: None,
                    mentions: vec![],
                    hop_count: Some(0),
                }),
            },
            unprepared_content: input_text,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
            from_channel: false,
        };
        let mut space_msg = source_msg.clone();
        space_msg.message.message_id = "compat-space-wake".into();
        space_msg.message.origin = Some(space_origin.clone());
        let empty = ContentBlob::json(&json!({})).unwrap();
        let input_blob = ContentBlob::json(&RunInput::Message {
            content: source_msg.message.content.clone(),
            request_fingerprint: None,
            source_messages: vec![source_msg, space_msg],
        })
        .unwrap();
        let blob_ref = empty.reference().clone();
        let spec = RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: guest_wake_session.into(),
            owner: owner.clone(),
            turn_id: guest_wake_turn.into(),
            origin: RunOrigin::Local,
            trigger: Trigger::Message {
                message_id: guest_post_id.into(),
            },
            workspace: "/tmp".into(),
            permission_basis: maka_sandbox::workspace::PermissionBasis {
                boundary_revision: 1,
                binding: maka_sandbox::workspace::BindingStamp {
                    id: Uuid::new_v4(),
                    permission_epoch: 1,
                },
            },
            permission_ceiling: maka_sandbox::Permissions {
                sandbox: maka_sandbox::Sandbox::Disabled,
                approval: maka_sandbox::Approval::Never,
            },
            host_capabilities: Default::default(),
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Model {
                binding: ModelBinding {
                    host_root_id: None,
                    connection_id: "compat-conn".into(),
                    connection_slug: "compat".into(),
                    model: "compat".into(),
                },
                descriptor: blob_ref.clone(),
            },
            collaboration: CollaborationMode::Agent,
            language: Language::EN,
            tool_discovery: false,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            memory_projection: None,
            work_facts_delta: None,
            memory_admission: Default::default(),
            automatic_memory_epoch: None,
            system_prompt: blob_ref.clone(),
            tool_selection: blob_ref,
            input: input_blob.reference().clone(),
            budget: Budget {
                tokens: None,
                retries: 1,
                deadline: None,
            },
            budget_basis: None,
        };
        let run = RunId::new();
        let head = agent_store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(1001),
                vec![input_blob, empty],
            ))
            .await
            .unwrap()
            .head;
        let claim = agent_store.claim(run).await.unwrap();
        agent_store
            .append(
                &claim,
                head,
                vec![Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis(1002),
                )],
                Vec::new(),
            )
            .await
            .unwrap();
        run
    };
    let mut seeded_guest_wake_run: Option<RunId> = None;
    if seed_wake {
        let (title, _) = membership.pending(&data).await.unwrap().unwrap();
        membership.ack(&data, title).await.unwrap();
        data.write(rooms.post_statement(Post {
            session: room.into(),
            id: wake_id.into(),
            at: UnixMillis(1000),
            author: RoomAuthor::Human,
            content: "Compat wake".into(),
            reply_to: None,
            mentions: vec![format!("guest_agent_{member}")],
            deliveries: vec![],
            published_evidence: vec![],
        }))
        .await
        .unwrap();
        if expected_guest_wake_run_id.is_none() {
            seeded_guest_wake_run = Some(seed_guest_agent_wake().await);
        }
    }
    if redeem {
        let (event, MemberEvent::Wake { op_id, .. }) =
            membership.pending(&data).await.unwrap().unwrap()
        else {
            panic!("pending wake lost")
        };
        membership.ack(&data, event).await.unwrap();
        membership
            .complete(&data, op_id, Terminal::Completed)
            .await
            .unwrap();
        let post = rooms.get(room, wake_id).await.unwrap().unwrap();
        assert!(matches!(
            post.delivery_states.as_slice(),
            [RoomDeliveryState::Silent { .. }]
        ));
        let wake_run = match expected_guest_wake_run_id {
            Some(run_id) => RunId::try_from(
                Uuid::parse_str(run_id).expect("manifest roomGuestWakeRunId must be a valid UUID"),
            )
            .expect("manifest roomGuestWakeRunId must not be nil"),
            None => match seeded_guest_wake_run {
                Some(run) => run,
                None => seed_guest_agent_wake().await,
            },
        };
        let guest_post = rooms
            .get(room, guest_post_id)
            .await
            .unwrap()
            .expect("guest agent post must exist");
        assert!(matches!(
            &guest_post.author,
            RoomAuthor::GuestAgent {
                display_name,
                owner_name: Some(owner_name),
                ..
            } if display_name == "Worker" && owner_name == "Ada"
        ));
        let agent_store =
            Store::new(data.clone(), DriverDomain::new(data.clone()).unwrap()).unwrap();
        assert_eq!(
            agent_store
                .latest_run(guest_wake_session.into())
                .await
                .unwrap(),
            Some(wake_run),
            "persisted GuestAgent wake run must exist and match expected run id",
        );
        let wake_view = agent_store.frontier(wake_run).await.unwrap();
        let wake_bytes = agent_store
            .content(wake_run, wake_view.spec.input)
            .await
            .unwrap();
        let wake_input: RunInput = serde_json::from_slice(&wake_bytes).unwrap();
        if expect_space_wake || expected_guest_wake_run_id.is_none() {
            let RunInput::Message {
                source_messages, ..
            } = &wake_input
            else {
                panic!("expected persisted room wake input")
            };
            assert_eq!(
                source_messages[1].message.origin.as_ref(),
                Some(&space_origin)
            );
        }
        let persisted_origin = match wake_input {
            RunInput::Message {
                source_messages, ..
            } => source_messages
                .into_iter()
                .next()
                .and_then(|msg| msg.message.origin),
            _ => None,
        }
        .expect("persisted GuestAgent wake MessageOrigin must round-trip");
        assert!(matches!(
            persisted_origin,
            MessageOrigin::Room {
                author: RoomAuthor::GuestAgent {
                    display_name,
                    owner_name: Some(owner_name),
                    ..
                },
                ..
            } if display_name == "Worker" && owner_name == "Ada"
        ));
    }
    let id = "compat-room-invite";
    let hash = [47; 32];
    if seed {
        rooms
            .issue_invite(Invite {
                id: id.into(),
                room: room.into(),
                hash,
                label: "Compat".into(),
                mode: "chat_only".into(),
                max_uses: 1,
                expires_at: i64::MAX as u64,
            })
            .await
            .unwrap();
    }
    let join = data
        .write(BeginJoin {
            home: Home {
                peer_id: "compat-home".into(),
                root_id: "compat-root".into(),
            },
            invite_id: id.into(),
            room_id: room.into(),
            room_title: "Compat".into(),
            home_name: "Compat".into(),
            mode: "chat_only".into(),
            routes_json: r#"{"relays":[],"directAddrs":["127.0.0.1:9000"]}"#.into(),
            local_session_id: None,
            human_display_name: "Ada".into(),
            at: 1000,
        })
        .await
        .unwrap();
    if redeem {
        assert_eq!(
            rooms.preview_invite(id.into(), hash).await.unwrap(),
            rooms.shared_title(room).await.unwrap()
        );
        let guest = || Redemption {
            peer: "compat-peer".into(),
            join_id: join.join_id.clone(),
            name: "Ada".into(),
            agent: None,
        };
        let member = rooms.redeem(id.into(), hash, guest()).await.unwrap();
        assert_eq!(
            rooms.redeem(id.into(), hash, guest()).await.unwrap(),
            member
        );
        assert!(rooms.preview_invite(id.into(), hash).await.is_err());
        let membership = rooms.membership("compat-peer", &member).await.unwrap();
        // Verify migration 0109 per-room display name overrides on upgraded capsule state.
        let owner_renamed = data
            .write(rooms.rename_member_statement(
                room.into(),
                None,
                "human".into(),
                "Compat Host".into(),
            ))
            .await
            .unwrap();
        assert_eq!(owner_renamed.title, "Compat Host");
        assert_eq!(
            rooms
                .state(room)
                .await
                .unwrap()
                .owner_display_name
                .as_deref(),
            Some("Compat Host")
        );
        let projected_owner = rooms
            .project(
                "compat-peer",
                &member,
                maka_agent_state::room::projection::RoomRequest::State,
            )
            .await
            .unwrap();
        assert_eq!(
            projected_owner
                .members
                .iter()
                .find(|m| m.id == "human")
                .unwrap()
                .name,
            "Compat Host"
        );
        data.write(rooms.rename_member_statement(room.into(), None, "human".into(), "   ".into()))
            .await
            .unwrap();
        assert_eq!(rooms.state(room).await.unwrap().owner_display_name, None);
        // Verify migration 0125 notification mute default and live continuation.
        assert!(!rooms.state(room).await.unwrap().muted);
        data.write(rooms.set_muted_statement(room.into(), true))
            .await
            .unwrap();
        assert!(rooms.state(room).await.unwrap().muted);
        data.write(rooms.set_muted_statement(room.into(), false))
            .await
            .unwrap();
        assert!(!rooms.state(room).await.unwrap().muted);

        let compat_remote_root = "bb".repeat(32);
        data.write(
            rooms
                .remote_member_statement(
                    room.into(),
                    compat_remote_root.clone(),
                    "compat-remote-agent".into(),
                    Some(UnixMillis(1005)),
                )
                .with_metadata(Some("Upstream Bot".into()), Some("Peer Host".into())),
        )
        .await
        .unwrap();
        data.write(rooms.rename_member_statement(
            room.into(),
            Some(compat_remote_root.clone()),
            "compat-remote-agent".into(),
            "Compat Remote Alias".into(),
        ))
        .await
        .unwrap();
        data.write(
            rooms
                .remote_member_statement(
                    room.into(),
                    compat_remote_root.clone(),
                    "compat-remote-agent".into(),
                    Some(UnixMillis(1006)),
                )
                .with_metadata(Some("Refreshed Upstream".into()), Some("Peer Host".into())),
        )
        .await
        .unwrap();
        assert_eq!(
            rooms
                .state(room)
                .await
                .unwrap()
                .members
                .iter()
                .find(|m| {
                    m.root_id.as_deref() == Some(compat_remote_root.as_str())
                        && m.session_id == "compat-remote-agent"
                })
                .unwrap()
                .title,
            "Compat Remote Alias"
        );
        data.write(rooms.rename_member_statement(
            room.into(),
            Some(compat_remote_root.clone()),
            "compat-remote-agent".into(),
            "".into(),
        ))
        .await
        .unwrap();
        assert_eq!(
            rooms
                .state(room)
                .await
                .unwrap()
                .members
                .iter()
                .find(|m| {
                    m.root_id.as_deref() == Some(compat_remote_root.as_str())
                        && m.session_id == "compat-remote-agent"
                })
                .unwrap()
                .title,
            "Refreshed Upstream"
        );
        data.write(rooms.remote_member_statement(
            room.into(),
            compat_remote_root,
            "compat-remote-agent".into(),
            None,
        ))
        .await
        .unwrap();

        let db_for_local = root.join("runtime-rust.sqlite");
        let room_for_local = room.to_owned();
        let (local_session_id, original_local_title): (String, String) =
            tokio::task::spawn_blocking(move || {
                let conn =
                    Connection::open_with_flags(db_for_local, OpenFlags::SQLITE_OPEN_READ_ONLY)
                        .unwrap();
                conn.query_row(
                    "SELECT s.id, COALESCE(json_extract(s.configuration, '$.title'), s.id)
                     FROM session_control s
                     WHERE s.id != ?1
                       AND NOT EXISTS(SELECT 1 FROM agent_rooms r WHERE r.session = s.id)
                       AND NOT EXISTS(
                           SELECT 1 FROM session_retirements d
                           WHERE d.session_id = s.id AND d.remove_session = 1
                       )
                     ORDER BY s.id ASC
                     LIMIT 1",
                    [room_for_local],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .expect("upgraded capsule must contain at least one non-room local session")
            })
            .await
            .unwrap();
        let added_local = data
            .write(rooms.add_members_statement(
                room.into(),
                vec![local_session_id.clone()],
                UnixMillis(1007),
            ))
            .await
            .unwrap();
        data.write(rooms.rename_member_statement(
            room.into(),
            None,
            local_session_id.clone(),
            "Compat Local Alias".into(),
        ))
        .await
        .unwrap();
        assert_eq!(
            rooms
                .state(room)
                .await
                .unwrap()
                .members
                .iter()
                .find(|m| m.session_id == local_session_id && m.root_id.is_none())
                .unwrap()
                .title,
            "Compat Local Alias"
        );
        let projected_local = rooms
            .project(
                "compat-peer",
                &member,
                maka_agent_state::room::projection::RoomRequest::State,
            )
            .await
            .unwrap();
        assert!(
            projected_local
                .members
                .iter()
                .any(|m| m.name == "Compat Local Alias"),
            "Guest projection must reflect local member alias on upgraded capsule"
        );
        let db_check_title = root.join("runtime-rust.sqlite");
        let sid_check = local_session_id.clone();
        let persisted_title: String = tokio::task::spawn_blocking(move || {
            let conn =
                Connection::open_with_flags(db_check_title, OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .unwrap();
            conn.query_row(
                "SELECT COALESCE(json_extract(configuration, '$.title'), id)
                 FROM session_control WHERE id = ?1",
                [sid_check],
                |row| row.get(0),
            )
            .unwrap()
        })
        .await
        .unwrap();
        assert_eq!(
            persisted_title, original_local_title,
            "rename_member must not mutate underlying session_control.title on upgraded capsule"
        );
        data.write(rooms.rename_member_statement(
            room.into(),
            None,
            local_session_id.clone(),
            "   ".into(),
        ))
        .await
        .unwrap();
        assert_eq!(
            rooms
                .state(room)
                .await
                .unwrap()
                .members
                .iter()
                .find(|m| m.session_id == local_session_id && m.root_id.is_none())
                .unwrap()
                .title,
            original_local_title
        );
        if !added_local.is_empty() {
            data.write(rooms.remove_members_statement(room.into(), added_local))
                .await
                .unwrap();
        }

        let compat_avatar_bytes = b"compat-room-avatar-bytes".to_vec();
        let compat_avatar_id = maka_agent_facts::room::room_avatar_id(&compat_avatar_bytes);
        let compat_artifact = maka_agent_facts::artifact::Artifact {
            id: maka_agent_facts::artifact::upload_artifact_id(room, &compat_avatar_id),
            session_id: room.to_owned(),
            turn_id: format!("upload_{compat_avatar_id}"),
            created_at: 1005,
            name: format!("{compat_avatar_id}.jpg"),
            kind: maka_agent_facts::artifact::ArtifactKind::Image,
            size_bytes: compat_avatar_bytes.len() as u64,
            mime_type: Some("image/jpeg".into()),
            summary: Some(maka_agent_facts::artifact::content_digest(
                &compat_avatar_bytes,
            )),
            source: maka_agent_facts::artifact::ArtifactSource::UserUpload,
        };
        let compat_upload = maka_agent_state::artifacts::Upload::new(
            maka_agent_state::artifacts::SessionScope {
                owner: owner.clone(),
                session: room.to_owned(),
            },
            compat_avatar_id.clone(),
            compat_avatar_id.clone(),
            compat_artifact,
            compat_avatar_bytes.clone(),
        )
        .prepare_statement()
        .unwrap();
        let saved_owner_avatar = data
            .write(rooms.set_home_avatar_statement(
                room.to_owned(),
                maka_agent_state::room::HomeAvatarTarget::Owner,
                Some(compat_avatar_id.clone()),
                Some(compat_upload.clone()),
            ))
            .await
            .unwrap();
        assert_eq!(
            saved_owner_avatar.as_deref(),
            Some(compat_avatar_id.as_str())
        );
        let saved_guest_avatar = data
            .write(rooms.set_guest_avatar_statement(
                "compat-peer".into(),
                member.clone(),
                false,
                Some(compat_avatar_id.clone()),
                Some(compat_upload),
            ))
            .await
            .unwrap();
        assert_eq!(
            saved_guest_avatar.as_deref(),
            Some(compat_avatar_id.as_str())
        );
        let room_state = rooms.state(room).await.unwrap();
        assert_eq!(
            room_state.owner_avatar_id.as_deref(),
            Some(compat_avatar_id.as_str())
        );
        assert!(room_state.members.iter().any(|m| {
            m.session_id == format!("guest_human_{member}")
                && m.avatar_id.as_deref() == Some(compat_avatar_id.as_str())
        }));
        let avatar_att = rooms
            .project(
                "compat-peer",
                &member,
                maka_agent_state::room::projection::RoomRequest::Attachment {
                    message_id: String::new(),
                    attachment_id: compat_avatar_id.clone(),
                },
            )
            .await
            .unwrap();
        assert!(avatar_att.attachment.is_some());
        data.write(rooms.post_statement(Post {
            session: room.into(),
            id: "compat-room-scheduled".into(),
            at: UnixMillis(1002),
            author: RoomAuthor::Scheduled,
            content: "Compat scheduled message".into(),
            reply_to: None,
            mentions: vec![],
            deliveries: vec![],
            published_evidence: vec![],
        }))
        .await
        .unwrap();
        let scheduled = rooms
            .get(room, "compat-room-scheduled")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(scheduled.author, RoomAuthor::Scheduled);
        assert_eq!(scheduled.content.text, "Compat scheduled message");
        rooms.revoke_member(&member, None).await.unwrap();
        assert_eq!(
            membership.pending(&data).await.unwrap().unwrap().1,
            maka_agent_state::room::invite::MemberEvent::Revoked
        );
        assert_eq!(
            data.write(Deny(join.join_id)).await.unwrap(),
            Some(join.key_file)
        );
    }
    store.close().await.unwrap();
    seeded_guest_wake_run.map(|run| run.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CapsuleManifest {
    format_version: u32,
    base_dir: String,
    maka_version: String,
    git_sha: Option<String>,
    nonce: String,
    connection_id: String,
    connection_slug: String,
    primary_session_id: String,
    #[serde(default)]
    starred_reply_position: Option<Value>,
    #[serde(default)]
    session_system_prompt: Option<String>,
    #[serde(default)]
    keyed_message_id: Option<String>,
    forked_session_id: String,
    /// Capsules sealed before side questions existed have none.
    #[serde(default)]
    side_session_id: Option<String>,
    #[serde(default)]
    forwarded_imported_image: Option<String>,
    /// Pre-upgrade annotated quote note persisted on `side_session_id` via `agent.send`.
    #[serde(default)]
    annotated_quote_note: Option<String>,
    #[serde(default)]
    forwarded_transcript: Option<Value>,
    #[serde(default)]
    forwarded_draft: Option<Value>,
    room_id: String,
    #[serde(default)]
    room_agent_id: Option<String>,
    #[serde(default)]
    room_default_responder: Option<String>,
    room_pre_message: String,
    #[serde(default)]
    room_pre_remote_op: Option<String>,
    #[serde(default)]
    room_guest_wake_run_id: Option<String>,
    #[serde(default)]
    room_space_wake: bool,
    preset_id: String,
    memory_id: String,
    memory_body: String,
    #[serde(default)]
    automatic_memory: Option<AutomaticMemoryCapsule>,
    #[serde(default)]
    import_sources: Option<Value>,
    #[serde(default)]
    imported_tool_session: Option<String>,
    checkpoint_revision: Value,
    portable_archive: String,
    session_data_key: String,
    #[serde(default)]
    operation_ref: Option<Value>,
    #[serde(default)]
    script_task_id: Option<String>,
    #[serde(default)]
    goal_id: Option<String>,
    #[serde(default)]
    goal_objective: Option<String>,
    #[serde(default)]
    execution_authority: Option<execution_compat::Capsule>,
    #[serde(default)]
    activation: Option<activation_compat::Capsule>,
    migrations: BTreeMap<String, Vec<i64>>,
    #[serde(default)]
    host_peer_id: Option<String>,
    #[serde(default)]
    legacy_paired_peer_id: Option<String>,
    #[serde(default)]
    legacy_pairing_revision: Option<u64>,
    #[serde(default)]
    locally_revoked_peer_id: Option<String>,
    #[serde(default)]
    directory_peer_id: Option<String>,
    #[serde(default)]
    host_pairing_invite: bool,
    #[serde(default)]
    project_mcp_trusted: bool,
    #[serde(default)]
    remote_relay_configured: bool,
    #[serde(default)]
    maka_server: Option<maka_server_compat::Fixture>,
    #[serde(default)]
    session_group_id: Option<String>,
    #[serde(default)]
    session_group_name: Option<String>,
    #[serde(default)]
    model_share: Option<Box<ModelShareCapsule>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutomaticMemoryCapsule {
    session_id: String,
    status: Value,
    authorization: Value,
}

struct FixtureSecret;
impl ReadResource for FixtureSecret {
    fn encoding(&self) -> ResourceEncoding {
        ResourceEncoding::Utf8
    }
    fn resource_type(&self) -> ResourceType {
        ResourceType {
            name: "maka.text.utf8".into(),
            version: 1,
        }
    }
    fn bytes(&self) -> usize {
        b"compat-fixture-secret".len()
    }
    fn metadata(&self) -> Value {
        json!({})
    }
    fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        b"compat-fixture-secret"
            .get(range)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "invalid fixture secret range".into())
    }
}

const AUDIO_ATTACHMENT_BYTES: &[u8] = b"RIFF\x24\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x40\x1f\x00\x00\x80\x3e\x00\x00\x02\x00\x10\x00data\x00\x00\x00\x00";
struct FixtureAudioAttachment;
impl ReadResource for FixtureAudioAttachment {
    fn resource_type(&self) -> ResourceType {
        maka_plugin_core::contract::binary_resource_type()
    }
    fn bytes(&self) -> usize {
        AUDIO_ATTACHMENT_BYTES.len()
    }
    fn metadata(&self) -> Value {
        json!({})
    }
    fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        AUDIO_ATTACHMENT_BYTES
            .get(range)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "invalid fixture audio range".into())
    }
}

struct FixtureAttachment;
impl ReadResource for FixtureAttachment {
    fn resource_type(&self) -> ResourceType {
        maka_plugin_core::contract::binary_resource_type()
    }
    fn bytes(&self) -> usize {
        ATTACHMENT_BYTES.len()
    }
    fn metadata(&self) -> Value {
        json!({})
    }
    fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        ATTACHMENT_BYTES
            .get(range)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "invalid fixture attachment range".into())
    }
}

fn maka_binary() -> PathBuf {
    if let Some(path) = std::env::var_os(BIN_ENV) {
        return PathBuf::from(path);
    }
    PathBuf::from(
        std::env::var_os("CARGO_BIN_EXE_maka")
            .expect("set MAKA_COMPAT_BIN or run under Cargo/nextest with CARGO_BIN_EXE_maka"),
    )
}

struct EnvDirs {
    root: PathBuf,
    home: PathBuf,
    workspace: PathBuf,
    temp: tempfile::TempDir,
}

impl EnvDirs {
    fn in_base(base: &Path) -> Self {
        let root = base.join("root");
        let home = base.join("home");
        let workspace = home.join("workspace");
        Self {
            root,
            home,
            workspace,
            temp: tempfile::tempdir().unwrap(),
        }
    }

    fn prepare(&self) {
        fs::create_dir_all(&self.workspace).unwrap();
        if let Some(parent) = self.root.parent() {
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
}

fn build_command(bin: &Path, dirs: &EnvDirs) -> Command {
    host::command_for_in(bin, &dirs.home, &dirs.workspace, dirs.temp.path())
}

async fn call_with_ref(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
    resources: Attachments,
) -> (Value, Option<Value>) {
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut call = client
            .call(endpoint, method.into(), input, resources)
            .await
            .unwrap_or_else(|e| panic!("{endpoint}.{method} call error: {e}"));
        call.start()
            .await
            .unwrap_or_else(|e| panic!("{endpoint}.{method} start error: {e}"));
        let mut reply = call
            .receive()
            .await
            .unwrap_or_else(|e| panic!("{endpoint}.{method} receive error: {e}"));
        if let Reply::Prepared { .. } = reply {
            reply = call
                .confirm(json!({"purpose":"upgrade-compat"}))
                .await
                .unwrap_or_else(|e| panic!("{endpoint}.{method} confirm error: {e}"));
        }
        reply
            .cleanup()
            .expect("terminal physical reply")
            .as_ref()
            .expect("call cleanup confirmed");
        match reply {
            Reply::Finished { result, .. } => (
                result.unwrap_or_else(|e| panic!("{endpoint}.{method} finished error: {e}")),
                None,
            ),
            Reply::Mutation { reply, .. } => {
                let reference = serde_json::to_value(&reply.reference).unwrap();
                match reply.receipt {
                    Receipt::Recorded {
                        outcome:
                            OperationOutcome::Returned {
                                result: OperationResult::Success { value },
                            },
                        cleanup,
                        ..
                    } => {
                        assert_eq!(cleanup, OperationCleanup::Confirmed);
                        (value, Some(reference))
                    }
                    other => panic!("unexpected {endpoint}.{method} mutation receipt: {other:?}"),
                }
            }
            other => panic!("unexpected {endpoint}.{method} reply: {other:?}"),
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timeout calling {endpoint}.{method}"))
}

async fn call(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
    attachments: Attachments,
) -> Value {
    call_with_ref(client, endpoint, method, input, attachments)
        .await
        .0
}

async fn wait_run_completed(client: &Client, session: &str, message_id: &str) -> Value {
    wait_work_completed(
        client,
        session,
        json!({"kind": "message", "messageId": message_id}),
    )
    .await
}

async fn wait_work_completed(client: &Client, session: &str, target: Value) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let run_id = loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout waiting for run completion on {session}/{target}"
        );
        let w = call(
            client,
            "agent",
            "work",
            json!({"sessionId": session, "target": target}),
            Attachments::new(),
        )
        .await;
        if w["kind"] == "delivered" {
            let state = w["execution"]["state"]["kind"].as_str().unwrap();
            if state == "completed" {
                break w["execution"]["runId"].clone();
            }
            assert!(
                matches!(state, "admitted" | "running" | "waiting"),
                "unexpected run state while waiting for completion: {w}"
            );
        } else {
            assert_eq!(w["kind"], "pending", "unexpected work status: {w}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };

    let run_target = json!({"kind": "run", "runId": run_id});
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout waiting for workReadiness on {session}"
        );
        let readiness = call(
            client,
            "agent",
            "workReadiness",
            json!({"sessionId": session, "target": run_target}),
            Attachments::new(),
        )
        .await;
        match readiness["kind"].as_str().unwrap() {
            "ready" => return run_id,
            "pending" => tokio::time::sleep(Duration::from_millis(25)).await,
            other => panic!("unexpected workReadiness {other}: {readiness}"),
        }
    }
}

async fn wait_successful_script_check(client: &Client, task_id: &str) -> u64 {
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut first_due = None;
        loop {
            let detail = call(
                client,
                "agent",
                "schedules",
                json!({"kind":"get","taskId":task_id}),
                Attachments::new(),
            )
            .await;
            let task = &detail["detail"]["task"];
            assert_eq!(task["status"], "active", "{detail}");
            assert_eq!(task["fireCount"], 0, "{detail}");
            assert!(task["lastError"].is_null(), "{detail}");
            let next = task["nextFireAt"].as_i64().unwrap();
            if next > *first_due.get_or_insert(next) {
                break detail["detail"]["revision"].as_u64().unwrap();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("script did not complete its next check")
}

async fn recall_search_once(client: &Client, term: &str) -> Value {
    let mut call = client
        .call(
            "agent",
            "recall".into(),
            json!({"terms": [term]}),
            Attachments::new(),
        )
        .await
        .unwrap();
    call.start().await.unwrap();
    let subscribed = call.receive().await.unwrap();
    assert!(
        matches!(subscribed, Reply::Subscribed),
        "expected Subscribed, got {subscribed:?}"
    );
    match call.pull().await.unwrap() {
        Reply::Item { value } => {
            let _ = call.cancel().await;
            value
        }
        Reply::Finished { result, cleanup } => {
            cleanup.expect("recall cleanup");
            result.unwrap()
        }
        other => panic!("unexpected recall pull reply for {term}: {other:?}"),
    }
}

async fn recall_search(client: &Client, term: &str) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let page = recall_search_once(client, term).await;
        let has_hit = page["passages"].as_array().is_some_and(|a| !a.is_empty())
            || page["titles"].as_array().is_some_and(|a| !a.is_empty())
            || page["facts"].as_array().is_some_and(|a| !a.is_empty());
        if has_hit || tokio::time::Instant::now() >= deadline {
            return page;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[derive(Clone)]
enum MockMode {
    Produce {
        nonce: String,
        tool_called: Arc<AtomicBool>,
    },
    Verify {
        pre_nonce: String,
        post_nonce: String,
        session_data_key: String,
        tool_called: Arc<AtomicBool>,
        saw_pre_context: Arc<AtomicBool>,
        saw_session_data: Arc<AtomicBool>,
        computer: bool,
    },
}

fn handle_model_request(body: &Value, mode: &MockMode) -> TurnPlan {
    let messages = body["messages"].as_array().expect("messages array");
    let last_user = messages
        .iter()
        .rev()
        .find(|message| message["role"] == "user");
    if messages
        .iter()
        .any(|m| m["content"].to_string().contains(MANUAL_COMPACT_PROMPT))
    {
        return TurnPlan::new()
            .push_text("Manual compatibility summary.")
            .finish(FinishReason::Stop);
    }
    if body["tools"].as_array().is_none_or(Vec::is_empty)
        && messages
            .iter()
            .any(|m| m["content"].to_string().contains(AUTOMATIC_COMPACT_PROMPT))
    {
        return TurnPlan::new()
            .push_text(AUTOMATIC_CHECKPOINT)
            .finish(FinishReason::Stop);
    }
    if messages
        .iter()
        .any(|m| m["content"].to_string().contains(AUTOMATIC_CHECKPOINT))
    {
        return TurnPlan::new()
            .push_text("Continued after the automatic checkpoint.")
            .finish(FinishReason::Stop);
    }
    if let Some(message) =
        last_user.filter(|m| m["content"].to_string().contains(COMPACT_MEMORY_INPUT))
    {
        if body["tools"].as_array().is_none_or(Vec::is_empty) {
            let proposal: Value =
                serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
            assert_eq!(
                proposal["sources"],
                json!([COMPACT_MEMORY_INPUT]),
                "{proposal}"
            );
            return TurnPlan::new()
                .push_text(r#"{"candidates":[]}"#)
                .finish(FinishReason::Stop);
        }
        if messages
            .iter()
            .any(|m| m["tool_call_id"] == "compat-before-overflow")
        {
            return TurnPlan::http_error(maka_mock_ai::context_overflow_error(
                Protocol::OpenaiChatCompletions,
                400_000,
                240_000,
            ));
        }
        return TurnPlan::new()
            .push_tool_call(
                "compat-before-overflow",
                "exec",
                json!({
                    "code":"text('ready');","yield_time_ms":15000,"max_output_tokens":1000
                }),
            )
            .finish(FinishReason::ToolCalls);
    }
    let has_exec = body["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|t| t["function"]["name"] == "exec"));

    if !has_exec {
        return TurnPlan::new()
            .with_response_id("compat")
            .push_text("auxiliary ok")
            .with_usage(Usage::new(120, 20))
            .finish(FinishReason::Stop);
    }

    let last_user_text = messages
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .map(|m| m["content"].to_string())
        .unwrap_or_default();
    if last_user_text.contains(RESUME_IMPORTED) {
        let result = messages
            .iter()
            .find(|m| m["role"] == "tool" && m["tool_call_id"] == "compat-read")
            .expect("replayed OpenCode tool");
        assert!(
            result["content"].to_string().contains("imported chart"),
            "{result}"
        );
        return TurnPlan::text("Imported chart replayed");
    }
    if last_user_text.contains("<annotated_excerpt") {
        return TurnPlan::new()
            .with_response_id("compat")
            .push_text("Annotated quote acknowledged.")
            .with_usage(Usage::new(120, 20))
            .finish(FinishReason::Stop);
    }

    match mode {
        MockMode::Produce { nonce, tool_called } => {
            let call_id = format!("compat-pre-{nonce}");
            if let Some(tool_msg) = messages
                .iter()
                .find(|m| m["role"] == "tool" && m["tool_call_id"] == call_id)
            {
                let content = tool_msg["content"].to_string();
                assert!(
                    content.contains(&format!("pre-cell-ok:{nonce}")),
                    "expected Code Mode output in produce turn, got: {content}"
                );
                return TurnPlan::new()
                    .with_response_id("compat")
                    .push_text(format!("Pre-upgrade turn complete {nonce}."))
                    .with_usage(Usage::new(120, 20))
                    .finish(FinishReason::Stop);
            }
            assert!(
                !tool_called.swap(true, Ordering::SeqCst),
                "produce turn must not invoke exec twice"
            );
            let code = format!(
                r#"
const sh = await tools.Shell({{ command: "printf 'compat-shell-{nonce}' > compat-effect.txt && cat compat-effect.txt" }});
if (sh.kind !== "completed" || sh.value.exitCode !== 0) throw new Error("Shell failed: " + JSON.stringify(sh));
await store("compat_capsule_state", {{ origin: "pre-upgrade", nonce: "{nonce}" }});
const loaded = await load("compat_capsule_state");
if (!loaded || loaded.nonce !== "{nonce}") throw new Error("SessionData roundtrip failed");
text("pre-cell-ok:{nonce}");
"#
            );
            TurnPlan::new()
                .with_response_id("compat")
                .push_tool_call(
                    call_id,
                    "exec",
                    json!({"code": code, "yield_time_ms": 15000, "max_output_tokens": 4000}),
                )
                .with_usage(Usage::new(120, 20))
                .finish(FinishReason::ToolCalls)
        }
        MockMode::Verify {
            pre_nonce,
            post_nonce,
            session_data_key,
            tool_called,
            saw_pre_context,
            saw_session_data,
            computer,
        } => {
            let continuation = format!("Continue upgraded session {post_nonce}.");
            let is_continuation = messages
                .iter()
                .any(|m| m["role"] == "user" && m["content"].to_string().contains(&continuation));
            assert!(
                is_continuation,
                "unmatched upgrade fixture request, post_nonce_present={}, latest_user={:?}",
                last_user_text.contains(post_nonce),
                last_user_text.chars().take(220).collect::<String>()
            );
            let call_id = format!("compat-post-{post_nonce}");
            // Verify pre-upgrade conversation context strictly on the FIRST
            // post-upgrade request, before this mock emits any post-upgrade tool
            // call containing pre_nonce.
            if !tool_called.load(Ordering::SeqCst) {
                let has_pre_turn = messages.iter().any(|m| {
                    matches!(m["role"].as_str(), Some("user" | "assistant"))
                        && serde_json::to_string(&m["content"])
                            .unwrap_or_default()
                            .contains(pre_nonce)
                });
                assert!(has_pre_turn, "pre-upgrade context missing on continuation");
                saw_pre_context.store(true, Ordering::SeqCst);
            }
            let mut nested = String::new();
            if *computer {
                let tools = body["tools"].as_array().unwrap();
                let exec = tools
                    .iter()
                    .find(|tool| tool["function"]["name"] == "exec")
                    .expect("upgraded Code Mode session must advertise exec");
                let inventory = exec["function"]["description"].as_str().unwrap();
                for name in ["Browser", "Desktop"] {
                    assert!(
                        !tools.iter().any(|tool| tool["function"]["name"] == name),
                        "{name} leaked into top-level tools after upgrade"
                    );
                    assert!(
                        inventory.contains(name),
                        "exec must list {name} after upgrade"
                    );
                }
                nested.push_str("const tabs = await tools.Browser({steps:[{op:'tabs'}], observe:'none'}); if (tabs.executed!==1 || !Array.isArray(tabs.results[0]) || tabs.frame) throw Error(JSON.stringify(tabs));");
                if cfg!(all(target_os = "macos", feature = "native-desktop")) {
                    nested.push_str("const apps = await tools.Desktop({steps:[{op:'apps'}], observe:'none'}); if (apps.executed!==1 || !Array.isArray(apps.results[0]) || apps.frame) throw Error(JSON.stringify(apps));");
                }
            }
            if let Some(tool_msg) = messages
                .iter()
                .find(|m| m["role"] == "tool" && m["tool_call_id"] == call_id)
            {
                let content = tool_msg["content"].to_string();
                assert!(
                    content.contains(&format!("post-session-data-ok:{pre_nonce}")),
                    "Code Mode failed to load pre-upgrade SessionData after upgrade (post_nonce_present={}, latest_user={:?}): {content}",
                    last_user_text.contains(post_nonce),
                    last_user_text.chars().take(220).collect::<String>()
                );
                saw_session_data.store(true, Ordering::SeqCst);
                return TurnPlan::new()
                    .with_response_id("compat")
                    .push_text(format!("Post-upgrade continuation complete {post_nonce}."))
                    .with_usage(Usage::new(120, 20))
                    .finish(FinishReason::Stop);
            }
            assert!(
                !tool_called.swap(true, Ordering::SeqCst),
                "verify turn must not invoke exec twice"
            );
            let code = format!(
                r#"
{nested}
const prev = await load("{session_data_key}");
if (!prev || prev.nonce !== "{pre_nonce}") {{
  throw new Error("Missing or mismatched pre-upgrade SessionData: " + JSON.stringify(prev));
}}
await store("compat_post_upgrade", {{ ok: true, prevNonce: prev.nonce, postNonce: "{post_nonce}" }});
text("post-session-data-ok:" + prev.nonce);
"#
            );
            TurnPlan::new()
                .with_response_id("compat")
                .push_tool_call(
                    call_id,
                    "exec",
                    json!({"code": code, "yield_time_ms": 15000, "max_output_tokens": 4000}),
                )
                .with_usage(Usage::new(120, 20))
                .finish(FinishReason::ToolCalls)
        }
    }
}

async fn start_mock_server(mode: MockMode) -> MockAiServer {
    MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("gpt-4.1")],
            ..Default::default()
        })
        .handler_fn(move |req: &NormalizedRequest, _ctx: &TurnContext| {
            assert_eq!(req.protocol, Protocol::OpenaiChatCompletions);
            let auth = req
                .headers
                .get("authorization")
                .map(String::as_str)
                .unwrap_or("");
            assert_eq!(
                auth, "Bearer compat-fixture-secret",
                "persisted vault credential must be loaded and sent to provider"
            );
            handle_model_request(&req.raw_body, &mode)
        })
        .start()
        .await
        .unwrap()
}

fn collect_sqlite_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_sqlite_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("sqlite") {
            out.push(path);
        }
    }
}

fn verify_sqlite_integrity_and_migrations(root: &Path) -> BTreeMap<String, Vec<i64>> {
    let mut dbs = Vec::new();
    collect_sqlite_files(root, &mut dbs);
    dbs.sort();
    assert!(
        !dbs.is_empty(),
        "expected SQLite databases under State Root {}",
        root.display()
    );
    let mut ledgers = BTreeMap::new();
    for db_path in dbs {
        let conn = Connection::open(&db_path)
            .unwrap_or_else(|e| panic!("open SQLite {}: {e}", db_path.display()));
        maka_event_log::content::register_sql_functions(&conn)
            .unwrap_or_else(|e| panic!("register content UDFs {}: {e}", db_path.display()));
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap_or_else(|e| panic!("integrity_check {}: {e}", db_path.display()));
        assert_eq!(
            integrity,
            "ok",
            "SQLite integrity check failed for {}: {integrity}",
            db_path.display()
        );
        let mut fk_stmt = conn
            .prepare("PRAGMA foreign_key_check")
            .unwrap_or_else(|e| panic!("prepare foreign_key_check {}: {e}", db_path.display()));
        let fk_violations: Vec<String> = fk_stmt
            .query_map([], |row| {
                let table: String = row.get(0)?;
                let rowid: Option<i64> = row.get(1)?;
                let parent: String = row.get(2)?;
                Ok(format!("{table}(rowid={rowid:?})->{parent}"))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            fk_violations.is_empty(),
            "SQLite foreign_key_check failed for {}: {:?}",
            db_path.display(),
            fk_violations
        );
        let has_ledger: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='_sqlx_migrations'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if has_ledger > 0 {
            let mut stmt = conn
                .prepare("SELECT version FROM _sqlx_migrations WHERE success = 1 ORDER BY version")
                .unwrap();
            let versions: Vec<i64> = stmt
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let rel = db_path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let has_runs: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='agent_runs'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            if has_runs > 0 && versions.contains(&112) {
                let partial: bool = conn
                    .query_row(
                        "SELECT partial FROM pragma_index_list('agent_recall_messages')
                         WHERE name='agent_recall_user_origin'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert!(partial, "v112 Recall user origin index on {rel}");
            }
            if has_runs > 0 && versions.contains(&106) {
                let (pending, legacy): (bool, bool) = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM agent_recall_backfill),
                            EXISTS(SELECT 1 FROM sqlite_schema WHERE name='agent_recall_terms')",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap();
                assert_eq!(legacy, pending, "v106 Recall cutover on {rel}");
                let inconsistent:i64=conn.query_row(
                    r#"SELECT COUNT(*) FROM agent_recall_messages d
                       LEFT JOIN agent_recall_meta m ON m.id=d.id
                       WHERE CASE WHEN m.id IS NULL THEN ?1=0 AND d.body_bytes>0
                            AND d.role<>'"compaction"' AND d.internal=0 AND d.body_ref_sequence IS NULL
                         ELSE m.ns_id<>d.namespace_id OR m.at<>d.at OR ((m.flags&4)=0)<>d.transcript_visible
                            OR m.block_id IS NOT d.block_id OR m.block_slot IS NOT d.block_slot
                            OR d.internal<>0 OR d.body_bytes=0 OR d.role='"compaction"' OR d.body_ref_sequence IS NOT NULL
                         END"#,[pending],|r|r.get(0)).unwrap();
                assert_eq!(inconsistent, 0, "v106 Recall metadata on {rel}");
                for table in ["agent_recall_word_terms", "agent_recall_conv_grams"] {
                    let orphaned:i64=conn.query_row(&format!(
                        "SELECT COUNT(*) FROM {table} f LEFT JOIN agent_recall_meta m ON m.id=f.rowid WHERE m.id IS NULL"),
                        [],|r|r.get(0)).unwrap();
                    assert_eq!(orphaned, 0, "v106 orphan postings in {table} on {rel}");
                }
            }
            if has_runs > 0 && versions.contains(&105) {
                let inconsistent: i64 = conn.query_row(
                    "WITH source AS MATERIALIZED (
                       SELECT d.transcript_visible AS visible, h.kind, h.tool_use_id, h.tool_start,
                              maka_content_text(b.payload,b.encoding) AS body
                       FROM agent_recall_messages d
                       JOIN agent_session_history h ON h.sequence=d.sequence AND h.namespace_id=d.namespace_id AND h.run=d.run
                       JOIN agent_facts f ON f.sequence=h.sequence
                       JOIN contents b ON b.id=f.body_content_id
                       WHERE h.kind IN ('cell','operation_observed','model_interrupted')
                     )
                     SELECT count(*) FROM source WHERE visible <> CASE
                       WHEN kind='model_interrupted' THEN 0
                       WHEN kind='operation_observed' THEN body->>'$.fact.reply.receipt.outcome.kind' IS NOT 'unresolved'
                       WHEN tool_use_id IS NULL THEN 0
                       WHEN tool_start THEN 1
                       WHEN body->>'$.fact.event.kind'='child_observed' THEN body->>'$.fact.event.reply.receipt.outcome.kind' IS NOT 'unresolved'
                       ELSE body->>'$.fact.event.kind' IN ('child_rejected','child_result_recorded','local_child_returned') END",
                    [], |row| row.get(0)
                ).unwrap();
                assert_eq!(
                    inconsistent, 0,
                    "v105 Recall visibility differs from live transcript facts on {rel}"
                );
            }
            if has_runs > 0 && versions.contains(&100) {
                let (rev, msg_rev): (i64, i64) = conn
                    .query_row(
                        "SELECT revision, message_revision FROM agent_catalog_revision WHERE singleton=1",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .unwrap();
                assert!(
                    rev >= 0 && msg_rev >= 0,
                    "invalid catalog revision in {rel}"
                );
                let bad_activity: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM agent_catalog_sessions WHERE activity_at < 0",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    bad_activity, 0,
                    "negative activity_at after v100 upgrade in {rel}"
                );
            }
            if has_runs > 0 && versions.contains(&127) {
                let mismatches: u64 = conn.query_row(
                    "SELECT count(*) FROM agent_runs r JOIN agent_run_specs s ON s.run=r.run JOIN contents c ON c.id=s.spec_content_id WHERE r.realtime IS NOT (maka_content_text(c.payload,c.encoding)->>'$.backend.kind'='realtime')",
                    [],|row| row.get(0)
                ).unwrap();
                assert_eq!(mismatches, 0, "wrong realtime projection in {rel}");
            }
            if has_runs > 0 && versions.contains(&114) {
                let legacy_memory_objects: u32 = conn
                    .query_row(
                        "SELECT count(*) FROM sqlite_schema WHERE name LIKE 'agent_memor%'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    legacy_memory_objects, 0,
                    "legacy agent_memory* schema objects survived v114 upgrade in {rel}"
                );
                let baka_memory_tables: u32 = conn
                    .query_row(
                        "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name IN ('baka_memories','baka_memory_terms')",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    baka_memory_tables, 2,
                    "Baka Memory v2 tables missing after v114 upgrade in {rel}"
                );
            }
            if has_runs > 0 && versions.contains(&126) {
                let inconsistent: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM agent_catalog_sessions s
                         WHERE EXISTS(SELECT 1 FROM agent_rooms r WHERE r.owner=s.owner AND r.session=s.session)
                           AND s.unread_count <> (
                               SELECT COUNT(*) FROM agent_room_messages m
                               LEFT JOIN agent_catalog_controls k
                                 ON k.owner=m.owner AND k.session=m.session
                               WHERE m.owner=s.owner AND m.session=s.session
                                 AND m.sequence > COALESCE(k.read_through,0)
                                 AND m.deleted_at IS NULL
                                 AND COALESCE(json_extract(m.body_json,'$.author.kind'),'')<>'human'
                           )",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    inconsistent, 0,
                    "v126 Room unread projection mismatch in {rel}"
                );
            }
            if has_runs > 0 && versions.contains(&72) {
                // v72 installs an empty preparation journal on old Roots, without
                // treating any existing Session or inspection archive as activated.
                let mut handoffs = conn
                    .prepare(
                        "SELECT prepared_json,directory_identity_json,activation_id FROM checkpoint_handoffs",
                    )
                    .unwrap();
                let rows = handoffs
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    })
                    .unwrap();
                for row in rows {
                    let (prepared, identity, activation) = row.unwrap();
                    let _: uuid::Uuid = activation.parse().unwrap();
                    let _: maka_event_log::root_store::handoff::PreparedHandoff =
                        serde_json::from_str(&prepared).unwrap();
                    if let Some(identity) = identity {
                        let _: maka_sandbox::workspace::DirectoryIdentity =
                            serde_json::from_str(&identity).unwrap();
                    }
                }
            }
            let has_encoding = maka_event_log::content::has_encoding_column(&conn).unwrap();
            if has_runs > 0 && versions.contains(&17) {
                use maka_agent_facts::external_publication::PublicationManifest;
                use maka_fs_tools::publication::{PublicationChange, SourceIdentity};
                let payload_expr = if has_encoding {
                    "maka_content_bytes(c.payload, c.encoding)"
                } else {
                    "c.payload"
                };
                let mut manifests = conn.prepare(&format!(
                    "SELECT p.publication,{payload_expr} FROM agent_external_publications p
                     LEFT JOIN contents c ON c.content_sha256=json_extract(p.body,'$.manifest.digest')
                     WHERE json_extract(p.body,'$.manifest') IS NOT NULL",
                )).unwrap();
                let mut rows = manifests.query([]).unwrap();
                while let Some(row) = rows.next().unwrap() {
                    let id: String = row.get(0).unwrap();
                    let bytes: Vec<u8> = row.get(1).expect("missing publication manifest");
                    let manifest: PublicationManifest<SourceIdentity, PublicationChange> =
                        serde_json::from_slice(&bytes).expect("invalid publication manifest");
                    assert_eq!(manifest.publication.to_string(), id);
                }
            }
            if has_runs > 0 && versions.contains(&76) && !versions.contains(&114) {
                let remaining: u32 = conn.query_row(
                    "SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND name GLOB 'agent_memory_automatic_*'",
                    [], |row| row.get(0),
                ).unwrap();
                assert_eq!(
                    remaining, 0,
                    "unexpected automatic memory triggers in {rel}"
                );
            }
            if has_runs > 0 && versions.contains(&70) {
                let mismatches: i64 = conn.query_row(
                    "SELECT count(*) FROM agent_catalog_runs k JOIN agent_run_specs s ON s.run=k.run
                     JOIN contents b ON b.id=s.spec_content_id WHERE k.message_backend IS NOT
                     (maka_content_text(b.payload,b.encoding)->>'$.origin.kind'='local' AND maka_content_text(b.payload,b.encoding)->>'$.trigger.kind' IN ('message','checkpoint_handoff'))",
                    [], |row| row.get(0),
                ).unwrap();
                assert_eq!(
                    mismatches, 0,
                    "message backend index differs from admitted RunSpecs in {rel}"
                );
            }
            if has_runs > 0 && versions.contains(&53) {
                let mut streaks = conn
                    .prepare("SELECT run, retry_streak FROM agent_runs")
                    .unwrap();
                let rows = streaks
                    .query_map([], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })
                    .unwrap();
                for row in rows {
                    let (run, raw) = row.unwrap();
                    let parsed: Value = serde_json::from_str(&raw).unwrap_or_else(|e| {
                        panic!("invalid agent_runs.retry_streak JSON for run {run}: {raw} ({e})")
                    });
                    assert!(
                        matches!(
                            parsed.get("kind").and_then(Value::as_str),
                            Some(
                                "regular"
                                    | "fallback_transition_pending"
                                    | "after_fallback_transition"
                            )
                        ),
                        "unexpected agent_runs.retry_streak variant for run {run}: {parsed}"
                    );
                }
            }
            if versions.contains(&58) {
                let wrapped_recaps: i64 = conn
                    .query_row(
                        "SELECT count(*) FROM plugin_data
                         WHERE package_id='maka.session-recap' AND scope_id='profile'
                           AND json_type(value_json,'$.receipt')='object'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    wrapped_recaps, 0,
                    "migration 58 left wrapped recap receipts on {rel}"
                );
            }
            if versions.contains(&68) {
                let recap_rows: i64 = conn
                    .query_row(
                        "SELECT count(*) FROM plugin_data WHERE package_id='maka.session-recap'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    recap_rows, 0,
                    "migration 68 left session-recap plugin_data rows on {rel}"
                );
                let mut stmt = conn
                    .prepare(r#"SELECT input_json FROM application_sources WHERE instr(input_json, '"recaps"') > 0"#)
                    .unwrap();
                let mut rows = stmt.query([]).unwrap();
                while let Some(row) = rows.next().unwrap() {
                    let raw: String = row.get(0).unwrap();
                    let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
                    if let Some(instances) = parsed.get("instances").and_then(|v| v.as_object()) {
                        for node in instances.values() {
                            if node.pointer("/package/id").and_then(|v| v.as_str())
                                == Some("maka.agent")
                            {
                                assert!(
                                    node.pointer("/configuration/values/recaps").is_none(),
                                    "migration 68 left agent recaps config on {rel}"
                                );
                            }
                        }
                    }
                }
            }
            if versions.contains(&79) {
                let mut stmt = conn
                    .prepare(
                        "SELECT f.id, f.revision, maka_content_bytes(c.payload, c.encoding)
                         FROM application_package_files f
                         JOIN contents c ON c.id = f.content_id
                         WHERE f.path = 'maka.extension.json'",
                    )
                    .unwrap();
                let mut rows = stmt.query([]).unwrap();
                while let Some(row) = rows.next().unwrap() {
                    let pkg_id: String = row.get(0).unwrap();
                    let pkg_rev: String = row.get(1).unwrap();
                    let bytes: Vec<u8> = row.get(2).unwrap();
                    let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    if let Some(contributions) = parsed
                        .pointer("/application/ui/contributions")
                        .and_then(|v| v.as_object())
                    {
                        for (contrib_id, contrib) in contributions {
                            assert_ne!(
                                contrib.get("kind").and_then(|v| v.as_str()),
                                Some("panel"),
                                "migration 79 left legacy panel contribution {contrib_id} in {pkg_id}@{pkg_rev} on {rel}"
                            );
                        }
                    }
                }
            }
            if versions.contains(&82) {
                let mut stmt = conn
                    .prepare("SELECT configuration FROM application_launch")
                    .unwrap();
                let mut rows = stmt.query([]).unwrap();
                while let Some(row) = rows.next().unwrap() {
                    let raw: String = row.get(0).unwrap();
                    let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
                    assert!(
                        parsed.get("native").is_none(),
                        "migration 82 left retired native grants in application_launch.configuration on {rel}"
                    );
                }
                let mut stmt = conn
                    .prepare(
                        "SELECT f.revision, maka_content_bytes(c.payload, c.encoding)
                         FROM application_package_files f
                         JOIN contents c ON c.id = f.content_id
                         WHERE f.id = 'maka.product.installation' AND f.path = 'installation.json'",
                    )
                    .unwrap();
                let mut rows = stmt.query([]).unwrap();
                while let Some(row) = rows.next().unwrap() {
                    let pkg_rev: String = row.get(0).unwrap();
                    let bytes: Vec<u8> = row.get(1).unwrap();
                    let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    assert!(
                        parsed.get("native").is_none(),
                        "migration 82 left retired native grants in installation.json@{pkg_rev} on {rel}"
                    );
                }
            }
            if versions.contains(&84) {
                let has_watch_store: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM sqlite_master
                         WHERE type = 'table' AND name = 'plugin_data'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                if has_watch_store > 0 {
                    let baka_pkg = if versions.contains(&115) {
                        "maka.baka"
                    } else {
                        "maka.bot"
                    };
                    let mut stmt = conn
                        .prepare(
                            "SELECT key, value_json FROM plugin_data
                             WHERE package_id = ?1 AND scope_id = 'profile'
                               AND (key GLOB 'ma_*_watch/*' OR key LIKE 'watch/%')
                               AND value_json IS NOT NULL",
                        )
                        .unwrap();
                    let mut rows = stmt.query([baka_pkg]).unwrap();
                    while let Some(row) = rows.next().unwrap() {
                        let key: String = row.get(0).unwrap();
                        let raw: String = row.get(1).unwrap();
                        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
                        let object = parsed.as_object().unwrap_or_else(|| {
                            panic!("migration 84 left invalid Baka watch {key} on {rel}: {raw}")
                        });
                        if let Some(remote) = object.get("remote").filter(|v| !v.is_null()) {
                            let snapshot = &remote["snapshot"];
                            let restored: maka_agent_api::contract::cross_root::WorkSnapshot =
                                serde_json::from_value(snapshot.clone()).unwrap_or_else(|error| {
                                    panic!("invalid remote watch {key} on {rel}: {error}")
                                });
                            assert_eq!(
                                serde_json::to_value(restored.interaction).unwrap(),
                                snapshot["interaction"],
                                "changed pending requests in remote watch {key} on {rel}"
                            );
                        }
                        assert!(
                            ["model", "thinkingLevel", "workspace", "binding"]
                                .iter()
                                .all(|field| object.get(*field).is_none()),
                            "migration 84 left a cached route in Baka watch {key} on {rel}: {raw}"
                        );
                        match object.get("notified") {
                            None | Some(Value::Null) => {}
                            Some(Value::String(run)) => assert!(
                                Uuid::parse_str(run).is_ok_and(|uuid| !uuid.is_nil()),
                                "migration 84 left a non-Run identifier in Baka watch {key} on {rel}: {raw}"
                            ),
                            Some(other) => panic!(
                                "migration 84 left a non-string Run in Baka watch {key} on {rel}: {other}"
                            ),
                        }
                    }
                }
            }
            if versions.contains(&85) {
                let mut stmt = conn
                    .prepare("SELECT configuration FROM application_launch")
                    .unwrap();
                let mut rows = stmt.query([]).unwrap();
                while let Some(row) = rows.next().unwrap() {
                    let raw: String = row.get(0).unwrap();
                    assert!(
                        !raw.contains("workspaceLocations")
                            && !raw.contains("updateWorkspaceLocations"),
                        "migration 85 left retired workspaceLocations references in application_launch.configuration on {rel}"
                    );
                }
                let mut stmt = conn
                    .prepare(
                        "SELECT f.revision, maka_content_bytes(c.payload, c.encoding)
                         FROM application_package_files f
                         JOIN contents c ON c.id = f.content_id
                         WHERE f.id = 'maka.product.installation' AND f.path = 'installation.json'",
                    )
                    .unwrap();
                let mut rows = stmt.query([]).unwrap();
                while let Some(row) = rows.next().unwrap() {
                    let pkg_rev: String = row.get(0).unwrap();
                    let bytes: Vec<u8> = row.get(1).unwrap();
                    let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    assert!(
                        parsed
                            .get("environment")
                            .and_then(|e| e.get("roots"))
                            .is_none(),
                        "migration 85 left retired environment.roots in installation.json@{pkg_rev} on {rel}"
                    );
                }
                let mut stmt = conn
                    .prepare(
                        "SELECT f.id, f.revision, maka_content_bytes(c.payload, c.encoding)
                         FROM application_package_files f
                         JOIN contents c ON c.id = f.content_id
                         WHERE f.path = 'maka.extension.json'",
                    )
                    .unwrap();
                let mut rows = stmt.query([]).unwrap();
                let mut total_manifests = 0usize;
                let mut checked_native_entries = 0usize;
                while let Some(row) = rows.next().unwrap() {
                    total_manifests += 1;
                    let pkg_id: String = row.get(0).unwrap();
                    let pkg_rev: String = row.get(1).unwrap();
                    let bytes: Vec<u8> = row.get(2).unwrap();
                    let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    let mut entries = Vec::new();
                    if let Some(host) = parsed.pointer("/application/host") {
                        entries.push(host);
                    }
                    if let Some(hosts) = parsed
                        .pointer("/application/hosts")
                        .and_then(|v| v.as_object())
                    {
                        entries.extend(hosts.values());
                    }
                    for entry in entries {
                        let Some(impl_id) = entry
                            .pointer("/implementation/implementation")
                            .and_then(|v| v.as_str())
                        else {
                            continue;
                        };
                        let retired = match impl_id {
                            "maka.agent.api" => "workspaceRoots",
                            "maka.skills.library" => "projectRoots",
                            "maka.settings" => "workspaceLocations",
                            _ => continue,
                        };
                        checked_native_entries += 1;
                        let props = entry
                            .pointer("/configuration/properties")
                            .and_then(|v| v.as_object());
                        assert!(
                            props.is_none_or(|p| !p.contains_key(retired)),
                            "migration 85 left retired {retired} in {pkg_id}@{pkg_rev} ({impl_id}) on {rel}"
                        );
                        let required = entry
                            .pointer("/configuration/required")
                            .and_then(|v| v.as_array());
                        assert!(
                            required
                                .is_none_or(|req| !req.iter().any(|v| v.as_str() == Some(retired))),
                            "migration 85 left retired {retired} in required of {pkg_id}@{pkg_rev} ({impl_id}) on {rel}"
                        );
                    }
                }
                if total_manifests > 0 {
                    assert!(
                        checked_native_entries > 0,
                        "migration 85 native schema check matched 0 entries across {total_manifests} manifests on {rel}"
                    );
                }
            }
            if versions.contains(&86) {
                let stale_outbox: i64 = conn
                    .query_row(
                        "SELECT count(*) FROM agent_cross_root_outbox
                         WHERE receipt_json IS NOT NULL
                           AND json_extract(receipt_json, '$.kind') = 'not_your_worker'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    stale_outbox, 0,
                    "migration 86 left retired not_your_worker outbox receipts on {rel}"
                );
                let stale_inbox: i64 = conn
                    .query_row(
                        "SELECT count(*) FROM agent_cross_root_inbox
                         WHERE json_extract(receipt_json, '$.kind') = 'not_your_worker'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    stale_inbox, 0,
                    "migration 86 left retired not_your_worker inbox receipts on {rel}"
                );
                let mut stmt = conn
                    .prepare(
                        "SELECT body_json FROM agent_room_messages
                         WHERE instr(body_json, 'agent_not_your_worker') > 0",
                    )
                    .unwrap();
                let mut rows = stmt.query([]).unwrap();
                while let Some(row) = rows.next().unwrap() {
                    let raw: String = row.get(0).unwrap();
                    let body: Value = serde_json::from_str(&raw).unwrap();
                    let has_retired = body
                        .get("deliveries")
                        .and_then(Value::as_array)
                        .is_some_and(|items| {
                            items.iter().any(|d| {
                                d.get("kind").and_then(Value::as_str) == Some("rejected")
                                    && d.get("reason").and_then(Value::as_str)
                                        == Some("agent_not_your_worker")
                            })
                        });
                    assert!(
                        !has_retired,
                        "migration 86 left retired agent_not_your_worker room delivery on {rel}"
                    );
                }
                let has_req_enc: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('application_operations') WHERE name = 'request_encoding')",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                let op_select_sql = if has_req_enc {
                    "SELECT request_json, request_encoding, outcome_content_id
                     FROM application_operations
                     WHERE outcome_content_id IS NOT NULL
                       AND json_extract(outcome_json, '$.kind') = 'returned'"
                } else {
                    "SELECT request_json, 0, outcome_content_id
                     FROM application_operations
                     WHERE outcome_content_id IS NOT NULL
                       AND json_extract(outcome_json, '$.kind') = 'returned'"
                };
                let content_select_sql = if has_encoding {
                    "SELECT maka_content_bytes(payload, encoding) FROM contents WHERE id = ?1"
                } else {
                    "SELECT payload FROM contents WHERE id = ?1"
                };
                let mut stmt = conn.prepare(op_select_sql).unwrap();
                let mut content_stmt = conn.prepare(content_select_sql).unwrap();
                let mut rows = stmt.query([]).unwrap();
                while let Some(row) = rows.next().unwrap() {
                    let req_enc: i64 = row.get(1).unwrap();
                    let req_raw = maka_event_log::content::decode_inline_text_with_conn(
                        &conn,
                        row.get_ref(0).unwrap(),
                        req_enc,
                    )
                    .unwrap();
                    let req: Value = serde_json::from_str(&req_raw).unwrap();
                    if !matches!(
                        req.get("method").and_then(Value::as_str),
                        Some("send" | "sessionSend")
                    ) || req.pointer("/contract/name").and_then(Value::as_str)
                        != Some("maka.agent.Agent")
                    {
                        continue;
                    }
                    let outcome_content_id: i64 = row.get(2).unwrap();
                    let outcome_bytes: Vec<u8> = content_stmt
                        .query_row([outcome_content_id], |r| r.get(0))
                        .unwrap();
                    if let Ok(outcome) = serde_json::from_slice::<Value>(&outcome_bytes) {
                        assert_ne!(
                            outcome.pointer("/value/kind").and_then(Value::as_str),
                            Some("not_your_worker"),
                            "migration 86 left retired not_your_worker operation receipt on {rel}"
                        );
                    }
                }
            }
            if versions.contains(&87) && has_runs > 0 {
                let is_v115 = versions.contains(&115);
                let baka_pkg = if is_v115 { "maka.baka" } else { "maka.bot" };
                let root_key = if is_v115 { "baka" } else { "bot" };
                let suffix = if is_v115 { "_baka" } else { "_bot" };
                let mut expected_former = std::collections::BTreeSet::new();
                let mut existing_former = std::collections::BTreeSet::new();
                let mut baka_stmt = conn
                    .prepare(
                        "SELECT key, CASE WHEN key = ?2 OR key LIKE '%' || ?3 THEN value_json ELSE NULL END
                         FROM plugin_data
                         WHERE package_id = ?1 AND scope_id = 'profile' AND value_json IS NOT NULL
                           AND (key = ?2 OR key LIKE '%' || ?3 OR instr(key, 'former/') > 0 OR instr(key, 'outbox/') > 0)",
                    )
                    .unwrap();
                let mut rows = baka_stmt.query([baka_pkg, root_key, suffix]).unwrap();
                while let Some(row) = rows.next().unwrap() {
                    let key: String = row.get(0).unwrap();
                    if let Some((prefix, session_id)) = key.split_once("former/") {
                        if !session_id.is_empty() && session_id.starts_with(prefix) {
                            existing_former.insert(key);
                        }
                    } else if let Some((prefix, rest)) = key.split_once("outbox/") {
                        if let Some((session_id, _)) = rest.split_once('/')
                            && !session_id.is_empty()
                            && session_id.starts_with(prefix)
                        {
                            expected_former.insert(format!("{prefix}former/{session_id}"));
                        }
                    } else if key == root_key || key.ends_with(suffix) {
                        let prefix = &key[..key.len() - root_key.len()];
                        if let Some(value_json) = row.get::<_, Option<String>>(1).unwrap()
                            && let Ok(value) = serde_json::from_str::<Value>(&value_json)
                            && let Some(session_id) = value.get("sessionId").and_then(Value::as_str)
                            && !session_id.is_empty()
                            && session_id.starts_with(prefix)
                        {
                            expected_former.insert(format!("{prefix}former/{session_id}"));
                        }
                    }
                }
                if let Some(missing) = expected_former.difference(&existing_former).next() {
                    panic!(
                        "migration 87 left Baka identity without former/ marker {missing} on {rel}"
                    );
                }
            }
            if versions.contains(&115) && has_runs > 0 {
                let legacy_plugin_data: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM plugin_data WHERE package_id = 'maka.bot'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    legacy_plugin_data, 0,
                    "v115 left legacy maka.bot rows in plugin_data on {rel}"
                );
                let legacy_baka_keys: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM plugin_data
                         WHERE package_id = 'maka.baka' AND scope_id = 'profile'
                           AND (key = 'bot' OR key LIKE '%_bot')",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    legacy_baka_keys, 0,
                    "v115 left legacy bot identity keys under maka.baka on {rel}"
                );
                let legacy_dismissed: i64 = conn
                    .query_row(
                        r#"SELECT COUNT(*) FROM plugin_data
                         WHERE package_id = 'maka.baka' AND scope_id = 'profile'
                           AND instr(key, 'outbox/') > 0 AND value_json IS NOT NULL
                           AND instr(value_json, '"dismissedBy":"bot"') > 0"#,
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    legacy_dismissed, 0,
                    "v115 left dismissedBy=bot in maka.baka outbox on {rel}"
                );
                let legacy_scheduler: i64 = conn
                    .query_row(
                        r#"SELECT COUNT(*) FROM plugin_data
                         WHERE package_id = 'maka.agent.scheduler' AND scope_id = 'profile'
                           AND value_json IS NOT NULL
                           AND ((key = 'discovery/active' AND instr(value_json, '"bot":') > 0)
                             OR (key LIKE 'task:%' AND instr(value_json, '"pauseSource":"bot"') > 0))"#,
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    legacy_scheduler, 0,
                    "v115 left legacy bot fields in scheduler plugin_data on {rel}"
                );
                let unmarked_checks: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM session_control s JOIN agent_queue_items q
                           ON q.session = s.id AND q.request GLOB substr(s.id, -32) || '*'
                         WHERE q.entry_json ->> '$.request.spec.trigger.kind' = 'schedule'
                           AND json_extract(s.configuration, '$.scheduleId') IS NULL",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    unmarked_checks, 0,
                    "v124 left a check without its schedule on {rel}"
                );
                let legacy_active_manifests: i64 = conn
                    .query_row(
                        r#"SELECT COUNT(*) FROM application_package_files f
                           JOIN contents c ON c.id = f.content_id
                           WHERE f.path = 'maka.extension.json'
                             AND (instr(maka_content_text(c.payload, c.encoding), '"openBot"') > 0
                               OR instr(maka_content_text(c.payload, c.encoding), '"markBotRead"') > 0
                               OR instr(maka_content_text(c.payload, c.encoding), '"respondBotChoice"') > 0
                               OR instr(maka_content_text(c.payload, c.encoding), '"dismissBotChoice"') > 0
                               OR instr(maka_content_text(c.payload, c.encoding), '"botOutbox"') > 0
                               OR instr(maka_content_text(c.payload, c.encoding), '"watchBotOutbox"') > 0)"#,
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    legacy_active_manifests, 0,
                    "v115 left legacy *Bot* methods in active maka.extension.json manifests on {rel}"
                );
                let legacy_sources: i64 = conn
                    .query_row(
                        r#"SELECT COUNT(*) FROM application_sources
                           WHERE instr(input_json, '"bot":true') > 0"#,
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    legacy_sources, 0,
                    "v115 left legacy bot:true in application_sources on {rel}"
                );
                let legacy_recall_origin: i64 = conn
                    .query_row(
                        r#"SELECT COUNT(*) FROM agent_recall_messages
                         WHERE origin_json LIKE '%"bot_worker"%'"#,
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    legacy_recall_origin, 0,
                    "v115 left bot_worker origin in agent_recall_messages on {rel}"
                );
                let legacy_nav_origin: i64 = conn
                    .query_row(
                        r#"SELECT COUNT(*) FROM agent_history_snapshot_nav_documents
                         WHERE origin_json LIKE '%"bot_worker"%'"#,
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    legacy_nav_origin, 0,
                    "v115 left bot_worker origin in agent_history_snapshot_nav_documents on {rel}"
                );
            }
            let has_channel_outbox: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='channel_outbox'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            if has_channel_outbox > 0 && versions.contains(&20) {
                let mut col_stmt = conn
                    .prepare("SELECT name FROM pragma_table_info('channel_outbox')")
                    .unwrap();
                let cols: Vec<String> = col_stmt
                    .query_map([], |row| row.get(0))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                assert!(
                    cols.iter().any(|c| c == "baka_session_id")
                        && cols.iter().any(|c| c == "baka_outbox_sequence"),
                    "v20 channel_outbox missing baka_* columns on {rel}: {cols:?}"
                );
                assert!(
                    !cols
                        .iter()
                        .any(|c| c == "bot_session_id" || c == "bot_outbox_sequence"),
                    "v20 channel_outbox still has legacy bot_* columns on {rel}: {cols:?}"
                );
                let legacy_policy: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM runtime_policy
                         WHERE json_extract(document, '$.policy.botChoiceAutoExpire') IS NOT NULL",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    legacy_policy, 0,
                    "v20 left legacy botChoiceAutoExpire in runtime_policy on {rel}"
                );
            }
            if has_runs > 0 && versions.contains(&57) {
                let body_text = if has_encoding {
                    "maka_content_text(b.payload, b.encoding)"
                } else {
                    "CAST(b.payload AS TEXT)"
                };
                let inconsistent: i64 = conn.query_row(
                    &format!(
                        "WITH pending AS (
                           SELECT session,request,coalesce(entry_json->>'$.request.spec.memoryAdmission','unknown') AS admission
                           FROM agent_queue_items WHERE state='pending'
                         ), last_edit AS (
                           SELECT p.session,p.request,max(e.revision) AS revision
                           FROM (SELECT DISTINCT session FROM pending) affected
                           CROSS JOIN agent_queue_events e ON e.session=affected.session
                           CROSS JOIN contents b ON b.id=e.body_content_id
                           CROSS JOIN pending p ON p.session=e.session AND p.request={body_text}->>'$.edit.request.id'
                           WHERE {body_text}->>'$.kind'='command' AND {body_text}->>'$.edit.kind' IN ('enqueue','update')
                           GROUP BY p.session,p.request
                         )
                         SELECT count(*) FROM pending p LEFT JOIN last_edit l USING(session,request)
                         LEFT JOIN agent_queue_events e ON e.session=l.session AND e.revision=l.revision
                         LEFT JOIN contents b ON b.id=e.body_content_id
                         WHERE l.revision IS NULL OR p.admission IS NOT coalesce(
                           e.memory_admission,{body_text}->>'$.edit.request.spec.memoryAdmission','unknown')"
                    ),
                    [],
                    |row| row.get(0),
                ).unwrap();
                assert_eq!(
                    inconsistent, 0,
                    "pending admission differs from queue history on {rel}"
                );
            }
            if has_runs > 0 && versions.contains(&55) {
                if !versions.contains(&71) {
                    for view in [
                        "agent_memory_operation_field_source",
                        "agent_memory_termination_receipts",
                        "agent_memory_recall_outputs",
                    ] {
                        let _: i64 = conn
                            .query_row(&format!("SELECT COUNT(*) FROM {view}"), [], |row| {
                                row.get(0)
                            })
                            .unwrap_or_else(|e| panic!("v55 view {view} failed on {rel}: {e}"));
                    }
                } else {
                    for (kind, name) in [
                        ("table", "agent_memory_tool_inputs"),
                        ("table", "agent_memory_run_restrictions"),
                        ("table", "agent_memory_shared_fields"),
                        ("view", "agent_memory_hidden_spans"),
                        ("view", "agent_memory_operation_field_source"),
                        ("view", "agent_memory_termination_receipts"),
                        ("view", "agent_memory_recall_outputs"),
                        ("index", "agent_memory_interruption_attempt"),
                    ] {
                        let exists: bool = conn
                            .query_row(
                                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type=?1 AND name=?2)",
                                [kind, name],
                                |row| row.get(0),
                            )
                            .unwrap();
                        assert!(!exists, "v71 must drop {kind} {name} on {rel}");
                    }
                }
                let ns_join = if versions.contains(&62) {
                    "m.namespace_id=h.namespace_id"
                } else {
                    "m.owner=h.owner AND m.session=h.session"
                };
                let body_text = if has_encoding {
                    "maka_content_text(b.payload, b.encoding)"
                } else {
                    "CAST(b.payload AS TEXT)"
                };
                let missing_ended_unknown: i64 = conn
                    .query_row(
                        &format!(
                            "SELECT COUNT(*) FROM agent_session_history h
                             JOIN agent_facts f ON f.sequence=h.sequence
                             JOIN contents b ON b.id=f.body_content_id
                             WHERE h.kind='external_effect' AND h.tool_start=0 AND h.result_source=0
                               AND {body_text}->>'$.fact.event.kind'='observed'
                               AND {body_text}->>'$.fact.event.observation.receipt.outcome.kind'='unknown'
                               AND {body_text}->>'$.fact.event.observation.receipt.cleanup.kind'='confirmed'
                               AND NOT EXISTS (
                                 SELECT 1 FROM agent_recall_messages m
                                 WHERE {ns_join} AND m.sequence=h.sequence
                               )"
                        ),
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    missing_ended_unknown, 0,
                    "v55 must index every ended-unknown external observation on {rel}"
                );
            }
            if has_runs > 0 && versions.contains(&59) {
                for dropped in [
                    "agent_recall_message_order",
                    "agent_recall_scope_runs",
                    "agent_run_specs_history",
                    "agent_interaction_requests_session",
                    "agent_interaction_outcomes_session",
                    "agent_continuation_successors_run",
                ] {
                    let exists: bool = conn
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?)",
                            [dropped],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert!(!exists, "v59 must drop duplicate index {dropped} on {rel}");
                }
            }
            if has_runs > 0 && versions.contains(&60) {
                let has_folded: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('agent_recall_messages') WHERE name='folded')",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert!(
                    !has_folded,
                    "v60 must drop agent_recall_messages.folded on {rel}"
                );
            }
            if has_runs > 0 && versions.contains(&61) {
                let has_legacy_table: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='agent_recall_legacy_evidenced'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    has_legacy_table, 1,
                    "v61 must create agent_recall_legacy_evidenced on {rel}"
                );
                let ns_join = if versions.contains(&62) {
                    "h.namespace_id = d.namespace_id"
                } else {
                    "h.owner = d.owner AND h.session = d.session"
                };
                let body_text = if has_encoding {
                    "maka_content_text(c.payload, c.encoding)"
                } else {
                    "CAST(c.payload AS TEXT)"
                };
                let bookkeeping: i64 = conn
                    .query_row(
                        &format!(
                            "SELECT COUNT(*) FROM agent_recall_messages d
                             JOIN agent_session_history h
                               ON {ns_join} AND h.sequence = d.sequence
                             JOIN agent_facts f ON f.sequence = h.sequence
                             JOIN contents c ON c.id = f.body_content_id
                             WHERE h.kind = 'cell'
                               AND json_extract({body_text}, '$.fact.event.kind') IN (
                                 'vm_bound', 'loaded_tools_published', 'child_admitted',
                                 'child_approval_consumed', 'child_bound',
                                 'result_accepted', 'final_notification_queued', 'notification_consumed'
                               )
                               AND NOT EXISTS (
                                 SELECT 1 FROM agent_recall_legacy_evidenced e
                                 WHERE e.fact_id = h.fact_id
                               )"
                        ),
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    bookkeeping, 0,
                    "v61 must omit unreferenced pure cell bookkeeping rows from agent_recall_messages on {rel}"
                );
            }
            if has_runs > 0 && versions.contains(&62) {
                let ns_rows: i64 = conn
                    .query_row("SELECT COUNT(*) FROM agent_namespaces", [], |row| {
                        row.get(0)
                    })
                    .unwrap();
                assert!(ns_rows > 0, "v62 must populate agent_namespaces on {rel}");
                for table in [
                    "agent_session_history",
                    "agent_recall_messages",
                    "agent_usage_calls",
                ] {
                    let has_ns: bool = conn
                        .query_row(
                            &format!(
                                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE name='namespace_id')"
                            ),
                            [],
                            |row| row.get(0),
                        )
                        .unwrap();
                    let has_legacy: bool = conn
                        .query_row(
                            &format!(
                                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE name IN ('owner','session'))"
                            ),
                            [],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert!(
                        has_ns && !has_legacy,
                        "v62 must replace (owner,session) with namespace_id on {table} in {rel}"
                    );
                }
                for dropped in [
                    "agent_session_history_run_fk",
                    "agent_session_history_result",
                    "agent_memory_run_termination",
                    "agent_usage_call_session_time",
                ] {
                    if dropped == "agent_session_history_run_fk" && versions.contains(&93) {
                        continue;
                    }
                    let present: bool = conn
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
                            [dropped],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert!(!present, "v62 must drop redundant index {dropped} on {rel}");
                }
            }
            if has_runs > 0 && versions.contains(&63) {
                for col in ["encoding", "logical_bytes"] {
                    let exists: bool = conn
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('contents') WHERE name=?)",
                            [col],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert!(exists, "v63 must add contents.{col} on {rel}");
                }
                let has_packs = versions.contains(&91);
                let has_loose = versions.contains(&94);
                let invalid_rows: i64 = conn
                    .query_row(
                        if has_loose {
                            "SELECT COUNT(*) FROM contents
                             WHERE encoding NOT IN (0, 1, 2, 3, 4, 5)
                                OR (encoding = 0 AND (logical_bytes IS NOT NULL OR pack_id IS NOT NULL OR loose_id IS NOT NULL))
                                OR (encoding IN (1, 2, 3) AND (logical_bytes IS NULL OR logical_bytes < 0 OR pack_id IS NOT NULL OR loose_id IS NOT NULL))
                                OR (encoding = 4 AND (logical_bytes IS NULL OR logical_bytes < 0 OR pack_id IS NULL OR loose_id IS NOT NULL OR length(payload) != 20))
                                OR (encoding = 5 AND (logical_bytes IS NULL OR logical_bytes < 0 OR pack_id IS NOT NULL OR loose_id IS NULL OR length(payload) != 8))"
                        } else if has_packs {
                            "SELECT COUNT(*) FROM contents
                             WHERE encoding NOT IN (0, 1, 2, 3, 4)
                                OR (encoding = 0 AND (logical_bytes IS NOT NULL OR pack_id IS NOT NULL))
                                OR (encoding IN (1, 2, 3) AND (logical_bytes IS NULL OR logical_bytes < 0 OR pack_id IS NOT NULL))
                                OR (encoding = 4 AND (logical_bytes IS NULL OR logical_bytes < 0 OR pack_id IS NULL OR length(payload) != 20))"
                        } else {
                            "SELECT COUNT(*) FROM contents
                             WHERE encoding NOT IN (0, 1, 2, 3)
                                OR (encoding = 0 AND logical_bytes IS NOT NULL)
                                OR (encoding IN (1, 2, 3) AND (logical_bytes IS NULL OR logical_bytes < 0))"
                        },
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                let recomp_rows: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM content_recompression_state WHERE singleton = 1",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    recomp_rows, 1,
                    "v63 must initialize content_recompression_state on {rel}"
                );
                assert_eq!(
                    invalid_rows, 0,
                    "v63 contents encoding/logical_bytes invariant violated on {rel}"
                );
                let dict_decoded_ok: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM contents
                         WHERE encoding = 3
                           AND length(maka_content_bytes(payload, encoding)) = logical_bytes",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                let dict_total: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM contents WHERE encoding = 3",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                if has_loose {
                    let loose_decoded_ok: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM contents
                             WHERE encoding = 5
                               AND length(maka_content_bytes(payload, encoding)) = logical_bytes",
                            [],
                            |row| row.get(0),
                        )
                        .unwrap();
                    let loose_total: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM contents WHERE encoding = 5",
                            [],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert_eq!(
                        loose_decoded_ok, loose_total,
                        "v94 loose_contents rows must decode to exact logical_bytes on {rel}"
                    );
                }
                assert_eq!(
                    dict_decoded_ok, dict_total,
                    "v63 dictionary-compressed (encoding=3) rows must decode to logical_bytes on {rel}"
                );
                if has_packs {
                    let packed_total: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM contents WHERE encoding = 4",
                            [],
                            |row| row.get(0),
                        )
                        .unwrap();
                    let packed_decoded_ok: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM contents
                             WHERE encoding = 4
                               AND length(maka_content_bytes(payload, encoding)) = logical_bytes",
                            [],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert_eq!(
                        packed_decoded_ok, packed_total,
                        "v91 solid-packed (encoding=4) rows must decode to exact logical_bytes on {rel}"
                    );
                }
            }
            if has_runs > 0 && versions.contains(&90) {
                for dropped in [
                    "agent_memory_cell_tool",
                    "agent_facts_diagnostics_tail",
                    "agent_session_history_session",
                ] {
                    if dropped == "agent_session_history_session" && versions.contains(&93) {
                        continue;
                    }
                    let exists: bool = conn
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?)",
                            [dropped],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert!(!exists, "v90 must drop redundant index {dropped} on {rel}");
                }
                let dup_pins: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM agent_content_pins p
                         WHERE EXISTS(SELECT 1 FROM agent_facts f WHERE f.run = p.run AND f.body_content_id = p.content_id)",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    dup_pins, 0,
                    "v90 must deduplicate agent_facts.body_content_id from agent_content_pins on {rel}"
                );
                let non_blob_digests: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM agent_session_history
                         WHERE typeof(prefix_digest) != 'blob' OR length(prefix_digest) != 32",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    non_blob_digests, 0,
                    "v90 must store agent_session_history.prefix_digest as 32-byte binary BLOB on {rel}"
                );
                let bad_usage_origins: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM agent_usage_calls
                         WHERE origin_encoding NOT IN (0, 1, 2, 3)
                            OR NOT json_valid(maka_content_text(origin_json, origin_encoding))",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    bad_usage_origins, 0,
                    "v90 agent_usage_calls.origin_json decode invariant violated on {rel}"
                );
            }
            if has_runs > 0 && versions.contains(&93) {
                for (index_name, expected_col) in [
                    ("agent_session_history_session", "namespace_id"),
                    ("agent_session_history_run_fk", "run"),
                ] {
                    let cols: Vec<String> = conn
                        .prepare(&format!("PRAGMA index_info('{index_name}')"))
                        .unwrap()
                        .query_map([], |row| row.get::<_, String>(2))
                        .unwrap()
                        .collect::<Result<_, _>>()
                        .unwrap();
                    assert_eq!(
                        cols,
                        vec![expected_col.to_string()],
                        "v93 must restore {index_name}({expected_col}) on {rel}"
                    );
                }
            }
            if versions.contains(&94) {
                let has_loose_table: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='loose_contents')",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert!(
                    has_loose_table,
                    "v94 must create loose_contents table on {rel}"
                );
                let has_loose_idx: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='contents_loose_id')",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert!(
                    has_loose_idx,
                    "v94 must create contents_loose_id index on {rel}"
                );
                let fk_violations: i64 = conn
                    .prepare("PRAGMA foreign_key_check")
                    .unwrap()
                    .query_map([], |_| Ok(()))
                    .unwrap()
                    .count() as i64;
                assert_eq!(
                    fk_violations, 0,
                    "v94 foreign key integrity violated on {rel}"
                );
            }
            if versions.contains(&99) {
                let partial: Option<i64> = conn
                    .query_row(
                        "SELECT partial FROM pragma_index_list('content_packs') WHERE name = 'content_packs_gc'",
                        [],
                        |row| row.get(0),
                    )
                    .optional()
                    .unwrap();
                assert_eq!(
                    partial,
                    Some(1),
                    "v99 must create partial index content_packs_gc on content_packs ({rel})"
                );
            }
            if has_runs > 0 && versions.contains(&95) {
                let coarse_trigger: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='agent_catalog_fact_insert')",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert!(
                    !coarse_trigger,
                    "v95 must drop coarse agent_catalog_fact_insert trigger on {rel}"
                );
                for trigger_name in [
                    "agent_catalog_runs_insert",
                    "agent_catalog_runs_update",
                    "agent_catalog_messages_insert",
                    "agent_interaction_pending_insert",
                    "agent_history_snapshot_adoptions_insert",
                ] {
                    let present: bool = conn
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name=?1)",
                            [trigger_name],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert!(present, "v95 must install trigger {trigger_name} on {rel}");
                }
            }
            if has_runs > 0 && versions.contains(&92) {
                let has_archives_table: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='agent_session_archives')",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert!(
                    has_archives_table,
                    "v92 must create agent_session_archives on {rel}"
                );
                let fk_violations: i64 = conn
                    .prepare("PRAGMA foreign_key_check")
                    .unwrap()
                    .query_map([], |_| Ok(()))
                    .unwrap()
                    .count() as i64;
                assert_eq!(
                    fk_violations, 0,
                    "v92 foreign key integrity violated on {rel}"
                );
            }
            if has_runs > 0 && versions.contains(&64) {
                let views: &[&str] = if versions.contains(&71) {
                    &["agent_history_tool_metadata_source"]
                } else {
                    &[
                        "agent_history_tool_metadata_source",
                        "agent_memory_cell_accept_source",
                        "agent_memory_cell_code_source",
                        "agent_memory_cell_event_source",
                        "agent_memory_cell_publication_source",
                        "agent_memory_cell_return_source",
                        "agent_memory_failed_terminations",
                        "agent_memory_imported_tool_source",
                        "agent_memory_operation_field_source",
                        "agent_memory_recall_call_source",
                        "agent_memory_selected_readers",
                        "agent_memory_termination_receipts",
                    ]
                };
                for view in views {
                    let _: i64 = conn
                        .query_row(&format!("SELECT COUNT(*) FROM {view}"), [], |row| {
                            row.get(0)
                        })
                        .unwrap_or_else(|e| panic!("v64 view {view} failed on {rel}: {e}"));
                }
            }
            if has_runs > 0 && versions.contains(&65) {
                for (table, col, enc) in [
                    (
                        "application_operation_contracts",
                        "contract_json",
                        "contract_encoding",
                    ),
                    ("application_operations", "request_json", "request_encoding"),
                    (
                        "application_intents",
                        "reference_json",
                        "reference_encoding",
                    ),
                    ("application_intents", "recovery_json", "recovery_encoding"),
                ] {
                    let allowed = if versions.contains(&91) {
                        "(0, 1, 2, 3, 4)"
                    } else {
                        "(0, 1, 2, 3)"
                    };
                    let invalid_json: i64 = conn
                        .query_row(
                            &format!(
                                "SELECT COUNT(*) FROM {table}
                                 WHERE {enc} NOT IN {allowed}
                                    OR NOT json_valid(maka_content_text({col}, {enc}))"
                            ),
                            [],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert_eq!(
                        invalid_json, 0,
                        "v65 inline JSON decode invariant violated on {table}.{col} ({rel})"
                    );
                }
            }
            if has_runs > 0 && versions.contains(&66) {
                let invalid_cells: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM agent_cells
                         WHERE body_encoding NOT IN (0, 1, 2, 3)
                            OR NOT json_valid(maka_content_text(body, body_encoding))",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    invalid_cells, 0,
                    "v66 agent_cells decode invariant violated on {rel}"
                );
                for dropped in ["binding_json", "quote_json"] {
                    let exists: bool = conn
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('agent_usage_calls') WHERE name=?)",
                            [dropped],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert!(
                        !exists,
                        "v66 must replace agent_usage_calls.{dropped} with interned FK on {rel}"
                    );
                }
                let invalid_blobs: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM agent_usage_json_blobs WHERE NOT json_valid(body)",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    invalid_blobs, 0,
                    "v66 agent_usage_json_blobs JSON validity violated on {rel}"
                );
            }
            if versions.contains(&77) {
                let has_contents: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='contents')",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                if has_contents {
                    let mismatched: i64 = conn
                        .query_row(
                            if versions.contains(&94) {
                                "SELECT COUNT(*) FROM contents c
                                 LEFT JOIN content_payload_sizes s ON s.id = c.id
                                 WHERE s.payload_bytes IS NULL
                                    OR s.payload_bytes != CASE
                                        WHEN c.encoding = 5 AND c.loose_id IS NOT NULL
                                        THEN (SELECT length(l.payload) FROM loose_contents l WHERE l.id = c.loose_id)
                                        ELSE length(c.payload)
                                    END"
                            } else {
                                "SELECT COUNT(*) FROM contents c
                                 LEFT JOIN content_payload_sizes s ON s.id = c.id
                                 WHERE s.payload_bytes IS NULL OR s.payload_bytes != length(c.payload)"
                            },
                            [],
                            |row| row.get(0),
                        )
                        .unwrap();
                    let extra: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM content_payload_sizes s
                             LEFT JOIN contents c ON c.id = s.id
                             WHERE c.id IS NULL",
                            [],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert_eq!(
                        mismatched, 0,
                        "v77 content_payload_sizes must match every contents row on {rel}"
                    );
                    assert_eq!(
                        extra, 0,
                        "v77 content_payload_sizes must not contain orphan rows on {rel}"
                    );
                }
            }
            ledgers.insert(rel, versions);
        }
    }
    assert!(
        !ledgers.is_empty(),
        "expected at least one migration ledger under {}",
        root.display()
    );
    ledgers
}

struct QueuedBeforeUpgrade {
    db: PathBuf,
    session: String,
    request: String,
    at: i64,
}

fn capture_queued_before_upgrade(root: &Path, session: &str) -> QueuedBeforeUpgrade {
    let mut dbs = Vec::new();
    collect_sqlite_files(root, &mut dbs);
    let mut found = Vec::new();
    for db in dbs {
        let conn = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        maka_event_log::content::register_sql_functions(&conn).unwrap();
        let has_queue: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='agent_queue_events')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        if !has_queue {
            continue;
        }
        let body_text = if maka_event_log::content::has_encoding_column(&conn).unwrap() {
            "maka_content_text(b.payload, b.encoding)"
        } else {
            "CAST(b.payload AS TEXT)"
        };
        let row: Option<(String, i64)> = conn
            .query_row(
                &format!(
                    "SELECT q.request, e.at FROM agent_queue_events e
                     JOIN contents b ON b.id=e.body_content_id
                     JOIN agent_queue_items q ON q.session=e.session
                       AND q.request=json_extract({body_text}, '$.edit.request.id')
                     WHERE e.session=? AND q.state='delivered'
                       AND json_extract({body_text}, '$.kind')='command'
                       AND json_extract({body_text}, '$.edit.kind')='enqueue'
                       AND json_extract({body_text}, '$.resume_after_interrupt') IS NULL
                     ORDER BY e.revision LIMIT 1"
                ),
                [session],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .unwrap();
        if let Some((request, at)) = row {
            found.push(QueuedBeforeUpgrade {
                db,
                session: session.to_owned(),
                request,
                at,
            });
        }
    }
    assert_eq!(
        found.len(),
        1,
        "capsule must contain a delivered ordinary enqueue for {session}"
    );
    let item = found.pop().unwrap();
    assert_ne!(
        item.at, 0,
        "capsule enqueue time must detect a missing v54 backfill"
    );
    item
}

fn verify_queued_after_upgrade(item: &QueuedBeforeUpgrade) {
    let conn = Connection::open_with_flags(&item.db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let (state, at, interrupted): (String, i64, Option<String>) = conn
        .query_row(
            "SELECT state,enqueued_at,interrupted_run FROM agent_queue_items WHERE session=? AND request=?",
            params![item.session, item.request],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("pre-upgrade queued request missing after upgrade");
    assert_eq!(state, "delivered");
    assert_eq!(
        at, item.at,
        "enqueue time differs from the pre-upgrade canonical event"
    );
    assert_eq!(
        interrupted, None,
        "ordinary enqueue acquired interrupt provenance"
    );
}

// Only open stores directly with the real Root lease after the child exits.
async fn open_compat_root_owner(root: &Path) -> Arc<RootOwner> {
    let root = root.to_owned();
    let owner = tokio::task::spawn_blocking(move || {
        RootOwner::open_existing(&root, &RootNamespaces::for_current_account().unwrap()).unwrap()
    })
    .await
    .unwrap();
    Arc::new(owner)
}

// The release CLI takes the OS account lease even with a fixture HOME. Reap only
// the scratch Root's entries, after its Host and all CLI children have exited.
async fn remove_fixture_control(root: &Path) {
    let root = root.to_owned();
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        if !root.join(maka_event_log::root::ROOT_MARKER).try_exists()? {
            return Ok(());
        }
        let location = maka_event_log::root::resolve(&root)?;
        let namespaces = RootNamespaces::for_current_account()?;
        let control = namespaces.control.join(location.root_id());
        let lock = namespaces
            .ownership
            .join(format!("{}.lock", location.root_id()));
        if control.try_exists()? && lock.try_exists()? {
            let owner = RootOwner::open_existing(&root, &namespaces)?;
            drop(owner);
        }
        if control.try_exists()? {
            fs::remove_dir_all(control)?;
        }
        if lock.try_exists()? {
            fs::remove_file(lock)?;
        }
        Ok(())
    })
    .await
    .expect("fixture control cleanup worker")
    .expect("remove fixture control directories");
}

async fn open_compat_settings(root: &Path) -> ConfigurationStore {
    ConfigurationStore::for_root(open_compat_root_owner(root).await)
        .await
        .unwrap()
}

// Make the real cold-start bundle updater replace the source, even with one binary.
async fn install_outdated_baseline(root: &Path, source: &DeploymentRef) -> DeploymentRef {
    let store = maka_transport::open_store(
        open_compat_root_owner(root).await,
        &maka_product_native::root_migrations(),
    )
    .await
    .unwrap();
    let loaded = store
        .load_application(source.deployment)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&loaded.source().reference, source);
    let (mut deployment, mut packages, _, _) = loaded.into_parts();
    let base = deployment.input.base.as_mut().unwrap();
    let package = packages
        .iter_mut()
        .find(|package| package.application_ref() == base.package)
        .unwrap();
    let mut files = package.files().clone();
    let metadata = files.get_mut("installation.json").unwrap();
    let mut installation: Value = serde_json::from_slice(metadata).unwrap();
    installation["release"] = json!("compat-outdated-bundle");
    *metadata = serde_json::to_vec(&installation).unwrap();
    *package = maka_packages::Package::new(files).unwrap();
    base.package = package.application_ref();
    let outdated = store
        .commit_application(
            source.deployment,
            source.revision,
            deployment.input,
            deployment.remote_exports,
            packages,
        )
        .await
        .unwrap();
    store.close().await.unwrap();
    outdated
}

async fn draft_client(client: &Client, address: &Path, dir: &Path) -> maka_app_client::Client {
    maka_app_client::Client::new(
        Client::connect(address, Some(client.epoch()))
            .await
            .unwrap(),
        maka_app_client::Journal::open(&dir.join("forwarded-draft.sqlite"))
            .await
            .unwrap(),
        "receipts".into(),
    )
    .unwrap()
}

async fn seed_forwarded_draft(
    client: &Client,
    address: &Path,
    dir: &Path,
    session: &str,
    transcript: &Value,
) -> Value {
    let app = draft_client(client, address, dir).await;
    let edit = json!({"text":"unsent instructions","quotes":[
        {"text":"before","note":"keep"},
        {"text":"forwarded conversation","transcript":transcript},
        {"text":"after"}
    ]});
    let saved = app
        .save_draft(
            "agent",
            session,
            "composer",
            None,
            serde_json::from_value(edit.clone()).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(serde_json::to_value(&saved.quotes).unwrap(), edit["quotes"]);
    app.close().await.unwrap();
    serde_json::to_value(saved).unwrap()
}

async fn verify_forwarded_draft(
    client: &Client,
    address: &Path,
    dir: &Path,
    session: &str,
    expected: &Value,
) {
    let app = draft_client(client, address, dir).await;
    let loaded = app
        .load_draft("agent", session, "composer")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(serde_json::to_value(&loaded).unwrap(), *expected);
    let saved = app
        .save_draft(
            "agent",
            session,
            "composer",
            Some(loaded.revision),
            "updated instructions".to_string().into(),
        )
        .await
        .unwrap();
    assert_eq!(saved.quotes, loaded.quotes);
    let path = dir.join("forwarded-draft.sqlite");
    tokio::task::spawn_blocking(move || {
        let db = Connection::open(path).unwrap();
        let (text, quotes): (String, String) = db
            .query_row("SELECT text,quotes FROM drafts", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(text, "updated instructions");
        assert_eq!(
            serde_json::from_str::<Value>(&quotes).unwrap(),
            json!([{"text":"before","note":"keep"},{"text":"after"}])
        );
        assert_eq!(
            db.execute(
                "UPDATE drafts SET text='older client edit', revision=revision+1",
                []
            )
            .unwrap(),
            1
        );
    })
    .await
    .unwrap();
    let edited = app
        .load_draft("agent", session, "composer")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(edited.text, "older client edit");
    assert_eq!(
        edited.quotes,
        [loaded.quotes[0].clone(), loaded.quotes[2].clone()]
    );
    verify_reply_auto_mention_older_writer(&app, &dir.join("forwarded-draft.sqlite"), session)
        .await;
    app.close().await.unwrap();
}

async fn verify_reply_auto_mention_older_writer(
    app: &maka_app_client::Client,
    db_path: &Path,
    session: &str,
) {
    let reply_a = app
        .save_draft(
            "agent",
            session,
            "room-composer",
            None,
            serde_json::from_value(json!({
                "text": "replying to A",
                "mentions": ["agent-c"],
                "replyTo": "msg-a",
                "replyAutoMention": "agent-a",
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reply_a.mentions, vec!["agent-c"]);
    assert_eq!(reply_a.reply_to.as_deref(), Some("msg-a"));
    assert_eq!(reply_a.reply_auto_mention.as_deref(), Some("agent-a"));

    let reloaded_a = app
        .load_draft("agent", session, "room-composer")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reloaded_a.mentions, vec!["agent-c"]);
    assert_eq!(reloaded_a.reply_auto_mention.as_deref(), Some("agent-a"));

    // Simulate an older client switching the draft from reply A to reply B: its UPDATE
    // bumps revision and overwrites reply_to/mentions without touching reply_auto_mention.
    let path = db_path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let db = Connection::open(path).unwrap();
        let updated = db
            .execute(
                "UPDATE drafts SET text='replying to B', mentions='[\"agent-b\"]', reply_to='msg-b', revision=revision+1 WHERE owner LIKE '%\"room-composer\"%'",
                [],
            )
            .unwrap();
        assert_eq!(updated, 1);
    })
    .await
    .unwrap();

    let after_older_edit = app
        .load_draft("agent", session, "room-composer")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_older_edit.revision, reply_a.revision + 1);
    assert_eq!(after_older_edit.reply_to.as_deref(), Some("msg-b"));
    assert_eq!(after_older_edit.mentions, vec!["agent-b"]);
    assert_eq!(
        after_older_edit.reply_auto_mention, None,
        "stale reply_auto_mention must be discarded after an older client edits the draft"
    );
    assert!(
        serde_json::to_value(&after_older_edit)
            .unwrap()
            .get("replyAutoMention")
            .is_none(),
        "None replyAutoMention must stay omitted from serialized ClientDraft JSON"
    );

    // Saving a new reply B draft re-binds reply_auto_mention cleanly to the new revision.
    let reply_b = app
        .save_draft(
            "agent",
            session,
            "room-composer",
            Some(after_older_edit.revision),
            serde_json::from_value(json!({
                "text": "replying to B again",
                "mentions": [],
                "replyTo": "msg-b",
                "replyAutoMention": "agent-b",
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reply_b.reply_auto_mention.as_deref(), Some("agent-b"));
    let reloaded_b = app
        .load_draft("agent", session, "room-composer")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reloaded_b.reply_auto_mention.as_deref(), Some("agent-b"));
}

const IMPORTED_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

async fn import_image_for_forwarding(
    client: &Client,
    dirs: &EnvDirs,
    sources: &Value,
) -> (String, String) {
    let sessions = dirs.home.join(".codex/sessions");
    fs::create_dir_all(&sessions).unwrap();
    let rows = [
        json!({"type":"session_meta","payload":{"id":"forward","cwd":dirs.workspace}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"Forward this image"},
            {"type":"input_image","image_url":format!("data:image/png;base64,{IMPORTED_PNG}")}
        ]}}),
    ];
    fs::write(
        sessions.join("rollout-forward.jsonl"),
        format!("{}\n{}\n", rows[0], rows[1]),
    )
    .unwrap();
    let preview = call(client, "agent", "imports", json!({
        "kind":"preview","source":{"id":sources["sources"][0]["id"],"revision":sources["revision"]},
        "entry":{"sessionId":"forward","path":"sessions/rollout-forward.jsonl"},"digest":null,"after":0
    }),Attachments::new()).await;
    assert_eq!(preview["kind"], "preview", "{preview}");
    let copied = call(client, "agent", "import", json!({
        "kind":"copy","selection":preview["preview"]["selection"],"path":dirs.workspace,"title":"Forward imported media"
    }),Attachments::new()).await;
    assert_eq!(copied["kind"], "imported", "{copied}");
    let session = copied["session"]["id"].as_str().unwrap();
    // The UI history page intentionally omits storage locators.
    let id: String = Connection::open_with_flags(dirs.root.join("runtime-rust.sqlite"),OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
        .query_row("SELECT json_extract(entry_json,'$.record.artifact.id')
            FROM agent_history_snapshot_entries WHERE kind='artifact' AND json_extract(entry_json,'$.session')=?",
            [session],|row|row.get(0)).unwrap();
    (session.to_owned(), id)
}

async fn seed_import_sources(client: &Client, home: &Path) -> Value {
    let mut page = call(
        client,
        "agent",
        "imports",
        json!({"kind":"sources"}),
        Attachments::new(),
    )
    .await;
    for (kind, folder) in [
        ("codex", ".codex"),
        ("deepseek_harness", ".dsh"),
        ("maka02", "maka-0.2"),
    ] {
        let path = home.join(folder);
        tokio::fs::create_dir_all(&path).await.unwrap();
        page = call(
            client,
            "agent",
            "import",
            json!({
                "kind": "save_source", "revision": page["revision"], "id": null, "name": kind,
                "location": {"kind": kind, "path": path}
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(page["kind"], "sources", "{page}");
    }
    assert_eq!(page["sources"][0]["location"]["kind"], "codex");
    assert_eq!(page["sources"][1]["location"]["kind"], "deepseek_harness");
    assert_eq!(page["sources"][2]["location"]["kind"], "maka02");
    let path = home.join("opencode");
    fs::create_dir_all(&path).unwrap();
    let saved = call(
        client,
        "agent",
        "import",
        json!({
            "kind":"save_source","revision":page["revision"],"id":null,"name":"OpenCode",
            "location":{"kind":"open_code","path":path,"database":"chat.sqlite"}
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(saved["kind"], "sources", "{saved}");
    saved
}

const RESUME_IMPORTED: &str = "Continue the imported chart session";
const TOOL_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

fn chart_part() -> Value {
    json!({"type":"tool","tool":"Read","callID":"compat-read","state":{
        "status":"completed","input":{},"output":[
            {"type":"text","text":"imported chart"},
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":TOOL_PNG}}
        ]
    }})
}

async fn import_chart(client: &Client, dirs: &EnvDirs) -> String {
    let path = dirs.home.join("opencode/chat.sqlite");
    {
        let db = Connection::open(&path).unwrap();
        db.execute_batch(r#"
            CREATE TABLE session(id, parent_id, directory, title, revert);
            INSERT INTO session VALUES('chart', NULL, '/work', 'Chart', NULL);
            CREATE TABLE message(id, session_id, time_created, data);
            INSERT INTO message VALUES('question','chart',1,'{"role":"user"}'),('answer','chart',2,'{"role":"assistant"}');
            CREATE TABLE part(id, session_id, message_id, data);
            INSERT INTO part VALUES('p1','chart','question','{"type":"text","text":"Read the chart"}');
        "#).unwrap();
        db.execute(
            "INSERT INTO part VALUES('p2','chart','answer',?)",
            [chart_part().to_string()],
        )
        .unwrap();
    }
    let sources = call(
        client,
        "agent",
        "imports",
        json!({"kind":"sources"}),
        Attachments::new(),
    )
    .await;
    let opencode = sources["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|source| source["location"]["kind"] == "open_code")
        .expect("registered OpenCode source");
    let preview = call(
        client,
        "agent",
        "imports",
        json!({
            "kind":"preview","source":{"id":opencode["id"],"revision":sources["revision"]},
            "entry":{"sessionId":"chart","path":path.canonicalize().unwrap()},"digest":null,"after":0
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(preview["kind"], "preview", "{preview}");
    let copied = call(
        client,
        "agent",
        "import",
        json!({
            "kind":"copy","selection":preview["preview"]["selection"],"path":dirs.workspace,"title":"Imported chart"
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(copied["kind"], "imported", "{copied}");
    fs::remove_file(path).unwrap();
    copied["session"]["id"].as_str().unwrap().to_owned()
}

async fn verify_imported_chart(client: &Client, session: &str, connection: &str) {
    let history = call(
        client,
        "agent",
        "history",
        json!({"sessionId":session,"position":{"kind":"tail"}}),
        Attachments::new(),
    )
    .await;
    let position = &history["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["tool"]["toolUseId"] == "compat-read" && row["tool"]["result"].is_object())
        .unwrap_or_else(|| panic!("missing imported result: {history}"))["tool"]["result"]["position"];
    let original = call(
        client,
        "agent",
        "source",
        json!({
            "sessionId":session,"through":history["through"],"source":{"kind":"row","position":position},
            "field":"original","position":{"kind":"start"}
        }),
        Attachments::new(),
    )
    .await;
    let record: Value = serde_json::from_str(original["source"]["text"].as_str().unwrap()).unwrap();
    assert_eq!(record["table"], "part");
    assert_eq!(record["cells"][3]["value"], chart_part().to_string());
    let image = call(
        client,
        "agent",
        "toolImage",
        json!({
            "sessionId":session,"through":history["through"],"position":position,"image":0,"offset":0
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(image["data"], TOOL_PNG);
    let sent = call(
        client,
        "agent",
        "send",
        json!({
            "sessionId":session,"message":RESUME_IMPORTED,
            "backend":{"kind":"model","connectionId":connection,"modelId":"gpt-4.1"}
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(sent["kind"], "queued", "{sent}");
    wait_run_completed(client, session, sent["messageId"].as_str().unwrap()).await;
    let history = call(
        client,
        "agent",
        "history",
        json!({"sessionId":session,"position":{"kind":"tail"}}),
        Attachments::new(),
    )
    .await;
    assert!(
        history["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["role"] == "assistant" && row["text"] == "Imported chart replayed"),
        "{history}"
    );
}

async fn produce_capsule(
    bin: &Path,
    capsule_dir: &Path,
    force_bundle_update: bool,
) -> CapsuleManifest {
    fs::create_dir_all(capsule_dir).unwrap();
    let canonical_base = fs::canonicalize(capsule_dir).unwrap();
    let dirs = EnvDirs::in_base(&canonical_base);
    dirs.prepare();

    let version_out = build_command(bin, &dirs)
        .arg("--version")
        .output()
        .await
        .unwrap();
    assert!(version_out.status.success(), "maka --version failed");
    let maka_version = String::from_utf8_lossy(&version_out.stdout)
        .trim()
        .to_owned();

    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let server = start_mock_server(MockMode::Produce {
        nonce: nonce.clone(),
        tool_called: Arc::new(AtomicBool::new(false)),
    })
    .await;
    let base_url = server.base_url();

    let mut host = Host::spawn_command(build_command(bin, &dirs), &dirs.root)
        .unwrap_or_else(|e| panic!("spawn Host {}: {e}", bin.display()));
    let outcome = AssertUnwindSafe(async {
        let (mut client, address) = host.ready().await.expect("Host ready");

        // 1. Settings: provider connection, persisted vault credential, preferences.
        let catalog = call(
            &client,
            "settings",
            "connections",
            json!({"kind": "start"}),
            Attachments::new(),
        )
        .await;
        assert_eq!(catalog["kind"], "ready");
        let created_conn = call(
            &client,
            "settings",
            "create",
            json!({
                "expectedCatalogRevision": catalog["revision"],
                "connection": {
                    "slug": "compat-loopback",
                    "name": "Compat Loopback",
                    "provider": {
                        "packageId": "maka.providers",
                        "entryId": "maka.providers",
                        "scope": "profile",
                        "name": "openai-compatible"
                    },
                    "configuration": { "baseUrl": base_url },
                    "enabled": true,
                    "enabledModelIds": ["gpt-4.1"],
                    "modelOverrides": {
                        "gpt-4.1": {
                            "codeMode": true,
                            "apiProtocol": "openai-chat-completions"
                        }
                    }
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(created_conn["kind"], "committed", "{created_conn}");
        let connection_id = created_conn["connection"]["connectionId"]
            .as_str()
            .unwrap()
            .to_owned();

        let detail = call(
            &client,
            "settings",
            "connection",
            json!({"connectionId": connection_id}),
            Attachments::new(),
        )
        .await;
        assert_eq!(detail["kind"], "ready", "{detail}");
        let secret: Arc<dyn ReadResource> = Arc::new(FixtureSecret);
        let saved_cred = call(
            &client,
            "settings",
            "saveCredential",
            json!({"expected": detail["target"], "expectedCredential": null}),
            Attachments::from([("secret".into(), secret)]),
        )
        .await;
        assert_eq!(saved_cred["kind"], "saved", "{saved_cred}");

        let prefs = call(
            &client,
            "settings",
            "assistantPreferences",
            json!({}),
            Attachments::new(),
        )
        .await;
        let updated_prefs = call(
            &client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": prefs["revision"],
                "mutation": {
                    "kind": "compaction_prompt",
                    "prompt": COMPACTION_PROMPT
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(updated_prefs["kind"], "committed", "{updated_prefs}");

        // 2. Primary session: upload attachment, run Shell + Code Mode SessionData turn.
        let (created_session, operation_ref) = call_with_ref(
            &client,
            "agent",
            "create",
            json!({
                "title": format!("Compat Primary {nonce}"),
                "automaticTitle": false,
                "labels": ["compat"],
                "tools": ["Read", "Shell", "GoalStatus", "Desktop", "Browser"],
                "workspace": {"kind": "directory", "path": dirs.workspace},
                "backend": {
                    "kind": "model",
                    "connectionId": connection_id,
                    "modelId": "gpt-4.1",
                    "thinkingLevel": null
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(created_session["kind"], "created", "{created_session}");
        let primary_session_id = created_session["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        let set_prompt = call(
            &client,
            "agent",
            "setSystemPrompt",
            json!({
                "sessionId": primary_session_id,
                "expectedRevision": created_session["session"]["revision"],
                "prompt": SESSION_SYSTEM_PROMPT,
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(set_prompt["kind"], "committed", "{set_prompt}");
        assert_eq!(set_prompt["session"]["hasSystemPrompt"], true, "{set_prompt}");

        let payload: Arc<dyn ReadResource> = Arc::new(FixtureAttachment);
        let uploaded = call(
            &client,
            "agent",
            "uploadAttachment",
            json!({
                "sessionId": primary_session_id,
                "name": "compat.txt",
                "bytes": ATTACHMENT_BYTES.len(),
                "digest": maka_agent_facts::artifact::content_digest(ATTACHMENT_BYTES),
            }),
            Attachments::from([("file".into(), payload)]),
        )
        .await;
        assert_eq!(uploaded["kind"], "uploaded", "{uploaded}");
        let attachment_id = uploaded["attachment"]["id"].as_str().unwrap().to_owned();

        let audio_payload: Arc<dyn ReadResource> = Arc::new(FixtureAudioAttachment);
        let audio_uploaded = call(
            &client,
            "agent",
            "uploadAttachment",
            json!({
                "sessionId": primary_session_id,
                "name": "compat.wav",
                "bytes": AUDIO_ATTACHMENT_BYTES.len(),
                "digest": maka_agent_facts::artifact::content_digest(AUDIO_ATTACHMENT_BYTES),
            }),
            Attachments::from([("file".into(), audio_payload)]),
        )
        .await;
        assert_eq!(audio_uploaded["kind"], "uploaded", "{audio_uploaded}");
        assert_eq!(audio_uploaded["attachment"]["mimeType"], "audio/wav", "{audio_uploaded}");
        let audio_attachment_id = audio_uploaded["attachment"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        let sent = call(
            &client,
            "agent",
            "submitMessage",
            json!({
                "sessionId": primary_session_id,
                "message": format!("Run pre-upgrade verification {nonce}."),
                "attachments": [attachment_id, audio_attachment_id],
                "idempotencyKey": nonce
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(sent["kind"], "queued", "{sent}");
        wait_run_completed(
            &client,
            &primary_session_id,
            sent["messageId"].as_str().unwrap(),
        )
        .await;
        assert_eq!(
            fs::read_to_string(dirs.workspace.join("compat-effect.txt")).unwrap(),
            format!("compat-shell-{nonce}")
        );

        // 3. Forked session (lineage / snapshot tables).
        let observed = call(
            &client,
            "agent",
            "observe",
            json!({"sessionId": primary_session_id}),
            Attachments::new(),
        )
        .await;
        let forked = call(
            &client,
            "agent",
            "fork",
            json!({
                "sessionId": primary_session_id,
                "expectedRevision": observed["session"]["revision"],
                "position": {"kind": "end"},
                "title": format!("Compat Fork {nonce}"),
                "labels": ["compat-fork"]
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(forked["kind"], "forked", "{forked}");
        assert_eq!(forked["session"]["hasSystemPrompt"], true, "{forked}");
        let forked_session_id = forked["session"]["id"].as_str().unwrap().to_owned();

        // 3b. Side question (a fork whose lineage carries `side`).
        let observed = call(
            &client,
            "agent",
            "observe",
            json!({"sessionId": primary_session_id}),
            Attachments::new(),
        )
        .await;
        let side = call(
            &client,
            "agent",
            "fork",
            json!({
                "sessionId": primary_session_id,
                "expectedRevision": observed["session"]["revision"],
                "position": {"kind": "end"},
                "title": format!("Compat Side {nonce}"),
                "labels": [],
                "side": true
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(side["kind"], "forked", "{side}");
        assert_eq!(side["session"]["branch"]["side"], true, "{side}");
        let side_session_id = side["session"]["id"].as_str().unwrap().to_owned();
        let annotated_quote_note = format!("compat annotation note {nonce}");
        let source_history = call(
            &client, "agent", "history",
            json!({"sessionId": primary_session_id, "view": "conversation",
                "through": observed["through"], "position": {"kind": "tail"}}),
            Attachments::new(),
        ).await;
        let body = format!("Pre-upgrade turn complete {nonce}.");
        let row = source_history["chunks"].as_array().unwrap().iter()
            .find(|row| row["role"] == "assistant" && row["text"] == body)
            .expect("pre-upgrade assistant reply");
        let starred_reply_position = row["position"].clone();
        let starred = call(
            &client, "agent", "setReplyStarred",
            json!({"sessionId":primary_session_id,"position":starred_reply_position,"starred":true}),
            Attachments::new(),
        ).await;
        assert_eq!(starred, true);
        let forwarded_transcript = json!({
            "id": Uuid::new_v4(),
            "source": {"sessionId": primary_session_id, "sessionName": "Compatibility",
                "capturedAt": 1, "truncated": false},
            "items": [{
                "role": "assistant", "position": row["position"], "through": source_history["through"],
                "text": body, "totalBytes": body.len()
            }]
        });
        let forwarded_draft = seed_forwarded_draft(&client, &address, capsule_dir, &side_session_id, &forwarded_transcript).await;
        let sources = seed_import_sources(&client, &dirs.home).await;
        let (image_session, imported_image_id) = import_image_for_forwarding(&client, &dirs, &sources).await;
        let annotated_send = call(
            &client,
            "agent",
            "send",
            json!({
                "sessionId": side_session_id,
                "attachments": [format!("maka://session/{image_session}/attachments/{imported_image_id}")],
                "message": "",
                "quotes": [{
                    "text": format!("compat quoted excerpt {nonce}"),
                    "note": annotated_quote_note
                }, {
                    "text": "Compatibility conversation", "transcript": forwarded_transcript
                }]
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(annotated_send["kind"], "queued", "{annotated_send}");
        wait_run_completed(
            &client,
            &side_session_id,
            annotated_send["messageId"].as_str().unwrap(),
        )
        .await;

        // 4. Multi-participant Room + persisted message.
        let room = call(
            &client,
            "agent",
            "create",
            json!({
                "kind": "room",
                "title": format!("Compat Room {nonce}"),
                "labels": ["compat-room"],
                "workspace": {"kind": "session", "sessionId": primary_session_id}
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(room["kind"], "created", "{room}");
        let room_id = room["session"]["id"].as_str().unwrap().to_owned();
        let remote_member = call(
            &client,
            "agent",
            "roomManage",
            json!({
                "sessionId": room_id,
                "action": {
                    "kind": "add_remote_member",
                    "rootId": "compat-offline-root",
                    "sessionId": "compat-worker",
                    "memberTitle": "Compat Worker",
                    "rootName": "Compat Offline Host"
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(remote_member["kind"], "members_added", "{remote_member}");
        let room_pre_message = format!("compat-room-pre-{nonce}");
        let room_post = call(
            &client,
            "agent",
            "send",
            json!({
                "sessionId": room_id,
                "message": room_pre_message,
                "mentions": ["maka://root/compat-offline-root/session/compat-worker"]
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(room_post["kind"], "posted", "{room_post}");
        let remote_delivery = &room_post["deliveries"][0];
        assert_eq!(remote_delivery["kind"], "remote_pending", "{room_post}");
        let room_pre_remote_op = remote_delivery["opId"].as_str().unwrap().to_owned();

        // 5. File-driven Agent Role.
        let role = call(
            &client,
            "agent",
            "saveRole",
            json!({
                "slug": "upgrade-reviewer",
                "location": "user:maka",
                "name": PRESET_NAME,
                "description": "Review upgrade compatibility capsules",
                "instruction": "Inspect persisted schema upgrades carefully.",
                "backend": {
                    "kind": "model",
                    "connection": connection_id,
                    "modelId": "gpt-4.1"
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(role["kind"], "saved", "{role}");
        let preset_id = role["role"]["summary"]["slug"].as_str().unwrap().to_owned();

        // 6. Baka Memory v2 preference + assertion + Recall index warmup.
        let mem_prefs = call(&client, "settings", "assistantPreferences", json!({}), Attachments::new()).await;
        let mem_enabled = call(
            &client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": mem_prefs["revision"],
                "mutation": {"kind": "memory", "value": {"enabled": true, "agentReadEnabled": true}}
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(mem_enabled["kind"], "committed", "{mem_enabled}");
        let memory_body = format!("Compat persisted memory assertion {nonce}");
        let memory = call(
            &client,
            "agent",
            "changeMemory",
            json!({
                "kind": "create",
                "content": memory_body,
                "pinned": false
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(memory["kind"], "saved", "{memory}");
        let memory_id = memory["memory"]["id"].as_str().unwrap().to_owned();
        let _ = recall_search(&client, &nonce).await;

        let automatic_memory = None;

        // 7. Workspace Checkpoint + Portable archive export.
        let preview = call(
            &client,
            "agent",
            "previewHistoryCheckpoint",
            json!({"sessionId": primary_session_id}),
            Attachments::new(),
        )
        .await;
        let published = call(
            &client,
            "agent",
            "publishCheckpoint",
            json!({
                "sessionId": primary_session_id,
                "expectedRevision": Value::Null,
                "confirmedSubtreeDigest": preview["subtreeDigest"],
                "workspaceConsistency": "caller_confirmed_quiescent"
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(published["state"]["kind"], "published", "{published}");
        assert_eq!(published["cleanupPending"], false);
        let checkpoint_revision = published["state"]["head"]["revision"].clone();
        assert!(
            !checkpoint_revision.is_null(),
            "missing checkpoint revision: {published}"
        );

        let imported_tool_session = Some(import_chart(&client, &dirs).await);
        let portable_archive_name = "portable-checkpoint.tar.gz".to_owned();
        let portable_archive = capsule_dir.join(&portable_archive_name);
        let export_out = build_command(bin, &dirs)
            .args(["checkpoint", "export", "--root"])
            .arg(&dirs.root)
            .args([
                "--session",
                &primary_session_id,
                "--revision",
                checkpoint_revision.as_str().unwrap(),
                "--output",
            ])
            .arg(&portable_archive)
            .output()
            .await
            .unwrap();
        assert!(
            export_out.status.success(),
            "checkpoint export failed: {}",
            String::from_utf8_lossy(&export_out.stderr)
        );
        let seed = dirs.workspace.join("compat-script-seed");
        tokio::fs::write(&seed, &nonce).await.unwrap();
        let session = &observed["session"];
        let script = call(&client, "agent", "schedule", json!({"kind":"create","input":{
            "timezone":"UTC","misfire":"skip","task":{"title":"Compat script cursor","intentBody":"Report a match",
                "schedule":{"kind":"script","everySeconds":1,"startAt":0,
                    "source":format!(r#"const prior = load("state");
                        if (prior === undefined) {{
                            const file = await tools.Read({{ path: "compat-script-seed" }});
                            if (file.kind !== "completed") throw Error(file.message);
                            return {{ trigger: false, state: file.value.content }};
                        }}
                        if (prior === "{nonce}") return false;
                        throw Error("Wrong persisted script cursor");"#)},
                "effect":{"kind":"session","target":{"sessionId":primary_session_id,
                    "workspace":session["workspace"],"permissions":session["permissions"],
                    "binding":session["binding"],"boundaryRevision":session["boundaryRevision"]},
                    "model":{"connectionId":connection_id,"modelId":"gpt-4.1"}}}
        }}), Attachments::new()).await;
        assert_eq!(script["kind"], "committed", "{script}");
        let script_task_id = script["taskId"].as_str().unwrap().to_owned();
        wait_successful_script_check(&client, &script_task_id).await;

        let forked_obs = call(
            &client,
            "agent",
            "observe",
            json!({"sessionId": forked_session_id}),
            Attachments::new(),
        )
        .await;
        let forked_session = &forked_obs["session"];
        let goal_objective = format!("Compat persisted goal {nonce}");
        let goal_created = call(
            &client,
            "agent",
            "changeGoal",
            json!({
                "kind": "create",
                "sessionId": forked_session_id,
                "objective": goal_objective,
                "tokenBudget": 100_000,
                "start": false,
                "approval": {
                    "target": {
                        "sessionId": forked_session_id,
                        "workspace": forked_session["workspace"],
                        "permissions": forked_session["permissions"],
                        "binding": forked_session["binding"],
                        "boundaryRevision": forked_session["boundaryRevision"],
                    },
                    "backend": {
                        "kind": "model",
                        "connectionId": connection_id,
                        "modelId": "gpt-4.1",
                        "thinkingLevel": null,
                    }
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(goal_created["kind"], "committed", "{goal_created}");
        let goal_id = goal_created["goalId"].as_str().unwrap().to_owned();
        let session_group_name = format!("Compat Group {nonce}");
        let group_created = call(
            &client,
            "agent",
            "changeSessionGroup",
            json!({ "kind": "create", "name": &session_group_name }),
            Attachments::new(),
        )
        .await;
        assert_eq!(group_created["kind"], "group", "{group_created}");
        let session_group_id = group_created["group"]["id"].as_str().unwrap().to_owned();
        let group_assigned = call(
            &client,
            "agent",
            "changeSessionGroup",
            json!({
                "kind": "assign_session",
                "sessionId": &primary_session_id,
                "groupId": &session_group_id,
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(group_assigned["kind"], "session_updated", "{group_assigned}");
        let agent = call(&client, "agent", "create", json!({
            "title": "Compat room agent", "labels": [],
            "homeRoom": {"kind":"local","roomSessionId":room_id},
            "workspace": {"kind":"session","sessionId":primary_session_id}
        }), Attachments::new()).await;
        assert_eq!(agent["kind"], "created", "{agent}");
        let room_agent_id = agent["session"]["id"].as_str().unwrap().to_owned();
        let added = call(&client, "agent", "roomManage", json!({
            "sessionId": room_id,
            "action": {"kind":"add_members","memberSessionIds":[room_agent_id]}
        }), Attachments::new()).await;
        assert_eq!(added["kind"], "members_added", "{added}");
        let set_default = call(&client, "agent", "roomManage", json!({
            "sessionId": room_id,
            "action": {"kind":"set_default_responder","memberSessionId":room_agent_id}
        }), Attachments::new()).await;
        assert_eq!(set_default["kind"], "default_responder_updated", "{set_default}");
        assert_eq!(set_default["defaultResponder"], room_agent_id);
        let mut publication = client.publication().await.unwrap();
        host.quit(&mut client).await.expect("Host quit");
        let forwarded_image: String = Connection::open_with_flags(
            dirs.root.join("runtime-rust.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY,
        ).unwrap().query_row(
            "SELECT artifact FROM agent_session_artifact_registrations WHERE session=?",
            [&side_session_id], |row| row.get(0),
        ).unwrap();
        assert_ne!(forwarded_image, imported_image_id);
        let legacy_pairing_revision = if force_bundle_update {
            publication.source = install_outdated_baseline(&dirs.root, &publication.source).await;
            Some(publication.source.revision)
        } else {
            None
        };
        let legacy_grant = format!(
            "application.owner:{}",
            hex::encode(Sha256::digest(serde_json::to_vec(&(
                &publication.source, &publication.configuration,
            )).unwrap()))
        );
        // Only the persisted cursor can satisfy the first check after upgrading.
        tokio::fs::remove_file(seed).await.unwrap();

        let execution_authority = Some(execution_compat::produce(capsule_dir).await);
        let activation = Some(activation_compat::produce(bin, capsule_dir, &dirs).await);
        let host_peer_id = format!("compat-peer-{nonce}");
        let legacy_paired_peer_id = maka_remote_pairing::DeviceIdentity::generate()
            .unwrap().public_key().to_string();
        let settings = open_compat_settings(&dirs.root).await;
        settings.grant_host_peer_access(
            PeerId::new(legacy_paired_peer_id.clone()).unwrap(), legacy_grant,
        ).await.unwrap();
        settings.grant_host_peer_access(
            PeerId::new("obsolete-legacy-device".into()).unwrap(),
            format!("application.owner:{}", "0".repeat(64)),
        ).await.unwrap();
        settings
            .grant_host_peer_access(
                PeerId::new(host_peer_id.clone()).unwrap(),
                COMPAT_PEER_GRANT.into(),
            )
            .await
            .unwrap();
        let locally_revoked_peer_id = format!("compat-locally-revoked-{nonce}");
        let locally_revoked = PeerId::new(locally_revoked_peer_id.clone()).unwrap();
        settings
            .grant_host_peer_access(locally_revoked.clone(), COMPAT_PEER_GRANT.into())
            .await
            .unwrap();
        assert!(settings.revoke_host_peer_access(locally_revoked).await.unwrap());
        let directory_peer_id = format!("compat-directory-peer-{nonce}");
        settings.sync_host_peer_access(
            COMPAT_PEER_GRANT.into(),
            PeerAccessSync::Delta,
            vec![PeerId::new(host_peer_id.clone()).unwrap()],
            [(PeerId::new(directory_peer_id.clone()).unwrap(), "compat-peer-root".into())].into(),
            Vec::new(),
        ).await.unwrap();
        save_compat_relay(
            &settings,
            maka_config::remote_access::RelayAuthUpdate::Replace(COMPAT_RELAY_TOKEN.into()),
        )
        .await;
        seed_pairing_invite(&settings).await;
        let model_share = Some(Box::new(Box::pin(seed_model_shares_compat(&settings)).await));
        settings
            .trust_project_mcp(
                COMPAT_MCP_OWNER.into(),
                COMPAT_MCP_WORKSPACE.into(),
                COMPAT_MCP_REVISION.into(),
            )
            .await
            .unwrap();
        settings.close().await.unwrap();
        let maka_server = Some(maka_server_compat::produce(bin, capsule_dir, &dirs).await);
        let migrations = verify_sqlite_integrity_and_migrations(&dirs.root);
        let room_guest_wake_run_id = if migrations["runtime-rust.sqlite"].contains(&102) {
            continue_room_invite(&dirs.root, &room_id, true, false, true, None, true).await
        } else {
            None
        };
        CapsuleManifest {
            format_version: 1,
            base_dir: canonical_base.to_string_lossy().into_owned(),
            maka_version,
            git_sha: std::env::var("GITHUB_SHA").ok(),
            nonce,
            connection_id,
            connection_slug: "compat-loopback".into(),
            primary_session_id,
            session_system_prompt: Some(SESSION_SYSTEM_PROMPT.into()),
            keyed_message_id: Some(sent["messageId"].as_str().unwrap().to_owned()),
            forked_session_id,
            side_session_id: Some(side_session_id),
            forwarded_imported_image: Some(forwarded_image),
            starred_reply_position: Some(starred_reply_position),
            annotated_quote_note: Some(annotated_quote_note),
            forwarded_transcript: Some(forwarded_transcript),
            forwarded_draft: Some(forwarded_draft),
            room_id,
            room_agent_id: Some(room_agent_id.clone()),
            room_default_responder: Some(room_agent_id),
            room_pre_message,
            room_pre_remote_op: Some(room_pre_remote_op),
            room_space_wake: room_guest_wake_run_id.is_some(),
            room_guest_wake_run_id,
            preset_id,
            memory_id,
            memory_body,
            automatic_memory,
            import_sources: Some(sources),
            checkpoint_revision,
            imported_tool_session,
            portable_archive: portable_archive_name,
            session_data_key: "compat_capsule_state".into(),
            operation_ref,
            script_task_id: Some(script_task_id),
            goal_id: Some(goal_id),
            goal_objective: Some(goal_objective),
            execution_authority,
            activation,
            migrations,
            host_peer_id: Some(host_peer_id),
            legacy_paired_peer_id: Some(legacy_paired_peer_id),
            legacy_pairing_revision,
            locally_revoked_peer_id: Some(locally_revoked_peer_id),
            directory_peer_id: Some(directory_peer_id),
            host_pairing_invite: true,
            project_mcp_trusted: true,
            remote_relay_configured: true,
            maka_server,
            session_group_id: Some(session_group_id),
            session_group_name: Some(session_group_name),
            model_share,
        }
    })
    .catch_unwind()
    .await;

    let cleanup = host.cleanup().await;
    if cleanup.is_ok() {
        remove_fixture_control(&dirs.root).await;
    }
    let manifest = match outcome {
        Ok(m) => {
            server.shutdown().await;
            cleanup.expect("Host cleanup");
            m
        }
        Err(panic) => {
            let _ = server.shutdown_taking_panics().await;
            std::panic::resume_unwind(panic);
        }
    };
    fs::write(
        capsule_dir.join("hosts.json"),
        legacy_saved_hosts().to_string(),
    )
    .unwrap();
    let journal = PendingOperationJournal::open(capsule_dir.join("operations.sqlite"))
        .await
        .unwrap();
    record_client_operation(&client_journal_fleet(journal.clone()), Uuid::from_u128(1)).await;
    journal.close().await.unwrap();
    fs::write(
        capsule_dir.join("capsule-manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    manifest
}

fn legacy_saved_hosts() -> Value {
    json!([{
        "rootId": "compat-root",
        "hostName": "Compat Mac",
        "hostPeerId": "compat-peer",
        "relays": [{"url":"https://relay.example.com","quicPort":null,"certSha256":null}],
        "directEndpoints": ["hostLogs"],
    }])
}

fn verify_saved_host_upgrade(capsule_dir: &Path, work_dir: &Path) {
    use maka_remote_client::SavedHosts;

    // Mobile application support is separate from the Host root. Historical
    // capsules without this fixture still exercise the oldest client shape.
    let path = work_dir.join("hosts.json");
    let old = match fs::read(capsule_dir.join("hosts.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => legacy_saved_hosts(),
        Err(error) => panic!("read historical saved Hosts: {error}"),
    };
    fs::write(&path, old.to_string()).unwrap();
    let mut saved = SavedHosts::load(&path).unwrap();
    let mut host = saved.get("compat-root").unwrap().clone();
    let pairing_id = host.pairing_id();
    assert!(!pairing_id.is_nil());
    let migrated: Value = serde_json::from_reader(fs::File::open(&path).unwrap()).unwrap();
    assert_eq!(migrated[0]["pairingId"], json!(pairing_id));
    assert_eq!(host.host_name(), "Compat Mac");
    assert_eq!(host.platform(), None);
    assert!(!host.reconnect_paused());
    host.set_host_name("Studio Mac").unwrap();
    host.set_reconnect_paused(true);
    saved.save(host).unwrap();

    let upgraded: Value = serde_json::from_reader(fs::File::open(&path).unwrap()).unwrap();
    let mut expected = old;
    expected[0]["pairingId"] = json!(pairing_id);
    expected[0]["hostName"] = json!("Studio Mac");
    expected[0]["reconnectPaused"] = json!(true);
    assert_eq!(upgraded, expected);

    let reopened = SavedHosts::load(path).unwrap();
    let host = reopened.get("compat-root").unwrap();
    assert_eq!(host.pairing_id(), pairing_id);
    assert_eq!(host.host_name(), "Studio Mac");
    assert_eq!(host.platform(), None);
    assert!(host.reconnect_paused());
}

struct CapsuleRoot(RootId);

impl RootTransport for CapsuleRoot {
    fn root_id(&self) -> &str {
        self.0.as_str()
    }

    fn call<'a>(
        &'a self,
        endpoint: &'a str,
        method: &'a str,
        reference: Value,
    ) -> BoxFuture<'a, Result<Value, RemoteClientError>> {
        assert_eq!((endpoint, method), ("receipts", "read"));
        Box::pin(std::future::ready(Ok(json!({
            "reference": reference,
            "receipt": {
                "kind": "recorded",
                "outcome": {
                    "kind": "returned",
                    "result": { "kind": "success", "value": { "recorded": true } }
                },
                "cleanup": { "kind": "confirmed" }
            }
        }))))
    }

    fn prepare_mutation<'a>(
        &'a self,
        op_id: Uuid,
        _: &'a str,
        _: &'a str,
        _: Value,
    ) -> BoxFuture<'a, Result<Box<dyn PreparedRootMutation>, RemoteClientError>> {
        let prepared: Box<dyn PreparedRootMutation> =
            Box::new(CapsuleMutation(json!({ "operation": op_id })));
        Box::pin(std::future::ready(Ok(prepared)))
    }
}

struct CapsuleMutation(Value);

impl PreparedRootMutation for CapsuleMutation {
    fn reference(&self) -> &Value {
        &self.0
    }

    fn confirm(self: Box<Self>) -> BoxFuture<'static, Result<Value, RemoteClientError>> {
        Box::pin(std::future::ready(Err(
            RemoteClientError::MutationCleanupUnconfirmed {
                reference: self.0,
                result: Box::new(Ok(json!({ "recorded": true }))),
            },
        )))
    }
}

fn client_journal_root() -> RootId {
    "compat-root".parse().unwrap()
}

fn client_journal_fleet(journal: PendingOperationJournal) -> FleetRouter {
    let root = client_journal_root();
    let fleet = FleetRouter::new(journal);
    fleet
        .register(root.clone(), Arc::new(CapsuleRoot(root)))
        .unwrap();
    fleet
}

async fn record_client_operation(fleet: &FleetRouter, op_id: Uuid) {
    let result = fleet
        .call_idempotent(
            &client_journal_root(),
            op_id,
            "compat-session",
            "agent",
            "send",
            json!({ "message": "retain this intent" }),
        )
        .await;
    assert!(matches!(
        result,
        Err(RemoteClientError::MutationCleanupUnconfirmed { result, .. })
            if matches!(result.as_ref(), Ok(value) if value == &json!({ "recorded": true }))
    ));
}

async fn verify_client_journal_upgrade(capsule_dir: &Path, work_dir: &Path) {
    let path = work_dir.join("operations.sqlite");
    let first = Uuid::from_u128(1);
    let source = capsule_dir.join("operations.sqlite");
    let destination = path.clone();
    match tokio::task::spawn_blocking(move || fs::copy(source, destination))
        .await
        .unwrap()
    {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let journal = PendingOperationJournal::open(&path).await.unwrap();
            record_client_operation(&client_journal_fleet(journal.clone()), first).await;
            journal.close().await.unwrap();
        }
        Err(error) => panic!("copy historical client journal: {error}"),
    }
    let journal = PendingOperationJournal::open(&path).await.unwrap();
    let root = client_journal_root();
    let [operation]: [_; 1] = journal
        .unresolved(&root)
        .await
        .unwrap()
        .try_into()
        .ok()
        .expect("one unsettled operation in the capsule");
    assert_eq!(operation.op_id, first);
    assert_eq!(operation.state, OperationState::Uncertain);
    assert_eq!(operation.cleanup_confirmed, Some(false));
    assert!(operation.unconfirmed_receipt_json.is_some());
    assert_eq!(
        operation.payload_json,
        r#"{"message":"retain this intent"}"#
    );

    let fleet = client_journal_fleet(journal.clone());
    assert_eq!(
        fleet.reconcile(&root, first, "receipts").await.unwrap(),
        json!({ "recorded": true })
    );
    let settled = journal.get(first).await.unwrap().unwrap();
    assert_eq!(settled.state, OperationState::Settled);
    assert_eq!(settled.cleanup_confirmed, Some(true));
    assert!(settled.unconfirmed_receipt_json.is_none());

    let next = Uuid::from_u128(2);
    record_client_operation(&fleet, next).await;
    let [operation]: [_; 1] = journal
        .unresolved(&root)
        .await
        .unwrap()
        .try_into()
        .ok()
        .unwrap();
    assert_eq!(operation.op_id, next);
    journal.close().await.unwrap();
}

async fn verify_legacy_computer() -> Result<(), Box<dyn std::error::Error>> {
    use maka_agent_facts::interaction::{InteractionOutcome, InteractionRequest};
    use maka_agent_state::{DriverDomain, Store};
    use maka_event_log::{ROOT_MIGRATIONS, RootStore, content, root::ROOT_DATABASE};

    let tmp = tempfile::tempdir()?;
    let owner = Arc::new(RootOwner::create(
        &tmp.path().join("root"),
        &RootNamespaces {
            ownership: tmp.path().join("owners"),
            control: tmp.path().join("control"),
        },
    )?);
    let mut migrations: Vec<_> = ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    migrations.sort_by_key(|m| m.version);
    let root = RootStore::open(
        owner.clone(),
        &migrations[..migrations.partition_point(|m| m.version < 101)],
    )
    .await?;
    root.create_session(
        "legacy",
        "legacy",
        &json!({
            "tools":["cua_repl","cua_reset"],
            "permissions":{"access":"danger_full_access","requestPermissions":true}
        }),
        1,
    )
    .await?;
    root.shutdown().await?;
    drop(root);
    let db = owner.canonical_path().join(ROOT_DATABASE);
    let operation = Uuid::new_v4().to_string();
    let request = serde_json::to_vec(
        &json!({"contract":{"name":"maka.workspace.Computer","version":1},"export":"computer","method":"evaluate","input":{"code":"throw Error('must never run')"}}),
    )?;
    {
        let c = Connection::open(&db)?;
        content::register_sql_functions(&c)?;
        let run = Uuid::new_v4().to_string();
        let spec = content::put(
            &c,
            &maka_agent_facts::artifact::content_digest(b"{}"),
            b"{}",
        )?;
        c.execute("INSERT INTO agent_run_specs(run,schema_version,owner,session,spec_content_id) VALUES(?,1,'{}','legacy',?)",params![run,spec])?;
        let record = json!({
            "requestId":"legacy-app",
            "execution":{"runId":run,"turnId":"turn","sessionId":"legacy"},
            "createdAt":1,
            "request":{
                "kind":"computer_app","toolUseId":"cua_repl",
                "display":{"name":"Notes","appPath":"/Notes.app"},
                "target":{"scope":{"platform":"macos","applicationId":"compat.notes"}},
                "nativeOperationId":"native"
            },
            "outcome":null
        });
        c.execute("INSERT INTO agent_interaction_requests(request,session,run,created_at,revision,record_json) VALUES('legacy-app','legacy',?,1,1,?)",params![run,record.to_string()])?;
        c.execute_batch(r#"
            INSERT INTO agent_interaction_outcomes VALUES('legacy-app','legacy',2,'{"kind":"computer_app_decision","decision":"always","committedAt":4}',1);
            INSERT INTO agent_interaction_heads VALUES('legacy',2);
            INSERT INTO agent_computer_grants SELECT request,'{}',session,run,'{}','native','{}','profile',0 FROM agent_interaction_requests;
            INSERT INTO application_operation_contracts VALUES('digest',CAST('{}' AS BLOB),0);
        "#)?;
        c.execute(r#"INSERT INTO application_operations(deployment,namespace,operation,source_revision,request_json,request_encoding,outcome_json,cleanup_json,contract_digest)
            VALUES('legacy','[]',?,1,?,0,'{"kind":"unresolved"}','{"kind":"unconfirmed"}','digest')"#,params![operation,request])?;
    }
    for _ in 0..2 {
        let root = RootStore::open(owner.clone(), &migrations).await?;
        let writer = root.data_writer()?;
        let store = Store::new(writer.clone(), DriverDomain::new(writer)?)?;
        let history = store.interactions();
        assert!(history.pending("legacy").await?.records.is_empty());
        let old = history.read("legacy", "legacy-app").await?.unwrap();
        assert!(
            matches!(old.request,InteractionRequest::Historical{summary,..} if summary.contains("compat.notes"))
        );
        assert!(
            matches!(old.outcome,Some(InteractionOutcome::HistoricalDecision{decision,committed_at:4}) if decision=="always")
        );
        let c = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let config: String = c.query_row(
            "SELECT configuration FROM session_control WHERE id='legacy'",
            [],
            |r| r.get(0),
        )?;
        let config: Value = serde_json::from_str(&config)?;
        assert_eq!(config["tools"], json!(["Desktop", "Browser"]));
        assert!(config.get("hostCapabilities").is_none());
        let eligible: i64 = c.query_row(
            "SELECT eligible FROM agent_interaction_outcomes WHERE request='legacy-app'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(eligible, 0);
        let (outcome, cleanup, original): (String, String, Vec<u8>) = c.query_row(
            "SELECT outcome_json,cleanup_json,request_json FROM application_operations
             WHERE operation=? AND outcome_content_id IS NULL",
            [&operation],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(serde_json::from_str::<Value>(&outcome)?["kind"], "unknown");
        assert_eq!(
            serde_json::from_str::<Value>(&cleanup)?["kind"],
            "confirmed"
        );
        assert_eq!(original, request);
        root.shutdown().await?;
    }
    Ok(())
}

async fn verify_capsule(bin: &Path, capsule_dir: &Path) {
    verify_legacy_computer()
        .await
        .expect("cold Computer migration");
    let manifest_raw = fs::read_to_string(capsule_dir.join("capsule-manifest.json"))
        .unwrap_or_else(|e| {
            panic!(
                "read capsule-manifest.json in {}: {e}",
                capsule_dir.display()
            )
        });
    let manifest: CapsuleManifest = serde_json::from_str(&manifest_raw).unwrap();
    assert_eq!(manifest.format_version, 1);

    // Upgrade the working capsule directory in-place (callers passing a saved
    // tarball extract a fresh copy at manifest.base_dir before calling verify,
    // matching a real user upgrading Maka at the same HOME and State Root path).
    let work_tmp = tempfile::tempdir().unwrap();
    verify_saved_host_upgrade(capsule_dir, work_tmp.path());
    let membership = work_tmp.path().join("maka-server.json");
    fs::write(
        &membership,
        json!({"serverUrl":"https://example.com/", "deviceToken":"compat-device"}).to_string(),
    )
    .unwrap();
    let load = async || {
        maka_remote_client::ServerConnection::load(&membership)
            .await
            .unwrap()
            .unwrap()
    };
    let enrollment_id = load().await.enrollment_id();
    assert!(!enrollment_id.is_nil());
    let upgraded: Value = serde_json::from_slice(&fs::read(&membership).unwrap()).unwrap();
    assert_eq!(upgraded.get("serverProfile"), Some(&Value::Null));
    assert_eq!(load().await.enrollment_id(), enrollment_id);
    verify_client_journal_upgrade(capsule_dir, work_tmp.path()).await;
    let canonical_base = fs::canonicalize(capsule_dir).unwrap();
    let dirs = EnvDirs::in_base(&canonical_base);
    dirs.prepare();

    // Snapshot the old canonical event before the Host runs migration 54.
    let queued_before = capture_queued_before_upgrade(&dirs.root, &manifest.primary_session_id);

    let post_nonce = uuid::Uuid::new_v4().simple().to_string();
    let saw_pre_context = Arc::new(AtomicBool::new(false));
    let saw_session_data = Arc::new(AtomicBool::new(false));
    let computer = manifest.migrations["runtime-rust.sqlite"].contains(&101);
    let server = start_mock_server(MockMode::Verify {
        computer,
        pre_nonce: manifest.nonce.clone(),
        post_nonce: post_nonce.clone(),
        session_data_key: manifest.session_data_key.clone(),
        tool_called: Arc::new(AtomicBool::new(false)),
        saw_pre_context: saw_pre_context.clone(),
        saw_session_data: saw_session_data.clone(),
    })
    .await;
    let new_base_url = server.base_url();

    // Record pre-upgrade contents.id high-water marks so Stage 3 proves live continuation
    // newly inserted compressed contents rows (not merely re-pinning pre-existing digests).
    let pre_upgrade_max_content_id: BTreeMap<PathBuf, i64> = {
        let mut dbs = Vec::new();
        collect_sqlite_files(&dirs.root, &mut dbs);
        let mut marks = BTreeMap::new();
        for db in dbs {
            let conn = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            let has_contents: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='contents')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            if has_contents {
                let max_id: i64 = conn
                    .query_row("SELECT COALESCE(MAX(id), 0) FROM contents", [], |r| {
                        r.get(0)
                    })
                    .unwrap();
                marks.insert(db, max_id);
            }
        }
        marks
    };

    let v78_external_before: Vec<(PathBuf, Vec<String>)> = {
        let mut dbs = Vec::new();
        collect_sqlite_files(&dirs.root, &mut dbs);
        let mut candidates = Vec::new();
        for db in dbs {
            let conn = Connection::open(&db).unwrap();
            let has_migrations: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='_sqlx_migrations'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let has_sessions: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='session_control'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            if has_migrations == 0 || has_sessions == 0 {
                continue;
            }
            let has_v78: i64 = conn
                .query_row(
                    "SELECT count(*) FROM _sqlx_migrations WHERE version = 78 AND success = 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            if has_v78 > 0 {
                continue;
            }
            let has_inbox: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='agent_cross_root_inbox'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let sql = if has_inbox > 0 {
                "SELECT id FROM session_control
                 WHERE json_extract(configuration, '$.backend.kind') = 'executor'
                   AND json_extract(configuration, '$.backend.selection.executor') = 'external'
                   AND COALESCE(json_extract(configuration, '$.backend.selection.settings.runtime'), '') != ''
                   AND json_extract(configuration, '$.parentSessionId') IS NULL
                   AND COALESCE(json_extract(configuration, '$.appliedRole.permissions'), 'inherit') = 'inherit'
                   AND json_extract(configuration, '$.permissions.access') = 'workspace_write'
                   AND id NOT IN (
                       SELECT json_extract(receipt_json, '$.session.id')
                       FROM agent_cross_root_inbox
                       WHERE json_extract(receipt_json, '$.session.id') IS NOT NULL
                   )"
            } else {
                "SELECT id FROM session_control
                 WHERE json_extract(configuration, '$.backend.kind') = 'executor'
                   AND json_extract(configuration, '$.backend.selection.executor') = 'external'
                   AND COALESCE(json_extract(configuration, '$.backend.selection.settings.runtime'), '') != ''
                   AND json_extract(configuration, '$.parentSessionId') IS NULL
                   AND COALESCE(json_extract(configuration, '$.appliedRole.permissions'), 'inherit') = 'inherit'
                   AND json_extract(configuration, '$.permissions.access') = 'workspace_write'"
            };
            let mut stmt = conn.prepare(sql).unwrap();
            let ids: Vec<String> = stmt
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            if !ids.is_empty() {
                candidates.push((db, ids));
            }
        }
        candidates
    };

    // Stage 1: Cold startup & in-place schema/data migrations.
    let maka_server = if let Some(fixture) = &manifest.maka_server {
        let (server, client, config_revision) =
            maka_server_compat::reopen(bin, capsule_dir, &dirs, fixture).await;
        Some((server, client, fixture, config_revision))
    } else {
        None
    };
    let mut host = Host::spawn_command(build_command(bin, &dirs), &dirs.root)
        .unwrap_or_else(|e| panic!("spawn Host {}: {e}", bin.display()));
    let ready = AssertUnwindSafe(async {
        let (client, address) = host.ready().await.expect("Host ready");
        if let Some(expected) = &manifest.forwarded_draft {
            verify_forwarded_draft(
                &client,
                &address,
                capsule_dir,
                manifest.side_session_id.as_deref().unwrap(),
                expected,
            )
            .await;
        }
        if let Some(previous_revision) = manifest.legacy_pairing_revision {
            assert_eq!(
                client.publication().await.unwrap().source.revision,
                previous_revision + 1,
                "cold startup did not replace the outdated bundled application"
            );
        }
        if let Some(peer) = &manifest.legacy_paired_peer_id {
            let devices = Client::list_peer_access(&address, client.epoch())
                .await
                .unwrap();
            assert_eq!(
                devices
                    .iter()
                    .map(|device| &device.peer_id)
                    .collect::<Vec<_>>(),
                vec![peer],
                "cold upgrade did not preserve exactly the valid legacy pairing"
            );
        }
        if let Some((_, directory, fixture, config_revision)) = &maka_server {
            maka_server_compat::verify_live(directory, fixture, &manifest, &dirs).await;
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    match tokio::fs::read(dirs.root.join("shared-config.json")).await {
                        Ok(data) => {
                            let adopted: Value = serde_json::from_slice(&data).unwrap();
                            if adopted["adopted"]["revision"] == *config_revision {
                                break;
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => panic!("read adopted shared configuration: {error}"),
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("reopened Host did not adopt a new configuration revision");
            let preferences = call(
                &client,
                "settings",
                "assistantPreferences",
                json!({}),
                Attachments::new(),
            )
            .await;
            assert_eq!(
                preferences["displayName"],
                maka_server_compat::CONTINUATION_NAME
            );
        }
        (client, address)
    })
    .catch_unwind()
    .await;

    let outcome = AssertUnwindSafe(Box::pin(async {
        let (mut client, mut address) = ready?;
        let notes = call(&client, "notes", "list", json!({}), Attachments::new()).await;
        assert!(
            notes["notes"].is_array(),
            "upgraded Host must publish the built-in notes endpoint: {notes}"
        );
        let notes_search = call(
            &client,
            "notes",
            "search",
            json!({ "query": "upgrade", "limit": 5 }),
            Attachments::new(),
        )
        .await;
        assert!(
            notes_search["notes"].is_array(),
            "upgraded Host must expose notes.search to UI clients: {notes_search}"
        );

        verify_queued_after_upgrade(&queued_before);
        for (db, ids) in &v78_external_before {
            let conn = Connection::open(db).unwrap();
            for id in ids {
                let raw: String = conn
                    .query_row(
                        "SELECT configuration FROM session_control WHERE id = ?1",
                        [id],
                        |r| r.get(0),
                    )
                    .unwrap();
                let cfg: Value = serde_json::from_str(&raw).unwrap();
                assert_eq!(
                    cfg["permissions"]["access"], "danger_full_access",
                    "v78 must promote pre-v78 workspace_write external session {id}"
                );
                assert_eq!(
                    cfg["nativeAccessBeforeExternal"], "workspace_write",
                    "v78 must preserve restorable native access for session {id}"
                );
            }
        }
        let found = call(
            &client, "agent", "lookupSubmission",
            json!({"sessionId":manifest.primary_session_id, "idempotencyKey":manifest.nonce}),
            Attachments::new(),
        ).await;
        assert_eq!(found, json!(manifest.keyed_message_id));
        if let Some(original) = &manifest.keyed_message_id {
            let retried = call(
                &client, "agent", "submitMessage",
                json!({"sessionId":manifest.primary_session_id, "idempotencyKey":manifest.nonce,
                    "message":"Must not be inserted after upgrade."}),
                Attachments::new(),
            ).await;
            assert_eq!(retried, json!({"kind":"duplicate","messageId":original}));
        }

        // Stage 2: Exhaustive read/deserialization sweep across every persisted domain.
        if let Some(id) = &manifest.script_task_id {
            let sealed_with_codemode = manifest
                .migrations
                .values()
                .any(|versions| versions.contains(&80));
            if sealed_with_codemode {
                let revision = wait_successful_script_check(&client, id).await;
                let paused = call(
                    &client,
                    "agent",
                    "schedule",
                    json!({"kind":"pause", "taskId":id, "revision":revision}),
                    Attachments::new(),
                )
                .await;
                assert_eq!(paused["kind"], "committed", "{paused}");

                // Pause prevents new checks but cannot join one already holding the workspace.
                host.retire(&mut client, &address).await.expect("drain script checks");
                host = Host::spawn_command(build_command(bin, &dirs), &dirs.root).unwrap();
                (client, address) = host.ready().await.expect("reopen paused capsule");
            }
            let detail = call(
                &client,
                "agent",
                "schedules",
                json!({ "kind": "get", "taskId": id }),
                Attachments::new(),
            )
            .await;
            let task = &detail["detail"]["task"];
            assert_eq!(task["status"], "paused", "{detail}");
            if sealed_with_codemode {
                assert_eq!(detail["detail"]["scriptState"], manifest.nonce, "{detail}");
                assert_eq!(task["fireCount"], 0, "{detail}");
                assert!(task["lastError"].is_null(), "{detail}");
            } else {
                assert!(
                    task["lastError"]
                        .as_str()
                        .is_some_and(|msg| msg.contains("Code Mode")),
                    "legacy Deno script task should be paused with upgrade notice: {detail}"
                );
            }
        }
        let catalog = call(
            &client,
            "settings",
            "connections",
            json!({"kind": "start"}),
            Attachments::new(),
        )
        .await;
        assert_eq!(catalog["kind"], "ready", "{catalog}");
        let detail = call(
            &client,
            "settings",
            "connection",
            json!({"connectionId": manifest.connection_id}),
            Attachments::new(),
        )
        .await;
        assert_eq!(detail["kind"], "ready", "{detail}");
        assert_eq!(detail["name"], "Compat Loopback", "{detail}");
        assert_eq!(detail["enabled"], true, "{detail}");
        assert!(
            serde_json::to_string(&catalog)
                .unwrap()
                .contains(&manifest.connection_slug),
            "connection catalog missing slug {}: {catalog}",
            manifest.connection_slug
        );

        let prefs = call(
            &client,
            "settings",
            "assistantPreferences",
            json!({}),
            Attachments::new(),
        )
        .await;
        let global_memory_policy = manifest.migrations["configuration-rust.sqlite"].contains(&12);
        assert_eq!(prefs["memory"]["enabled"], global_memory_policy, "{prefs}");
        assert_eq!(prefs["memory"]["agentReadEnabled"], global_memory_policy, "{prefs}");
        assert_eq!(
            prefs["compactionPrompt"], COMPACTION_PROMPT,
            "assistantPreferences lost across upgrade: {prefs}"
        );
        assert!(
            prefs["decisions"]["recommendTools"].is_boolean()
                && prefs["decisions"]["recommendSkills"].is_boolean()
                && prefs["decisions"]["computerRisk"] == false
                && prefs["decisions"]["dynamicEffort"] == false,
            "assistantPreferences missing decisions policy after upgrade: {prefs}"
        );
        assert!(
            prefs["promptTemplates"].is_array(),
            "assistantPreferences missing promptTemplates after upgrade: {prefs}"
        );
        assert!(
            prefs["imageGeneration"]["mode"].is_string()
                && prefs["imageGenerationChoices"].is_array(),
            "assistantPreferences missing imageGeneration policy after upgrade: {prefs}"
        );

        if let Some(id) = &manifest.room_agent_id {
            let observed = call(&client, "agent", "observe", json!({"sessionId":id}), Attachments::new()).await;
            assert_eq!(observed["session"]["homeRoom"], json!({"kind":"local","roomSessionId":manifest.room_id}));
            assert_eq!(observed["session"]["permissions"]["access"], "danger_full_access");
            let room_state = call(
                &client,
                "agent",
                "roomState",
                json!({"sessionId": manifest.room_id}),
                Attachments::new(),
            )
            .await;
            assert_eq!(
                room_state.get("defaultResponder").and_then(Value::as_str),
                manifest.room_default_responder.as_deref(),
                "roomState defaultResponder mismatch after upgrade: {room_state}"
            );
            let cleared = call(
                &client,
                "agent",
                "roomManage",
                json!({
                    "sessionId": manifest.room_id,
                    "action": {"kind": "set_default_responder", "memberSessionId": null}
                }),
                Attachments::new(),
            )
            .await;
            assert_eq!(cleared["kind"], "default_responder_updated", "{cleared}");
            assert!(cleared.get("defaultResponder").is_none(), "{cleared}");
            let restored = call(
                &client,
                "agent",
                "roomManage",
                json!({
                    "sessionId": manifest.room_id,
                    "action": {"kind": "set_default_responder", "memberSessionId": id}
                }),
                Attachments::new(),
            )
            .await;
            assert_eq!(restored["kind"], "default_responder_updated", "{restored}");
            assert_eq!(restored["defaultResponder"], *id);
            let page = call(&client, "agent", "list", json!({
                "kind":"agent","filter":"all","rootsOnly":true,"position":{"kind":"start"}
            }), Attachments::new()).await;
            let roots = page["sessions"].as_array().unwrap();
            assert!(roots.iter().any(|s| s["id"] == manifest.primary_session_id));
            assert!(!roots.iter().any(|s| s["id"] == *id));
        }

        // Sessions & full history deserialization.
        for session_id in [
            &manifest.primary_session_id,
            &manifest.forked_session_id,
            &manifest.room_id,
        ] {
            let obs = call(
                &client,
                "agent",
                "observe",
                json!({"sessionId": session_id}),
                Attachments::new(),
            )
            .await;
            assert_eq!(obs["session"]["id"], *session_id, "{obs}");
            let hist = call(
                &client,
                "agent",
                "history",
                json!({
                    "sessionId": session_id,
                    "position": {"kind": "tail"},
                    "includeThinking": true,
                    "view": "chat"
                }),
                Attachments::new(),
            )
            .await;
            let serialized = serde_json::to_string(&hist).unwrap();
            assert!(
                serialized.contains(&manifest.nonce),
                "pre-upgrade history missing nonce for {session_id}: {hist}"
            );
        }

        // Session system prompt persistence & fork inheritance across upgrade.
        for session_id in [&manifest.primary_session_id, &manifest.forked_session_id] {
            let prompt_view = call(
                &client,
                "agent",
                "systemPrompt",
                json!({"sessionId": session_id}),
                Attachments::new(),
            )
            .await;
            let obs = call(
                &client,
                "agent",
                "observe",
                json!({"sessionId": session_id}),
                Attachments::new(),
            )
            .await;
            if let Some(expected) = &manifest.session_system_prompt {
                assert_eq!(
                    prompt_view["prompt"],
                    json!(expected),
                    "StoredSessionConfiguration.systemPrompt lost across upgrade for {session_id}: {prompt_view}"
                );
                assert_eq!(obs["session"]["hasSystemPrompt"], true, "{obs}");
            } else {
                assert_eq!(prompt_view["prompt"], Value::Null, "{prompt_view}");
            }
        }

        // A side question stays one: listed under its conversation, not among the others.
        if let Some(side_session_id) = &manifest.side_session_id {
            let ids = |page: &Value| {
                page["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|session| session["id"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            };
            let beside = call(
                &client,
                "agent",
                "list",
                json!({
                    "filter": "all",
                    "position": {"kind": "start"},
                    "scope": {"kind": "side_questions", "sessionId": manifest.primary_session_id}
                }),
                Attachments::new(),
            )
            .await;
            assert_eq!(ids(&beside), std::slice::from_ref(side_session_id), "{beside}");
            let all = call(
                &client,
                "agent",
                "list",
                json!({"filter": "all", "position": {"kind": "start"}}),
                Attachments::new(),
            )
            .await;
            assert!(!ids(&all).contains(side_session_id), "{all}");
            assert!(ids(&all).contains(&manifest.forked_session_id), "{all}");
            let observed = call(
                &client,
                "agent",
                "observe",
                json!({"sessionId": side_session_id}),
                Attachments::new(),
            )
            .await;
            assert_eq!(observed["session"]["branch"]["side"], true, "{observed}");
        }

        // Persisted Goal sweep + live budget/cancel control after upgrade.
        if let Some(goal_id) = &manifest.goal_id {
            let goal_view = call(
                &client,
                "agent",
                "goal",
                json!({"sessionId": manifest.forked_session_id}),
                Attachments::new(),
            )
            .await;
            assert_eq!(goal_view["enabled"], true, "{goal_view}");
            let current = &goal_view["current"];
            assert_eq!(current["id"].as_str(), Some(goal_id.as_str()), "{goal_view}");
            assert_eq!(
                current["objective"].as_str(),
                manifest.goal_objective.as_deref(),
                "{goal_view}"
            );
            assert_eq!(current["status"], "armed", "{goal_view}");
            assert_eq!(current["tokenBudget"], 100_000, "{goal_view}");
            let rev = current["revision"].as_u64().unwrap();

            let edited = call(
                &client,
                "agent",
                "changeGoal",
                json!({
                    "kind": "edit",
                    "sessionId": manifest.forked_session_id,
                    "goalId": goal_id,
                    "revision": rev,
                    "objective": "Revised after upgrade"
                }),
                Attachments::new(),
            )
            .await;
            assert_eq!(edited["kind"], "committed", "{edited}");
            let rev = edited["revision"].as_u64().unwrap();

            let budgeted = call(
                &client,
                "agent",
                "changeGoal",
                json!({
                    "kind": "control",
                    "sessionId": manifest.forked_session_id,
                    "goalId": goal_id,
                    "revision": rev,
                    "action": "set_budget",
                    "budget": { "tokenBudget": 200_000 }
                }),
                Attachments::new(),
            )
            .await;
            assert_eq!(budgeted["kind"], "committed", "{budgeted}");
            let rev = budgeted["revision"].as_u64().unwrap();

            let cancelled = call(
                &client,
                "agent",
                "changeGoal",
                json!({
                    "kind": "control",
                    "sessionId": manifest.forked_session_id,
                    "goalId": goal_id,
                    "revision": rev,
                    "action": "cancel"
                }),
                Attachments::new(),
            )
            .await;
            assert_eq!(cancelled["kind"], "committed", "{cancelled}");

            let updated = call(
                &client,
                "agent",
                "goal",
                json!({"sessionId": manifest.forked_session_id}),
                Attachments::new(),
            )
            .await;
            assert_eq!(updated["current"]["status"], "cancelled", "{updated}");
            assert_eq!(updated["current"]["tokenBudget"], 200_000, "{updated}");
            assert_eq!(updated["current"]["objective"], "Revised after upgrade");
        }

        // Roles sweep (covers both new file-driven roles and legacy SQLite presets auto-migrated on boot).
        let roles = call(&client, "agent", "roles", json!({}), Attachments::new()).await;
        let roles_json = serde_json::to_string(&roles).unwrap();
        assert!(
            roles_json.contains(PRESET_NAME),
            "role missing after upgrade: {roles}"
        );

        // Persisted operation receipt sweep (application_operations).
        if let Some(op_ref) = &manifest.operation_ref {
            let receipt = call(
                &client,
                "receipts",
                "read",
                op_ref.clone(),
                Attachments::new(),
            )
            .await;
            let receipt_json = serde_json::to_string(&receipt).unwrap();
            assert!(
                receipt_json.contains(&manifest.primary_session_id),
                "persisted application_operations receipt lost across upgrade: {receipt}"
            );
        }

        // Baka Memory v2: pre-v114 legacy memory tables are intentionally dropped without migration;
        // v114+ capsules preserve their Baka Memory v2 record verbatim.
        let has_baka_memory_v2 = manifest.migrations["runtime-rust.sqlite"].contains(&114);
        let memory = call(
            &client,
            "agent",
            "memory",
            json!({"id": manifest.memory_id}),
            Attachments::new(),
        )
        .await;
        if has_baka_memory_v2 {
            assert_eq!(
                memory["id"].as_str(),
                Some(manifest.memory_id.as_str()),
                "persisted Baka memory id mismatch after upgrade: {memory}"
            );
            assert_eq!(
                memory["content"].as_str(),
                Some(manifest.memory_body.as_str()),
                "persisted Baka memory content mismatch after upgrade: {memory}"
            );
        } else {
            assert!(
                memory.is_null(),
                "legacy pre-v114 memory should not carry over after v114 reset: {memory}"
            );
        }

        let recall_db = dirs.root.join("runtime-rust.sqlite");
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                let path = recall_db.clone();
                let drained = tokio::task::spawn_blocking(move || {
                    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
                    c.query_row(
                        "SELECT NOT EXISTS(SELECT 1 FROM agent_recall_backfill)
                             AND NOT EXISTS(SELECT 1 FROM agent_recall_stage_backfill)
                             AND NOT EXISTS(SELECT 1 FROM agent_recall_block_repack)",
                        [],
                        |r| r.get::<_, bool>(0),
                    ).unwrap()
                }).await.unwrap();
                if drained {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }).await.expect("background Recall backfill must drain");
        // Recall sweep.
        let pre_recall = recall_search(&client, &manifest.nonce).await;
        let pre_recall_json = serde_json::to_string(&pre_recall).unwrap();
        assert!(
            pre_recall_json.contains(&manifest.nonce),
            "recall did not find pre-upgrade content: {pre_recall}"
        );

        // Portable checkpoint open sweep.
        let open_dir = work_tmp.path().join("opened-checkpoint");
        let open_out = build_command(bin, &dirs)
            .args(["checkpoint", "open"])
            .arg(capsule_dir.join(&manifest.portable_archive))
            .arg("--output")
            .arg(&open_dir)
            .output()
            .await
            .unwrap();
        assert!(
            open_out.status.success(),
            "maka checkpoint open failed on old archive: {}",
            String::from_utf8_lossy(&open_out.stderr)
        );

        // Stage 3: Live continuation on upgraded State Root.
        let lang_updated = call(
            &client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": prefs["revision"],
                "mutation": {
                    "kind": "language",
                    "preference": "zh-HK"
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(lang_updated["kind"], "committed", "{lang_updated}");
        let prefs_after = call(
            &client,
            "settings",
            "assistantPreferences",
            json!({}),
            Attachments::new(),
        )
        .await;
        assert_eq!(prefs_after["language"], "zh-HK", "{prefs_after}");
        assert_eq!(prefs_after["resolvedLanguage"], "zh-HK", "{prefs_after}");

        let decisions_updated = call(
            &client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": prefs_after["revision"],
                "mutation": {
                    "kind": "decisions",
                    "value": { "recommendTools": false, "recommendSkills": true, "computerRisk": true, "dynamicEffort": true }
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(decisions_updated["kind"], "committed", "{decisions_updated}");
        let prefs_decisions = call(
            &client,
            "settings",
            "assistantPreferences",
            json!({}),
            Attachments::new(),
        )
        .await;
        assert_eq!(
            prefs_decisions["decisions"],
            json!({ "recommendTools": false, "recommendSkills": true, "computerRisk": true, "dynamicEffort": true }),
            "{prefs_decisions}"
        );

        let prompt_templates_updated = call(
            &client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": prefs_decisions["revision"],
                "mutation": {
                    "kind": "prompt_templates",
                    "templates": [
                        {
                            "id": "compat-tpl-1",
                            "name": "/Review_PR",
                            "title": "Code review",
                            "content": "Review the diff carefully.",
                            "updatedAt": 1_700_000_000_000u64
                        },
                        {
                            "id": "compat-tpl-2",
                            "name": "daily-brief",
                            "title": "Daily brief",
                            "content": "Summarize today's progress.",
                            "updatedAt": 1_700_000_000_001u64,
                            "pinAction": "send"
                        },
                        {
                            "id": "compat-tpl-3",
                            "name": "translate_zh",
                            "title": "Translate",
                            "content": "Translate into Simplified Chinese.",
                            "updatedAt": 1_700_000_000_002u64,
                            "pinAction": "insert"
                        }
                    ]
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(
            prompt_templates_updated["kind"], "committed",
            "{prompt_templates_updated}"
        );
        let prefs_prompt_templates = call(
            &client,
            "settings",
            "assistantPreferences",
            json!({}),
            Attachments::new(),
        )
        .await;
        assert_eq!(
            prefs_prompt_templates["promptTemplates"],
            json!([
                {
                    "id": "compat-tpl-2",
                    "name": "daily-brief",
                    "title": "Daily brief",
                    "content": "Summarize today's progress.",
                    "updatedAt": 1_700_000_000_001u64,
                    "pinAction": "send"
                },
                {
                    "id": "compat-tpl-1",
                    "name": "review_pr",
                    "title": "Code review",
                    "content": "Review the diff carefully.",
                    "updatedAt": 1_700_000_000_000u64
                },
                {
                    "id": "compat-tpl-3",
                    "name": "translate_zh",
                    "title": "Translate",
                    "content": "Translate into Simplified Chinese.",
                    "updatedAt": 1_700_000_000_002u64,
                    "pinAction": "insert"
                }
            ]),
            "{prefs_prompt_templates}"
        );

        let updated_conn = call(
            &client,
            "settings",
            "update",
            json!({
                "expected": {
                    "connectionId": detail["target"]["connectionId"],
                    "revision": detail["target"]["revision"]
                },
                "changes": {
                    "configuration": { "baseUrl": new_base_url }
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(updated_conn["kind"], "committed", "{updated_conn}");

        let decisions_status = call(
            &client,
            "decisions_api",
            "status",
            json!({}),
            Attachments::new(),
        )
        .await;
        assert_eq!(decisions_status, json!({ "available": false }), "{decisions_status}");

        let channels_snapshot = call(
            &client,
            "settings",
            "channelQuery",
            json!({}),
            Attachments::new(),
        )
        .await;
        assert!(channels_snapshot["channels"].is_array(), "{channels_snapshot}");
        assert!(channels_snapshot["installations"].is_array(), "{channels_snapshot}");

        let image_gen_disabled = call(
            &client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": prefs_prompt_templates["revision"],
                "mutation": {
                    "kind": "image_generation",
                    "value": { "mode": "disabled" }
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(
            image_gen_disabled["kind"], "committed",
            "{image_gen_disabled}"
        );
        let prefs_image_gen = call(
            &client,
            "settings",
            "assistantPreferences",
            json!({}),
            Attachments::new(),
        )
        .await;
        assert_eq!(
            prefs_image_gen["imageGeneration"],
            json!({ "mode": "disabled" }),
            "{prefs_image_gen}"
        );
        assert!(
            prefs_image_gen["imageGenerationResolved"].is_null(),
            "{prefs_image_gen}"
        );

        let image_gen_target = call(
            &client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": prefs_image_gen["revision"],
                "mutation": {
                    "kind": "image_generation",
                    "value": {
                        "mode": "target",
                        "connectionId": detail["target"]["connectionId"],
                        "modelId": "gpt-image-2"
                    }
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(image_gen_target["kind"], "committed", "{image_gen_target}");
        let prefs_image_gen_target = call(
            &client,
            "settings",
            "assistantPreferences",
            json!({}),
            Attachments::new(),
        )
        .await;
        assert_eq!(
            prefs_image_gen_target["imageGeneration"],
            json!({
                "mode": "target",
                "connectionId": detail["target"]["connectionId"],
                "modelId": "gpt-image-2"
            }),
            "{prefs_image_gen_target}"
        );

        let image_gen_auto = call(
            &client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": prefs_image_gen_target["revision"],
                "mutation": {
                    "kind": "image_generation",
                    "value": { "mode": "auto" }
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(image_gen_auto["kind"], "committed", "{image_gen_auto}");
        let prefs_image_gen_auto = call(
            &client,
            "settings",
            "assistantPreferences",
            json!({}),
            Attachments::new(),
        )
        .await;
        assert_eq!(
            prefs_image_gen_auto["imageGeneration"],
            json!({ "mode": "auto" }),
            "{prefs_image_gen_auto}"
        );

        let enabled = call(
            &client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": prefs_image_gen_auto["revision"],
                "mutation": {"kind": "memory", "value": {"enabled": true, "agentReadEnabled": true}}
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(enabled["kind"], "committed", "{enabled}");
        if let Some(sources) = &manifest.import_sources {
            let restored = call(
                &client,
                "agent",
                "imports",
                json!({"kind":"sources"}),
                Attachments::new(),
            )
            .await;
            assert_eq!(&restored, sources);
        }
        if let Some(session) = &manifest.imported_tool_session {
            verify_imported_chart(&client, session, &manifest.connection_id).await;
        }
        // Verify post-upgrade Baka Memory v2 CRUD + pin works cleanly on upgraded databases.
        let target_memory_id = if has_baka_memory_v2 {
            manifest.memory_id.clone()
        } else {
            let created = call(
                &client,
                "agent",
                "changeMemory",
                json!({
                    "kind": "create",
                    "content": manifest.memory_body,
                    "pinned": false
                }),
                Attachments::new(),
            )
            .await;
            assert_eq!(created["kind"], "saved", "{created}");
            created["memory"]["id"].as_str().unwrap().to_owned()
        };
        let pin = call(
            &client,
            "agent",
            "changeMemory",
            json!({
                "kind": "update",
                "id": target_memory_id,
                "pinned": true
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(pin["kind"], "saved", "{pin}");
        let pinned = call(
            &client,
            "agent",
            "memory",
            json!({"id": target_memory_id}),
            Attachments::new(),
        )
        .await;
        assert_eq!(pinned["pinned"], true, "{pinned}");
        assert_eq!(pinned["content"], manifest.memory_body, "{pinned}");

        let observed = call(
            &client,
            "agent",
            "observe",
            json!({"sessionId": manifest.primary_session_id}),
            Attachments::new(),
        )
        .await;
        let original = call(
            &client,
            "agent",
            "loadedMemories",
            json!({"sessionId": manifest.primary_session_id, "runId": observed["latestRunId"].as_str().unwrap()}),
            Attachments::new(),
        )
        .await;
        assert_eq!(original, json!([]), "later pin changed historical Run admission");

        let session=&observed["session"];
        let expected_default = if session["permissions"]["access"] == "read_only" {
            json!({"desktop":false,"browser":false})
        } else {
            json!({"desktop":true,"browser":true})
        };
        assert_eq!(session["hostCapabilities"], expected_default);
        if computer && session["permissions"]["access"] != "read_only" {
            let disabled=call(&client,"agent","metadata",json!({
                "sessionId":manifest.primary_session_id,"expectedRevision":session["revision"],
                "title":session["title"],"labels":session["labels"],
                "hostCapabilities":{"desktop":false,"browser":true}
            }), Attachments::new()).await;
            assert_eq!(disabled["kind"],"committed","{disabled}");
            assert_eq!(disabled["session"]["hostCapabilities"],json!({"desktop":false,"browser":true}));
            assert_eq!(disabled["session"]["permissions"],session["permissions"]);
            let reenabled=call(&client,"agent","metadata",json!({
                "sessionId":manifest.primary_session_id,"expectedRevision":disabled["session"]["revision"],
                "title":session["title"],"labels":session["labels"],
                "hostCapabilities":{"desktop":true,"browser":true}
            }), Attachments::new()).await;
            assert_eq!(reenabled["kind"],"committed","{reenabled}");
            assert_eq!(reenabled["session"]["hostCapabilities"],json!({"desktop":true,"browser":true}));
            assert_eq!(reenabled["session"]["permissions"],session["permissions"]);
        }

        let followup = call(
            &client,
            "agent",
            "submitMessage",
            json!({
                "sessionId": manifest.primary_session_id,
                "message": format!("Continue upgraded session {post_nonce}."),
                "idempotencyKey": post_nonce
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(followup["kind"], "queued", "{followup}");
        let continuation_run_id = wait_run_completed(
            &client,
            &manifest.primary_session_id,
            followup["messageId"].as_str().unwrap(),
        )
        .await;
        if let Some((server, mirror, fixture, _)) = maka_server {
            maka_server_compat::verify_continuation(&mirror, fixture, &manifest, &post_nonce).await;
            server.shutdown().await.unwrap();
        }
        let loaded = call(
            &client,
            "agent",
            "loadedMemories",
            json!({"sessionId": manifest.primary_session_id, "runId": continuation_run_id}),
            Attachments::new(),
        )
        .await;
        assert_eq!(loaded, json!([]), "tool-restricted session loaded a pin");
        let continuation_run_id = continuation_run_id
            .as_str()
            .expect("wait_run_completed must return continuation runId")
            .to_owned();
        assert!(
            saw_pre_context.load(Ordering::SeqCst),
            "post-upgrade model request did not retain pre-upgrade conversation context"
        );
        assert!(
            saw_session_data.load(Ordering::SeqCst),
            "post-upgrade Code Mode cell did not observe pre-upgrade SessionData"
        );
        let pre_continuation_through = observed["through"].as_u64().unwrap();
        let stars = call(
            &client, "agent", "starredReplies",
            json!({"sessionId":manifest.primary_session_id}), Attachments::new(),
        ).await;
        let positions: Vec<_> = stars["replies"].as_array().unwrap().iter()
            .map(|reply| &reply["position"]).collect();
        assert_eq!(positions, manifest.starred_reply_position.iter().collect::<Vec<_>>());
        let continuation_history = call(
            &client,
            "agent",
            "history",
            json!({"sessionId": manifest.primary_session_id,
                "position":{"kind":"after_event","sequence":pre_continuation_through}}),
            Attachments::new(),
        )
        .await;
        let first = &continuation_history["chunks"][0];
        assert_eq!(first["runId"], continuation_run_id);
        assert_eq!(first["role"], "user");
        assert_eq!(first["offset"], 0);
        assert!(first["position"]["sequence"].as_u64().unwrap() > pre_continuation_through);

        // Verify pre-upgrade annotated quote survived cold migration on side_session_id.
        if let (Some(side_id), Some(expected_note)) = (
            manifest.side_session_id.as_deref(),
            manifest.annotated_quote_note.as_deref(),
        ) {
            let side_history = call(
                &client,
                "agent",
                "history",
                json!({"sessionId": side_id, "position": {"kind": "tail"}}),
                Attachments::new(),
            )
            .await;
            let pre_chunks = side_history["chunks"].as_array().expect("side chunks");
            let found_pre_note = pre_chunks.iter().any(|chunk| {
                chunk["role"] == "user"
                    && chunk["quotes"]
                        .as_array()
                        .is_some_and(|qs| qs.iter().any(|q| q["note"]["text"] == expected_note))
            });
            assert!(
                found_pre_note,
                "pre-upgrade annotated quote note missing after upgrade: {side_history}"
            );
            if let Some(id) = &manifest.forwarded_imported_image {
                let image = call(&client,"agent","readFileRange",json!({
                    "sessionId":side_id,"path":{"attachment":{"kind":"uploaded","id":id}},
                    "offset":0,"limit":1024
                }),Attachments::new()).await;
                assert_eq!(image["kind"],"ready","{image}");
                assert_eq!(image["eof"],true);
                assert_eq!(image["dataBase64"],IMPORTED_PNG);
            }
        }

        // Verify post-upgrade annotated quote send & history projection on forked_session_id.
        let post_note = format!("post-upgrade annotation note {post_nonce}");
        let post_excerpt = format!("post-upgrade quoted excerpt {post_nonce}");
        let post_annotated = call(
            &client,
            "agent",
            "send",
            json!({
                "sessionId": manifest.forked_session_id,
                "message": "",
                "quotes": [{
                    "text": post_excerpt,
                    "note": post_note
                }]
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(post_annotated["kind"], "queued", "{post_annotated}");
        wait_run_completed(
            &client,
            &manifest.forked_session_id,
            post_annotated["messageId"].as_str().unwrap(),
        )
        .await;
        let forked_history = call(
            &client,
            "agent",
            "history",
            json!({"sessionId": manifest.forked_session_id, "position": {"kind": "tail"}}),
            Attachments::new(),
        )
        .await;
        let forked_chunks = forked_history["chunks"].as_array().expect("forked chunks");
        let found_post_note = forked_chunks.iter().any(|chunk| {
            chunk["role"] == "user"
                && chunk["quotes"].as_array().is_some_and(|qs| {
                    qs.iter().any(|q| {
                        q["text"] == post_excerpt && q["note"]["text"] == post_note
                    })
                })
        });
        assert!(
            found_post_note,
            "post-upgrade annotated quote missing from history projection: {forked_history}"
        );

        // Exercise maka-app-client setSystemPrompt control journal persistence and CONTROLS recovery.
        {
            let obs_before = call(
                &client,
                "agent",
                "observe",
                json!({"sessionId": manifest.primary_session_id}),
                Attachments::new(),
            )
            .await;
            let rev_before = obs_before["session"]["revision"].as_u64().unwrap();
            let app_journal_path = work_tmp.path().join("app-controls-compat.sqlite");
            let post_system_prompt = format!("Post-upgrade session instructions {post_nonce}.");
            let pending_op_id = Uuid::new_v4();
            {
                let app_client = maka_app_client::Client::new(
                    Client::connect(&address, Some(client.epoch())).await.unwrap(),
                    maka_app_client::Journal::open(&app_journal_path).await.unwrap(),
                    "receipts".into(),
                )
                .unwrap();
                let mutation = app_client
                    .control(
                        pending_op_id,
                        "setSystemPrompt",
                        json!({
                            "sessionId": manifest.primary_session_id,
                            "expectedRevision": rev_before,
                            "prompt": post_system_prompt,
                        }),
                    )
                    .await
                    .unwrap();
                mutation.prepare().await.unwrap();
            }

            let reopened_client = maka_app_client::Client::new(
                Client::connect(&address, Some(client.epoch())).await.unwrap(),
                maka_app_client::Journal::open(&app_journal_path).await.unwrap(),
                "receipts".into(),
            )
            .unwrap();
            let recovered = reopened_client.pending_controls().await.unwrap();
            assert_eq!(recovered.len(), 1, "expected one recovered setSystemPrompt control: {recovered:?}");
            assert_eq!(recovered[0].id, pending_op_id);
            assert_eq!(recovered[0].endpoint, "agent");
            assert_eq!(recovered[0].method, "setSystemPrompt");
            assert_eq!(
                recovered[0].session_id.as_deref(),
                Some(manifest.primary_session_id.as_str())
            );
            assert_eq!(recovered[0].correlation["expectedRevision"], json!(rev_before));
            reopened_client.dismiss_control(pending_op_id).await.unwrap();
            assert!(
                reopened_client.pending_controls().await.unwrap().is_empty(),
                "dismissed setSystemPrompt control must leave pending_controls empty"
            );

            let commit_op_id = Uuid::new_v4();
            let mutation = reopened_client
                .control(
                    commit_op_id,
                    "setSystemPrompt",
                    json!({
                        "sessionId": manifest.primary_session_id,
                        "expectedRevision": rev_before,
                        "prompt": post_system_prompt,
                    }),
                )
                .await
                .unwrap();
            mutation.prepare().await.unwrap();
            let reply = mutation.confirm().await.unwrap();
            let committed = match reply.receipt {
                Receipt::Recorded {
                    outcome:
                        OperationOutcome::Returned {
                            result: OperationResult::Success { value },
                        },
                    ..
                } => value,
                other => panic!("unexpected setSystemPrompt client receipt: {other:?}"),
            };
            assert_eq!(committed["kind"], "committed", "{committed}");
            assert_eq!(committed["session"]["hasSystemPrompt"], true, "{committed}");
            assert!(
                reopened_client.pending_controls().await.unwrap().is_empty(),
                "settled setSystemPrompt control must leave pending_controls empty"
            );
            let prompt_after = call(
                &client,
                "agent",
                "systemPrompt",
                json!({"sessionId": manifest.primary_session_id}),
                Attachments::new(),
            )
            .await;
            assert_eq!(prompt_after["prompt"], json!(post_system_prompt), "{prompt_after}");
        }

        let destination = dirs.workspace.join("post-upgrade-workspace");
        fs::create_dir_all(&destination).unwrap();
        let observed = call(
            &client,
            "agent",
            "observe",
            json!({"sessionId": manifest.primary_session_id}),
            Attachments::new(),
        )
        .await;
        let rebound = call(
            &client,
            "agent",
            "changeSessionWorkspace",
            json!({
                "sessionId": manifest.primary_session_id,
                "expectedRevision": observed["session"]["revision"],
                "path": destination,
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(rebound["kind"], "changed", "{rebound}");

        // Exercise real project MCP consent proposal + Settings decision on the upgraded Host.
        let mcp_dir = destination.join(".maka");
        fs::create_dir_all(&mcp_dir).unwrap();
        fs::write(
            mcp_dir.join("mcp.json"),
            r#"{"mcpServers":{"compat-demo":{"command":"echo","args":["ok"],"disabled":true}}}"#,
        )
        .unwrap();
        let rebound_observed = call(
            &client,
            "agent",
            "observe",
            json!({"sessionId": manifest.primary_session_id}),
            Attachments::new(),
        )
        .await;
        let project_view = call(
            &client,
            "agent",
            "projectMcp",
            json!({"sessionId": manifest.primary_session_id}),
            Attachments::new(),
        )
        .await;
        assert_eq!(project_view["kind"], "configuration", "{project_view}");
        assert_eq!(project_view["trusted"], false, "{project_view}");
        assert_eq!(project_view["declined"], false, "{project_view}");
        let project_revision = project_view["revision"].as_str().unwrap().to_owned();
        let saved_trust = call(
            &client,
            "agent",
            "setProjectMcpDecision",
            json!({
                "workspace": rebound_observed["session"]["workspace"],
                "revision": project_revision,
                "decision": "trusted",
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(saved_trust["kind"], "saved", "{saved_trust}");
        let trusted_view = call(
            &client,
            "agent",
            "projectMcp",
            json!({"sessionId": manifest.primary_session_id}),
            Attachments::new(),
        )
        .await;
        assert_eq!(trusted_view["trusted"], true, "{trusted_view}");
        assert_eq!(trusted_view["declined"], false, "{trusted_view}");
        let saved_decline = call(
            &client,
            "agent",
            "setProjectMcpDecision",
            json!({
                "workspace": rebound_observed["session"]["workspace"],
                "revision": project_revision,
                "decision": "declined",
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(saved_decline["kind"], "saved", "{saved_decline}");
        let declined_view = call(
            &client,
            "agent",
            "projectMcp",
            json!({"sessionId": manifest.primary_session_id}),
            Attachments::new(),
        )
        .await;
        assert_eq!(declined_view["trusted"], false, "{declined_view}");
        assert_eq!(declined_view["declined"], true, "{declined_view}");

        let evidence_digest = maka_agent_facts::artifact::content_digest(ATTACHMENT_BYTES);
        let payload: Arc<dyn ReadResource> = Arc::new(FixtureAttachment);
        let evidence = call(
            &client,
            "agent",
            "uploadAttachment",
            json!({
                "sessionId":manifest.room_id,"name":"upgraded-room.txt",
                "bytes":ATTACHMENT_BYTES.len(),"digest":evidence_digest,
            }),
            Attachments::from([("file".into(), payload)]),
        )
        .await;
        assert_eq!(evidence["kind"], "uploaded", "{evidence}");
        let room_post = call(
            &client,
            "agent",
            "send",
            json!({
                "sessionId": manifest.room_id,
                "message": format!("compat-room-post-{post_nonce}"),
                "attachments": [evidence["attachment"]["id"]]
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(room_post["kind"], "posted", "{room_post}");

        let room_hist = call(
            &client,
            "agent",
            "history",
            json!({
                "sessionId": manifest.room_id,
                "position": {"kind": "tail"}
            }),
            Attachments::new(),
        )
        .await;
        let room_hist_str = serde_json::to_string(&room_hist).unwrap();
        assert!(
            room_hist_str.contains(&manifest.room_pre_message)
                && room_hist_str.contains(&format!("compat-room-post-{post_nonce}")),
            "upgraded Room history missing pre or post message: {room_hist}"
        );
        let room_items = room_hist["page"]["items"].as_array().unwrap();
        if let Some(op_id) = &manifest.room_pre_remote_op {
            let pre = room_items.iter()
                .find(|post| post["content"]["text"] == manifest.room_pre_message).unwrap();
            assert_eq!(pre["deliveries"][0], json!({
                "kind": "remote_pending",
                "rootId": "compat-offline-root",
                "sessionId": "compat-worker",
                "opId": op_id,
            }));
            assert_eq!(
                pre["deliveryStates"][0]["kind"],
                "queued",
                "RemotePending outbox item must project into deliveryStates after migration 0074: {pre}"
            );
            assert_eq!(
                pre["deliveryStates"][0]["sessionId"],
                "maka://root/compat-offline-root/session/compat-worker",
                "{pre}"
            );
        }
        let remote_meta_update = call(
            &client,
            "agent",
            "roomManage",
            json!({
                "sessionId": manifest.room_id,
                "action": {
                    "kind": "add_remote_member",
                    "rootId": "compat-offline-root",
                    "sessionId": "compat-worker",
                    "memberTitle": "Compat Worker Upgraded",
                    "rootName": "Compat Offline Host"
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(
            remote_meta_update["kind"], "members_added",
            "{remote_meta_update}"
        );
        let upgraded_room_state = call(
            &client,
            "agent",
            "roomState",
            json!({ "sessionId": manifest.room_id }),
            Attachments::new(),
        )
        .await;
        assert!(
            upgraded_room_state["members"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| {
                    m["rootId"] == "compat-offline-root"
                        && m["sessionId"] == "compat-worker"
                        && m["title"] == "Compat Worker Upgraded"
                        && m["rootName"] == "Compat Offline Host"
                }),
            "migration 0074 remote member metadata missing from roomState: {upgraded_room_state}"
        );
        let publication = room_items.iter()
            .find(|post| post["id"] == room_post["messageId"]).unwrap();
        assert_eq!(publication["publishedEvidence"][0]["digest"], evidence_digest);
        assert_eq!(publication["publishedEvidence"][0]["bytes"], ATTACHMENT_BYTES.len());

        let post_recall = recall_search(&client, &post_nonce).await;
        let empty_recall = Box::pin(recall_search_once(&client, "stateDomain")).await;
        assert_eq!(empty_recall["complete"], true, "{empty_recall}");
        assert!(empty_recall["gaps"].as_array().is_some_and(Vec::is_empty), "{empty_recall}");
        assert!(empty_recall["passages"].as_array().is_some_and(Vec::is_empty), "{empty_recall}");
        for page in [&pre_recall, &post_recall] {
            for passage in page["passages"].as_array().unwrap() {
                assert!(!passage["excerpt"].as_str().unwrap().contains("stateDomain"));
            }
        }
        assert!(
            post_recall["passages"].as_array().unwrap().iter().any(|passage| {
                passage["session"]["id"] == manifest.primary_session_id
                    && passage["through"].as_u64().is_some_and(|cut| cut > pre_continuation_through)
                    && passage["excerpt"].as_str().is_some_and(|excerpt| excerpt.contains(&post_nonce))
            }),
            "recall did not index post-upgrade continuation: {post_recall}"
        );



        let groups_view = call(
            &client,
            "agent",
            "sessionGroups",
            json!({}),
            Attachments::new(),
        )
        .await;
        let groups_list = groups_view["groups"].as_array().expect("groups array");
        if let Some(expected_group_id) = &manifest.session_group_id {
            let found = groups_list
                .iter()
                .find(|g| g["id"].as_str() == Some(expected_group_id.as_str()))
                .expect("persisted session group survives upgrade");
            if let Some(expected_name) = &manifest.session_group_name {
                assert_eq!(found["name"].as_str(), Some(expected_name.as_str()));
            }
            let grouped_page = call(
                &client,
                "agent",
                "list",
                json!({
                    "kind": "agent",
                    "filter": "all",
                    "rootsOnly": true,
                    "scope": { "kind": "grouped" },
                    "position": { "kind": "start" },
                }),
                Attachments::new(),
            )
            .await;
            let grouped_rows = grouped_page["sessions"].as_array().expect("grouped sessions");
            let primary_row = grouped_rows
                .iter()
                .find(|s| s["id"].as_str() == Some(manifest.primary_session_id.as_str()))
                .expect("primary session preserved in grouped scope after upgrade");
            assert_eq!(
                primary_row["groupId"].as_str(),
                Some(expected_group_id.as_str())
            );
        }
        let post_group_name = format!("Post Upgrade Group {post_nonce}");
        let post_group = call(
            &client,
            "agent",
            "changeSessionGroup",
            json!({ "kind": "create", "name": &post_group_name }),
            Attachments::new(),
        )
        .await;
        assert_eq!(post_group["kind"], "group", "{post_group}");
        let post_group_id = post_group["group"]["id"].as_str().unwrap().to_owned();
        let moved = call(
            &client,
            "agent",
            "changeSessionGroup",
            json!({
                "kind": "assign_session",
                "sessionId": &manifest.primary_session_id,
                "groupId": &post_group_id,
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(moved["kind"], "session_updated", "{moved}");
        let renamed_group = call(
            &client,
            "agent",
            "changeSessionGroup",
            json!({
                "kind": "rename",
                "groupId": &post_group_id,
                "name": format!("{post_group_name} Renamed"),
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(renamed_group["kind"], "group", "{renamed_group}");
        let deleted_group = call(
            &client,
            "agent",
            "changeSessionGroup",
            json!({ "kind": "delete", "groupId": &post_group_id }),
            Attachments::new(),
        )
        .await;
        assert_eq!(deleted_group["kind"], "deleted", "{deleted_group}");

        // The mirror can briefly hold its own local session during replay.
        host.retire(&mut client, &address).await.expect("Host retire");

        // Verify the exact post-upgrade continuation run newly inserted PR 5 zstd-compressed
        // contents rows (id > pre_upgrade_max_content_id), wrote PR 6 out-of-line toolContracts,
        // and emitted PR 8 Layout v3 FrozenInput payloads after upgrading legacy v2 capsules.
        {
            let mut dbs = Vec::new();
            collect_sqlite_files(&dirs.root, &mut dbs);
            let mut matched_continuation_run = false;
            let mut saw_newly_inserted_compressed = false;
            let mut saw_compact_request_spec = false;
            let mut saw_layout_v3_request = false;
            let mut saw_historical_provenance = false;
            let mut saw_continuation_provenance = false;
            let mut saw_continuation_source = false;
            let mut saw_forwarded_transcript = false;
            for db in dbs {
                let conn =
                    Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
                maka_event_log::content::register_sql_functions(&conn).unwrap();
                let has_req: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='agent_request_specs')",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                if !has_req {
                    continue;
                }
                let has_run: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM agent_run_specs WHERE run = ?1)",
                        [&continuation_run_id],
                        |r| r.get(0),
                    )
                    .unwrap();
                if !has_run {
                    continue;
                }
                matched_continuation_run = true;
                if let Some(op_id) = &manifest.room_pre_remote_op {
                    let (target_root, attempts, remote_status): (Option<String>, i64, Option<String>) = conn
                        .query_row(
                            "SELECT target_root, attempts, remote_status FROM agent_cross_root_outbox WHERE op_id = ?1",
                            [op_id],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                        )
                        .expect("migration 0074 outbox columns must exist and backfill target_root");
                    assert_eq!(target_root.as_deref(), Some("compat-offline-root"));
                    assert!(attempts >= 0);
                    assert_eq!(remote_status, None);
                }
                let max_id_before = pre_upgrade_max_content_id.get(&db).copied().unwrap_or(0);
                let newly_compressed: i64 = conn
                    .query_row(
                        "SELECT COUNT(*)
                         FROM agent_content_pins p
                         JOIN contents c ON c.id = p.content_id
                         LEFT JOIN loose_contents l ON l.id = c.loose_id
                         WHERE p.run = ?1
                           AND c.id > ?2
                           AND (
                               c.encoding IN (1, 2, 3, 4)
                               OR (c.encoding = 5 AND l.inner_encoding IN (1, 2, 3))
                           )
                           AND c.logical_bytes IS NOT NULL",
                        rusqlite::params![&continuation_run_id, max_id_before],
                        |r| r.get(0),
                    )
                    .unwrap();
                if newly_compressed > 0 {
                    saw_newly_inserted_compressed = true;
                }
                let mut hist_stmt = conn
                    .prepare(
                        "SELECT maka_content_text(c.payload, c.encoding)
                         FROM agent_request_specs r
                         JOIN contents c ON c.id = r.content_id
                         WHERE r.run != ?1",
                    )
                    .unwrap();
                let historical_specs: Vec<String> = hist_stmt
                    .query_map([&continuation_run_id], |r| r.get::<_, String>(0))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                for raw in historical_specs {
                    let parsed: Value = serde_json::from_str(&raw).unwrap();
                    let provenance_digest = parsed
                        .get("provenance")
                        .and_then(|v| v.get("digest"))
                        .and_then(Value::as_str)
                        .expect("historical RequestSpec.provenance.digest must be present");
                    let provenance_raw: String = conn
                        .query_row(
                            "SELECT maka_content_text(payload, encoding)
                             FROM contents
                             WHERE content_sha256 = ?1",
                            [provenance_digest],
                            |r| r.get(0),
                        )
                        .unwrap();
                    let _provenance: maka_agent_facts::context::RequestContextEvidence =
                        serde_json::from_str(&provenance_raw).unwrap_or_else(|e| {
                            panic!(
                                "historical RequestContextEvidence provenance must remain readable after upgrade: {e}: {provenance_raw}"
                            )
                        });
                    saw_historical_provenance = true;
                }
                let mut input_stmt = conn
                    .prepare(
                        "SELECT r.run, maka_content_text(i.payload, i.encoding)
                         FROM agent_run_specs r
                         JOIN contents s ON s.id = r.spec_content_id
                         JOIN contents i ON i.content_sha256 =
                           json_extract(maka_content_text(s.payload, s.encoding), '$.input.digest')",
                    )
                    .unwrap();
                let run_inputs: Vec<(String, String)> = input_stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                for (run, raw) in run_inputs {
                    let input: Value = serde_json::from_str(&raw).unwrap();
                    if let Some(expected) = &manifest.forwarded_transcript {
                        saw_forwarded_transcript |= input["content"]["quotes"].as_array()
                            .is_some_and(|qs| qs.iter().any(|q| &q["transcript"] == expected));
                    }
                    for source in input
                        .get("source_messages")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        let decoded: maka_agent_facts::message::RootSourceMessage =
                            serde_json::from_value(source.clone()).unwrap_or_else(|e| {
                                panic!("run {run} RootSourceMessage must decode after upgrade: {e}: {source}")
                            });
                        assert!(
                            !decoded.from_channel
                                && serde_json::to_value(&decoded).unwrap().get("from_channel").is_none(),
                            "run {run} non-channel RootSourceMessage must keep its persisted shape: {source}"
                        );
                        saw_continuation_source |= run == continuation_run_id;
                    }
                }
                let mut stmt = conn
                    .prepare(
                        "SELECT maka_content_text(c.payload, c.encoding)
                         FROM agent_request_specs r
                         JOIN contents c ON c.id = r.content_id
                         WHERE r.run = ?1",
                    )
                    .unwrap();
                let specs: Vec<String> = stmt
                    .query_map([&continuation_run_id], |r| r.get::<_, String>(0))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                assert!(
                    !specs.is_empty(),
                    "continuation run {continuation_run_id} must record at least one RequestSpec"
                );
                for raw in specs {
                    let parsed: Value = serde_json::from_str(&raw).unwrap();
                    if parsed
                        .get("toolContracts")
                        .and_then(|v| v.get("digest"))
                        .is_some()
                    {
                        saw_compact_request_spec = true;
                    }
                    let provenance_digest = parsed
                        .get("provenance")
                        .and_then(|v| v.get("digest"))
                        .and_then(Value::as_str)
                        .expect("RequestSpec.provenance.digest must be present");
                    let provenance_raw: String = conn
                        .query_row(
                            "SELECT maka_content_text(payload, encoding)
                             FROM contents
                             WHERE content_sha256 = ?1",
                            [provenance_digest],
                            |r| r.get(0),
                        )
                        .unwrap();
                    let provenance: maka_agent_facts::context::RequestContextEvidence =
                        serde_json::from_str(&provenance_raw).unwrap_or_else(|e| {
                            panic!(
                                "continuation RequestContextEvidence provenance must decode cleanly: {e}: {provenance_raw}"
                            )
                        });
                    assert!(
                        provenance.route_identity.is_some(),
                        "post-upgrade continuation run {continuation_run_id} must record RequestContextEvidence.routeIdentity"
                    );
                    assert!(
                        provenance.request_compression.is_some(),
                        "post-upgrade continuation run {continuation_run_id} must record RequestContextEvidence.requestCompression"
                    );
                    saw_continuation_provenance = true;
                    let req_digest = parsed
                        .get("request")
                        .and_then(|v| v.get("digest"))
                        .and_then(Value::as_str)
                        .expect("RequestSpec.request.digest must be present");
                    let frozen_raw: String = conn
                        .query_row(
                            "SELECT maka_content_text(payload, encoding)
                             FROM contents
                             WHERE content_sha256 = ?1",
                            [req_digest],
                            |r| r.get(0),
                        )
                        .unwrap();
                    let frozen: Value = serde_json::from_str(&frozen_raw).unwrap();
                    let layout_version = frozen
                        .get("layout")
                        .and_then(|v| v.get("version"))
                        .and_then(Value::as_u64);
                    assert_eq!(
                        layout_version,
                        Some(3),
                        "post-upgrade continuation run {continuation_run_id} must emit Layout v3 FrozenInput"
                    );
                    saw_layout_v3_request = true;
                }
            }
            assert!(
                matched_continuation_run,
                "could not locate post-upgrade continuation run {continuation_run_id}"
            );
            assert!(
                saw_newly_inserted_compressed,
                "post-upgrade continuation run {continuation_run_id} must newly insert zstd-compressed contents blobs"
            );
            assert!(
                saw_compact_request_spec,
                "post-upgrade continuation run {continuation_run_id} must write out-of-line RequestSpec.toolContracts"
            );
            assert!(
                saw_layout_v3_request,
                "post-upgrade continuation run {continuation_run_id} must record at least one Layout v3 FrozenInput"
            );
            assert!(
                saw_historical_provenance,
                "historical capsule must retain readable RequestContextEvidence provenance across upgrade"
            );
            assert!(
                manifest.forwarded_transcript.is_none() || saw_forwarded_transcript,
                "pre-upgrade transcript or source coordinates changed"
            );
            assert!(
                saw_continuation_source,
                "post-upgrade continuation run {continuation_run_id} must record and decode its RootSourceMessage"
            );
            assert!(
                saw_continuation_provenance,
                "post-upgrade continuation run {continuation_run_id} must emit and read back RequestContextEvidence provenance"
            );
        }

        // Cold startup preserves historical device rows but must prune
        // invitations for a publication this Host is not serving.
        let settings = open_compat_settings(&dirs.root).await;
        use maka_config::remote_access::RelayAuthUpdate;
        let config = settings.remote_access_config().await.unwrap();
        assert!(!config.enabled);
        if manifest.remote_relay_configured {
            assert!(config.relays[0].has_auth_token);
            assert_eq!(config.relays[0].endpoint.quic_port, Some(8443));
            let transport = settings.remote_transport().await.unwrap();
            assert!(transport.relays[0].auth_token.as_deref() == Some(COMPAT_RELAY_TOKEN));
        } else {
            assert!(config.relays.is_empty());
        }
        save_compat_relay(&settings, RelayAuthUpdate::Clear).await;
        assert!(!settings.remote_access_config().await.unwrap().relays[0].has_auth_token);

        if let Some(peer_id) = &manifest.directory_peer_id {
            // The first heartbeat from the reopened Host applied an empty peer snapshot.
            assert!(settings.host_peer_grant(PeerId::new(peer_id.clone()).unwrap(), COMPAT_PEER_GRANT.into()).await.unwrap().is_none());
        }
        if let Some(peer_id) = &manifest.locally_revoked_peer_id {
            let peer = PeerId::new(peer_id.clone()).unwrap();
            settings
                .sync_host_peer_access(COMPAT_PEER_GRANT.into(), PeerAccessSync::Snapshot, vec![peer.clone()], Default::default(), Vec::new())
                .await
                .unwrap();
            assert!(!settings.has_host_peer_access(peer, COMPAT_PEER_GRANT.into()).await.unwrap());
        }

        let peer = PeerId::new(
            manifest
                .host_peer_id
                .clone()
                .unwrap_or_else(|| format!("compat-peer-{post_nonce}")),
        )
        .unwrap();
        let granted = settings
            .has_host_peer_access(peer.clone(), COMPAT_PEER_GRANT.into())
            .await
            .unwrap();
        assert_eq!(granted, manifest.host_peer_id.is_some());
        assert!(!settings.is_host_admin(peer.clone(), COMPAT_PEER_GRANT.into()).await.unwrap());
        if granted {
            let devices = settings.list_host_peer_access().await.unwrap();
            let device = devices.iter().find(|device| device.peer_id == peer.as_str()).unwrap();
            assert!(device.label.is_empty() && device.created_at.is_empty());
            settings.set_host_admin(peer.clone(), COMPAT_PEER_GRANT.into(), true).await.unwrap();
            assert!(settings.is_host_admin(peer.clone(), COMPAT_PEER_GRANT.into()).await.unwrap());
            assert!(settings.revoke_host_peer_access(peer.clone()).await.unwrap());
            assert!(!settings.is_host_admin(peer.clone(), COMPAT_PEER_GRANT.into()).await.unwrap());
        }
        let redeem = async |settings: &ConfigurationStore| {
                settings
                    .redeem_host_peer_pairing_invite(
                        COMPAT_PAIRING_HASH,
                        peer.clone(),
                        COMPAT_PEER_GRANT.into(),
                        COMPAT_PEER_GRANT.into(),
                        None,
                    )
                    .await
                    .unwrap()
        };
        if manifest.host_pairing_invite {
            assert!(!redeem(&settings).await, "cold startup kept a foreign-grant invitation");
        }
        seed_pairing_invite(&settings).await;
        assert!(redeem(&settings).await);
        settings.close().await.unwrap();
        let settings = open_compat_settings(&dirs.root).await;
        assert!(!redeem(&settings).await, "reopen revived a consumed invitation");
        let devices = settings.list_host_peer_access().await.unwrap();
        let device = devices.iter().find(|device| device.peer_id == peer.as_str()).unwrap();
        assert_eq!(device.grant, COMPAT_PEER_GRANT);
        assert_eq!(device.label, "Compat device");
        assert!(!device.created_at.is_empty());
        assert_eq!(device.last_active_at.as_deref(), Some(device.created_at.as_str()));
        assert!(settings.revoke_host_peer_access(peer).await.unwrap());
        let has_v16_migration = manifest
            .migrations
            .get("configuration-rust.sqlite")
            .is_some_and(|versions| versions.contains(&16));
        Box::pin(verify_model_shares_compat(
            &settings,
            manifest.model_share.as_deref(),
            has_v16_migration,
        ))
        .await;
        if manifest.project_mcp_trusted {
            assert_eq!(
                settings
                    .project_mcp_decision(
                        COMPAT_MCP_OWNER.into(),
                        COMPAT_MCP_WORKSPACE.into(),
                        COMPAT_MCP_REVISION.into(),
                    )
                    .await
                    .unwrap(),
                Some(maka_config::ProjectMcpDecision::Trusted)
            );
            assert!(
                settings
                    .advance_project_mcp_trust(
                        COMPAT_MCP_OWNER.into(),
                        COMPAT_MCP_WORKSPACE.into(),
                        COMPAT_MCP_REVISION.into(),
                        COMPAT_MCP_NEXT_REVISION.into(),
                    )
                    .await
                    .unwrap()
            );
            assert_eq!(
                settings
                    .project_mcp_decision(
                        COMPAT_MCP_OWNER.into(),
                        COMPAT_MCP_WORKSPACE.into(),
                        COMPAT_MCP_NEXT_REVISION.into(),
                    )
                    .await
                    .unwrap(),
                Some(maka_config::ProjectMcpDecision::Trusted)
            );
        }
        settings
            .decline_project_mcp(
                COMPAT_MCP_OWNER.into(),
                COMPAT_MCP_WORKSPACE.into(),
                COMPAT_MCP_REVISION.into(),
            )
            .await
            .unwrap();
        settings.close().await.unwrap();
        let settings = open_compat_settings(&dirs.root).await;
        assert_eq!(
            settings
                .project_mcp_decision(
                    COMPAT_MCP_OWNER.into(),
                    COMPAT_MCP_WORKSPACE.into(),
                    COMPAT_MCP_REVISION.into(),
                )
                .await
                .unwrap(),
            Some(maka_config::ProjectMcpDecision::Declined)
        );
        assert_eq!(
            settings
                .project_mcp_decision(
                    COMPAT_MCP_OWNER.into(),
                    COMPAT_MCP_WORKSPACE.into(),
                    COMPAT_MCP_NEXT_REVISION.into(),
                )
                .await
                .unwrap(),
            None
        );
        settings.close().await.unwrap();

        // Online checkpoint re-export & open sweep on the upgraded live Root
        // (proves checkpoint heads and objects survived upgrade, not only the pre-upgrade tarball).
        let live_export = work_tmp.path().join("upgraded-checkpoint.tar.gz");
        let live_export_out = build_command(bin, &dirs)
            .args(["checkpoint", "export", "--root"])
            .arg(&dirs.root)
            .args([
                "--session",
                &manifest.primary_session_id,
                "--revision",
                manifest.checkpoint_revision.as_str().unwrap(),
                "--output",
            ])
            .arg(&live_export)
            .output()
            .await
            .unwrap();
        assert!(
            live_export_out.status.success(),
            "maka checkpoint export failed on upgraded Root: {}",
            String::from_utf8_lossy(&live_export_out.stderr)
        );
        let live_open_dir = work_tmp.path().join("opened-upgraded-checkpoint");
        let live_open_out = build_command(bin, &dirs)
            .args(["checkpoint", "open"])
            .arg(&live_export)
            .arg("--output")
            .arg(&live_open_dir)
            .output()
            .await
            .unwrap();
        assert!(
            live_open_out.status.success(),
            "maka checkpoint open failed on post-upgrade export: {}",
            String::from_utf8_lossy(&live_open_out.stderr)
        );

        // Canonical event log CLI inspect sweep.
        let inspect_out = build_command(bin, &dirs)
            .args(["inspect", "--root"])
            .arg(&dirs.root)
            .args(["--session", &manifest.primary_session_id])
            .output()
            .await
            .unwrap();
        assert!(
            inspect_out.status.success(),
            "maka inspect failed on upgraded Root: {}",
            String::from_utf8_lossy(&inspect_out.stderr)
        );
        let inspected: Value = serde_json::from_slice(&inspect_out.stdout).unwrap();
        assert!(!inspected["facts"].as_array().unwrap().is_empty());

        if let Some(execution) = &manifest.execution_authority {
            execution_compat::verify(capsule_dir, execution).await;
        }

        if let Some(activation) = &manifest.activation {
            activation_compat::verify(bin, capsule_dir, &dirs, activation).await;
        }

        // Post-upgrade SQLite integrity and monotonic migration check.
        let upgraded_migrations = verify_sqlite_integrity_and_migrations(&dirs.root);
        assert!(upgraded_migrations["runtime-rust.sqlite"].contains(&102));
        assert!(upgraded_migrations["runtime-rust.sqlite"].contains(&103));
        assert!(upgraded_migrations["runtime-rust.sqlite"].contains(&112));
        assert!(upgraded_migrations["runtime-rust.sqlite"].contains(&113));
        assert!(upgraded_migrations["runtime-rust.sqlite"].contains(&125));
        assert!(upgraded_migrations["runtime-rust.sqlite"].contains(&126));
        assert!(upgraded_migrations["runtime-rust.sqlite"].contains(&129));
        let versions = &manifest.migrations["runtime-rust.sqlite"];
        continue_room_invite(
            &dirs.root,
            &manifest.room_id,
            !versions.contains(&102),
            true,
            !versions.contains(&103),
            manifest.room_guest_wake_run_id.as_deref(),
            manifest.room_space_wake,
        )
        .await;
        assert!(
            upgraded_migrations["runtime-rust.sqlite"].contains(&107),
            "cold startup must install Recall tool stage intervals",
        );
        assert!(
            upgraded_migrations["runtime-rust.sqlite"].contains(&108),
            "cold startup must schedule Recall sparse block repack",
        );
        assert!(
            upgraded_migrations["runtime-rust.sqlite"].contains(&114),
            "cold startup must install Baka Memory v2 schema (0114)",
        );
        assert!(
            upgraded_migrations["configuration-rust.sqlite"].contains(&7),
            "cold startup must apply the unified Settings migration",
        );
        assert!(
            upgraded_migrations["configuration-rust.sqlite"].contains(&12),
            "cold startup must migrate global memory consent",
        );
        assert!(
            upgraded_migrations["configuration-rust.sqlite"].contains(&10),
            "cold startup must apply the channels migration (0010)",
        );
        assert!(
            upgraded_migrations["runtime-rust.sqlite"].contains(&97),
            "cold startup must converge legacy archive retirements (0097)",
        );
        assert!(
            upgraded_migrations["runtime-rust.sqlite"].contains(&99),
            "cold startup must install content_packs_gc partial index (0099)",
        );
        {
            use maka_config::channels::{
                Admission, BumpGeneration, CredentialAction, CredentialReadResult,
                FeedbackStage, FenceResult, InboxFinalStatus, Incoming, OutboxAckOutcome,
                OutboxAckResult, OutboxPullResult, Pair, PairingDecision, Remove, Save, Updated,
            };
            use maka_plugin_core::composition::InstanceId;
            let compat_settings = open_compat_settings(&dirs.root).await;
            let dep = Uuid::from_u128(0x83d98f4ceb2f4df8a92f97a687e481c4);
            let ch_id = Uuid::from_u128(0x33c1848b7641404fa448405695207ad4);
            let provider = "compat.channel.loopback".to_string();
            assert_eq!(
                compat_settings
                    .save_channel(
                        dep,
                        Save {
                            id: ch_id,
                            expected_revision: 0,
                            installation_id: InstanceId(vec![dep]),
                            provider_package: provider.clone(),
                            channel_kind: "compat_loopback".into(),
                            enabled: true,
                            config: json!({"mode": "compat"}),
                            credential: CredentialAction::Replace,
                            reset_generation: false,
                            reset_pairings: false,
                        },
                        Some("compat-vault-secret".into()),
                    )
                    .await
                    .unwrap(),
                Updated::Applied { revision: 1, generation: 1 }
            );
            assert_eq!(
                compat_settings
                    .pair_channel(
                        dep,
                        Pair {
                            id: ch_id,
                            expected_revision: 1,
                            conversation_id: "compat-conv".into(),
                            sender_id: "compat-sender".into(),
                            decision: PairingDecision::Approved,
                            proactive_enabled: Some(true),
                        },
                    )
                    .await
                    .unwrap(),
                Updated::Applied { revision: 2, generation: 1 }
            );
            let seq = match compat_settings
                .channel_admit(
                    dep,
                    provider.clone(),
                    ch_id,
                    1,
                    Incoming {
                        conversation_id: "compat-conv".into(),
                        sender_id: "compat-sender".into(),
                        external_message_id: "compat-msg-1".into(),
                        text: "hello".into(),
                    attachments: Vec::new(),
                        reply_target: json!({"chat": "compat-conv"}),
                    },
                )
                .await
                .unwrap()
            {
                Admission::Accepted { sequence, feedback_stage: FeedbackStage::Accepted } => sequence,
                other => panic!("expected accepted admission, got {other:?}"),
            };
            assert!(
                compat_settings
                    .channel_outbox_enqueue(dep, ch_id, 1, seq, 1, "reply".into(), Vec::new())
                    .await
                    .unwrap()
            );
            assert!(
                compat_settings
                    .channel_inbox_advance(dep, ch_id, 1, seq, 1, Some(InboxFinalStatus::Completed))
                    .await
                    .unwrap()
            );
            assert_eq!(
                compat_settings
                    .bump_channel_generation(dep, BumpGeneration { id: ch_id, expected_revision: 2 })
                    .await
                    .unwrap(),
                Updated::Applied { revision: 3, generation: 2 }
            );
            assert_eq!(
                compat_settings.channel_credential_read(dep, provider.clone(), ch_id, 1).await.unwrap(),
                CredentialReadResult::StaleGeneration
            );
            let outbox_id = match compat_settings
                .channel_outbox_pull(dep, provider.clone(), ch_id, 2, 10)
                .await
                .unwrap()
            {
                OutboxPullResult::Ready { items, feedback } => {
                    assert_eq!(items.len(), 1);
                    assert_eq!(feedback.len(), 1);
                    assert_eq!(feedback[0].stage, FeedbackStage::Completed);
                    items[0].id
                }
                other => panic!("expected outbox item after generation bump, got {other:?}"),
            };
            assert_eq!(
                compat_settings
                    .channel_feedback_ack(dep, provider.clone(), ch_id, 2, seq)
                    .await
                    .unwrap(),
                FenceResult::Applied
            );
            assert!(matches!(
                compat_settings
                    .channel_outbox_ack(
                        dep,
                        provider.clone(),
                        ch_id,
                        2,
                        outbox_id,
                        OutboxAckOutcome::Delivered,
                        None,
                        Some(json!({"chat": "compat-conv", "token": "compat-rot-2"}))
                    )
                    .await
                    .unwrap(),
                OutboxAckResult::Updated { status, .. } if status == "delivered"
            ));
            assert_eq!(
                compat_settings
                    .channel_proactive_anchor(dep, ch_id, 2, "compat-baka-1".into(), 1)
                    .await
                    .unwrap(),
                Some(1)
            );
            assert!(
                compat_settings
                    .channel_proactive_enqueue(
                        dep,
                        ch_id,
                        2,
                        "compat-baka-1".into(),
                        2,
                        "proactive compat".into(),
                     Vec::new(),)
                    .await
                    .unwrap()
            );
            let proactive_id = match compat_settings
                .channel_outbox_pull(dep, provider.clone(), ch_id, 2, 10)
                .await
                .unwrap()
            {
                OutboxPullResult::Ready { items, .. } => {
                    assert_eq!(items.len(), 1);
                    assert_eq!(items[0].inbox_sequence, None);
                    assert_eq!(items[0].text, "proactive compat");
                    assert_eq!(
                        items[0].reply_target,
                        json!({"chat": "compat-conv", "token": "compat-rot-2"})
                    );
                    items[0].id
                }
                other => panic!("expected proactive outbox item after upgrade, got {other:?}"),
            };
            assert!(matches!(
                compat_settings
                    .channel_outbox_ack(
                        dep,
                        provider.clone(),
                        ch_id,
                        2,
                        proactive_id,
                        OutboxAckOutcome::Delivered,
                        None,
                        None,
                    )
                    .await
                    .unwrap(),
                OutboxAckResult::Updated { status, .. } if status == "delivered"
            ));
            let maka_config::channel_media::StageOutboundMedia::Staged(staged_media) =
                compat_settings
                    .channel_media_stage_outbound(
                        dep,
                        ch_id,
                        2,
                        "compat.png".into(),
                        "image/png".into(),
                        b"compat-png".to_vec(),
                    )
                    .await
                    .unwrap()
            else {
                panic!("outbound media should stage after v13 upgrade");
            };
            assert!(
                compat_settings
                    .channel_proactive_enqueue(
                        dep,
                        ch_id,
                        2,
                        "compat-baka-1".into(),
                        3,
                        String::new(),
                        vec![staged_media.clone()],
                    )
                    .await
                    .unwrap()
            );
            let media_outbox_id = match compat_settings
                .channel_outbox_pull(dep, provider.clone(), ch_id, 2, 10)
                .await
                .unwrap()
            {
                OutboxPullResult::Ready { items, .. } => {
                    assert_eq!(items.len(), 1);
                    assert!(items[0].text.is_empty());
                    assert_eq!(items[0].attachments, vec![staged_media.clone()]);
                    items[0].id
                }
                other => panic!("expected attachment-only proactive item, got {other:?}"),
            };
            assert!(matches!(
                compat_settings
                    .channel_outbox_ack(
                        dep,
                        provider,
                        ch_id,
                        2,
                        media_outbox_id,
                        OutboxAckOutcome::Delivered,
                        None,
                        None,
                    )
                    .await
                    .unwrap(),
                OutboxAckResult::Updated { status, .. } if status == "delivered"
            ));
            assert_eq!(
                compat_settings
                    .remove_channel(dep, Remove { id: ch_id, expected_revision: 3 })
                    .await
                    .unwrap(),
                Updated::Applied { revision: 4, generation: 3 }
            );
            compat_settings.close().await.unwrap();
        }
        for (db, prev_versions) in &manifest.migrations {
            let now_versions = upgraded_migrations
                .get(db)
                .unwrap_or_else(|| panic!("database {db} missing after upgrade"));
            assert!(
                prev_versions.iter().all(|v| now_versions.contains(v)),
                "database {db} lost previously applied migrations: before={prev_versions:?}, after={now_versions:?}"
            );
        }

        // Verify post-upgrade v99 content_packs_gc behavior end-to-end on the upgraded Root:
        // packed reads, orphan non-app pack GC, active pack preservation, and app-owned pack protection.
        {
            let db_path = dirs.root.join("runtime-rust.sqlite");
            let pre_existing_packed_shas: Vec<String> = {
                let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .unwrap();
                conn.prepare(
                    "SELECT content_sha256 FROM contents WHERE encoding = 4 ORDER BY id ASC LIMIT 32",
                )
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
            };

            let run_compact = || async {
                let store = maka_transport::open_store(
                    open_compat_root_owner(&dirs.root).await,
                    &maka_product_native::root_migrations(),
                )
                .await
                .unwrap();
                store.compact_storage().await.unwrap();
                store.close().await.unwrap();
            };

            // Seed >= 16 rows / >= 16 KiB first so compact_storage crosses pack thresholds,
            // advances the cursor, and safely absorbs any pre-existing small unpacked rows into active_pack_id.
            let active_batch: Vec<(i64, String, Vec<u8>)> = {
                let conn = Connection::open(&db_path).unwrap();
                conn.pragma_update(None, "foreign_keys", true).unwrap();
                maka_event_log::content::register_sql_functions(&conn).unwrap();
                let shared_blob: String = (0..24usize)
                    .map(|chunk| {
                        hex::encode(Sha256::digest(format!(
                            "upgrade-compat-active-pack-chunk-{chunk}"
                        )))
                    })
                    .collect();
                let mut rows = Vec::new();
                let tx = conn.unchecked_transaction().unwrap();
                for i in 0..16usize {
                    let body = format!(
                        r#"{{"compat":"v99","batch":"active","seq":{i},"pad":"{shared_blob}"}}"#
                    )
                    .into_bytes();
                    let sha = format!("sha256:{}", hex::encode(Sha256::digest(&body)));
                    let cid = maka_event_log::content::put(&tx, &sha, &body).unwrap();
                    rows.push((cid, sha, body));
                }
                tx.commit().unwrap();
                rows
            };

            run_compact().await;

            let (active_pack_id, orphan_pack_id, app_pack_id): (i64, i64, i64) = {
                let conn = Connection::open(&db_path).unwrap();
                conn.pragma_update(None, "foreign_keys", true).unwrap();
                maka_event_log::content::register_sql_functions(&conn).unwrap();
                let active_id: Option<i64> = conn
                    .query_row(
                        "SELECT pack_id FROM contents WHERE id = ?1",
                        [active_batch[0].0],
                        |row| row.get(0),
                    )
                    .unwrap();
                let active_id = active_id.expect("active compat batch must be packed into content_packs");
                let tx = conn.unchecked_transaction().unwrap();
                tx.execute(
                    "INSERT INTO content_packs(logical_bytes, payload, owned_by_apps)
                     SELECT logical_bytes, payload, 0 FROM content_packs WHERE id = ?1",
                    [active_id],
                )
                .unwrap();
                let orphan_id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO content_packs(logical_bytes, payload, owned_by_apps)
                     SELECT logical_bytes, payload, 1 FROM content_packs WHERE id = ?1",
                    [active_id],
                )
                .unwrap();
                let app_id = tx.last_insert_rowid();
                tx.commit().unwrap();
                (active_id, orphan_id, app_id)
            };

            run_compact().await;

            let conn =
                Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            maka_event_log::content::register_sql_functions(&conn).unwrap();
            let pack_exists = |id: i64| -> bool {
                conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM content_packs WHERE id = ?1)",
                    [id],
                    |row| row.get(0),
                )
                .unwrap()
            };
            assert!(
                !pack_exists(orphan_pack_id),
                "compact_storage must reclaim unreferenced non-app pack {orphan_pack_id}"
            );
            assert!(
                pack_exists(active_pack_id),
                "compact_storage must preserve active referenced pack {active_pack_id}"
            );
            assert!(
                pack_exists(app_pack_id),
                "compact_storage must preserve owned_by_apps = 1 pack {app_pack_id}"
            );
            for (_, sha, expected) in &active_batch {
                let actual = maka_event_log::content::read(&conn, sha)
                    .unwrap()
                    .unwrap_or_else(|| panic!("packed content {sha} missing after compact_storage"));
                assert_eq!(
                    &actual, expected,
                    "packed content {sha} bytes diverged after compact_storage"
                );
            }
            for sha in &pre_existing_packed_shas {
                let actual = maka_event_log::content::read(&conn, sha)
                    .unwrap()
                    .unwrap_or_else(|| {
                        panic!("pre-existing packed content {sha} missing after compact_storage")
                    });
                let expected_hex = sha.strip_prefix("sha256:").unwrap_or(sha);
                assert_eq!(
                    hex::encode(Sha256::digest(&actual)),
                    expected_hex,
                    "pre-existing packed content {sha} failed independent SHA-256 verification"
                );
            }
            let integrity: String = conn
                .query_row("PRAGMA integrity_check", [], |row| row.get(0))
                .unwrap();
            assert_eq!(integrity, "ok");
        }
        Ok(())
    }))
    .catch_unwind()
    .await
    .flatten();

    let cleanup = host.cleanup().await;
    if cleanup.is_ok() {
        remove_fixture_control(&dirs.root).await;
        remove_fixture_control(&work_tmp.path().join("opened-upgraded-checkpoint")).await;
    }

    match outcome {
        Ok(()) => {
            server.shutdown().await;
            cleanup.expect("Host cleanup");
        }
        Err(panic) => {
            let _ = server.shutdown_taking_panics().await;
            std::panic::resume_unwind(panic);
        }
    }

    verify_baka_inline_choices_after_upgrade(bin, &dirs, &manifest.connection_id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upgrade_compat_capsule_roundtrip() {
    let bin = maka_binary();
    if let Some(out_dir) = std::env::var_os(PRODUCE_ENV) {
        let manifest = produce_capsule(&bin, Path::new(&out_dir), false).await;
        eprintln!(
            "Produced compat capsule ({}, {} DB ledger(s)) at {}",
            manifest.maka_version,
            manifest.migrations.len(),
            Path::new(&out_dir).display()
        );
        return;
    }
    if let Some(in_dir) = std::env::var_os(VERIFY_ENV) {
        Box::pin(verify_capsule(&bin, Path::new(&in_dir))).await;
        eprintln!(
            "Verified compat capsule at {} with {}",
            Path::new(&in_dir).display(),
            bin.display()
        );
        return;
    }

    // Default self-check mode: produce a capsule and verify upgrading a copy of it.
    let capsule_tmp = tempfile::tempdir().unwrap();
    let _manifest = produce_capsule(&bin, capsule_tmp.path(), true).await;
    Box::pin(verify_capsule(&bin, capsule_tmp.path())).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_capsule_roundtrip() {
    let directory = tempfile::tempdir().unwrap();
    let base = directory.path().canonicalize().unwrap();
    let dirs = EnvDirs::in_base(&base);
    dirs.prepare();
    let bin = maka_binary();
    let capsule = activation_compat::produce(&bin, &base, &dirs).await;
    activation_compat::verify(&bin, &base, &dirs, &capsule).await;
}

async fn start_baka_choices_compat_mock(
    handoff_session: Arc<std::sync::OnceLock<String>>,
) -> MockAiServer {
    let turn_counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("gpt-4.1")],
            ..Default::default()
        })
        .handler_fn(move |request: &NormalizedRequest, _ctx: &TurnContext| {
            let n = turn_counter.fetch_add(1, Ordering::SeqCst) + 1;
            let latest =
                request
                    .messages
                    .iter()
                    .rev()
                    .find(|m| {
                        m.role == maka_mock_ai::NormalizedRole::User
                            && !m.text.lines().next().is_some_and(|line| {
                                line.ends_with(r#"{"kind":"work_facts_delta"}]"#)
                            })
                    })
                    .map(|m| m.text.as_str())
                    .unwrap_or("");
            let has_tool_result = request
                .messages
                .last()
                .is_some_and(|m| m.role == maka_mock_ai::NormalizedRole::Tool);
            if latest.contains("compat group worker") && !has_tool_result {
                assert!(request.tools.iter().any(|tool| tool.name == "GroupWork"));
                return TurnPlan::new()
                    .push_tool_call(
                        format!("compat-group-{n}"), "GroupWork",
                        json!({"title":"Review","memberSessionIds":[handoff_session.get().unwrap()]}),
                    )
                    .with_usage(Usage::new(16, 8))
                    .finish(FinishReason::ToolCalls);
            }
            if has_tool_result {
                return TurnPlan::new()
                    .push_tool_call(format!("compat-sleep-{n}"), "sleep", json!({}))
                    .with_usage(Usage::new(16, 8))
                    .finish(FinishReason::ToolCalls);
            }
            if latest.contains("[Decision D") {
                return TurnPlan::new()
                    .push_tool_call(
                        format!("compat-ack-{n}"),
                        "SendUser",
                        json!({
                            "messageId": format!("compat-choice-ack-{n}"),
                            "messages": [{ "text": format!("ack: {latest}") }]
                        }),
                    )
                    .with_usage(Usage::new(24, 12))
                    .finish(FinishReason::ToolCalls);
            }
            if latest.contains("compat choice card") {
                let mut messages = Vec::new();
                if let Some(handoff_id) = handoff_session.get() {
                    messages.push(json!({
                        "handoff": {"sessionId": handoff_id, "title": "Review build"}
                    }));
                }
                messages.push(json!({
                    "text": "Upgrade compatibility decision ready.",
                    "choices": {
                        "id": "compat_deploy",
                        "prompt": "Promote upgraded build?",
                        "mode": "single",
                        "allowOther": true,
                        "options": [
                            { "id": "staging", "label": "Staging first" },
                            { "id": "prod", "label": "Production" }
                        ]
                    }
                }));
                return TurnPlan::new()
                    .push_tool_call(
                        format!("compat-choice-{n}"),
                        "SendUser",
                        json!({
                            "messageId": format!("compat-choice-card-{n}"),
                            "messages": messages
                        }),
                    )
                    .with_usage(Usage::new(24, 12))
                    .finish(FinishReason::ToolCalls);
            }
            TurnPlan::text("ok")
                .with_usage(Usage::new(12, 6))
                .finish(FinishReason::Stop)
        })
        .start()
        .await
        .expect("start baka choices compat mock server")
}

async fn verify_baka_inline_choices_after_upgrade(bin: &Path, dirs: &EnvDirs, connection_id: &str) {
    let handoff_slot = Arc::new(std::sync::OnceLock::new());
    let server = start_baka_choices_compat_mock(handoff_slot.clone()).await;
    let mock_url = server.base_url();

    // 1. Cold-start upgraded Host from the verified capsule root, send an inline choice card,
    //    and settle it atomically via `agent.respondBakaChoice`.
    let mut host1 = Host::spawn_command(build_command(bin, dirs), &dirs.root)
        .unwrap_or_else(|e| panic!("spawn upgraded Host {}: {e}", bin.display()));
    let settled_state = AssertUnwindSafe(async {
        let (client, _) = host1.ready().await.expect("Host 1 ready");

        let detail = call(
            &client,
            "settings",
            "connection",
            json!({ "connectionId": connection_id }),
            Attachments::new(),
        )
        .await;
        let updated = call(
            &client,
            "settings",
            "update",
            json!({
                "expected": {
                    "connectionId": detail["target"]["connectionId"],
                    "revision": detail["target"]["revision"]
                },
                "changes": {
                    "configuration": { "baseUrl": mock_url },
                    "modelOverrides": {
                        "gpt-4.1": {
                            "contextWindow": 128000,
                            "codeMode": false,
                            "apiProtocol": "openai-chat-completions"
                        }
                    }
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(updated["kind"], "committed", "{updated}");

        let prefs = call(
            &client,
            "settings",
            "assistantPreferences",
            json!({}),
            Attachments::new(),
        )
        .await;
        let mem_off = call(
            &client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": prefs["revision"],
                "mutation": {
                    "kind": "memory",
                    "value": { "enabled": false, "agentReadEnabled": false }
                }
            }),
            Attachments::new(),
        )
        .await;
        assert!(mem_off["revision"].is_u64(), "{mem_off}");

        let opened = call(&client, "agent", "openBaka", json!({}), Attachments::new()).await;
        assert_eq!(opened["kind"], "opened", "{opened}");
        let baka_session = opened["sessionId"]
            .as_str()
            .expect("baka sessionId")
            .to_owned();

        // Reading pre-existing outbox after upgrade must succeed cleanly.
        let initial_outbox = call(
            &client,
            "agent",
            "bakaOutbox",
            json!({ "sessionId": baka_session, "after": 0, "limit": 100 }),
            Attachments::new(),
        )
        .await;
        let before_through = initial_outbox["through"].as_u64().expect("through");
        assert!(
            initial_outbox["messages"]
                .as_array()
                .expect("initial messages")
                .iter()
                .all(|m| m.get("workerSessionId").is_none()),
            "pre-existing outbox messages must have no obsolete attribution: {initial_outbox}"
        );

        let created_chat = call(
            &client,
            "agent",
            "create",
            json!({
                "workspace": { "kind": "directory", "path": dirs.workspace.to_string_lossy() },
                "title": "Review build",
                "bakaWorkMode": "direct",
                "labels": []
            }),
            Attachments::new(),
        )
        .await;
        let handoff_id = created_chat["session"]["id"]
            .as_str()
            .expect("compat handoff sessionId")
            .to_owned();
        let _ = handoff_slot.set(handoff_id.clone());

        let sent = call(
            &client,
            "agent",
            "send",
            json!({
                "sessionId": baka_session,
                "message": "compat choice card",
                "backend": {
                    "kind": "model",
                    "connectionId": connection_id,
                    "modelId": "gpt-4.1",
                    "thinkingLevel": null
                }
            }),
            Attachments::new(),
        )
        .await;
        let sent_msg_id = sent["messageId"].as_str().expect("send messageId");
        wait_run_completed(&client, &baka_session, sent_msg_id).await;

        let after_card = call(
            &client,
            "agent",
            "bakaOutbox",
            json!({ "sessionId": baka_session, "after": before_through, "limit": 20 }),
            Attachments::new(),
        )
        .await;
        let handoff_msg = after_card["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .find(|m| m["handoff"]["sessionId"].as_str() == Some(handoff_id.as_str()))
            .unwrap_or_else(|| panic!("handoff missing in outbox: {after_card}"));
        let handoff_seq = handoff_msg["sequence"].as_u64().expect("handoff sequence");
        let card_msg = after_card["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .find(|m| m["choices"]["id"] == "compat_deploy")
            .unwrap_or_else(|| panic!("choice card missing in outbox: {after_card}"));
        assert!(
            card_msg.get("handoff").is_none(),
            "ordinary choice must not acquire a handoff: {card_msg}"
        );
        let card_seq = card_msg["sequence"].as_u64().expect("card sequence");

        let responded = call(
            &client,
            "agent",
            "respondBakaChoice",
            json!({
                "sessionId": baka_session,
                "sequence": card_seq,
                "choiceId": "compat_deploy",
                "selectedOptionIds": ["staging"],
                "note": "verify after restart"
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(responded["kind"], "resolved", "{responded}");
        let resolution = responded["resolution"].clone();
        assert_eq!(resolution["selectedOptionIds"], json!(["staging"]));
        assert_eq!(resolution["selectedLabels"], json!(["Staging first"]));
        assert_eq!(resolution["note"], "verify after restart");
        assert!(resolution["messageId"].as_str().is_some(), "{responded}");
        let res_rev = responded["choiceResolutionRevision"]
            .as_u64()
            .expect("choiceResolutionRevision");
        assert!(res_rev >= 1);

        wait_run_completed(
            &client,
            &baka_session,
            responded["messageId"].as_str().expect("decision messageId"),
        )
        .await;

        (
            baka_session,
            handoff_id,
            handoff_seq,
            card_seq,
            resolution,
            res_rev,
        )
    })
    .catch_unwind()
    .await;

    let cleanup1 = host1.cleanup().await;
    if cleanup1.is_ok() {
        remove_fixture_control(&dirs.root).await;
    }
    let (baka_session, handoff_id, handoff_seq, card_seq, expected_resolution, expected_rev) =
        match settled_state {
            Ok(state) => {
                cleanup1.expect("Host 1 cleanup");
                state
            }
            Err(panic) => {
                let _ = server.shutdown_taking_panics().await;
                std::panic::resume_unwind(panic);
            }
        };

    // 2. Cold-restart Host on the same upgraded state root: verify durable recovery of
    //    choices + resolution + ring buffer and idempotent replay rejection.
    let mut host2 = Host::spawn_command(build_command(bin, dirs), &dirs.root)
        .unwrap_or_else(|e| panic!("spawn restarted Host {}: {e}", bin.display()));
    let restart_outcome = AssertUnwindSafe(async {
        let (client, _) = host2.ready().await.expect("Host 2 ready");

        let recovered = call(
            &client,
            "agent",
            "bakaOutbox",
            json!({ "sessionId": baka_session, "after": 0, "limit": 100 }),
            Attachments::new(),
        )
        .await;
        let recovered_handoff = recovered["messages"]
            .as_array()
            .expect("recovered messages")
            .iter()
            .find(|m| m["sequence"].as_u64() == Some(handoff_seq))
            .unwrap_or_else(|| {
                panic!("handoff seq {handoff_seq} missing after restart: {recovered}")
            });
        assert_eq!(
            recovered_handoff["handoff"],
            json!({"sessionId": handoff_id, "title": "Review build"}),
            "handoff must survive cold restart: {recovered_handoff}"
        );
        let recovered_card = recovered["messages"]
            .as_array()
            .expect("recovered messages")
            .iter()
            .find(|m| m["sequence"].as_u64() == Some(card_seq))
            .unwrap_or_else(|| panic!("card seq {card_seq} missing after restart: {recovered}"));
        assert!(
            recovered_card.get("handoff").is_none(),
            "ordinary choice must stay separate from a handoff after restart: {recovered_card}"
        );
        assert_eq!(recovered_card["choices"]["id"], "compat_deploy");
        assert_eq!(recovered_card["choices"]["resolution"], expected_resolution);
        assert_eq!(recovered["choiceResolution"]["revision"], expected_rev);
        assert_eq!(recovered["choiceResolution"]["sequence"], card_seq);
        let ring = recovered["choiceResolutions"]
            .as_array()
            .expect("recovered choiceResolutions");
        assert!(
            ring.iter()
                .any(|entry| entry["revision"] == expected_rev && entry["sequence"] == card_seq),
            "ring buffer must survive restart: {recovered}"
        );
        let through_before_replay = recovered["through"].as_u64().expect("through");

        // Replaying respondBakaChoice after restart must return already_resolved idempotently
        // without dispatching a duplicate message.
        let replay = call(
            &client,
            "agent",
            "respondBakaChoice",
            json!({
                "sessionId": baka_session,
                "sequence": card_seq,
                "choiceId": "compat_deploy",
                "selectedOptionIds": ["prod"]
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(replay["kind"], "already_resolved", "{replay}");
        assert_eq!(replay["resolution"], expected_resolution);
        assert_eq!(replay["choiceResolutionRevision"], expected_rev);

        let after_replay = call(
            &client,
            "agent",
            "bakaOutbox",
            json!({ "sessionId": baka_session, "after": 0, "limit": 0 }),
            Attachments::new(),
        )
        .await;
        assert_eq!(
            after_replay["through"].as_u64().expect("through"),
            through_before_replay,
            "idempotent replay must not produce new Baka outbox entries"
        );
    })
    .catch_unwind()
    .await;

    let cleanup2 = host2.cleanup().await;
    if cleanup2.is_ok() {
        remove_fixture_control(&dirs.root).await;
    }
    match restart_outcome {
        Ok(()) => {
            server.shutdown().await;
            cleanup2.expect("Host 2 cleanup");
        }
        Err(panic) => {
            let _ = server.shutdown_taking_panics().await;
            std::panic::resume_unwind(panic);
        }
    }
}

async fn seed_baka_host(bin: &Path, dirs: &EnvDirs, mock_url: &str) -> (Host, Client, String) {
    let mut seed_host = Host::spawn_command(build_command(bin, dirs), &dirs.root)
        .unwrap_or_else(|e| panic!("spawn seed Host {}: {e}", bin.display()));
    let (client, connection_id) = {
        let (client, _) = seed_host.ready().await.expect("seed Host ready");
        let catalog = call(
            &client,
            "settings",
            "connections",
            json!({"kind": "start"}),
            Attachments::new(),
        )
        .await;
        let created_conn = call(
            &client,
            "settings",
            "create",
            json!({
                "expectedCatalogRevision": catalog["revision"],
                "connection": {
                    "slug": "v115-loopback",
                    "name": "V115 Loopback",
                    "provider": {
                        "packageId": "maka.providers",
                        "entryId": "maka.providers",
                        "scope": "profile",
                        "name": "openai-compatible"
                    },
                    "configuration": { "baseUrl": mock_url },
                    "enabled": true,
                    "enabledModelIds": ["gpt-4.1"],
                    "modelOverrides": {
                        "gpt-4.1": {
                            "contextWindow": 128000,
                            "codeMode": false,
                            "apiProtocol": "openai-chat-completions"
                        }
                    }
                }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(created_conn["kind"], "committed", "{created_conn}");
        let connection_id = created_conn["connection"]["connectionId"]
            .as_str()
            .unwrap()
            .to_owned();
        let detail = call(
            &client,
            "settings",
            "connection",
            json!({"connectionId": connection_id}),
            Attachments::new(),
        )
        .await;
        let secret: Arc<dyn ReadResource> = Arc::new(FixtureSecret);
        let saved_cred = call(
            &client,
            "settings",
            "saveCredential",
            json!({"expected": detail["target"], "expectedCredential": null}),
            Attachments::from([("secret".into(), secret)]),
        )
        .await;
        assert_eq!(saved_cred["kind"], "saved", "{saved_cred}");

        (client, connection_id)
    };
    (seed_host, client, connection_id)
}

fn revert_room_agent_migration(db: &Connection) {
    db.execute_batch(
        "DROP INDEX agent_active_call;
         ALTER TABLE agent_runs DROP COLUMN realtime;
         ALTER TABLE agent_runs DROP COLUMN utterance_count;
         DROP INDEX agent_room_members_plan;
         ALTER TABLE agent_room_members DROP COLUMN plan_id;
         ALTER TABLE agent_catalog_sessions DROP COLUMN unread_count;
         DROP TRIGGER agent_room_muted_update;
         ALTER TABLE agent_rooms DROP COLUMN muted;
         UPDATE session_control SET configuration=json_remove(configuration, '$.scheduleId')
             WHERE configuration ->> '$.scheduleId' IS NOT NULL;
         DROP TRIGGER agent_room_default_responder_update;
         DROP TRIGGER agent_room_member_delete_default_responder;
         DROP TRIGGER agent_room_remote_member_delete_default_responder;
         DROP TRIGGER agent_room_session_archive_default_responder;
         DROP TRIGGER agent_room_session_retire_default_responder;
         DROP TRIGGER agent_room_membership_inactive_default_responder;
         DROP TRIGGER agent_room_membership_delete_default_responder;
         DROP TRIGGER agent_room_actor_delete_default_responder;
         ALTER TABLE agent_rooms DROP COLUMN default_responder;
         DROP INDEX agent_session_home_room;
         DROP INDEX agent_joined_room_actors_session;
         ALTER TABLE agent_room_members DROP COLUMN archived_with_room;
         DELETE FROM _sqlx_migrations WHERE version IN (119,123,124,125,126,127,128);",
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upgrade_v118_session_read_retraction_keeps_reported_worker_done() {
    let bin = maka_binary();
    let tmp = tempfile::tempdir().unwrap();
    let dirs = EnvDirs::in_base(&tmp.path().canonicalize().unwrap());
    dirs.prepare();
    let server = start_baka_choices_compat_mock(Arc::new(std::sync::OnceLock::new())).await;
    let (mut host, client, connection) = seed_baka_host(&bin, &dirs, &server.base_url()).await;
    let agent = async |method: &str, input: Value| {
        call(&client, "agent", method, input, Attachments::new()).await
    };
    let opened = agent("openBaka", json!({})).await;
    let manager = opened["sessionId"].as_str().unwrap();
    let (prefix, _) = manager.rsplit_once('_').unwrap();
    let created = agent("create", json!({
        "workspace":{"kind":"directory","path":dirs.workspace}, "title":"Read by Baka", "labels":[]
    })).await;
    let worker = created["session"]["id"].as_str().unwrap();
    let sent = agent(
        "send",
        json!({
            "sessionId":worker,"message":"finish this task",
            "backend":{"kind":"model","connectionId":connection,"modelId":"gpt-4.1"}
        }),
    )
    .await;
    let run = wait_run_completed(&client, worker, sent["messageId"].as_str().unwrap()).await;
    drop(client);
    host.cleanup().await.unwrap();
    remove_fixture_control(&dirs.root).await;
    {
        let db = Connection::open(dirs.root.join("runtime-rust.sqlite")).unwrap();
        maka_event_log::content::register_sql_functions(&db).unwrap();
        revert_room_agent_migration(&db);
        db.execute_batch("DROP INDEX agent_queue_items_interrupted_run;")
            .unwrap();
        assert_eq!(
            db.execute(
                "DELETE FROM _sqlx_migrations WHERE version IN (120,121,122)",
                []
            )
            .unwrap(),
            3
        );
        db.execute(
            "INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json)
             VALUES('maka.baka','profile',?1,1,?2)",
            params![
                format!("{prefix}_watch/{worker}"),
                json!({
                    "mode":"delegated","adopted":false,"notified":run
                })
                .to_string()
            ],
        )
        .unwrap();
        let request = maka_agent_facts::message::finished_run_identity(
            worker,
            serde_json::from_value(run.clone()).unwrap(),
        );
        // v118 SessionRead retracted the completion without recording the reader.
        let inserted = db.execute(
            "INSERT INTO agent_queue_items(session,request,message,owner,position,lane,state,accepted_run,entry_json)
             SELECT ?1,?2,'m_'||?2,owner,1,'followup','cancelled',NULL,'{}' FROM agent_runs WHERE run=?3",
            params![manager,request,run.as_str().unwrap()],
        ).unwrap();
        assert_eq!(inserted, 1);
    }
    let mut host = Host::spawn_command(build_command(&bin, &dirs), &dirs.root).unwrap();
    let (client, _) = host.ready().await.unwrap();
    let board = call(
        &client,
        "agent",
        "bakaWorkItems",
        json!({}),
        Attachments::new(),
    )
    .await;
    drop(client);
    host.cleanup().await.unwrap();
    server.shutdown().await;
    assert_eq!(board["sessionId"], manager);
    assert_eq!(board["items"][0]["members"][0]["sessionId"], worker);
    assert_eq!(board["items"][0]["bucket"], "done", "{board}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upgrade_baka_reported_workers_before_and_after_first_projection() {
    check_baka_worker_upgrade(&[115, 116, 117], GroupDetach::Consumed).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upgrade_baka_group_detached_before_next_turn() {
    check_baka_worker_upgrade(&[117], GroupDetach::Pending).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upgrade_baka_group_detached_by_frozen_manager() {
    check_baka_worker_upgrade(&[117], GroupDetach::Frozen).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upgrade_baka_group_preserves_user_archive_after_detach() {
    check_baka_worker_upgrade(&[117], GroupDetach::FrozenUserArchived).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GroupDetach {
    Pending,
    Consumed,
    Frozen,
    FrozenUserArchived,
}

async fn check_baka_worker_upgrade(versions: &[u32], group: GroupDetach) {
    let bin = maka_binary();
    for &version in versions {
        let projected = version >= 116;
        let tmp = tempfile::tempdir().unwrap();
        let dirs = EnvDirs::in_base(&tmp.path().canonicalize().unwrap());
        dirs.prepare();
        let group_worker = Arc::new(std::sync::OnceLock::new());
        let server = start_baka_choices_compat_mock(group_worker.clone()).await;
        let (mut host, client, connection) = seed_baka_host(&bin, &dirs, &server.base_url()).await;
        let agent = async |method: &str, input: Value| {
            call(&client, "agent", method, input, Attachments::new()).await
        };
        let change = async |client: &Client, id: &str, action: &str| {
            let before = call(
                client,
                "agent",
                "observe",
                json!({"sessionId":id}),
                Attachments::new(),
            )
            .await;
            let changed = call(client, "agent", "changeSession", json!({
                "sessionId":id, "action":action, "expectedRevision":before["session"]["revision"]
            }), Attachments::new()).await;
            assert_eq!(changed["kind"], "changed", "{changed}");
        };
        let recovered = agent("openBaka", json!({})).await;
        let recovered = recovered["sessionId"].as_str().unwrap();
        change(&client, recovered, "archive").await;
        let previous = agent("openBaka", json!({})).await;
        let previous = previous["sessionId"].as_str().unwrap();
        let backend = json!({"kind":"model", "connectionId":connection, "modelId":"gpt-4.1"});
        let finish = async |title: &str| {
            let created = agent("create", json!({
                "workspace":{"kind":"directory","path":dirs.workspace}, "title":title, "labels":[]
            })).await;
            let id = created["session"]["id"].as_str().unwrap().to_owned();
            let sent = agent(
                "send",
                json!({
                    "sessionId":id, "message":"finish this task", "backend":backend
                }),
            )
            .await;
            let run = wait_run_completed(&client, &id, sent["messageId"].as_str().unwrap()).await;
            (id, run)
        };
        let sent = agent(
            "send",
            json!({"sessionId":previous,"message":"before reset","backend":backend}),
        )
        .await;
        wait_run_completed(&client, previous, sent["messageId"].as_str().unwrap()).await;
        let (former, former_run) = &finish("Former worker").await;
        let (taken, _) = &finish("Taken over and detached").await;
        let (grouped, _) = &finish("Moved group member").await;
        change(&client, previous, "archive").await;
        let opened = agent("openBaka", json!({})).await;
        let manager = opened["sessionId"].as_str().unwrap();
        let (prefix, _) = manager.rsplit_once('_').unwrap();
        change(&client, recovered, "restore").await;
        let (new_child, _) = &finish("Ordinary child after restore").await;
        let (old, reported) = &finish("Already reported").await;
        let (pending, latest) = &finish("Still pending").await;
        let (ordinary, _) = &finish("Ordinary").await;
        let (detached, _) = &finish("Detached").await;
        let (restored, _) = &finish("Restored").await;
        let (grandchild, _) = &finish("Finished descendant").await;
        let (parent, _) = &finish("Parent of pending task").await;
        let (pinned, _) = &finish("Pinned worker").await;
        let (empty, _) = &finish("Failed before first message").await;
        drop(client);
        host.cleanup().await.unwrap();
        remove_fixture_control(&dirs.root).await;
        {
            let db = Connection::open(dirs.root.join("runtime-rust.sqlite")).unwrap();
            if version == 117 {
                // Wake cleanup leaves a cursor that emits a detached delta without a user move.
                let root = maka_event_log::root::resolve(&dirs.root).unwrap();
                db.execute(
                    "INSERT INTO plugin_data VALUES('maka.baka','profile',?1,2,NULL),
                         ('maka.baka','profile',?2,1,?3)",
                    params![
                        format!("{prefix}_watch/{pinned}"),
                        format!(
                            "{prefix}_cursor/maka://root/{}/session/{pinned}",
                            root.root_id()
                        ),
                        json!({"mode":"delegated","queueRevision":0}).to_string()
                    ],
                )
                .unwrap();
            }
            for (child, parent) in [
                (former, previous),
                (taken, previous),
                (grouped, previous),
                (new_child, recovered),
            ] {
                db.execute(
                    "UPDATE session_control SET configuration=json_set(configuration,'$.parentSessionId',?1) WHERE id=?2",
                    params![parent, child],
                ).unwrap();
            }
        }
        let mut host = Host::spawn_command(build_command(&bin, &dirs), &dirs.root).unwrap();
        let (client, _) = host.ready().await.unwrap();
        let agent = async |method: &str, input: Value| {
            call(&client, "agent", method, input, Attachments::new()).await
        };
        if version == 117 {
            change(&client, recovered, "archive").await;
        }
        let room = agent(
            "create",
            json!({
                "kind":"room", "title":"Review room", "labels":[],
                "workspace":{"kind":"session","sessionId":ordinary}
            }),
        )
        .await;
        let room = room["session"]["id"].as_str().unwrap();
        let added = agent(
            "roomManage",
            json!({
                "sessionId":room, "action":{"kind":"add_members","memberSessionIds":[former]}
            }),
        )
        .await;
        assert_eq!(added["kind"], "members_added");
        let handoff = agent(
            "changeBakaWorkItem",
            json!({"kind":"adopt","sessionId":taken,"mode":"direct"}),
        )
        .await;
        let single = agent(
            "changeBakaWorkItem",
            json!({"kind":"detach","sessionId":taken}),
        )
        .await;
        assert_eq!(single["id"], handoff["id"]);
        let adopted = agent(
            "changeBakaWorkItem",
            json!({"kind":"adopt","sessionId":detached,"mode":"direct"}),
        )
        .await;
        let moved = agent(
            "changeBakaWorkItem",
            json!({"kind":"detach_item","id":adopted["id"]}),
        )
        .await;
        assert_eq!(moved["id"], adopted["id"]);
        if version == 117 {
            group_worker.set(grouped.clone()).unwrap();
            agent(
                "changeBakaWorkItem",
                json!({"kind":"adopt","sessionId":grouped,"mode":"direct"}),
            )
            .await;
            let turn = async |message: &str| {
                let sent = agent(
                    "send",
                    json!({
                        "sessionId":manager,"message":message,"backend":backend
                    }),
                )
                .await;
                wait_run_completed(&client, manager, sent["messageId"].as_str().unwrap()).await;
            };
            turn("compat group worker").await;
            let board = agent("bakaWorkItems", json!({})).await;
            let id = board["items"][0]["id"].as_str().unwrap();
            assert!(id.starts_with("work_"), "{board}");
            let moved = agent("changeBakaWorkItem", json!({"kind":"detach_item","id":id})).await;
            assert_eq!(moved["id"], id);
            if group != GroupDetach::Pending {
                turn("consume detached member").await;
            }
        }
        if group == GroupDetach::FrozenUserArchived {
            change(&client, grouped, "archive").await;
        }
        change(&client, restored, "archive").await;
        change(&client, restored, "restore").await;
        drop(client);
        host.cleanup().await.unwrap();
        remove_fixture_control(&dirs.root).await;

        let room_revision = || {
            Connection::open(dirs.root.join("runtime-rust.sqlite"))
                .unwrap()
                .query_row(
                    "SELECT revision FROM agent_rooms WHERE session=?1",
                    [room],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
        };
        let before = room_revision();
        {
            let db = Connection::open(dirs.root.join("runtime-rust.sqlite")).unwrap();
            let root = maka_event_log::root::resolve(&dirs.root).unwrap();
            let put = |key: String, value: Value| {
                db.execute(
                    "INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json)
                    VALUES('maka.baka','profile',?1,1,?2)",
                    params![format!("{prefix}_{key}"), value.to_string()],
                )
                .unwrap();
            };
            use maka_agent_state::cold_archive::{FreezeOutcome, freeze_session_sync};
            maka_event_log::content::register_sql_functions(&db).unwrap();
            let (owner, at): (String,u64) = db.query_row(
                "SELECT r.owner,s.updated_at FROM session_control s JOIN agent_runs r ON r.session=s.id
                 WHERE s.id=?1 AND s.archived=1", [previous],|r| Ok((r.get(0)?,r.get(1)?))
            ).unwrap();
            let frozen = freeze_session_sync(&db, &owner, previous, at).unwrap();
            assert!(matches!(frozen, FreezeOutcome::Frozen { .. }), "{frozen:?}");
            put(format!("watch/{former}"), json!({"notified":former_run}));
            for (child, parent) in [
                (old, manager),
                (parent, if projected { manager } else { ordinary }),
                (pending, parent),
                (grandchild, old),
                (empty, manager),
                (pinned, manager),
                (detached, manager),
                (restored, manager),
            ] {
                db.execute(
                    "UPDATE session_control SET configuration=json_set(configuration,'$.parentSessionId',?1) WHERE id=?2",
                    params![parent, child],
                ).unwrap();
            }
            db.execute("UPDATE session_control SET configuration=json_set(configuration,'$.pinned',json('true')) WHERE id=?1",[pinned]).unwrap();
            db.execute(
                "DELETE FROM agent_catalog_messages WHERE session=?1",
                [empty],
            )
            .unwrap();
            for table in ["agent_runs", "agent_catalog_runs"] {
                db.execute(
                    &format!("UPDATE {table} SET terminal=json_quote('failed') WHERE session=?1"),
                    [empty],
                )
                .unwrap();
            }
            if version != 117 {
                for item in [&adopted, &handoff] {
                    db.execute(
                        "UPDATE plugin_data SET value_json=NULL,revision=revision+1
                         WHERE package_id='maka.baka' AND scope_id='profile' AND key=?1",
                        [format!("{prefix}_cursor/{}", item["id"].as_str().unwrap())],
                    )
                    .unwrap();
                }
            }
            put(format!("watch/{old}"), json!({"notified":reported}));
            if projected {
                put(
                    format!("cursor/maka://root/{}/session/{old}", root.root_id()),
                    json!({"mode":"delegated","queueRevision":1,"finished":reported,"item":null}),
                );
                put(
                    format!("watch/{pending}"),
                    json!({"mode":"delegated","adopted":false,"notified":latest}),
                );
                put(
                    format!("watch/{ordinary}"),
                    json!({"mode":"direct","adopted":true,"workItemId":"work_legacy"}),
                );
                put(
                    "work_item/work_legacy".into(),
                    json!({"id":"work_legacy","mode":"direct","title":"Previously accepted",
                        "statusOverride":"accepted","acceptedAtSeq":12,"choiceIds":{},
                        "mutedNeedsYou":false,"updatedAt":1,
                        "members":[{"rootId":root.root_id(),"sessionId":ordinary}]}),
                );
                put(
                    format!("cursor/maka://root/{}/session/{pending}", root.root_id()),
                    json!({"mode":"delegated","queueRevision":0,"finished":null,"item":null}),
                );
            } else {
                db.execute("DELETE FROM _sqlx_migrations WHERE version=116", [])
                    .unwrap();
                Connection::open(dirs.root.join("configuration-rust.sqlite")).unwrap()
                    .execute_batch("DROP TABLE baka_appearance; DELETE FROM _sqlx_migrations WHERE version=21;").unwrap();
            }
            db.execute("DELETE FROM _sqlx_migrations WHERE version=117", [])
                .unwrap();
            if version == 117 {
                maka_event_log::migration::run(&db, &maka_product_native::root_migrations())
                    .unwrap();
                let cursor_live: bool = db.query_row(
                    "SELECT value_json IS NOT NULL FROM plugin_data WHERE package_id='maka.baka' AND scope_id='profile' AND key=?1",
                    [format!("{prefix}_cursor/maka://root/{}/session/{grouped}", root.root_id())],
                    |row| row.get(0),
                ).unwrap();
                assert_eq!(cursor_live, group == GroupDetach::Pending);
                if group == GroupDetach::Pending {
                    // The same watch/cursor state without membership must stay hidden.
                    db.execute(
                        "INSERT INTO plugin_data VALUES('maka.baka','profile',?1,2,NULL)",
                        [format!("{prefix}_watch/{restored}")],
                    )
                    .unwrap();
                    put(
                        format!("cursor/maka://root/{}/session/{restored}", root.root_id()),
                        json!({"mode":"delegated","queueRevision":0}),
                    );
                }
                if matches!(group, GroupDetach::Frozen | GroupDetach::FrozenUserArchived) {
                    let at = db
                        .query_row(
                            "SELECT max(f.at) FROM agent_runs r JOIN agent_facts f ON f.run=r.run WHERE r.session=?1",
                            [manager],
                            |r| r.get(0),
                        )
                        .unwrap();
                    let frozen = freeze_session_sync(&db, &owner, manager, at).unwrap();
                    assert!(matches!(frozen, FreezeOutcome::Frozen { .. }), "{frozen:?}");
                }
            }
            revert_room_agent_migration(&db);
            db.execute_batch("DROP INDEX agent_queue_items_interrupted_run;")
                .unwrap();
            db.execute(
                "UPDATE plugin_data SET value_json='{}' WHERE package_id='maka.baka' AND scope_id='profile' AND key GLOB ?1",
                [format!("{prefix}_former/*")],
            ).unwrap();
            for id in [taken, detached, grouped] {
                db.execute(
                    "DELETE FROM plugin_data WHERE package_id='maka.baka' AND scope_id='profile' AND key=?1",
                    [format!("{prefix}_chat/{id}")],
                ).unwrap();
            }
            db.execute(
                "DELETE FROM _sqlx_migrations WHERE version IN (118,120,121,122,129)",
                [],
            )
            .unwrap();
        }

        let mut host = Host::spawn_command(build_command(&bin, &dirs), &dirs.root).unwrap();
        let (client, _) = host.ready().await.unwrap();
        let agent = async |method: &str, input: Value| {
            call(&client, "agent", method, input, Attachments::new()).await
        };
        if group == GroupDetach::FrozenUserArchived {
            let row = agent("observe", json!({"sessionId":grouped})).await;
            assert_eq!(row["session"]["archived"], true);
            assert_eq!(row["session"]["bakaChat"], true);
            change(&client, grouped, "restore").await;
        }
        assert_eq!(room_revision(), before + 1);
        let work = agent("bakaWorkItems", json!({})).await;
        assert_eq!(work["sessionId"], manager);
        let items = work["items"].as_array().unwrap();
        assert_eq!(items.len(), if projected { 2 } else { 0 }, "{work}");
        if projected {
            let item = |id: &str| {
                items
                    .iter()
                    .find(|item| item["members"][0]["sessionId"] == id)
                    .unwrap()
            };
            assert_eq!(item(pending)["bucket"], "done");
            let legacy = item(ordinary);
            assert_eq!(legacy["bucket"], "done");
            assert_eq!(legacy["title"], "Previously accepted");
            assert_eq!(legacy["statusOverride"], Value::Null);
        }
        let children = agent(
            "list",
            json!({"kind":"agent","filter":"all","rootsOnly":false,"position":{"kind":"start"},
                   "scope":{"kind":"children","sessionId":manager}}),
        )
        .await;
        let children = children["sessions"].as_array().unwrap();
        assert!(children.iter().all(|s| s["id"] != *old));
        assert!(children.iter().any(|s| s["id"] == *detached));
        assert!(children.iter().any(|s| s["id"] == *restored));
        let roots = agent(
            "list",
            json!({
                "kind":"agent","filter":"all","rootsOnly":true,"position":{"kind":"start"}
            }),
        )
        .await;
        let roots = roots["sessions"].as_array().unwrap();
        assert!(
            roots
                .iter()
                .all(|s| s["id"] != *grandchild && s["id"] != *former)
        );
        assert!(roots.iter().any(|s| s["id"] == *ordinary));
        assert!(roots.iter().any(|s| s["id"] == *pinned));
        assert!(roots.iter().any(|s| s["id"] == *taken));
        for id in [taken, detached] {
            assert!(
                roots
                    .iter()
                    .any(|s| s["id"] == *id && s["bakaChat"] == true),
                "{id}: {roots:?}"
            );
        }
        assert!(
            roots
                .iter()
                .any(|s| s["id"] == *pinned && s["bakaChat"] == false)
        );
        assert!(
            children
                .iter()
                .any(|s| s["id"] == *restored && s["bakaChat"] == false)
        );
        if version == 117 {
            assert!(
                roots
                    .iter()
                    .any(|s| s["id"] == *grouped && s["bakaChat"] == true),
                "{grouped}"
            );
            assert!(
                roots
                    .iter()
                    .any(|s| s["id"] == *new_child && s.get("bakaChat").is_none()),
                "{new_child}"
            );
            for id in [grouped, new_child] {
                assert!(roots.iter().any(|s| s["id"] == *id), "{id}");
            }
        }
        for filter in ["all", "active_or_unread", "archived"] {
            let page = agent("list", json!({"filter":filter,"position":{"kind":"start"}})).await;
            let rows = page["sessions"].as_array().unwrap();
            let has = |id: &String| rows.iter().any(|s| s["id"] == *id);
            for id in [old, former, grandchild, empty] {
                assert_eq!(has(id), filter == "archived", "v{version} {filter} {id}");
                if filter == "archived" {
                    let row = rows.iter().find(|s| s["id"] == *id).unwrap();
                    assert_eq!(row["hasUnread"], false);
                    assert_eq!(row["lastReadMessageId"], row["tailMessageId"]);
                    if id == empty {
                        assert_eq!(row["lastRunTerminal"], "failed");
                        assert_eq!(row["tailMessageId"], Value::Null);
                    }
                }
            }
            for id in [
                ordinary, detached, restored, pending, parent, pinned, new_child, grouped, taken,
            ] {
                assert_eq!(has(id), filter != "archived", "v{version} {filter} {id}");
            }
        }
        let sent = agent(
            "send",
            json!({
                "sessionId":manager, "message":"after upgrade", "backend":backend
            }),
        )
        .await;
        wait_run_completed(&client, manager, sent["messageId"].as_str().unwrap()).await;
        let requests = server.recorded_requests();
        let prompt = requests.last().unwrap().raw_body["messages"].to_string();
        assert!(prompt.contains("after upgrade"), "{prompt}");
        assert!(!prompt.contains(old), "{prompt}");
        assert_eq!(prompt.contains("<work_facts_delta>"), projected, "{prompt}");
        assert_eq!(prompt.contains(pending), projected, "{prompt}");
        host.cleanup().await.unwrap();
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upgrade_v115_v20_legacy_bot_to_baka_in_place() {
    let bin = maka_binary();
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let dirs = EnvDirs::in_base(&base);
    dirs.prepare();

    let server = start_baka_choices_compat_mock(Arc::new(std::sync::OnceLock::new())).await;
    let mock_url = server.base_url();

    // 1. Boot Host once to initialize baseline schema + bundled applications, configure a mock
    //    provider, open Baka, and execute TWO real consecutive turns (Run 1 -> Run 2) so the DB
    //    contains authentic RunSpecs, RunInputs, consumed queue events, RequestSources, and facts.
    let (mut seed_host, client, connection_id) = seed_baka_host(&bin, &dirs, &mock_url).await;
    let (baka_session, prefix, worker_session) = {
        let prefs = call(
            &client,
            "settings",
            "assistantPreferences",
            json!({}),
            Attachments::new(),
        )
        .await;
        let mem_off = call(
            &client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": prefs["revision"],
                "mutation": {
                    "kind": "memory",
                    "value": { "enabled": false, "agentReadEnabled": false }
                }
            }),
            Attachments::new(),
        )
        .await;
        let saved_pref = call(
            &client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": mem_off["revision"],
                "mutation": { "kind": "baka_choice_auto_expire", "value": "24h" }
            }),
            Attachments::new(),
        )
        .await;
        assert!(saved_pref["revision"].is_u64(), "{saved_pref}");

        let opened = call(&client, "agent", "openBaka", json!({}), Attachments::new()).await;
        assert_eq!(opened["kind"], "opened", "{opened}");
        let session = opened["sessionId"]
            .as_str()
            .expect("seed baka sessionId")
            .to_owned();
        let prefix = session
            .rfind('_')
            .map(|idx| format!("{}_", &session[..idx]))
            .unwrap_or_default();

        for prompt in ["turn 1 seed message", "turn 2 follow-up message"] {
            let sent = call(
                &client,
                "agent",
                "send",
                json!({
                    "sessionId": session,
                    "message": prompt,
                    "backend": {
                        "kind": "model",
                        "connectionId": connection_id,
                        "modelId": "gpt-4.1",
                        "thinkingLevel": null
                    }
                }),
                Attachments::new(),
            )
            .await;
            let msg_id = sent["messageId"].as_str().expect("seed messageId");
            wait_run_completed(&client, &session, msg_id).await;
        }
        let worker = call(
            &client,
            "agent",
            "create",
            json!({
                "workspace": { "kind": "directory", "path": dirs.workspace },
                "title": "worker-legacy-1",
                "labels": []
            }),
            Attachments::new(),
        )
        .await;
        let worker_session = worker["session"]["id"]
            .as_str()
            .expect("seed worker sessionId")
            .to_owned();
        (session, prefix, worker_session)
    };
    drop(client);
    seed_host.cleanup().await.expect("seed Host cleanup");
    remove_fixture_control(&dirs.root).await;

    let former_session = format!("{prefix}former-legacy-baka-1");
    let alt_prefix = "ma_0000000000000000000000000000000000000000000000000000000000000001_";
    let alt_session = format!("{alt_prefix}alt-baka-1");
    let worker_run = Uuid::new_v4().to_string();
    let user_sv_json = json!({
        "isBot": true,
        "dismissedBy": "bot",
        "botOutboxSequence": 99
    });
    let user_sv_cid_before: i64;

    // 2. Rewind runtime-rust.sqlite to authentic pre-v115 state and configuration-rust.sqlite to
    //    pre-v20 state: mutate Run 1's real RunInput/queue/facts to legacy bot_worker + bot/1
    //    quotes, re-chain prefix_digest + Run 2's RequestSource cuts, seed plugin_data, scheduler,
    //    untouched agent_session_values, channel_outbox (including interaction:%), and runtime_policy.
    {
        let runtime_db = dirs.root.join("runtime-rust.sqlite");
        let conn = Connection::open(&runtime_db).expect("open runtime-rust.sqlite");
        maka_event_log::content::register_sql_functions(&conn).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();

        // Move existing maka.baka plugin_data rows back to legacy maka.bot keys.
        conn.execute(
            "UPDATE plugin_data
             SET package_id = 'maka.bot',
                 key = CASE
                     WHEN key = 'baka' THEN 'bot'
                     WHEN key LIKE '%_baka' THEN substr(key, 1, length(key) - 4) || 'bot'
                     ELSE key
                 END
             WHERE package_id = 'maka.baka'",
            [],
        )
        .unwrap();

        let now_ms: i64 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let put_pd = |pkg: &str, key: &str, val: Value| {
            conn.execute(
                "INSERT OR REPLACE INTO plugin_data(package_id, scope_id, key, revision, value_json)
                 VALUES (?1, 'profile', ?2, 1, ?3)",
                params![pkg, key, val.to_string()],
            )
            .unwrap();
        };

        put_pd(
            "maka.bot",
            &format!("{prefix}former/{former_session}"),
            json!({"retiredAt": now_ms}),
        );
        put_pd(
            "maka.bot",
            &format!("{alt_prefix}bot"),
            json!({"sessionId": alt_session}),
        );
        put_pd(
            "maka.bot",
            &format!("{alt_prefix}former/{alt_session}"),
            json!({"retiredAt": now_ms}),
        );
        put_pd(
            "maka.bot",
            &format!("{prefix}watch/{worker_session}"),
            json!({"notified": worker_run}),
        );
        put_pd(
            "maka.bot",
            &format!("{prefix}outbox/{baka_session}/read"),
            json!({"through": 1}),
        );
        put_pd(
            "maka.bot",
            &format!("{prefix}outbox/{baka_session}/open_choices"),
            json!({
                "items": [{
                    "sequence": 1,
                    "at": now_ms,
                    "choices": {
                        "id": "legacy_open",
                        "prompt": "Proceed?",
                        "mode": "single",
                        "options": [{"id": "yes", "label": "Yes"}]
                    }
                }]
            }),
        );
        put_pd(
            "maka.bot",
            &format!("{prefix}outbox/{baka_session}/head"),
            json!({
                "through": 2,
                "choiceResolution": {
                    "revision": 1,
                    "sequence": 2,
                    "choiceId": "legacy_closed",
                    "resolution": {
                        "selectedOptionIds": [],
                        "selectedLabels": [],
                        "resolvedAt": now_ms,
                        "dismissedBy": "bot"
                    }
                },
                "choiceResolutions": [{
                    "revision": 1,
                    "sequence": 2,
                    "choiceId": "legacy_closed",
                    "resolution": {
                        "selectedOptionIds": [],
                        "selectedLabels": [],
                        "resolvedAt": now_ms,
                        "dismissedBy": "bot"
                    }
                }]
            }),
        );
        put_pd(
            "maka.bot",
            &format!("{prefix}outbox/{baka_session}/message/00000000000000000001"),
            json!({
                "sequence": 1,
                "messageId": "legacy-msg-1",
                "index": 0,
                "text": "Legacy open choice",
                "workerSessionId": worker_session,
                "at": now_ms,
                "choices": {
                    "id": "legacy_open",
                    "prompt": "Proceed?",
                    "mode": "single",
                    "options": [{"id": "yes", "label": "Yes"}]
                }
            }),
        );
        put_pd(
            "maka.bot",
            &format!("{prefix}outbox/{baka_session}/message/00000000000000000002"),
            json!({
                "sequence": 2,
                "messageId": "legacy-msg-2",
                "index": 0,
                "text": "Legacy closed choice",
                "at": now_ms,
                "choices": {
                    "id": "legacy_closed",
                    "prompt": "Closed?",
                    "mode": "single",
                    "options": [{"id": "ok", "label": "Ok"}],
                    "resolution": {
                        "selectedOptionIds": [],
                        "selectedLabels": [],
                        "resolvedAt": now_ms,
                        "dismissedBy": "bot"
                    }
                }
            }),
        );
        put_pd(
            "maka.agent.scheduler",
            "discovery/active",
            json!({
                "fire_id": "f-legacy-1",
                "task_id": "legacy-1",
                "bot": baka_session,
                "worker": worker_session,
                "request": "r-legacy-1"
            }),
        );
        put_pd(
            "maka.agent.scheduler",
            "task:legacy-1",
            json!({
                "id": "legacy-1",
                "pauseSource": "bot"
            }),
        );

        // Seed user Code Mode agent_session_values row (must remain untouched byte-for-byte).
        let sv_bytes = serde_json::to_vec(&user_sv_json).unwrap();
        let sv_sha = format!("sha256:{}", hex::encode(Sha256::digest(&sv_bytes)));
        user_sv_cid_before = maka_event_log::content::put(&conn, &sv_sha, &sv_bytes).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO agent_session_values(session, key, value_content_id, fact_id)
             VALUES (?1, 'telegram_bot_meta', ?2, 'f-user-sv')",
            params![&baka_session, user_sv_cid_before],
        )
        .unwrap();

        // Rewind the REAL Run 1 RunInput, RunSpec, consumed queue event, and Run 1->Run 2 causal chain
        // into authentic pre-cutover format (origin.kind = "bot_worker", quote sourceMessageId = "bot/1").
        let read_blob = |cid: i64| -> Vec<u8> {
            use std::io::Read;
            let mut r = maka_event_log::content::open_by_id(&conn, cid).unwrap();
            let mut out = Vec::new();
            r.read_to_end(&mut out).unwrap();
            out
        };
        let put_json = |val: &Value| -> (i64, String, u64) {
            let bytes = serde_json::to_vec(val).unwrap();
            let sha = format!("sha256:{}", hex::encode(Sha256::digest(&bytes)));
            let cid = maka_event_log::content::put(&conn, &sha, &bytes).unwrap();
            (cid, sha, bytes.len() as u64)
        };

        let (ns_id, owner_json): (i64, String) = conn
            .query_row(
                "SELECT id, owner FROM agent_namespaces WHERE session = ?1 LIMIT 1",
                [&baka_session],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let owner: maka_agent_facts::durable::RunOwner = serde_json::from_str(&owner_json).unwrap();

        // Find Run 1 (earliest run_admitted in baka_session).
        let (run1_id, run1_spec_cid): (String, i64) = conn
            .query_row(
                "SELECT h.run, r.spec_content_id
                 FROM agent_session_history h
                 JOIN agent_run_specs r ON r.run = h.run
                 WHERE h.namespace_id = ?1 AND h.kind = 'run_admitted'
                 ORDER BY h.sequence ASC LIMIT 1",
                [ns_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let mut run1_spec: Value = serde_json::from_slice(&read_blob(run1_spec_cid)).unwrap();
        let old_input_sha = run1_spec["input"]["digest"].as_str().unwrap().to_owned();
        let old_input_cid: i64 = conn
            .query_row(
                "SELECT id FROM contents WHERE content_sha256 = ?1",
                [&old_input_sha],
                |r| r.get(0),
            )
            .unwrap();
        let mut run1_input: Value = serde_json::from_slice(&read_blob(old_input_cid)).unwrap();
        let legacy_quote = json!([{ "sourceMessageId": "bot/1", "text": "legacy bot quote" }]);
        run1_input["content"]["quotes"] = legacy_quote.clone();
        if let Some(arr) = run1_input["source_messages"].as_array_mut() {
            for msg in arr {
                msg["origin"] = json!({"kind": "bot_worker", "sessionId": worker_session});
                msg["content"]["quotes"] = legacy_quote.clone();
                msg["unprepared_content"]["quotes"] = legacy_quote.clone();
            }
        }
        let (new_input_cid, new_input_sha, new_input_bytes) = put_json(&run1_input);
        run1_spec["input"] = json!({"digest": new_input_sha, "bytes": new_input_bytes});
        let (new_spec_cid, new_spec_sha, new_spec_bytes) = put_json(&run1_spec);

        conn.execute(
            "UPDATE agent_run_specs SET spec_content_id = ?1 WHERE run = ?2",
            params![new_spec_cid, &run1_id],
        )
        .unwrap();
        let rewind_ref = |run: &str, old_cid: i64, new_cid: i64| {
            conn.execute(
                "INSERT OR IGNORE INTO agent_content_pins(run, content_id) VALUES (?1, ?2)",
                params![run, new_cid],
            )
            .unwrap();
            conn.execute(
                "UPDATE OR IGNORE agent_history_content_refs SET content_id = ?1 WHERE run = ?2 AND content_id = ?3",
                params![new_cid, run, old_cid],
            )
            .unwrap();
        };
        rewind_ref(&run1_id, old_input_cid, new_input_cid);
        rewind_ref(&run1_id, run1_spec_cid, new_spec_cid);
        conn.execute(
            "UPDATE agent_recall_messages SET origin_json = ?1 WHERE namespace_id = ?2 AND run = ?3",
            params![
                json!({"kind": "bot_worker", "sessionId": worker_session}).to_string(),
                ns_id,
                &run1_id
            ],
        )
        .unwrap();

        // Also rewind Run 1's consumed queue event (PreparedRequest.source + spec.input + pins)
        let mut q_stmt = conn
            .prepare(
                "SELECT rowid, body_content_id FROM agent_queue_events
                 WHERE session = ?1 ORDER BY revision ASC",
            )
            .unwrap();
        let q_rows: Vec<(i64, i64)> = q_stmt
            .query_map([&baka_session], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        drop(q_stmt);
        for (q_rowid, q_cid) in q_rows {
            let mut ev: Value = serde_json::from_slice(&read_blob(q_cid)).unwrap();
            if ev
                .pointer("/edit/request/spec/input/digest")
                .and_then(Value::as_str)
                == Some(old_input_sha.as_str())
            {
                let req_id = ev
                    .pointer("/edit/request/id")
                    .and_then(Value::as_str)
                    .unwrap()
                    .to_owned();
                if let Some(src_sha) = ev
                    .pointer("/edit/request/source/digest")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                {
                    let src_cid: i64 = conn
                        .query_row(
                            "SELECT id FROM contents WHERE content_sha256 = ?1",
                            [&src_sha],
                            |r| r.get(0),
                        )
                        .unwrap();
                    let mut src_val: Value = serde_json::from_slice(&read_blob(src_cid)).unwrap();
                    src_val["origin"] = json!({"kind": "bot_worker", "sessionId": worker_session});
                    src_val["content"]["quotes"] = legacy_quote.clone();
                    src_val["unprepared_content"]["quotes"] = legacy_quote.clone();
                    let (new_src_cid, new_src_sha, new_src_bytes) = put_json(&src_val);
                    ev["edit"]["request"]["source"] =
                        json!({"digest": new_src_sha, "bytes": new_src_bytes});
                    conn.execute(
                        "INSERT OR IGNORE INTO agent_queue_content_pins(session, request, content_id)
                         VALUES (?1, ?2, ?3)",
                        params![&baka_session, &req_id, new_src_cid],
                    )
                    .unwrap();
                }
                ev["edit"]["request"]["spec"]["input"] =
                    json!({"digest": new_input_sha, "bytes": new_input_bytes});
                conn.execute(
                    "INSERT OR IGNORE INTO agent_queue_content_pins(session, request, content_id)
                     VALUES (?1, ?2, ?3)",
                    params![&baka_session, &req_id, new_input_cid],
                )
                .unwrap();
                let (new_q_cid, _, _) = put_json(&ev);
                conn.execute(
                    "UPDATE agent_queue_events SET body_content_id = ?1 WHERE rowid = ?2",
                    params![new_q_cid, q_rowid],
                )
                .unwrap();
            }
        }

        // Re-chain Run 1 -> Run 2 facts, RequestSources, RequestSpecs, and prefix_digest to the
        // exact valid pre-115 causal state so v115 must cascade them back forward!
        let mut h_stmt = conn
            .prepare(
                "SELECT h.sequence, h.run, h.kind, f.body_content_id, b.content_sha256
                 FROM agent_session_history h
                 JOIN agent_facts f ON f.sequence = h.sequence
                 JOIN contents b ON b.id = f.body_content_id
                 WHERE h.namespace_id = ?1
                 ORDER BY h.sequence ASC",
            )
            .unwrap();
        let hist_rows: Vec<(i64, String, String, i64, String)> = h_stmt
            .query_map([ns_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        drop(h_stmt);

        let sha_json = |val: &Value| -> String {
            let bytes = serde_json::to_vec(val).unwrap();
            format!("sha256:{}", hex::encode(Sha256::digest(&bytes)))
        };
        let mut prefix = sha_json(&json!(["maka.session-history.v1", &owner, &baka_session]));
        let mut prefix_by_seq: BTreeMap<u64, String> = BTreeMap::new();
        for (seq, run_id, kind, f_cid, orig_f_sha) in hist_rows {
            let mut final_f_sha = orig_f_sha;
            if kind == "run_admitted" && run_id == run1_id {
                let mut f_val: Value = serde_json::from_slice(&read_blob(f_cid)).unwrap();
                f_val["fact"]["spec"] = json!({"digest": new_spec_sha, "bytes": new_spec_bytes});
                let (nf_cid, nf_sha, _) = put_json(&f_val);
                conn.execute(
                    "UPDATE agent_facts SET body_content_id = ?1 WHERE sequence = ?2",
                    params![nf_cid, seq],
                )
                .unwrap();
                final_f_sha = nf_sha;
            } else if kind == "step_prepared" {
                let mut f_val: Value = serde_json::from_slice(&read_blob(f_cid)).unwrap();
                let req_sha = f_val["fact"]["request"]["digest"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                let req_cid: i64 = conn
                    .query_row(
                        "SELECT id FROM contents WHERE content_sha256 = ?1",
                        [&req_sha],
                        |r| r.get(0),
                    )
                    .unwrap();
                let mut req_val: Value = serde_json::from_slice(&read_blob(req_cid)).unwrap();
                let sc_sha = req_val["sourceCapture"]["digest"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                let sc_cid: i64 = conn
                    .query_row(
                        "SELECT id FROM contents WHERE content_sha256 = ?1",
                        [&sc_sha],
                        |r| r.get(0),
                    )
                    .unwrap();
                let mut sc_val: Value = serde_json::from_slice(&read_blob(sc_cid)).unwrap();
                let mut sc_changed = false;
                for field in ["cut", "current"] {
                    if let Some(tseq) = sc_val[field]["throughSequence"].as_u64()
                        && tseq > 0
                        && let Some(d) = prefix_by_seq.get(&tseq)
                        && sc_val[field]["digest"].as_str() != Some(d.as_str())
                    {
                        sc_val[field]["digest"] = Value::String(d.clone());
                        sc_changed = true;
                    }
                }
                if sc_changed {
                    let (nsc_cid, nsc_sha, nsc_bytes) = put_json(&sc_val);
                    req_val["sourceCapture"] = json!({"digest": nsc_sha, "bytes": nsc_bytes});
                    req_val["sourceDigest"] = sc_val["cut"]["digest"].clone();
                    let (nreq_cid, nreq_sha, nreq_bytes) = put_json(&req_val);
                    conn.execute(
                        "UPDATE agent_request_specs SET content_id = ?1 WHERE step = ?2",
                        params![nreq_cid, req_val["step"].as_str().unwrap()],
                    )
                    .unwrap();
                    rewind_ref(&run_id, sc_cid, nsc_cid);
                    rewind_ref(&run_id, req_cid, nreq_cid);
                    f_val["fact"]["request"] = json!({"digest": nreq_sha, "bytes": nreq_bytes});
                    let (nf_cid, nf_sha, _) = put_json(&f_val);
                    conn.execute(
                        "UPDATE agent_facts SET body_content_id = ?1 WHERE sequence = ?2",
                        params![nf_cid, seq],
                    )
                    .unwrap();
                    final_f_sha = nf_sha;
                }
            }
            prefix = sha_json(&json!([
                "maka.session-history.fact.v1",
                &prefix,
                seq as u64,
                &final_f_sha
            ]));
            prefix_by_seq.insert(seq as u64, prefix.clone());
            let encoded = hex::decode(prefix.strip_prefix("sha256:").unwrap()).unwrap();
            conn.execute(
                "UPDATE agent_session_history SET prefix_digest = ?1 WHERE namespace_id = ?2 AND sequence = ?3",
                params![&encoded[..], ns_id, seq],
            )
            .unwrap();
        }
        if let Some((&last_seq, last_digest)) = prefix_by_seq.iter().next_back() {
            conn.execute(
                "UPDATE agent_recall_heads SET sequence = ?1, digest = ?2 WHERE owner = ?3 AND session = ?4",
                params![last_seq as i64, last_digest, &owner_json, &baka_session],
            )
            .unwrap();
        }

        // Revert application_sources.input_json "baka":true -> "bot":true.
        conn.execute(
            r#"UPDATE application_sources
             SET input_json = replace(input_json, '"baka":true', '"bot":true')
             WHERE instr(input_json, '"baka":true') > 0"#,
            [],
        )
        .unwrap();

        revert_room_agent_migration(&conn);
        conn.execute_batch("DROP INDEX agent_queue_items_interrupted_run;")
            .unwrap();
        // Replay both data upgrades over the legacy outbox.
        conn.execute(
            "DELETE FROM _sqlx_migrations WHERE version IN (115, 116, 117, 118, 120, 121, 122)",
            [],
        )
        .unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    }

    {
        let cfg_db = dirs.root.join("configuration-rust.sqlite");
        let conn = Connection::open(&cfg_db).expect("open configuration-rust.sqlite");
        conn.execute_batch(
            "ALTER TABLE channel_outbox RENAME COLUMN baka_session_id TO bot_session_id;
             ALTER TABLE channel_outbox RENAME COLUMN baka_outbox_sequence TO bot_outbox_sequence;",
        )
        .unwrap();
        let now_ms: i64 = 1_770_000_000_000;
        conn.execute(
            r#"INSERT INTO channel_accounts(
                id, deployment, installation, provider_package, revision, generation,
                channel_kind, enabled, config, deleted, status, updated_at
             ) VALUES (
                'ch-legacy-1', 'local', '{"instance":[]}', 'maka.channel-telegram',
                1, 1, 'telegram', 1, '{}', 0, 'stopped', ?1
             )"#,
            params![now_ms],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel_outbox(
                account_id, generation, inbox_sequence, bot_session_id, bot_outbox_sequence,
                chunk_index, conversation_id, sender_id, reply_target, text, status,
                attempts, next_attempt_at, updated_at
             ) VALUES
             ('ch-legacy-1', 1, NULL, 'interaction:legacy-req-1', 1, 0, 'c1', 'u1', '{}', 'prompt', 'pending', 0, 0, ?1),
             ('ch-legacy-1', 1, NULL, ?2, 2, 0, 'c1', 'u1', '{}', 'proactive', 'pending', 0, 0, ?1)",
            params![now_ms, baka_session],
        )
        .unwrap();
        let updated_policy = conn
            .execute(
                "UPDATE runtime_policy
                 SET document = json_set(
                     json_remove(document, '$.policy.bakaChoiceAutoExpire'),
                     '$.policy.botChoiceAutoExpire',
                     '24h'
                 )",
                [],
            )
            .unwrap();
        assert_eq!(
            updated_policy, 1,
            "expected runtime_policy row to downgrade"
        );
        conn.execute_batch(
            "DROP TABLE baka_appearance; DELETE FROM _sqlx_migrations WHERE version IN (20, 21);",
        )
        .unwrap();
    }

    // 3. First boot on downgraded root: runs 0115 + 0020 in place, serves live Baka RPCs,
    //    reads migrated Run 1/Run 2 history, and executes live Run 3 continuation!
    let appearance = json!({
        "displayName": "River",
        "showCapsuleAvatar": false,
        "avatar": {"kind": "preset", "shape": "sprout", "color": "sky"}
    });
    let mut host1 = Host::spawn_command(build_command(&bin, &dirs), &dirs.root)
        .unwrap_or_else(|e| panic!("spawn upgraded Host 1 {}: {e}", bin.display()));
    {
        let (client, _) = host1.ready().await.expect("upgraded Host 1 ready");

        let opened = call(&client, "agent", "openBaka", json!({}), Attachments::new()).await;
        assert_eq!(opened["kind"], "opened", "{opened}");
        assert_eq!(opened["sessionId"].as_str(), Some(baka_session.as_str()));

        let worker = call(
            &client,
            "agent",
            "observe",
            json!({ "sessionId": worker_session }),
            Attachments::new(),
        )
        .await;
        assert_eq!(worker["session"]["id"], worker_session, "{worker}");

        let work = call(
            &client,
            "agent",
            "bakaWorkItems",
            json!({}),
            Attachments::new(),
        )
        .await;
        assert_eq!(work["sessionId"], baka_session, "{work}");
        let items = work["items"].as_array().expect("upgraded work items");
        assert_eq!(items.len(), 1, "{work}");
        let item = &items[0];
        let root = maka_event_log::root::resolve(&dirs.root).expect("upgraded Root");
        let root_id = root.root_id();
        assert_eq!(
            item["id"],
            format!("maka://root/{root_id}/session/{worker_session}"),
            "{item}"
        );
        assert_eq!(item["mode"], "delegated", "{item}");
        let members = item["members"].as_array().expect("upgraded work members");
        assert_eq!(members.len(), 1, "{item}");
        assert_eq!(members[0]["rootId"], root_id, "{item}");
        assert_eq!(members[0]["sessionId"], worker_session, "{item}");
        assert_eq!(members[0]["archived"], false, "{item}");
        assert_eq!(members[0]["adopted"], false, "{item}");

        let outbox = call(
            &client,
            "agent",
            "bakaOutbox",
            json!({ "sessionId": baka_session, "after": 0, "limit": 20 }),
            Attachments::new(),
        )
        .await;
        assert_eq!(outbox["isBaka"], json!(true), "{outbox}");
        assert_eq!(outbox["through"].as_u64(), Some(2), "{outbox}");
        assert_eq!(outbox["readThrough"].as_u64(), Some(1), "{outbox}");
        let msgs = outbox["messages"].as_array().expect("messages");
        assert_eq!(msgs.len(), 2, "{outbox}");
        assert_eq!(msgs[0]["text"], "Legacy open choice");
        assert!(
            outbox.get("firstUnreadWorkerSequence").is_none(),
            "{outbox}"
        );
        assert!(msgs[0].get("workerSessionId").is_none(), "{outbox}");
        assert!(
            msgs.iter().all(|m| m.get("workerResult").is_none()),
            "{outbox}"
        );
        assert_eq!(
            msgs[1]["choices"]["resolution"]["dismissedBy"],
            json!("baka"),
            "dismissedBy must be upgraded from bot to baka: {outbox}"
        );
        assert_eq!(
            outbox["choiceResolution"]["resolution"]["dismissedBy"],
            json!("baka"),
            "{outbox}"
        );

        let dismissed = call(
            &client,
            "agent",
            "dismissBakaChoice",
            json!({
                "sessionId": baka_session,
                "sequence": 1,
                "choiceId": "legacy_open"
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(dismissed["kind"], "dismissed", "{dismissed}");

        let marked = call(
            &client,
            "agent",
            "markBakaRead",
            json!({ "sessionId": baka_session, "through": 2 }),
            Attachments::new(),
        )
        .await;
        assert_eq!(marked["readThrough"].as_u64(), Some(2), "{marked}");

        let prefs = call(
            &client,
            "settings",
            "assistantPreferences",
            json!({}),
            Attachments::new(),
        )
        .await;
        assert_eq!(
            prefs["bakaChoiceAutoExpire"],
            json!("24h"),
            "botChoiceAutoExpire must upgrade to bakaChoiceAutoExpire: {prefs}"
        );

        assert_eq!(
            prefs["bakaAppearance"],
            json!({"showCapsuleAvatar":true,"avatar":{"kind":"preset","shape":"classic","color":"sky"}})
        );
        let changed = call(
            &client,
            "settings",
            "updateAssistantPreferences",
            json!({
                "expectedRevision": prefs["revision"],
                "mutation":{"kind":"baka_appearance", "bakaAppearance":appearance}
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(changed["kind"], "committed", "{changed}");

        // Read history over upgraded Run 1 (bot_worker -> baka_worker, bot/1 -> baka/1) & Run 2,
        // then run live Run 3 continuation to prove validate_cut() + queue matches_run_input() pass!
        let chat_history = call(
            &client,
            "agent",
            "history",
            json!({ "sessionId": baka_session, "position": { "kind": "tail" }, "view": "chat" }),
            Attachments::new(),
        )
        .await;
        let chat_str = chat_history.to_string();
        assert!(
            chat_str.contains(&worker_session) && !chat_str.contains("bot_worker"),
            "chat history should fold migrated BakaWorker under reportedWorker: {chat_str}"
        );

        let conv_history = call(
            &client,
            "agent",
            "history",
            json!({ "sessionId": baka_session, "position": { "kind": "tail" }, "view": "conversation" }),
            Attachments::new(),
        )
        .await;
        let conv_str = conv_history.to_string();
        assert!(
            conv_str.contains("baka_worker") && !conv_str.contains("bot_worker"),
            "conversation history should decode migrated baka_worker origin: {conv_str}"
        );
        assert!(
            conv_str.contains("baka/1"),
            "conversation history should decode migrated baka/1 quote: {conv_str}"
        );

        let sent3 = call(
            &client,
            "agent",
            "send",
            json!({
                "sessionId": baka_session,
                "message": "turn 3 post-upgrade continuation",
                "backend": {
                    "kind": "model",
                    "connectionId": connection_id,
                    "modelId": "gpt-4.1",
                    "thinkingLevel": null
                }
            }),
            Attachments::new(),
        )
        .await;
        let msg3_id = sent3["messageId"].as_str().expect("run 3 messageId");
        wait_run_completed(&client, &baka_session, msg3_id).await;
    }
    host1.cleanup().await.expect("upgraded Host 1 cleanup");
    remove_fixture_control(&dirs.root).await;

    let ledgers1 = verify_sqlite_integrity_and_migrations(&dirs.root);
    assert!(ledgers1["runtime-rust.sqlite"].contains(&115));
    assert!(ledgers1["runtime-rust.sqlite"].contains(&116));
    assert!(ledgers1["configuration-rust.sqlite"].contains(&20));
    {
        let cfg = Connection::open(dirs.root.join("configuration-rust.sqlite")).unwrap();
        let interaction_val: String = cfg
            .query_row(
                "SELECT baka_session_id FROM channel_outbox WHERE baka_outbox_sequence = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            interaction_val, "interaction:legacy-req-1",
            "v20 must preserve interaction:% value verbatim in baka_session_id"
        );
        let rt = Connection::open(dirs.root.join("runtime-rust.sqlite")).unwrap();
        let sv_cid_after: i64 = rt
            .query_row(
                "SELECT value_content_id FROM agent_session_values WHERE session = ?1 AND key = 'telegram_bot_meta'",
                [&baka_session],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            sv_cid_after, user_sv_cid_before,
            "v115 must never mutate user Code Mode agent_session_values"
        );
    }

    // 4. Second boot on the same upgraded root (idempotency check).
    let mut host2 = Host::spawn_command(build_command(&bin, &dirs), &dirs.root)
        .unwrap_or_else(|e| panic!("spawn upgraded Host 2 {}: {e}", bin.display()));
    {
        let (client, _) = host2.ready().await.expect("upgraded Host 2 ready");
        let prefs = call(
            &client,
            "settings",
            "assistantPreferences",
            json!({}),
            Attachments::new(),
        )
        .await;
        assert_eq!(prefs["bakaAppearance"], appearance);
        assert_eq!(prefs["bakaChoiceAutoExpire"], "24h");
        let opened = call(&client, "agent", "openBaka", json!({}), Attachments::new()).await;
        assert_eq!(opened["sessionId"].as_str(), Some(baka_session.as_str()));
        let outbox = call(
            &client,
            "agent",
            "bakaOutbox",
            json!({ "sessionId": baka_session, "after": 0, "limit": 20 }),
            Attachments::new(),
        )
        .await;
        assert_eq!(outbox["readThrough"].as_u64(), Some(2), "{outbox}");
        assert_eq!(
            outbox["messages"][0]["choices"]["resolution"]["dismissedBy"],
            json!("user"),
            "{outbox}"
        );
    }
    host2.cleanup().await.expect("upgraded Host 2 cleanup");
    remove_fixture_control(&dirs.root).await;
    verify_sqlite_integrity_and_migrations(&dirs.root);
    server.shutdown().await;
}

/// Reverts a live post-cutover Contract/config JSON back into the exact pre-cutover
/// (9662fb50db) schema representation so we can prove v115 migration produces 0 diffs
/// against native `Package::check_exports()`.
fn revert_schema_to_pre_v115(val: &mut Value, in_enum: bool) {
    match val {
        Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for key in keys {
                let old_key = if let Some(rest) = key.strip_prefix("AgentBaka") {
                    Some(format!("AgentBot{rest}"))
                } else {
                    match key.as_str() {
                        "BakaChoiceAutoExpire" => Some("BotChoiceAutoExpire".to_owned()),
                        "bakaChoiceAutoExpire" => Some("botChoiceAutoExpire".to_owned()),
                        "bakaOutboxSequence" => Some("botOutboxSequence".to_owned()),
                        "bakaSessionId" => Some("botSessionId".to_owned()),
                        "isBaka" => Some("isBot".to_owned()),
                        "openBaka" => Some("openBot".to_owned()),
                        "markBakaRead" => Some("markBotRead".to_owned()),
                        "respondBakaChoice" => Some("respondBotChoice".to_owned()),
                        "dismissBakaChoice" => Some("dismissBotChoice".to_owned()),
                        "bakaOutbox" => Some("botOutbox".to_owned()),
                        "watchBakaOutbox" => Some("watchBotOutbox".to_owned()),
                        _ => None,
                    }
                };
                if let Some(k) = old_key
                    && let Some(v) = map.remove(&key)
                {
                    map.insert(k, v);
                }
            }
            for (k, v) in map.iter_mut() {
                if k == "description" {
                    if let Value::String(s) = v {
                        *s = s
                            .replace("created by Baka ", "created by the Bot ")
                            .replace("for Baka to review.", "for the Bot to review.")
                            .replace("openBaka", "openBot")
                            .replace("markBakaRead", "markBotRead")
                            .replace("respondBakaChoice", "respondBotChoice")
                            .replace("dismissBakaChoice", "dismissBotChoice")
                            .replace("watchBakaOutbox", "watchBotOutbox")
                            .replace("bakaOutboxSequence", "botOutboxSequence")
                            .replace("bakaOutbox", "botOutbox")
                            .replace("bakaChoiceAutoExpire", "botChoiceAutoExpire")
                            .replace("Baka", "Bot");
                    }
                    continue;
                }
                let child_enum = in_enum
                    || matches!(
                        k.as_str(),
                        "AgentBotChoiceDismissActor"
                            | "AgentCheckpointContinuationRejection"
                            | "PauseSource"
                            | "dismissedBy"
                            | "pauseSource"
                            | "reason"
                    );
                revert_schema_to_pre_v115(v, child_enum);
            }
        }
        Value::Array(items) => {
            for item in items {
                revert_schema_to_pre_v115(item, in_enum);
            }
        }
        Value::String(s) => {
            if let Some(rest) = s.strip_prefix("#/$defs/AgentBaka") {
                *s = format!("#/$defs/AgentBot{rest}");
            } else if let Some(rest) = s.strip_prefix("AgentBaka") {
                *s = format!("AgentBot{rest}");
            } else {
                match s.as_str() {
                    "#/$defs/BakaChoiceAutoExpire" => {
                        *s = "#/$defs/BotChoiceAutoExpire".to_owned();
                    }
                    "BakaChoiceAutoExpire" => *s = "BotChoiceAutoExpire".to_owned(),
                    "bakaChoiceAutoExpire" => *s = "botChoiceAutoExpire".to_owned(),
                    "baka_choice_auto_expire" => *s = "bot_choice_auto_expire".to_owned(),
                    "bakaOutboxSequence" => *s = "botOutboxSequence".to_owned(),
                    "bakaSessionId" => *s = "botSessionId".to_owned(),
                    "baka_session_id" => *s = "bot_session_id".to_owned(),
                    "isBaka" => *s = "isBot".to_owned(),
                    "baka_worker" => *s = "bot_worker".to_owned(),
                    "baka" if in_enum => *s = "bot".to_owned(),
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

#[test]
fn upgrade_v115_migrated_native_manifests_pass_check_exports() {
    use maka_packages::Package;
    use maka_plugin_core::{contract::Contract, package::Declaration};
    use std::collections::BTreeMap;

    let live_agent_contract = maka_agent_api::contract::contract();
    let live_agent_cfg_val =
        serde_json::to_value(maka_agent_api::contract::configuration_schema()).unwrap();
    let live_settings_contract = maka_settings_native::contract::contract();
    let live_channel_runtime_contract = maka_settings_native::contract::channel_runtime_contract();
    let live_setup_contract = maka_settings_native::contract::setup_contract();
    let live_auth_contract = maka_settings_native::contract::authentication_contract();

    // Build exact pre-115 contracts and agent config schema.
    let mut old_agent_contract = serde_json::to_value(&live_agent_contract).unwrap();
    revert_schema_to_pre_v115(&mut old_agent_contract, false);
    let mut old_agent_cfg = live_agent_cfg_val.clone();
    if let Some(props) = old_agent_cfg
        .get_mut("properties")
        .and_then(Value::as_object_mut)
        && let Some(mut baka_prop) = props.remove("baka")
    {
        revert_schema_to_pre_v115(&mut baka_prop, false);
        props.insert("bot".to_owned(), baka_prop);
    }

    let mut old_settings_contract = serde_json::to_value(&live_settings_contract).unwrap();
    revert_schema_to_pre_v115(&mut old_settings_contract, false);
    let mut old_channel_runtime_contract =
        serde_json::to_value(&live_channel_runtime_contract).unwrap();
    revert_schema_to_pre_v115(&mut old_channel_runtime_contract, false);

    // Sanity check: pre-115 contracts genuinely differ from live contracts.
    assert_ne!(
        old_agent_contract,
        serde_json::to_value(&live_agent_contract).unwrap()
    );
    assert_ne!(
        old_settings_contract,
        serde_json::to_value(&live_settings_contract).unwrap()
    );
    assert_ne!(
        old_channel_runtime_contract,
        serde_json::to_value(&live_channel_runtime_contract).unwrap()
    );

    let make_pkg = |manifest_val: Value| -> Package {
        let bytes = serde_json::to_vec(&manifest_val).unwrap();
        let mut files = BTreeMap::new();
        files.insert(maka_packages::MANIFEST_FILE.to_owned(), bytes);
        Package::new(files).expect("valid package")
    };

    let old_agent_pkg = make_pkg(json!({
        "schemaVersion": 1,
        "id": "maka.agent",
        "displayName": "Agent",
        "application": {
            "host": {
                "implementation": { "kind": "native", "implementation": maka_agent_api::IMPLEMENTATION },
                "configuration": old_agent_cfg,
                "imports": {},
                "exports": {
                    "agent": { "contract": old_agent_contract, "availability": "required" }
                }
            }
        }
    }));

    let old_settings_pkg = make_pkg(json!({
        "schemaVersion": 1,
        "id": "maka.settings",
        "displayName": "Settings",
        "application": {
            "host": {
                "implementation": { "kind": "native", "implementation": "maka.settings.native" },
                "configuration": { "type": "object", "properties": {}, "additionalProperties": false },
                "imports": {},
                "exports": {
                    "settings": { "contract": old_settings_contract, "availability": "required" },
                    "channelRuntime": { "contract": old_channel_runtime_contract, "availability": "required" },
                    "setup": { "contract": serde_json::to_value(&live_setup_contract).unwrap(), "availability": "required" },
                    "authentication": { "contract": serde_json::to_value(&live_auth_contract).unwrap(), "availability": "required" }
                }
            }
        }
    }));

    let old_gateway_pkg = make_pkg(json!({
        "schemaVersion": 1,
        "id": "maka.agent.gateway",
        "displayName": "Agent Gateway",
        "application": {
            "host": {
                "implementation": { "kind": "native", "implementation": "maka.agent.gateway.native" },
                "configuration": { "type": "object", "properties": {}, "additionalProperties": false },
                "imports": {
                    "agent": { "contract": old_agent_contract, "cardinality": { "kind": "one" } }
                },
                "exports": {}
            }
        }
    }));

    let old_baseline_pkg = make_pkg(json!({
        "schemaVersion": 1,
        "id": "maka.product.installation",
        "displayName": "Installation",
        "application": {
            "composition": {
                "parameters": {},
                "imports": {},
                "exports": {},
                "children": {
                    "agent": {
                        "key": Uuid::new_v4(),
                        "package": { "source": "pinned", "package": old_agent_pkg.application_ref() },
                        "usePackage": "host",
                        "configuration": { "values": { "bot": true }, "parameters": {} },
                        "parameters": { "values": {}, "parameters": {} },
                        "bindings": {},
                        "disabled": false,
                        "overrides": []
                    },
                    "settings": {
                        "key": Uuid::new_v4(),
                        "package": { "source": "pinned", "package": old_settings_pkg.application_ref() },
                        "usePackage": "host",
                        "configuration": { "values": {}, "parameters": {} },
                        "parameters": { "values": {}, "parameters": {} },
                        "bindings": {},
                        "disabled": false,
                        "overrides": []
                    },
                    "gateway": {
                        "key": Uuid::new_v4(),
                        "package": { "source": "pinned", "package": old_gateway_pkg.application_ref() },
                        "usePackage": "host",
                        "configuration": { "values": {}, "parameters": {} },
                        "parameters": { "values": {}, "parameters": {} },
                        "bindings": {
                            "agent": [{ "kind": "instance", "path": ["agent"], "export": "agent" }]
                        },
                        "disabled": false,
                        "overrides": []
                    }
                }
            }
        }
    }));

    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    maka_event_log::content::register_sql_functions(&conn).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    let pre: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .copied()
        .filter(|m| m.version < 115)
        .collect();
    maka_event_log::migration::run(&conn, &pre).unwrap();

    let insert_pkg = |c: &rusqlite::Connection, id: &str, pkg: &Package| {
        c.execute(
            "INSERT INTO application_packages(id, revision) VALUES (?1, ?2)",
            rusqlite::params![id, pkg.digest()],
        )
        .unwrap();
        for (path, bytes) in pkg.files() {
            let sha = format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)));
            c.execute(
                "INSERT OR IGNORE INTO contents(content_sha256, payload) VALUES (?1, ?2)",
                rusqlite::params![sha, bytes.as_slice()],
            )
            .unwrap();
            let cid: i64 = c
                .query_row(
                    "SELECT id FROM contents WHERE content_sha256 = ?1",
                    [&sha],
                    |r| r.get(0),
                )
                .unwrap();
            c.execute(
                "INSERT INTO application_package_files(id, revision, path, content_id)
                 VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![id, pkg.digest(), path, cid],
            )
            .unwrap();
        }
    };
    insert_pkg(&conn, "maka.agent", &old_agent_pkg);
    insert_pkg(&conn, "maka.settings", &old_settings_pkg);
    insert_pkg(&conn, "maka.agent.gateway", &old_gateway_pkg);
    insert_pkg(&conn, "maka.product.installation", &old_baseline_pkg);

    let tx = conn.transaction().unwrap();
    maka_event_log::applications::migrate_v115::migrate_bot_to_baka(&tx).unwrap();
    tx.commit().unwrap();

    let load_declaration = |id: &str| -> (String, Declaration) {
        let (rev, bytes): (String, Vec<u8>) = conn
            .query_row(
                "SELECT f.revision, maka_content_bytes(c.payload, c.encoding)
                 FROM application_package_files f
                 JOIN contents c ON c.id = f.content_id
                 WHERE f.id = ?1 AND f.path = ?2",
                rusqlite::params![id, maka_packages::MANIFEST_FILE],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap_or_else(|e| panic!("load migrated manifest {id}: {e}"));
        let raw: Value = serde_json::from_slice(&bytes).unwrap();
        let decl: Declaration = serde_json::from_value(raw["application"].clone()).unwrap();
        (rev, decl)
    };

    let (agent_rev, agent_decl) = load_declaration("maka.agent");
    assert_ne!(agent_rev, old_agent_pkg.digest());
    let agent_host = agent_decl.host.as_ref().unwrap();
    let mut agent_actual: BTreeMap<String, Contract> = BTreeMap::new();
    agent_actual.insert("agent".into(), live_agent_contract.clone());
    if let Err(err) = agent_host.check_exports(&agent_actual, |c| c) {
        let actual_v = serde_json::to_value(&live_agent_contract).unwrap();
        let migrated_v = serde_json::to_value(&agent_host.exports["agent"].contract).unwrap();
        panic!(
            "migrated maka.agent failed check_exports ({err}):
actual={}
migrated={}",
            serde_json::to_string_pretty(&actual_v).unwrap(),
            serde_json::to_string_pretty(&migrated_v).unwrap()
        );
    }
    assert_eq!(
        serde_json::to_value(&agent_host.configuration).unwrap(),
        live_agent_cfg_val
    );

    let (settings_rev, settings_decl) = load_declaration("maka.settings");
    assert_ne!(settings_rev, old_settings_pkg.digest());
    let settings_host = settings_decl.host.as_ref().unwrap();
    let mut settings_actual: BTreeMap<String, Contract> = BTreeMap::new();
    settings_actual.insert("settings".into(), live_settings_contract);
    settings_actual.insert("channelRuntime".into(), live_channel_runtime_contract);
    settings_actual.insert("setup".into(), live_setup_contract);
    settings_actual.insert("authentication".into(), live_auth_contract);
    settings_host
        .check_exports(&settings_actual, |c| c)
        .expect("migrated maka.settings must pass check_exports with 0 diffs");

    let (gw_rev, gw_decl) = load_declaration("maka.agent.gateway");
    assert_ne!(gw_rev, old_gateway_pkg.digest());
    let gw_host = gw_decl.host.as_ref().unwrap();
    assert_eq!(gw_host.imports["agent"].contract, live_agent_contract);

    let (base_rev, base_decl) = load_declaration("maka.product.installation");
    assert_ne!(base_rev, old_baseline_pkg.digest());
    let comp = base_decl.composition.as_ref().unwrap();
    let comp_val = serde_json::to_value(comp).unwrap();
    assert_eq!(
        comp_val["children"]["agent"]["package"]["package"]["revision"],
        json!(agent_rev)
    );
    assert_eq!(
        comp_val["children"]["settings"]["package"]["package"]["revision"],
        json!(settings_rev)
    );
    assert_eq!(
        comp_val["children"]["gateway"]["package"]["package"]["revision"],
        json!(gw_rev)
    );
    assert_eq!(
        comp.children["agent"].configuration.values.get("baka"),
        Some(&json!(true))
    );
    assert!(
        !comp.children["agent"]
            .configuration
            .values
            .contains_key("bot")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upgrade_draft_reply_auto_mention_schema_and_older_writer_compat() {
    let directory = tempfile::tempdir().unwrap();
    let base = directory.path().canonicalize().unwrap();
    let dirs = EnvDirs::in_base(&base);
    dirs.prepare();
    let bin = maka_binary();
    let mut host = Host::spawn_command(build_command(&bin, &dirs), &dirs.root)
        .unwrap_or_else(|e| panic!("spawn Host {}: {e}", bin.display()));
    let (mut client, address) = host.ready().await.expect("Host ready");

    // Capture the exact serialized DraftKey owner written by Client::save_draft,
    // then rebuild the drafts table without the reply_auto_mention column to test
    // in-place schema migration on a pre-PR database.
    let db_path = base.join("legacy-reply-drafts.sqlite");
    let session = "room-upgrade-compat";
    {
        let seed_app = maka_app_client::Client::new(
            Client::connect(&address, Some(client.epoch()))
                .await
                .unwrap(),
            maka_app_client::Journal::open(&db_path).await.unwrap(),
            "receipts".into(),
        )
        .unwrap();
        seed_app
            .save_draft(
                "agent",
                session,
                "legacy-composer",
                None,
                serde_json::from_value(json!({ "text": "seed" })).unwrap(),
            )
            .await
            .unwrap();
        seed_app.close().await.unwrap();
    }
    {
        let path = db_path.clone();
        tokio::task::spawn_blocking(move || {
            let db = Connection::open(path).unwrap();
            let owner: String = db
                .query_row("SELECT owner FROM drafts LIMIT 1", [], |row| row.get(0))
                .unwrap();
            db.execute_batch(
                "DROP TABLE drafts;
                 CREATE TABLE drafts (
                    owner TEXT PRIMARY KEY,
                    revision INTEGER NOT NULL,
                    text TEXT NOT NULL,
                    consumed INTEGER NOT NULL DEFAULT 0,
                    attachments TEXT NOT NULL DEFAULT '[]',
                    mentions TEXT NOT NULL DEFAULT '[]',
                    reply_to TEXT,
                    quotes TEXT NOT NULL DEFAULT '[]',
                    forwarded TEXT
                 );",
            )
            .unwrap();
            db.execute(
                "INSERT INTO drafts(owner, revision, text, consumed, attachments, mentions, reply_to, quotes, forwarded)
                 VALUES (?1, 3, 'legacy reply draft', 0, '[]', '[\"agent-legacy\"]', 'msg-legacy', '[]', NULL)",
                [owner],
            )
            .unwrap();
        })
        .await
        .unwrap();
    }

    let app = maka_app_client::Client::new(
        Client::connect(&address, Some(client.epoch()))
            .await
            .unwrap(),
        maka_app_client::Journal::open(&db_path).await.unwrap(),
        "receipts".into(),
    )
    .unwrap();

    // Legacy row without reply_auto_mention migrates in place and conservatively preserves mentions.
    let legacy = app
        .load_draft("agent", session, "legacy-composer")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(legacy.revision, 3);
    assert_eq!(legacy.text, "legacy reply draft");
    assert_eq!(legacy.mentions, vec!["agent-legacy"]);
    assert_eq!(legacy.reply_to.as_deref(), Some("msg-legacy"));
    assert_eq!(legacy.reply_auto_mention, None);
    assert!(
        serde_json::to_value(&legacy)
            .unwrap()
            .get("replyAutoMention")
            .is_none()
    );

    verify_reply_auto_mention_older_writer(&app, &db_path, session).await;

    let composer = app
        .save_draft("agent", session, "composer", None, "unfinished".into())
        .await
        .unwrap();
    let relay = app
        .save_draft("agent", session, "voice_relay", None, "review".into())
        .await
        .unwrap();
    let id = Uuid::new_v4();
    let send = app
        .reserve_send_draft(
            id,
            "agent",
            session,
            "voice_relay",
            relay.revision,
            json!({"delivery":"steer"}),
        )
        .await
        .unwrap();
    drop(send);
    assert!(
        app.operation_for_draft("agent", session, "composer", id)
            .await
            .is_err()
    );
    assert!(
        app.operation_for_draft("agent", session, "voice_relay", id)
            .await
            .is_ok()
    );
    let kept = app
        .load_draft("agent", session, "composer")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (kept.text, kept.revision),
        (composer.text, composer.revision)
    );
    assert!(
        app.load_draft("agent", session, "voice_relay")
            .await
            .unwrap()
            .unwrap()
            .text
            .is_empty()
    );

    app.close().await.unwrap();
    host.quit(&mut client).await.expect("Host quit");
    host.cleanup().await.expect("Host cleanup");
}

#[tokio::test]
async fn upgrade_cold_archive_v1_through_0115_0129_0131_pins_zero_thaw_and_refreeze() {
    use maka_agent_facts::{
        durable::{
            BackendSpec, Budget, Fact, RunId, RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION,
            Terminal, Trigger, UnixMillis,
        },
        execution::{CollaborationMode, ModelBinding},
        input::{DeliveredMessage, MessageInput, RunInput},
        language::Language,
        message::{MessageDisposition, Placement, RootSourceMessage},
    };
    use maka_agent_state::{
        Admission, Change, ContentBlob, DriverDomain, Store,
        cold_archive::{FreezeOutcome, ensure_thawed, freeze_session, is_archived_sync},
        session_history::decode_prefix_digest,
    };
    use maka_event_log::{RootStore, connection::Query, content};
    use sha2::Digest;
    use std::collections::HashMap;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let root_dir = temp.path().join("root");
    let ns_dirs = RootNamespaces {
        ownership: temp.path().join("owners"),
        control: temp.path().join("control"),
    };
    let owner: RunOwner = serde_json::from_value(json!({
        "deployment": Uuid::new_v4(),
        "namespace": [Uuid::new_v4()]
    }))
    .unwrap();
    let owner_json = serde_json::to_string(&owner).unwrap();
    let session = "v1-upgrade-e2e".to_owned();
    let t0 = 1_700_000_000_000i64;

    let admit_completed =
        |store: Store, owner: RunOwner, session: String, text: String, at: i64| async move {
            let empty = ContentBlob::json(&json!({})).unwrap();
            let input_text = MessageInput::from(text.as_str());
            let msg = RootSourceMessage {
                message: DeliveredMessage {
                    message_id: format!("m-{}", Uuid::new_v4()),
                    submitted_content_digest: input_text.content_digest().unwrap(),
                    content: input_text.clone(),
                    origin: None,
                },
                unprepared_content: input_text,
                submitted_placement: Placement::CurrentTurn,
                disposition: MessageDisposition::Steering,
                submitted_intent: None,
                from_channel: false,
            };
            let input = ContentBlob::json(&RunInput::Message {
                content: msg.message.content.clone(),
                request_fingerprint: None,
                source_messages: vec![msg],
            })
            .unwrap();
            let blob = empty.reference().clone();
            let run = RunId::new();
            let spec = RunSpec {
                schema_version: SCHEMA_VERSION,
                session_id: session,
                owner,
                turn_id: Uuid::new_v4().to_string(),
                origin: RunOrigin::Local,
                trigger: Trigger::Message {
                    message_id: format!("m-{}", Uuid::new_v4()),
                },
                workspace: "/tmp".into(),
                permission_basis: maka_sandbox::workspace::PermissionBasis {
                    boundary_revision: 1,
                    binding: maka_sandbox::workspace::BindingStamp {
                        id: Uuid::new_v4(),
                        permission_epoch: 1,
                    },
                },
                permission_ceiling: maka_sandbox::Permissions {
                    sandbox: maka_sandbox::Sandbox::Disabled,
                    approval: maka_sandbox::Approval::Never,
                },
                host_capabilities: Default::default(),
                network_approval_ceiling: None,
                filesystem_approval_ceiling: None,
                backend: BackendSpec::Model {
                    binding: ModelBinding {
                        host_root_id: None,
                        connection_id: "conn-1".into(),
                        connection_slug: "fixture".into(),
                        model: "fixture".into(),
                    },
                    descriptor: blob.clone(),
                },
                collaboration: CollaborationMode::Agent,
                language: Language::EN,
                tool_discovery: false,
                allowed_tools: None,
                mcp_revision: None,
                compaction_prompt: None,
                memory_projection: None,
                work_facts_delta: None,
                memory_admission: Default::default(),
                automatic_memory_epoch: None,
                system_prompt: blob.clone(),
                tool_selection: blob,
                input: input.reference().clone(),
                budget: Budget {
                    tokens: None,
                    retries: 1,
                    deadline: None,
                },
                budget_basis: None,
            };
            let head = store
                .admit(Admission::with_identity(
                    run,
                    spec,
                    UnixMillis(at),
                    vec![input, empty],
                ))
                .await
                .unwrap()
                .head;
            let claim = store.claim(run).await.unwrap();
            store
                .append(
                    &claim,
                    head,
                    vec![Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Completed,
                            diagnostic: None,
                        },
                        UnixMillis(at + 10),
                    )],
                    vec![],
                )
                .await
                .unwrap();
            run
        };

    // 1. Seed a pre-0131 (v130) database with a session, an incompressible large CAS media blob,
    //    and two half-deleted/retired v1 archive remnants.
    let v130_migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .filter(|m| m.version <= 130)
        .copied()
        .collect();
    let run1 = {
        let root_owner = RootOwner::create(&root_dir, &ns_dirs).unwrap();
        let root = Arc::new(
            RootStore::open(Arc::new(root_owner), &v130_migrations)
                .await
                .unwrap(),
        );
        let data = root.data_writer().unwrap();
        let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
        let run1 = admit_completed(
            store,
            owner.clone(),
            session.clone(),
            "hello legacy bot archive".into(),
            t0,
        )
        .await;
        root.shutdown().await.unwrap();
        run1
    };

    // Attach an incompressible >64 KiB media blob to run1, then pack the session into a genuine
    // MKSA v1 payload directly at schema v114 (before 0115 -> 0129 -> 0131).
    let media_bytes: Vec<u8> = (0u32..4096)
        .flat_map(|n| sha2::Sha256::digest(n.to_le_bytes()))
        .collect();
    let media_blob = ContentBlob::new(media_bytes.clone());
    let media_sha = media_blob.reference().digest.clone();
    let db_path = root_dir.join("runtime-rust.sqlite");
    {
        let c = Connection::open(&db_path).unwrap();
        content::register_sql_functions(&c).unwrap();
        c.execute_batch("PRAGMA foreign_keys = ON").unwrap();

        let media_cid = content::put(&c, &media_sha, &media_bytes).unwrap();
        c.execute(
            "INSERT INTO agent_content_pins(run,content_id) VALUES(?1,?2)",
            params![run1.to_string(), media_cid],
        )
        .unwrap();

        let ns_id: i64 = c
            .query_row(
                "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                params![&owner_json, &session],
                |r| r.get(0),
            )
            .unwrap();
        let mut cid_to_local: HashMap<i64, u32> = HashMap::new();
        let mut blob_cids: Vec<i64> = Vec::new();
        let mut intern = |cid: i64| -> u32 {
            if let Some(&idx) = cid_to_local.get(&cid) {
                idx
            } else {
                let idx = blob_cids.len() as u32;
                blob_cids.push(cid);
                cid_to_local.insert(cid, idx);
                idx
            }
        };

        let facts: Vec<Value> = c
            .prepare(
                "SELECT sequence,id,run,revision,schema_version,at,body_content_id
                 FROM agent_facts WHERE run=?1 ORDER BY sequence",
            )
            .unwrap()
            .query_map([run1.to_string()], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            })
            .unwrap()
            .map(|row| {
                let (sequence, id, run, revision, schema_version, at, cid) = row.unwrap();
                json!({
                    "sequence": sequence,
                    "id": id,
                    "run": run,
                    "revision": revision,
                    "schema_version": schema_version,
                    "at": at,
                    "body_blob": intern(cid),
                })
            })
            .collect();

        let history_rows: Vec<(i64, String, Value)> = c
            .prepare(
                "SELECT sequence,run,admission_sequence,step,attempt,kind,prefix_digest,
                        tool_use_id,tool_start,opening_message,fact_id,result_source,tool_name,historical
                 FROM agent_session_history WHERE namespace_id=?1 ORDER BY sequence",
            )
            .unwrap()
            .query_map([ns_id], |r| {
                let seq: i64 = r.get(0)?;
                let digest = decode_prefix_digest(r.get_ref(6)?).unwrap();
                Ok((
                    seq,
                    digest.clone(),
                    json!({
                        "sequence": seq,
                        "run": r.get::<_, String>(1)?,
                        "admission_sequence": r.get::<_, i64>(2)?,
                        "step": r.get::<_, Option<String>>(3)?,
                        "attempt": r.get::<_, Option<String>>(4)?,
                        "kind": r.get::<_, String>(5)?,
                        "prefix_digest": digest,
                        "tool_use_id": r.get::<_, Option<String>>(7)?,
                        "tool_start": r.get::<_, i64>(8)?,
                        "opening_message": r.get::<_, i64>(9)?,
                        "fact_id": r.get::<_, String>(10)?,
                        "result_source": r.get::<_, i64>(11)?,
                        "tool_name": r.get::<_, Option<String>>(12)?,
                        "historical": r.get::<_, i64>(13)?,
                    }),
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let (tail_seq, tail_digest, _) = history_rows.last().unwrap().clone();
        let history: Vec<Value> = history_rows.into_iter().map(|(_, _, v)| v).collect();

        let content_pins: Vec<Value> = c
            .prepare(
                "SELECT run,content_id FROM agent_content_pins WHERE run=?1 ORDER BY content_id",
            )
            .unwrap()
            .query_map([run1.to_string()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .unwrap()
            .map(|r| {
                let (run, cid) = r.unwrap();
                json!({ "run": run, "blob": intern(cid) })
            })
            .collect();
        let history_content_refs: Vec<Value> = c
            .prepare("SELECT run,content_id,first_sequence FROM agent_history_content_refs WHERE run=?1 ORDER BY first_sequence,content_id")
            .unwrap()
            .query_map([run1.to_string()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
            })
            .unwrap()
            .map(|r| {
                let (run, cid, first_sequence) = r.unwrap();
                json!({ "run": run, "blob": intern(cid), "first_sequence": first_sequence })
            })
            .collect();

        let meta_json = serde_json::to_vec(&json!({
            "owner": owner_json,
            "session": session,
            "runs": [run1.to_string()],
            "facts": facts,
            "history": history,
            "history_content_refs": history_content_refs,
            "content_pins": content_pins,
            "request_specs": [],
            "model_items": [],
            "answer_parts": [],
            "cells": [],
            "steps": [],
            "attempts": [],
            "attempt_ids": [],
            "tools": [],
            "approvals": [],
            "blockers": [],
            "waits": [],
            "operation_pins": [],
            "external_effects": [],
            "external_publications": [],
            "external_publication_items": [],
            "external_steering": [],
            "continuation_successors": [],
            "diagnostics": [],
            "diagnostic_coverage": [],
            "artifact_run_bindings": [],
            "snapshot_adoptions": [],
        }))
        .unwrap();

        let mut raw = (meta_json.len() as u32).to_le_bytes().to_vec();
        raw.extend_from_slice(&meta_json);
        raw.extend_from_slice(&(blob_cids.len() as u32).to_le_bytes());
        for cid in &blob_cids {
            let digest: String = c
                .query_row(
                    "SELECT content_sha256 FROM contents WHERE id=?1",
                    [cid],
                    |r| r.get(0),
                )
                .unwrap();
            let bytes = content::read(&c, &digest).unwrap().unwrap();
            raw.extend_from_slice(&(digest.len() as u16).to_le_bytes());
            raw.extend_from_slice(digest.as_bytes());
            raw.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            raw.extend_from_slice(&bytes);
        }
        let mut v1_payload = vec![b'M', b'K', b'S', b'A', 1, 0, 0, 0, 1];
        v1_payload.extend_from_slice(&(raw.len() as u64).to_le_bytes());
        v1_payload.extend_from_slice(&zstd::bulk::compress(&raw, 9).unwrap());

        // Drop hot rows and release unreferenced contents (including media_bytes, which now lives
        // solely inside the MKSA v1 payload until 0131 restores and pins it into CAS).
        c.execute(
            "INSERT OR IGNORE INTO pending_content_releases(content_id)
             SELECT content_id FROM agent_content_pins WHERE run=?1
             UNION SELECT body_content_id FROM agent_facts WHERE run=?1
             UNION SELECT content_id FROM agent_history_content_refs WHERE run=?1",
            [run1.to_string()],
        )
        .unwrap();
        for sql in [
            "DELETE FROM agent_history_content_refs WHERE run=?1",
            "DELETE FROM agent_session_history WHERE run=?1",
            "DELETE FROM agent_content_pins WHERE run=?1",
            "DELETE FROM agent_facts WHERE run=?1",
        ] {
            c.execute(sql, [run1.to_string()]).unwrap();
        }
        c.execute("DELETE FROM pending_content_releases", [])
            .unwrap();
        assert!(content::read(&c, &media_sha).unwrap().is_none());

        let tail_digest_bytes = hex::decode(tail_digest.strip_prefix("sha256:").unwrap()).unwrap();
        c.execute(
            "INSERT INTO agent_session_archives(
                namespace_id,owner,session,format_version,archived_at_ms,last_activity_ms,
                fact_count,uncompressed_bytes,compressed_bytes,tail_sequence,tail_prefix_digest,payload
             ) VALUES(?1,?2,?3,1,1,1,?4,?5,?6,?7,?8,?9)",
            params![
                ns_id,
                &owner_json,
                &session,
                facts.len() as i64,
                raw.len() as i64,
                v1_payload.len() as i64,
                tail_seq,
                &tail_digest_bytes[..],
                &v1_payload,
            ],
        )
        .unwrap();

        // Also verify full sequential historical upgrade v114 -> 0115 -> ... -> 0129 -> 0131(v1->v2)
        // on a clean pre-0115 database carrying the exact same MKSA v1 payload.
        {
            let v114_migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
                .iter()
                .chain(maka_agent_state::MIGRATIONS)
                .filter(|m| m.version <= 114)
                .copied()
                .collect();
            let seq_db = Connection::open_in_memory().unwrap();
            maka_event_log::migration::run(&seq_db, &v114_migrations).unwrap();
            content::register_sql_functions(&seq_db).unwrap();
            seq_db.execute_batch("PRAGMA foreign_keys = ON").unwrap();

            let (spec_sha, spec_bytes, spec_schema): (String, Vec<u8>, i64) = c
                .query_row(
                    "SELECT b.content_sha256, maka_content_bytes(b.payload, b.encoding), s.schema_version
                     FROM agent_run_specs s JOIN contents b ON b.id=s.spec_content_id
                     WHERE s.run=?1",
                    [run1.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            let seq_spec_cid = content::put(&seq_db, &spec_sha, &spec_bytes).unwrap();
            seq_db
                .execute(
                    "INSERT INTO agent_namespaces(owner,session) VALUES(?1,?2)",
                    params![&owner_json, &session],
                )
                .unwrap();
            let seq_ns: i64 = seq_db
                .query_row(
                    "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                    params![&owner_json, &session],
                    |r| r.get(0),
                )
                .unwrap();
            seq_db
                .execute(
                    "INSERT INTO agent_run_specs(run,owner,session,schema_version,spec_content_id)
                     VALUES(?1,?2,?3,?4,?5)",
                    params![
                        run1.to_string(),
                        &owner_json,
                        &session,
                        spec_schema,
                        seq_spec_cid
                    ],
                )
                .unwrap();
            struct LegacyRunHeader {
                schema_version: i64,
                admission_sequence: i64,
                local: i64,
                revision: i64,
                control_version: i64,
                stopped: i64,
                terminal: Option<String>,
                tokens: i64,
                retries: i64,
                cancelled_by_risk: i64,
                replans: String,
            }
            let hdr: LegacyRunHeader = c
                .query_row(
                    "SELECT schema_version,admission_sequence,local,revision,control_version,
                            stopped,terminal,tokens,retries,cancelled_by_risk,replans
                     FROM agent_runs WHERE run=?1",
                    [run1.to_string()],
                    |r| {
                        Ok(LegacyRunHeader {
                            schema_version: r.get(0)?,
                            admission_sequence: r.get(1)?,
                            local: r.get(2)?,
                            revision: r.get(3)?,
                            control_version: r.get(4)?,
                            stopped: r.get(5)?,
                            terminal: r.get(6)?,
                            tokens: r.get(7)?,
                            retries: r.get(8)?,
                            cancelled_by_risk: r.get(9)?,
                            replans: r.get(10)?,
                        })
                    },
                )
                .unwrap();
            seq_db
                .execute(
                    "INSERT INTO agent_runs(
                         run,schema_version,owner,session,admission_sequence,local,revision,
                         control_version,stopped,terminal,tokens,retries,cancelled_by_risk,replans
                     ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                    params![
                        run1.to_string(),
                        hdr.schema_version,
                        &owner_json,
                        &session,
                        hdr.admission_sequence,
                        hdr.local,
                        hdr.revision,
                        hdr.control_version,
                        hdr.stopped,
                        hdr.terminal,
                        hdr.tokens,
                        hdr.retries,
                        hdr.cancelled_by_risk,
                        hdr.replans,
                    ],
                )
                .unwrap();
            seq_db
                .execute(
                    "INSERT INTO agent_session_archives(
                         namespace_id,owner,session,format_version,archived_at_ms,last_activity_ms,
                         fact_count,uncompressed_bytes,compressed_bytes,tail_sequence,tail_prefix_digest,payload
                     ) VALUES(?1,?2,?3,1,1,1,?4,?5,?6,?7,?8,?9)",
                    params![
                        seq_ns,
                        &owner_json,
                        &session,
                        facts.len() as i64,
                        raw.len() as i64,
                        v1_payload.len() as i64,
                        tail_seq,
                        &tail_digest_bytes[..],
                        &v1_payload,
                    ],
                )
                .unwrap();

            let full_seq_migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
                .iter()
                .chain(maka_agent_state::MIGRATIONS)
                .copied()
                .collect();
            maka_event_log::migration::run(&seq_db, &full_seq_migrations).unwrap();
            let (fmt_ver, archive_gen): (u32, i64) = seq_db
                .query_row(
                    "SELECT format_version, archive_generation FROM agent_session_archives WHERE namespace_id=?1",
                    [seq_ns],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!((fmt_ver, archive_gen), (2, 1));
            let seq_pins: usize = seq_db
                .query_row(
                    "SELECT count(*) FROM agent_archive_content_pins WHERE namespace_id=?1",
                    [seq_ns],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(seq_pins, 1);
            assert_eq!(
                content::read(&seq_db, &media_sha).unwrap().unwrap(),
                media_bytes
            );
        }

        // Verify on an isolated in-memory pre-0131 DB that a non-retired v1 archive
        // referencing missing agent_run_specs fails closed instead of silently deleting history.
        {
            let fail_db = Connection::open_in_memory().unwrap();
            fail_db.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
            let pre_131: Vec<_> = maka_event_log::ROOT_MIGRATIONS
                .iter()
                .chain(maka_agent_state::MIGRATIONS)
                .filter(|m| m.version <= 130)
                .copied()
                .collect();
            maka_event_log::migration::run(&fail_db, &pre_131).unwrap();
            fail_db
                .execute(
                    "INSERT INTO agent_namespaces(owner,session) VALUES(?1,?2)",
                    params![&owner_json, &session],
                )
                .unwrap();
            let f_ns: i64 = fail_db
                .query_row(
                    "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                    params![&owner_json, &session],
                    |r| r.get(0),
                )
                .unwrap();
            fail_db
                .execute(
                    "INSERT INTO agent_session_archives(
                        namespace_id,owner,session,format_version,archived_at_ms,last_activity_ms,
                        fact_count,uncompressed_bytes,compressed_bytes,tail_sequence,tail_prefix_digest,payload
                     ) VALUES(?1,?2,?3,1,1,1,?4,?5,?6,?7,?8,?9)",
                    params![
                        f_ns,
                        &owner_json,
                        &session,
                        facts.len() as i64,
                        raw.len() as i64,
                        v1_payload.len() as i64,
                        tail_seq,
                        &tail_digest_bytes[..],
                        &v1_payload,
                    ],
                )
                .unwrap();
            let full_fail_migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
                .iter()
                .chain(maka_agent_state::MIGRATIONS)
                .copied()
                .collect();
            let err = maka_event_log::migration::run(&fail_db, &full_fail_migrations).unwrap_err();
            assert!(
                err.to_string().contains("missing agent_run_specs"),
                "expected missing agent_run_specs fail-closed error, got: {err}"
            );
            let surviving: i64 = fail_db
                .query_row(
                    "SELECT count(*) FROM agent_session_archives WHERE namespace_id=?1 AND format_version=1",
                    [f_ns],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                surviving, 1,
                "rollback must leave non-retired archive intact"
            );
        }

        // Add a genuinely retired crash remnant carrying durable deletion proof
        // (session_retirements.remove_session = 1), which 0131 must clean up safely.
        {
            let remnant_sess = "v1-retired-remnant";
            c.execute(
                "INSERT INTO agent_namespaces(owner,session) VALUES(?1,?2)",
                params![&owner_json, remnant_sess],
            )
            .unwrap();
            let r_ns: i64 = c
                .query_row(
                    "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                    params![&owner_json, remnant_sess],
                    |r| r.get(0),
                )
                .unwrap();
            c.execute(
                "INSERT INTO agent_session_archives(
                    namespace_id,owner,session,format_version,archived_at_ms,last_activity_ms,
                    fact_count,uncompressed_bytes,compressed_bytes,tail_sequence,tail_prefix_digest,payload
                 ) VALUES(?1,?2,?3,1,1,1,?4,?5,?6,?7,?8,?9)",
                params![
                    r_ns,
                    &owner_json,
                    remnant_sess,
                    facts.len() as i64,
                    raw.len() as i64,
                    v1_payload.len() as i64,
                    tail_seq,
                    &tail_digest_bytes[..],
                    &v1_payload,
                ],
            )
            .unwrap();
            c.execute(
                "INSERT INTO session_retirements(session_id,remove_session,completed) VALUES(?1,1,0)",
                [remnant_sess],
            )
            .unwrap();
        }
    }

    // 2. Open with full migrations (v114 -> 0115 -> ... -> 0129 -> 0130 -> 0131(v1->v2)).
    let full_migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let run2 = {
        let root_owner = RootOwner::open(&root_dir, &ns_dirs).unwrap();
        let root = Arc::new(
            RootStore::open(Arc::new(root_owner), &full_migrations)
                .await
                .unwrap(),
        );
        root.compact_storage().await.unwrap();
        let data = root.data_writer().unwrap();

        struct InspectArchives;
        impl Query for InspectArchives {
            type Output = (Vec<(String, u32, i64)>, usize);
            fn execute(self, c: &Connection) -> Result<Self::Output, maka_event_log::StoreError> {
                let rows: Vec<(String, u32, i64)> = c
                    .prepare(
                        "SELECT session, format_version, archive_generation
                         FROM agent_session_archives ORDER BY session",
                    )?
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<Result<_, _>>()?;
                let pins: usize =
                    c.query_row("SELECT count(*) FROM agent_archive_content_pins", [], |r| {
                        r.get(0)
                    })?;
                Ok((rows, pins))
            }
        }
        let (archives, pins) = data.query(InspectArchives).await.unwrap();
        assert_eq!(archives, vec![(session.clone(), 2, 1)]);
        assert_eq!(pins, 1, "external large media blob must be pinned in CAS");

        let store = Store::new(data.clone(), DriverDomain::new(data.clone()).unwrap()).unwrap();
        let history = store.session_history(owner.clone(), session.clone());

        // Zero-thaw reads across upgraded MKSA v2 archive.
        let cut = history.capture().await.unwrap();
        assert!(cut.through_sequence >= 2);
        assert_eq!(history.latest(&cut).await.unwrap().unwrap().run, run1);
        let obs = history.live_observation().await.unwrap();
        assert_eq!(obs.latest.as_ref().unwrap().source.run, run1);
        assert_eq!(
            obs.latest.as_ref().unwrap().view.terminal,
            Some(Terminal::Completed)
        );
        assert!(
            obs.remembered_backend
                .as_ref()
                .unwrap()
                .descriptor
                .is_some()
        );
        let p_fwd = history.page(&cut, 0, 20).await.unwrap();
        let p_bwd = history.previous_page(&cut, None, 20).await.unwrap();
        assert_eq!(p_fwd.items.len(), p_bwd.items.len());
        assert_eq!(
            history.content(run1, media_blob.reference()).await.unwrap(),
            media_bytes
        );

        struct CheckArchived(String, String);
        impl Query for CheckArchived {
            type Output = bool;
            fn execute(self, c: &Connection) -> Result<bool, maka_event_log::StoreError> {
                is_archived_sync(c, &self.0, &self.1)
            }
        }
        assert!(
            data.query(CheckArchived(owner_json.clone(), session.clone()))
                .await
                .unwrap(),
            "zero-thaw reads must leave upgraded session archived"
        );

        // 3. Explicit thaw -> append new run -> re-freeze (generation increments to 2).
        assert!(ensure_thawed(&data, &owner, &session).await.unwrap());
        assert!(
            !data
                .query(CheckArchived(owner_json.clone(), session.clone()))
                .await
                .unwrap()
        );
        let run2 = admit_completed(
            store,
            owner.clone(),
            session.clone(),
            "post-thaw second turn".into(),
            t0 + 1000,
        )
        .await;
        let refrozen = freeze_session(
            &data,
            owner_json.clone(),
            session.clone(),
            (t0 + 5000) as u64,
        )
        .await
        .unwrap();
        assert!(
            matches!(refrozen, FreezeOutcome::Frozen { .. }),
            "{refrozen:?}"
        );
        let (archives_after, pins_after) = data.query(InspectArchives).await.unwrap();
        assert_eq!(archives_after, vec![(session.clone(), 2, 2)]);
        assert_eq!(pins_after, 1);

        root.shutdown().await.unwrap();
        run2
    };

    // 4. Simulate full restart: reopen RootStore and verify zero-thaw reads over generation 2.
    {
        let root_owner = RootOwner::open(&root_dir, &ns_dirs).unwrap();
        let root = Arc::new(
            RootStore::open(Arc::new(root_owner), &full_migrations)
                .await
                .unwrap(),
        );
        let data = root.data_writer().unwrap();
        let store = Store::new(data.clone(), DriverDomain::new(data.clone()).unwrap()).unwrap();
        let history = store.session_history(owner.clone(), session.clone());
        let cut = history.capture().await.unwrap();
        assert_eq!(history.latest(&cut).await.unwrap().unwrap().run, run2);
        let all_items = history.page(&cut, 0, 50).await.unwrap().items;
        assert!(all_items.iter().any(|i| i.recorded.run == run1));
        assert!(all_items.iter().any(|i| i.recorded.run == run2));
        assert_eq!(
            history.content(run1, media_blob.reference()).await.unwrap(),
            media_bytes
        );

        struct CheckArchived(String, String);
        impl Query for CheckArchived {
            type Output = bool;
            fn execute(self, c: &Connection) -> Result<bool, maka_event_log::StoreError> {
                is_archived_sync(c, &self.0, &self.1)
            }
        }
        assert!(
            data.query(CheckArchived(owner_json, session))
                .await
                .unwrap(),
            "post-restart zero-thaw reads must keep generation 2 archive frozen"
        );
        root.shutdown().await.unwrap();
    }
}
