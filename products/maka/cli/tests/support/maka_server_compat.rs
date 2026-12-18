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

use super::{EnvDirs, Host, build_command};
use maka_host_runtime::application::host::{
    Client,
    remote_access::{BuiltinServerBindMode, BuiltinServerConfig, BuiltinServerState},
};
use maka_remote_pairing::{DeviceIdentity, directory::RevokedHost};
use maka_remote_transport::{
    TlsTrust,
    maka_server::{
        InviteRequest, InviteRole, MakaServer, MakaServerClient, MakaServerConfig, MirrorActivity,
        MirrorDelta, MirrorHistory, MirrorMessage, MirrorMessagePart, MirrorPush, MirrorPushed,
        MirrorSession, MirrorSessionFilter, MirrorSessionKind, PublishConfig, RegisteredRootId,
        SharedConfig, SharedSettings,
    },
    server::RelayTls,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{net::SocketAddr, path::Path, time::Duration};

const ADMIN: &str = "maka-directory-compat-fixture";
const SNAPSHOT_NAME: &str = "Shared compatibility preferences";
pub(super) const CONTINUATION_NAME: &str = "Shared compatibility preferences after upgrade";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ExpectedStoragePolicy {
    retention_days: Option<u32>,
    exclude_archived: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct CompanionFixture {
    host_root_id: String,
    device_peer_id: String,
    device_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct BuiltinFixture {
    pin: String,
    admin_token: String,
    device_token: String,
    device_peer_id: String,
    #[serde(default)]
    storage_policy: Option<ExpectedStoragePolicy>,
    #[serde(default)]
    companion: Option<CompanionFixture>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct OfflineMirrorFixture {
    session_id: String,
    needle: String,
    source_digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Fixture {
    root_id: String,
    peer_id: String,
    #[serde(default)]
    alternate_url: Option<String>,
    pin: String,
    revision: u64,
    revoked: RevokedHost,
    #[serde(default)]
    shared_config_revision: Option<u64>,
    #[serde(default)]
    builtin_server: Option<BuiltinFixture>,
    #[serde(default)]
    offline_mirror: Option<OfflineMirrorFixture>,
}

async fn start(
    path: &Path,
    admin_token: Option<String>,
    api: SocketAddr,
) -> (MakaServer, MakaServerClient, String) {
    let address = "127.0.0.1:0".parse().unwrap();
    let credentials = RelayTls::persistent_self_signed(path.to_owned(), vec!["127.0.0.1".into()])
        .await
        .unwrap();
    let pin = credentials.cert_sha256();
    let (server, ready) = MakaServer::bind(MakaServerConfig {
        state_dir: path.to_owned(),
        relay_http: None,
        relay_https: Some(address),
        quic: None,
        api_http: None,
        api_https: Some(api),
        advertise_host: None,
        extra_advertise_hosts: Vec::new(),
        credentials: Some(credentials),
        publish_pin: true,
        relay_auth_token: None,
        admin_token,
        notify_webhook: None,
        limits: Default::default(),
        web_origins: Vec::new(),
        web_limits: Default::default(),
        version: env!("CARGO_PKG_VERSION").into(),
        updates: maka_remote_transport::maka_server::ServerUpdates::Development,
        web_ui: None,
        allow_insecure_http: false,
    })
    .await
    .unwrap();
    assert!(
        ready.admin_token.is_none(),
        "expected persisted administrator"
    );
    let client = MakaServerClient::new(&ready.server_url, TlsTrust::LeafSha256(pin)).unwrap();
    (server, client, hex::encode(pin))
}

pub(super) async fn produce(bin: &Path, capsule_dir: &Path, dirs: &EnvDirs) -> Fixture {
    let (server, client, pin) = start(
        &capsule_dir.join("maka-server"),
        Some(ADMIN.into()),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await;
    let invite = client
        .invite(
            ADMIN,
            &InviteRequest {
                role: InviteRole::Host,
                label: None,
                ttl_secs: 60,
                max_uses: 1,
                control: false,
            },
        )
        .await
        .unwrap();
    let alternate_url = "https://127.0.0.1:1/";
    let joined = build_command(bin, dirs)
        .args([
            "host",
            "join",
            &client.server_url(),
            "--alt-url",
            alternate_url,
            "--token",
            &invite.token,
            "--cert-sha256",
            &pin,
            "--name",
            "Compat Host",
            "--root",
        ])
        .arg(&dirs.root)
        .output()
        .await
        .unwrap();
    assert!(
        joined.status.success(),
        "Host join: {}",
        String::from_utf8_lossy(&joined.stderr)
    );
    let joined: Value = serde_json::from_slice(&joined.stdout).unwrap();
    let invite = client
        .invite(
            ADMIN,
            &InviteRequest {
                role: InviteRole::Host,
                label: None,
                ttl_secs: 60,
                max_uses: 1,
                control: false,
            },
        )
        .await
        .unwrap();
    let retired_root: maka_remote_pairing::directory::RegisteredRootId =
        "21".repeat(32).parse().unwrap();
    client
        .join_host(
            &invite.token,
            &DeviceIdentity::generate().unwrap(),
            retired_root.clone(),
            "Retired compat Host".into(),
        )
        .await
        .unwrap();
    assert!(
        client
            .revoke_host(ADMIN, retired_root)
            .await
            .unwrap()
            .revoked
    );
    let directory = client.directory(ADMIN).await.unwrap();
    let revision = directory.directory_revision;
    let [revoked] = directory
        .revoked_hosts
        .try_into()
        .expect("one revoked Host");
    let shared_config_revision = publish(&client, 0, SNAPSHOT_NAME).await;
    let membership_bytes = tokio::fs::read(dirs.root.join("maka-server.json"))
        .await
        .unwrap();
    let membership: Value = serde_json::from_slice(&membership_bytes).unwrap();
    let host_token = membership["hostToken"].as_str().unwrap();
    let offline_session_id = "compat-offline-mirror".to_owned();
    let offline_needle = "compatmirrornoveltoken".to_owned();
    let offline_digest = "compat-digest-v3".to_owned();
    let push_cursor = uuid::Uuid::new_v4();
    let pushed = client
        .mirror_push(
            host_token,
            &MirrorPush::Update {
                previous_cursor: None,
                cursor: push_cursor,
                delta: Box::new(MirrorDelta {
                    sessions: vec![MirrorSession {
                        session_id: offline_session_id.clone(),
                        project_id: None,
                        title: "Compat Offline Session".into(),
                        kind: MirrorSessionKind::Agent,
                        activity: MirrorActivity::Idle,
                        archived: false,
                        pending_approvals_count: 0,
                        updated_at_ms: 1_700_000_000_000,
                    }],
                    history: Some(MirrorHistory {
                        session_id: offline_session_id.clone(),
                        messages: vec![MirrorMessagePart {
                            message: MirrorMessage {
                                message_id: "compat-msg-1".into(),
                                sequence: 1,
                                role: "assistant".into(),
                                body_text: offline_needle.clone(),
                                created_at_ms: Some(1_700_000_000_000),
                            },
                            offset: 0,
                        }],
                        truncate_after: Some(1),
                        source_digest: Some(offline_digest.clone()),
                    }),
                    ..Default::default()
                }),
            },
        )
        .await
        .unwrap();
    assert!(matches!(pushed, MirrorPushed::Applied { cursor } if cursor == push_cursor));
    server.shutdown().await.unwrap();
    let builtin_server = Some(produce_builtin(bin, capsule_dir, dirs).await);
    Fixture {
        root_id: joined["rootId"].as_str().unwrap().into(),
        peer_id: joined["peerId"].as_str().unwrap().into(),
        alternate_url: Some(alternate_url.into()),
        pin,
        revision,
        revoked,
        shared_config_revision: Some(shared_config_revision),
        builtin_server,
        offline_mirror: Some(OfflineMirrorFixture {
            session_id: offline_session_id,
            needle: offline_needle,
            source_digest: offline_digest,
        }),
    }
}

async fn produce_builtin(bin: &Path, capsule_dir: &Path, dirs: &EnvDirs) -> BuiltinFixture {
    let builtin_root = capsule_dir.join("builtin-server-root");
    tokio::fs::create_dir_all(&builtin_root).await.unwrap();
    let mut host = Host::spawn_command(build_command(bin, dirs), &builtin_root)
        .unwrap_or_else(|e| panic!("spawn builtin-server Host {}: {e}", bin.display()));
    let (client, address) = host.ready().await.expect("builtin-server Host ready");

    let api_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let api_port = api_listener.local_addr().unwrap().port();
    let relay_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let relay_port = relay_listener.local_addr().unwrap().port();
    drop(api_listener);
    drop(relay_listener);

    let enabled = Client::update_builtin_server(
        &address,
        client.epoch(),
        BuiltinServerConfig {
            enabled: true,
            api_port,
            relay_port,
            bind_mode: BuiltinServerBindMode::Network,
            advertise_host: Some("127.0.0.1".into()),
            allow_insecure_http: false,
            ..Default::default()
        },
    )
    .await
    .expect("enable built-in Maka Server in capsule");
    assert_eq!(enabled.state, BuiltinServerState::Running);
    let server_url = enabled.server_url.clone().expect("built-in server_url");
    let admin_token = enabled.admin_token.clone().expect("built-in admin_token");
    let pin_hex = enabled.cert_sha256.clone().expect("built-in cert_sha256");
    let mut pin = [0u8; 32];
    hex::decode_to_slice(&pin_hex, &mut pin).unwrap();

    let api = MakaServerClient::new(&server_url, TlsTrust::LeafSha256(pin)).unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let dir = api.directory(&admin_token).await.unwrap();
            if dir.hosts.iter().any(|h| h.online) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("built-in local Host did not come online in capsule");

    let invite = api
        .invite(
            &admin_token,
            &InviteRequest {
                role: InviteRole::Device,
                label: Some("Compat Builtin Phone".into()),
                ttl_secs: 60,
                max_uses: 1,
                control: false,
            },
        )
        .await
        .unwrap();
    let dev_identity = DeviceIdentity::generate().unwrap();
    let joined = api
        .join_device(&invite.token, &dev_identity, "Compat Builtin Phone".into())
        .await
        .unwrap();

    // Persist a companion Host + Desktop device link inside the capsule so upgrade_compat verifies migration 0004.
    let companion_invite = api
        .invite(
            &admin_token,
            &InviteRequest {
                role: InviteRole::Host,
                label: Some("Compat Companion Laptop".into()),
                ttl_secs: 60,
                max_uses: 1,
                control: true,
            },
        )
        .await
        .unwrap();
    let comp_host_id = DeviceIdentity::generate().unwrap();
    let comp_dev_id = DeviceIdentity::generate().unwrap();
    let comp_root_id: RegisteredRootId = "a".repeat(64).parse().unwrap();
    let comp_dev_req = maka_remote_transport::maka_server::device_join_request(
        &companion_invite.token,
        &comp_dev_id,
        "Compat Companion Desktop".into(),
    )
    .unwrap();
    let comp_joined = api
        .join_host_with_device(
            &companion_invite.token,
            &comp_host_id,
            comp_root_id.clone(),
            "Compat Companion Laptop".into(),
            Some(comp_dev_req),
        )
        .await
        .unwrap();
    let comp_dev_token = comp_joined
        .device
        .expect("atomic host+device join must return companion device token")
        .device_token;

    // Persist a server storage retention policy inside the capsule so upgrade_compat verifies migration 0003 survival.
    api.storage_update_policy(
        &admin_token,
        &maka_remote_transport::maka_server::StoragePolicyUpdateRequest {
            retention_days: Some(90),
            preserve_retention: false,
            exclude_archived: Some(true),
            compact: false,
        },
    )
    .await
    .expect("persist storage policy in built-in server capsule");

    drop(client);
    host.cleanup().await.expect("builtin-server Host cleanup");
    BuiltinFixture {
        pin: pin_hex,
        admin_token,
        device_token: joined.device_token,
        device_peer_id: dev_identity.public_key().to_string(),
        storage_policy: Some(ExpectedStoragePolicy {
            retention_days: Some(90),
            exclude_archived: true,
        }),
        companion: Some(CompanionFixture {
            host_root_id: comp_root_id.as_str().to_owned(),
            device_peer_id: comp_dev_id.public_key().to_string(),
            device_token: comp_dev_token,
        }),
    }
}

async fn verify_builtin_reopen(
    bin: &Path,
    capsule_dir: &Path,
    dirs: &EnvDirs,
    fixture: &BuiltinFixture,
) {
    let builtin_root = capsule_dir.join("builtin-server-root");
    let mut host = Host::spawn_command(build_command(bin, dirs), &builtin_root)
        .unwrap_or_else(|e| panic!("reopen builtin-server Host {}: {e}", bin.display()));
    let (client, address) = host
        .ready()
        .await
        .expect("reopened builtin-server Host ready");

    let restored = Client::builtin_server_status(&address, client.epoch())
        .await
        .expect("read reopened built-in server status");
    assert_eq!(restored.state, BuiltinServerState::Running);
    assert_eq!(restored.cert_sha256.as_deref(), Some(fixture.pin.as_str()));
    assert_eq!(
        restored.admin_token.as_deref(),
        Some(fixture.admin_token.as_str())
    );
    let server_url = restored.server_url.expect("reopened built-in server_url");
    let mut pin = [0u8; 32];
    hex::decode_to_slice(&fixture.pin, &mut pin).unwrap();

    let api = MakaServerClient::new(&server_url, TlsTrust::LeafSha256(pin)).unwrap();
    // Storage policy persisted before restart must survive cold reopen intact
    // (historical capsules created before migration 0003 default to unlimited / include archived).
    let storage = api
        .storage_overview(&fixture.admin_token)
        .await
        .expect("read storage overview after reopen");
    let expected = fixture.storage_policy.clone().unwrap_or_default();
    assert_eq!(storage.policy.retention_days, expected.retention_days);
    assert_eq!(storage.policy.exclude_archived, expected.exclude_archived);

    assert!(
        restored
            .local_web_url
            .as_deref()
            .is_some_and(|u| u.starts_with("http://127.0.0.1:")),
        "HTTPS built-in server must also expose a loopback local_web_url"
    );

    // Existing member device must still authenticate with its saved token and pinned TLS cert.
    let member_dir = api.directory(&fixture.device_token).await.unwrap();
    let standalone = member_dir
        .devices
        .iter()
        .find(|d| d.peer_id.as_str() == fixture.device_peer_id)
        .expect("reopened built-in server lost enrolled member device");
    assert!(
        standalone.host_root_id.is_none(),
        "standalone device must have host_root_id == None after migration 0004"
    );
    if let Some(comp) = &fixture.companion {
        let comp_dir = api.directory(&comp.device_token).await.unwrap();
        let comp_dev = comp_dir
            .devices
            .iter()
            .find(|d| d.peer_id.as_str() == comp.device_peer_id)
            .expect("companion device must survive cold migration/reopen");
        assert_eq!(
            comp_dev.host_root_id.as_ref().map(|r| r.as_str()),
            Some(comp.host_root_id.as_str())
        );
        // Live continuation: revoking the companion Host must cascade-revoke its linked companion device
        // without affecting the standalone member device.
        let comp_root: RegisteredRootId = comp.host_root_id.parse().unwrap();
        assert!(
            api.revoke_host(&fixture.admin_token, comp_root)
                .await
                .unwrap()
                .revoked
        );
        assert!(
            api.directory(&comp.device_token).await.is_err(),
            "revoking Host must cascade-revoke its companion desktop device"
        );
        assert!(
            api.directory(&fixture.device_token).await.is_ok(),
            "standalone device must remain authorized after revoking an unrelated Host"
        );
    }
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let dir = api.directory(&fixture.admin_token).await.unwrap();
            if dir.hosts.iter().any(|h| h.online) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("reopened built-in local Host did not reconnect");

    drop(client);
    host.cleanup()
        .await
        .expect("reopened builtin-server Host cleanup");
}

async fn verify_v5_default_host_name_repair() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path().join("maka-server-v5");
    let (server, client, _pin) =
        start(&state_dir, Some(ADMIN.into()), ([127, 0, 0, 1], 0).into()).await;

    let legacy_invite = client
        .invite(
            ADMIN,
            &InviteRequest {
                role: InviteRole::Host,
                label: Some("Compat Legacy Host".into()),
                ttl_secs: 60,
                max_uses: 1,
                control: true,
            },
        )
        .await
        .unwrap();
    let legacy_host_id = DeviceIdentity::generate().unwrap();
    let legacy_dev_id = DeviceIdentity::generate().unwrap();
    let legacy_root_id: RegisteredRootId = "b".repeat(64).parse().unwrap();
    let legacy_dev_req = maka_remote_transport::maka_server::device_join_request(
        &legacy_invite.token,
        &legacy_dev_id,
        "Compat Legacy Mac".into(),
    )
    .unwrap();
    client
        .join_host_with_device(
            &legacy_invite.token,
            &legacy_host_id,
            legacy_root_id.clone(),
            "host".into(),
            Some(legacy_dev_req),
        )
        .await
        .unwrap();

    let custom_invite = client
        .invite(
            ADMIN,
            &InviteRequest {
                role: InviteRole::Host,
                label: Some("Compat Custom Host".into()),
                ttl_secs: 60,
                max_uses: 1,
                control: true,
            },
        )
        .await
        .unwrap();
    let custom_host_id = DeviceIdentity::generate().unwrap();
    let custom_dev_id = DeviceIdentity::generate().unwrap();
    let custom_root_id: RegisteredRootId = "c".repeat(64).parse().unwrap();
    let custom_dev_req = maka_remote_transport::maka_server::device_join_request(
        &custom_invite.token,
        &custom_dev_id,
        "Compat Custom Mac".into(),
    )
    .unwrap();
    client
        .join_host_with_device(
            &custom_invite.token,
            &custom_host_id,
            custom_root_id.clone(),
            "Compat Custom Host".into(),
            Some(custom_dev_req),
        )
        .await
        .unwrap();

    let before = client.directory(ADMIN).await.unwrap();
    let rev_before = before.directory_revision;
    let custom_rev_before = before
        .hosts
        .iter()
        .find(|h| h.root_id == custom_root_id)
        .expect("custom host before reopen")
        .revision;
    server.shutdown().await.unwrap();

    let db_path = state_dir.join("server.sqlite");
    tokio::task::spawn_blocking(move || {
        let conn = rusqlite::Connection::open(db_path).unwrap();
        conn.execute("ALTER TABLE hosts DROP COLUMN authorization_id", [])
            .unwrap();
        let deleted = conn
            .execute("DELETE FROM _sqlx_migrations WHERE version IN (6, 7)", [])
            .unwrap();
        assert_eq!(
            deleted, 2,
            "expected migrations 0006 and 0007 in ledger before rollback"
        );
    })
    .await
    .unwrap();

    let (reopened, reopened_client, _pin) =
        start(&state_dir, None, ([127, 0, 0, 1], 0).into()).await;
    let after = reopened_client.directory(ADMIN).await.unwrap();
    assert_eq!(
        after.directory_revision,
        rev_before + 1,
        "cold reopen must advance directory_revision when migration 0006 repairs legacy host names"
    );
    let legacy_after = after
        .hosts
        .iter()
        .find(|h| h.root_id == legacy_root_id)
        .expect("legacy host after migration 0006");
    assert_eq!(legacy_after.display_name, "Compat Legacy Mac");
    assert_eq!(legacy_after.revision, rev_before + 1);
    let custom_after = after
        .hosts
        .iter()
        .find(|h| h.root_id == custom_root_id)
        .expect("custom host after migration 0006");
    assert_eq!(custom_after.display_name, "Compat Custom Host");
    assert_eq!(custom_after.revision, custom_rev_before);
    let legacy_id = legacy_after.authorization_id.as_deref().unwrap();
    let custom_id = custom_after.authorization_id.as_deref().unwrap();
    assert!(!uuid::Uuid::parse_str(legacy_id).unwrap().is_nil());
    assert!(!uuid::Uuid::parse_str(custom_id).unwrap().is_nil());
    assert_ne!(legacy_id, custom_id);
    reopened.shutdown().await.unwrap();
}

pub(super) async fn reopen(
    bin: &Path,
    capsule_dir: &Path,
    dirs: &EnvDirs,
    fixture: &Fixture,
) -> (MakaServer, MakaServerClient, u64) {
    if let Some(builtin) = &fixture.builtin_server {
        verify_builtin_reopen(bin, capsule_dir, dirs, builtin).await;
    }
    verify_v5_default_host_name_repair().await;
    let membership = tokio::fs::read(dirs.root.join("maka-server.json"))
        .await
        .unwrap();
    let membership: Value = serde_json::from_slice(&membership).unwrap();
    assert_eq!(membership["rootId"], fixture.root_id);
    assert_eq!(membership["peerId"], fixture.peer_id);
    let origin: reqwest::Url = membership["serverUrl"].as_str().unwrap().parse().unwrap();
    let port = origin.port().unwrap();
    let (server, client, pin) = start(
        &capsule_dir.join("maka-server"),
        None,
        ([127, 0, 0, 1], port).into(),
    )
    .await;
    assert_eq!(pin, fixture.pin);
    let directory = client.directory(ADMIN).await.unwrap();
    assert_eq!(directory.directory_revision, fixture.revision);
    assert_eq!(
        directory.revoked_hosts,
        std::slice::from_ref(&fixture.revoked)
    );
    let [host] = &directory.hosts[..] else {
        panic!("expected one saved Host")
    };
    assert_eq!(host.root_id.as_str(), fixture.root_id);
    assert_eq!(host.peer_id.as_str(), fixture.peer_id);
    assert_eq!(host.display_name, "Compat Host");
    let authorization = host.authorization_id.as_deref().unwrap();
    assert!(!uuid::Uuid::parse_str(authorization).unwrap().is_nil());
    assert_eq!(
        membership["relayUrls"],
        serde_json::to_value(&host.relay_urls).unwrap()
    );
    let snapshot = client.latest_config(ADMIN, None).await.unwrap();
    assert_eq!(
        snapshot.as_ref().map(|snapshot| snapshot.revision),
        fixture.shared_config_revision
    );
    if let Some(snapshot) = snapshot {
        assert_eq!(
            snapshot.config.settings.display_name.as_deref(),
            Some(SNAPSHOT_NAME)
        );
    }
    if let Some(offline) = &fixture.offline_mirror {
        let root: RegisteredRootId = fixture.root_id.parse().unwrap();
        let transcript = client
            .mirror_transcript(ADMIN, &root, &offline.session_id, None, None)
            .await
            .expect("offline mirrored transcript must survive cold reopen before Host starts");
        assert!(!transcript.source_online);
        assert!(
            transcript
                .messages
                .iter()
                .any(|m| m.body_text == offline.needle),
            "offline mirrored message missing after cold reopen"
        );
        let search = client
            .mirror_search(ADMIN, &offline.needle, None)
            .await
            .unwrap();
        assert!(
            search
                .hits
                .iter()
                .any(|h| h.session_id == offline.session_id),
            "offline mirrored FTS entry missing after cold reopen"
        );
        let synced = client
            .mirror_sync(membership["hostToken"].as_str().unwrap(), None)
            .await
            .unwrap();
        assert!(synced.supports_history_digests);
        assert_eq!(
            synced
                .inventory
                .expect("expected inventory on None cursor")
                .history_digests
                .get(&offline.session_id)
                .map(String::as_str),
            Some(offline.source_digest.as_str())
        );
    }
    let next = publish(
        &client,
        fixture.shared_config_revision.unwrap_or(0),
        CONTINUATION_NAME,
    )
    .await;
    (server, client, next)
}

async fn publish(client: &MakaServerClient, expected_revision: u64, name: &str) -> u64 {
    let reply = client
        .publish_config(
            ADMIN,
            &PublishConfig {
                expected_revision,
                config: SharedConfig {
                    settings: SharedSettings {
                        display_name: Some(name.into()),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            },
        )
        .await
        .unwrap();
    assert_eq!(reply.revision, expected_revision + 1);
    reply.revision
}

pub(super) async fn verify_live(
    client: &MakaServerClient,
    fixture: &Fixture,
    manifest: &super::CapsuleManifest,
    dirs: &EnvDirs,
) {
    let health = client.health().await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let directory = client.directory(ADMIN).await.unwrap();
            let host = &directory.hosts[0];
            if host.online && host.relay_urls == health.relay_urls {
                assert_eq!(
                    host.capabilities,
                    [
                        "native-peer".to_owned(),
                        format!(
                            "maka-version:{}",
                            maka_updater::BuildInfo::current().version
                        ),
                        format!("agent-contract:{}", *maka_agent_api::CONTRACT_DIGEST),
                    ]
                );
                assert!(directory.directory_revision > fixture.revision);
                if let Some(url) = &fixture.alternate_url {
                    let data = tokio::fs::read(dirs.root.join("maka-server.json"))
                        .await
                        .unwrap();
                    let membership: Value = serde_json::from_slice(&data).unwrap();
                    assert!(
                        membership["serverUrls"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|u| u == url)
                    );
                }
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("reopened Host did not heartbeat with the new relay");
    let root: RegisteredRootId = fixture.root_id.parse().unwrap();
    tokio::time::timeout(Duration::from_secs(45), async {
        let expected = format!("Pre-upgrade turn complete {}.", manifest.nonce);
        loop {
            let search = client
                .mirror_search(ADMIN, &manifest.room_pre_message, None)
                .await
                .unwrap();
            let room_indexed = search
                .hits
                .iter()
                .any(|hit| hit.session_id == manifest.room_id);
            if room_indexed
                && let Ok(transcript) = client
                    .mirror_transcript(ADMIN, &root, &manifest.primary_session_id, None, None)
                    .await
                && transcript.messages.iter().any(|message| {
                    message.role == "assistant" && message.body_text.contains(&expected)
                })
            {
                assert!(transcript.read_only_mirror);
                assert!(transcript.source_online);
                let room = client
                    .mirror_transcript(ADMIN, &root, &manifest.room_id, None, None)
                    .await
                    .unwrap();
                assert!(
                    room.messages
                        .iter()
                        .any(|message| message.body_text == manifest.room_pre_message)
                );
                let sessions = client
                    .mirror_sessions(
                        ADMIN,
                        &MirrorSessionFilter {
                            root_id: Some(root),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                if let Some(side) = &manifest.side_session_id {
                    assert!(
                        sessions
                            .sessions
                            .iter()
                            .any(|entry| entry.session.session_id == *side)
                    );
                }
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("reopened Host did not mirror historical Room and Agent text");
}

pub(super) async fn verify_continuation(
    client: &MakaServerClient,
    fixture: &Fixture,
    manifest: &super::CapsuleManifest,
    post_nonce: &str,
) {
    let root: RegisteredRootId = fixture.root_id.parse().unwrap();
    let pre = format!("Pre-upgrade turn complete {}.", manifest.nonce);
    let post = format!("Post-upgrade continuation complete {post_nonce}.");
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let transcript = client
                .mirror_transcript(ADMIN, &root, &manifest.primary_session_id, None, None)
                .await
                .unwrap();
            if let Some(index) = transcript
                .messages
                .iter()
                .position(|message| message.body_text == post)
            {
                let retained = transcript.messages[..index]
                    .iter()
                    .filter(|message| message.body_text == pre)
                    .count();
                assert_eq!(
                    retained, 1,
                    "mirror must preserve the prior Agent prefix exactly once"
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("Host did not mirror its appended Agent turn");
}
