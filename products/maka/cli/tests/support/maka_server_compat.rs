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

use super::{EnvDirs, build_command};
use maka_remote_pairing::{DeviceIdentity, directory::RevokedHost};
use maka_remote_transport::{
    TlsTrust,
    maka_server::{
        InviteRequest, InviteRole, MakaServer, MakaServerClient, MakaServerConfig,
        MirrorSessionFilter, PublishConfig, RegisteredRootId, SharedConfig, SharedSettings,
    },
    server::RelayTls,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{net::SocketAddr, path::Path, time::Duration};

const ADMIN: &str = "maka-directory-compat-fixture";
const SNAPSHOT_NAME: &str = "Shared compatibility preferences";
pub(super) const CONTINUATION_NAME: &str = "Shared compatibility preferences after upgrade";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Fixture {
    root_id: String,
    peer_id: String,
    pin: String,
    revision: u64,
    revoked: RevokedHost,
    #[serde(default)]
    shared_config_revision: Option<u64>,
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
        credentials: Some(credentials),
        publish_pin: true,
        relay_auth_token: None,
        admin_token,
        notify_webhook: None,
        limits: Default::default(),
        web_origins: Vec::new(),
        web_limits: Default::default(),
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
    let joined = build_command(bin, dirs)
        .args([
            "host",
            "join",
            client.server_url(),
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
    server.shutdown().await.unwrap();
    Fixture {
        root_id: joined["rootId"].as_str().unwrap().into(),
        peer_id: joined["peerId"].as_str().unwrap().into(),
        pin,
        revision,
        revoked,
        shared_config_revision: Some(shared_config_revision),
    }
}

pub(super) async fn reopen(
    capsule_dir: &Path,
    dirs: &EnvDirs,
    fixture: &Fixture,
) -> (MakaServer, MakaServerClient, u64) {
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
) {
    let health = client.health().await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let directory = client.directory(ADMIN).await.unwrap();
            let host = &directory.hosts[0];
            if host.online && host.relay_urls == health.relay_urls {
                assert_eq!(host.capabilities, ["native-peer"]);
                assert!(directory.directory_revision > fixture.revision);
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
