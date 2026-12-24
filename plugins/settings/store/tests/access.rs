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

use maka_agent_facts::access::ManagedPrincipalKind;
use maka_config::{
    ConfigurationStore,
    access::{
        AccessCreateMode, AccessCredential, CredentialState, PeerAccessSync, PeerGrant, PeerId,
    },
};
use maka_event_log::root::{RootNamespaces, RootOwner};
use std::sync::Arc;

fn credential(id: &str, digit: &str, pending: bool) -> AccessCredential {
    AccessCredential {
        credential_id: id.into(),
        credential_hash: digit.repeat(64),
        principal_id: "owner".into(),
        principal_kind: ManagedPrincipalKind::RemoteOwner,
        grants: vec![
            "host.status".into(),
            "access.credential.finalize".into(),
            "future.operation".into(),
        ],
        can_publish_client_capabilities: true,
        can_use_host_paths: false,
        created_at: "2026-09-12T00:00:00.000Z".into(),
        capability_owner: None,
        state: if pending {
            CredentialState::Pending {
                expires_at: 100,
                bind_client_instance: true,
            }
        } else {
            CredentialState::Active {
                client_instance_id: None,
            }
        },
    }
}

async fn setup() -> (tempfile::TempDir, RootNamespaces, ConfigurationStore) {
    let temp = tempfile::tempdir().unwrap();
    let namespaces = RootNamespaces {
        ownership: temp.path().join("owners"),
        control: temp.path().join("control"),
    };
    let owner = Arc::new(RootOwner::create(&temp.path().join("root"), &namespaces).unwrap());
    let store = ConfigurationStore::for_root(owner).await.unwrap();
    (temp, namespaces, store)
}

#[tokio::test]
async fn racing_finalizers_bind_once_and_owner_snapshot_survives_revocation_and_reopen() {
    let (temp, namespaces, store) = setup().await;
    let catalog = store.catalog().await.unwrap();
    store
        .create_access_credential(credential("old", "a", false), AccessCreateMode::Issue, None)
        .await
        .unwrap();
    let active = store
        .finalize_access_credential("old".into(), "cannot-bind".into(), None, 0)
        .await
        .unwrap();
    assert!(!active.value.reconnect_required);
    assert!(
        !store
            .has_active_bound_client_identity("owner".into(), "cannot-bind".into())
            .await
            .unwrap()
    );
    let mut provider = credential("provider", "c", false);
    provider.principal_kind = ManagedPrincipalKind::CapabilityProvider;
    provider.principal_id = "provider".into();
    assert!(
        store
            .create_access_credential(
                provider.clone(),
                AccessCreateMode::Issue,
                Some("old".into())
            )
            .await
            .is_err()
    );
    store
        .create_access_credential(
            credential("candidate", "b", true),
            AccessCreateMode::Prepare,
            None,
        )
        .await
        .unwrap();
    let (first, second) = tokio::join!(
        store.finalize_access_credential("candidate".into(), "client-a".into(), None, 99),
        store.finalize_access_credential("candidate".into(), "client-b".into(), None, 99)
    );
    assert_ne!(first.is_ok(), second.is_ok());
    let winner = if first.is_ok() {
        "client-a"
    } else {
        "client-b"
    };
    let change = first.or(second).unwrap();
    assert!(change.value.reconnect_required);
    assert_eq!(change.revoked, ["old"]);
    assert!(
        !store
            .finalize_access_credential("candidate".into(), winner.into(), Some(winner.into()), 101)
            .await
            .unwrap()
            .value
            .reconnect_required
    );
    assert!(
        store
            .finalize_access_credential("candidate".into(), winner.into(), None, 101)
            .await
            .unwrap()
            .value
            .reconnect_required
    );
    assert!(
        store
            .has_active_bound_client_identity("owner".into(), winner.into())
            .await
            .unwrap()
    );
    let created = store
        .create_access_credential(provider, AccessCreateMode::Issue, Some("candidate".into()))
        .await
        .unwrap()
        .value;
    assert_eq!(
        created
            .capability_owner
            .as_ref()
            .unwrap()
            .client_instance_id,
        winner
    );
    assert!(
        store
            .revoke_access_credential("candidate".into(), "2026-09-12T01:00:00Z".into())
            .await
            .unwrap()
            .value
    );
    assert!(
        !store
            .has_active_bound_client_identity("owner".into(), winner.into())
            .await
            .unwrap()
    );
    assert_eq!(store.catalog().await.unwrap(), catalog);
    store.close().await.unwrap();
    let reopened = ConfigurationStore::for_root(Arc::new(
        RootOwner::open(&temp.path().join("root"), &namespaces).unwrap(),
    ))
    .await
    .unwrap();
    let authenticated = reopened
        .authenticate_access_credential("c".repeat(64), 500)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(authenticated).unwrap(),
        serde_json::to_value(created).unwrap()
    );
    assert!(
        reopened
            .authenticate_access_credential("b".repeat(64), 500)
            .await
            .unwrap()
            .is_none()
    );
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn direct_pairing_survives_directory_removal_but_admin_does_not() {
    let (_temp, _namespaces, store) = setup().await;
    let grant = "publication";
    let peer = PeerId::new("paired-control".into()).unwrap();
    store
        .grant_host_peer_access(peer.clone(), grant.into())
        .await
        .unwrap();
    let snapshot = || {
        store.sync_host_peer_access(
            grant.into(),
            PeerAccessSync::Snapshot,
            vec![peer.clone()],
            Default::default(),
            vec![],
        )
    };
    for (mode, revoked) in [
        (PeerAccessSync::Snapshot, vec![]),
        (PeerAccessSync::Delta, vec![peer.clone()]),
    ] {
        snapshot().await.unwrap();
        store
            .set_host_admin(peer.clone(), grant.into(), true)
            .await
            .unwrap();
        snapshot().await.unwrap();
        assert!(
            store
                .is_host_admin(peer.clone(), grant.into())
                .await
                .unwrap()
        );
        let removed = store
            .sync_host_peer_access(grant.into(), mode, vec![], Default::default(), revoked)
            .await
            .unwrap();
        assert!(removed.is_empty());
        assert!(
            store
                .has_host_peer_access(peer.clone(), grant.into())
                .await
                .unwrap()
        );
        snapshot().await.unwrap();
        assert!(
            !store
                .is_host_admin(peer.clone(), grant.into())
                .await
                .unwrap()
        );
    }
    store.close().await.unwrap();
}

#[tokio::test]
async fn transport_peer_grants_are_durable_and_scoped_to_one_host_publication() {
    let (temp, namespaces, store) = setup().await;
    let grant = "host-publication";
    let peer = PeerId::new("transport-key".into()).unwrap();
    store
        .grant_host_peer_access(peer.clone(), grant.into())
        .await
        .unwrap();
    assert!(
        !store
            .is_host_admin(peer.clone(), grant.into())
            .await
            .unwrap()
    );
    store
        .set_host_admin(peer.clone(), grant.into(), true)
        .await
        .unwrap();
    store.close().await.unwrap();

    let reopen = || async {
        let owner = RootOwner::open_existing(&temp.path().join("root"), &namespaces).unwrap();
        ConfigurationStore::for_root(Arc::new(owner)).await.unwrap()
    };
    let store = reopen().await;
    assert!(
        store
            .has_host_peer_access(peer.clone(), grant.into())
            .await
            .unwrap()
    );
    assert!(
        !store
            .has_host_peer_access(peer.clone(), "different-publication".into())
            .await
            .unwrap()
    );
    assert!(
        store
            .is_host_admin(peer.clone(), grant.into())
            .await
            .unwrap()
    );
    assert!(
        !store
            .is_host_admin(peer.clone(), "different-publication".into())
            .await
            .unwrap()
    );
    let updated = store
        .sync_host_peer_access(
            grant.into(),
            PeerAccessSync::Snapshot,
            vec![peer.clone()],
            [(peer.clone(), "enrolled-root".into())].into(),
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(updated.as_slice(), std::slice::from_ref(&peer));
    assert!(
        !store
            .is_host_admin(peer.clone(), grant.into())
            .await
            .unwrap()
    );
    store.close().await.unwrap();

    let store = reopen().await;
    assert!(matches!(
        store.host_peer_grant(peer.clone(), grant.into()).await.unwrap(),
        Some(PeerGrant::Root(root)) if root == "enrolled-root"
    ));
    assert!(
        store
            .host_peer_grant(peer.clone(), "different-publication".into())
            .await
            .unwrap()
            .is_none()
    );
    assert!(store.revoke_host_peer_access(peer.clone()).await.unwrap());
    store
        .sync_host_peer_access(
            grant.into(),
            PeerAccessSync::Snapshot,
            Vec::new(),
            [(peer.clone(), "enrolled-root".into())].into(),
            Vec::new(),
        )
        .await
        .unwrap();
    assert!(
        store
            .host_peer_grant(peer.clone(), grant.into())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        store
            .host_device_policies(vec![peer.as_str().into()], grant.into())
            .await
            .unwrap()[peer.as_str()],
        maka_config::access::HostDevicePolicy {
            allowed_on_host: false,
            grant_applied: false,
            host_admin: false,
        }
    );
    let other = PeerId::new("other-device-key".into()).unwrap();
    store
        .grant_host_peer_access(other.clone(), grant.into())
        .await
        .unwrap();
    assert!(store.revoke_host_peer_access(other.clone()).await.unwrap());
    assert!(
        store
            .clear_host_peer_local_revocation(peer.clone())
            .await
            .unwrap()
    );
    assert_eq!(
        store
            .host_device_policies(vec![other.as_str().into()], grant.into())
            .await
            .unwrap()[other.as_str()],
        maka_config::access::HostDevicePolicy {
            allowed_on_host: false,
            grant_applied: false,
            host_admin: false,
        }
    );
    assert!(
        store
            .host_peer_grant(peer.clone(), grant.into())
            .await
            .unwrap()
            .is_none()
    );
    store
        .sync_host_peer_access(
            grant.into(),
            PeerAccessSync::Snapshot,
            vec![peer.clone(), other.clone()],
            Default::default(),
            Vec::new(),
        )
        .await
        .unwrap();
    assert!(
        store
            .has_host_peer_access(peer, grant.into())
            .await
            .unwrap()
    );
    assert!(
        !store
            .has_host_peer_access(other, grant.into())
            .await
            .unwrap()
    );
    store.close().await.unwrap();
}

fn pairing_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .try_into()
        .unwrap()
}

async fn pairing_invite(store: &ConfigurationStore, expires_at_ms: u64, now_ms: u64) {
    store
        .create_host_peer_pairing_invite(
            maka_config::access::NewHostPeerPairingInvite {
                invite_id: "invite".into(),
                secret_hash: [1; 32],
                host_grant: "published".into(),
                label: None,
                expires_at_ms,
                created_at: "issue time".into(),
            },
            now_ms,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn only_one_pairing_invite_redeemer_wins() {
    let (_temp, _namespaces, store) = setup().await;
    let now = pairing_now_ms();
    pairing_invite(&store, now + 60_000, now).await;
    let state = |at| store.host_peer_pairing_invite_state("invite".into(), "published".into(), at);
    use maka_config::access::PairingInviteState;
    assert_eq!(state(now).await.unwrap(), PairingInviteState::Pending);
    assert_eq!(
        state(now + 60_000).await.unwrap(),
        PairingInviteState::Expired
    );
    let redeem = |peer: &str, grant: &str| {
        store.redeem_host_peer_pairing_invite(
            [1; 32],
            PeerId::new(peer.into()).unwrap(),
            grant.into(),
            "device-scope".into(),
            Some(format!("{peer} label")),
        )
    };
    assert!(!redeem("wrong-grant", "obsolete").await.unwrap());
    let (first, second) = tokio::join!(redeem("first", "published"), redeem("second", "published"));
    let first = first.unwrap();
    assert_ne!(first, second.unwrap());
    assert_eq!(state(now).await.unwrap(), PairingInviteState::Consumed);
    let devices = store.list_host_peer_access().await.unwrap();
    let [device] = devices.as_slice() else {
        panic!("expected exactly one granted device");
    };
    assert_eq!(device.peer_id, if first { "first" } else { "second" });
    assert_eq!(device.grant, "device-scope");
    assert_eq!(device.label, format!("{} label", device.peer_id));
    assert!(!device.created_at.is_empty());
}

#[tokio::test]
async fn an_invite_that_expires_while_waiting_for_the_writer_is_not_redeemed() {
    use std::time::Duration;

    let (temp, _namespaces, store) = setup().await;
    let now = pairing_now_ms();
    let expires_at = now + 1_000;
    pairing_invite(&store, expires_at, now).await;

    let writer =
        rusqlite::Connection::open(temp.path().join("root/configuration-rust.sqlite")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let redemption = store.redeem_host_peer_pairing_invite(
        [1; 32],
        PeerId::new("waiting-peer".into()).unwrap(),
        "published".into(),
        "device-scope".into(),
        None,
    );
    tokio::pin!(redemption);
    assert!(
        pairing_now_ms() < expires_at,
        "redemption must start before expiry"
    );
    tokio::select! {
        biased;
        result = &mut redemption => panic!("redemption completed while the writer was held: {result:?}"),
        () = async {
            while let Some(remaining) = expires_at.checked_sub(pairing_now_ms()) {
                tokio::time::sleep(Duration::from_millis(remaining + 1)).await;
            }
        } => {}
    }
    writer.execute_batch("COMMIT").unwrap();
    assert!(!redemption.await.unwrap());
    assert!(store.list_host_peer_access().await.unwrap().is_empty());
}

#[tokio::test]
async fn remote_relay_token_is_write_only_scoped_and_cleared_on_remove() {
    use maka_config::remote_access::{RelayAuthUpdate, RemoteAccessUpdate, RemoteRelayUpdate};
    use maka_remote_pairing::RelayEndpoint;

    const TOKEN: &str = "vault-only-token-for-test";
    let (temp, _, store) = setup().await;
    let update = |url: &str, auth| RemoteAccessUpdate {
        enabled: true,
        relay_only: true,
        relays: vec![RemoteRelayUpdate {
            endpoint: RelayEndpoint {
                url: url.into(),
                quic_port: None,
                cert_sha256: None,
            },
            ca_der_path: None,
            auth,
        }],
    };
    let config = store
        .update_remote_access(
            update(
                "https://relay.example.test",
                RelayAuthUpdate::Replace(TOKEN.into()),
            ),
            1,
        )
        .await
        .unwrap();
    assert!(config.relays[0].has_auth_token);
    assert!(!serde_json::to_string(&config).unwrap().contains(TOKEN));
    let transport = store.remote_transport().await.unwrap();
    assert!(transport.relays[0].auth_token.as_deref() == Some(TOKEN));
    assert!(
        store
            .update_remote_access(
                update(
                    "http://relay.example.test",
                    RelayAuthUpdate::Replace(TOKEN.into())
                ),
                2,
            )
            .await
            .is_err()
    );

    for auth in [RelayAuthUpdate::Keep, RelayAuthUpdate::Clear] {
        let retained = matches!(auth, RelayAuthUpdate::Keep);
        let config = store
            .update_remote_access(update("https://RELAY.example.test:443/", auth), 3)
            .await
            .unwrap();
        assert_eq!(config.relays[0].has_auth_token, retained);
    }
    store
        .update_remote_access(
            update(
                "https://relay.example.test",
                RelayAuthUpdate::Replace(TOKEN.into()),
            ),
            4,
        )
        .await
        .unwrap();

    let db =
        rusqlite::Connection::open(temp.path().join("root/configuration-rust.sqlite")).unwrap();
    let json: String = db
        .query_row("SELECT relays FROM host_remote_transport", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(!json.contains(TOKEN));
    let config = store
        .update_remote_access(
            update("https://other.example.test", RelayAuthUpdate::Keep),
            5,
        )
        .await
        .unwrap();
    assert!(!config.relays[0].has_auth_token);
    let previous: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM credentials WHERE secret = ?)",
            [TOKEN],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!previous, "removing the relay must remove its Vault token");
}
