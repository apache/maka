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

use maka_agent_facts::configuration::*;
use maka_config::ConfigurationStore;
use maka_event_log::root::{RootNamespaces, RootOwner};
use serde_json::json;
use std::sync::Arc;

#[tokio::test]
async fn replacing_a_usage_key_retires_its_reading_without_changing_inference_authority() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        ConfigurationStore::for_root(super::support::root(directory.path()))
            .await
            .unwrap(),
    );
    let provider = json!({"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"tencent-token-plan-enterprise"});
    let configuration = json!({"baseUrl":"https://tokenhub.tencentmaas.com/plan/v3"});
    let CatalogMutationResult::Committed { connection: Some(connection), .. } = store
        .create_connection(serde_json::from_value(json!({
            "expectedCatalogRevision": 0,
            "connection": {
                "slug":"token-plan","name":"Token Plan","provider":provider,"configuration":configuration,
                "enabled":true,"enabledModelIds":[]
            }
        })).unwrap()).await.unwrap() else { panic!("connection creation failed") };
    let target = ConnectionCredentialTarget {
        connection_id: connection.connection_id.clone(),
        revision: connection.revision,
        slug: "token-plan".into(),
        provider: serde_json::from_value(provider).unwrap(),
        configuration,
    };
    let mut input = SetCredentialInput {
        locator: CredentialLocator::Connection {
            connection_id: connection.connection_id.clone(),
            kind: ConnectionCredentialKind::Usage,
        },
        expected: None,
        expected_connection: Some(target.clone()),
        secret: r#"{"accessKeyId":"ak-fixture","secretAccessKey":"first","teamId":"team-first"}"#
            .into(),
    };
    let CredentialMutationResult::Committed { status, .. } =
        store.set_credential(input.clone(), 1).await.unwrap()
    else {
        panic!("usage key did not commit")
    };
    let observed = store
        .observe_usage(connection.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        observed.access_key().unwrap().unwrap().team_id.as_deref(),
        Some("team-first")
    );
    assert!(
        store
            .usage_fingerprint_current(&observed.fingerprint(true))
            .await
            .unwrap()
    );

    let saved = status.basis().unwrap();
    input.expected = Some(CredentialIdentityBasis {
        credential_id: saved.credential_id,
        revision: saved.revision,
    });
    input.secret =
        r#"{"accessKeyId":"ak-fixture","secretAccessKey":"second","teamId":"team-second"}"#.into();
    assert!(matches!(
        store.set_credential(input, 2).await.unwrap(),
        CredentialMutationResult::Committed { .. }
    ));
    assert!(
        !store
            .usage_fingerprint_current(&observed.fingerprint(true))
            .await
            .unwrap()
    );
    assert!(
        store
            .usage_fingerprint_current(&observed.fingerprint(false))
            .await
            .unwrap()
    );
    assert!(store.provider_credential(target).await.unwrap().is_none());
    let rotated = store.observe_usage(connection).await.unwrap().unwrap();
    assert_ne!(rotated.fingerprint(true), observed.fingerprint(true));
    assert_eq!(rotated.fingerprint(false), observed.fingerprint(false));
    assert_eq!(
        rotated.access_key().unwrap().unwrap().team_id.as_deref(),
        Some("team-second")
    );
}

#[tokio::test]
async fn catalog_and_vault_keep_independent_cas_and_private_material_across_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let namespaces = RootNamespaces {
        ownership: temp.path().join("owners"),
        control: temp.path().join("control"),
    };
    let owner = Arc::new(RootOwner::create(&root, &namespaces).unwrap());
    let store = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    let create: CreateCatalogConnectionInput = serde_json::from_value(json!({
        "expectedCatalogRevision":0,
        "connection":{"slug":"local-fixture","name":"Local fixture","provider":{"packageId":"external","entryId":"api","scope":"profile","name":"api"},
        "configuration":{"baseUrl":"http://127.0.0.1:18080/v1"},"enabled":true,"enabledModelIds":["fixture-model"]}
    })).unwrap();
    let created = store.create_connection(create.clone()).await.unwrap();
    let CatalogMutationResult::Committed {
        catalog_revision: 1,
        connection: Some(basis),
    } = created
    else {
        panic!("expected first connection commit");
    };
    assert!(matches!(
        store.create_connection(create).await.unwrap(),
        CatalogMutationResult::RevisionConflict {
            expected_revision: 0,
            actual_revision: 1
        }
    ));
    let locator = CredentialLocator::Connection {
        connection_id: basis.connection_id.clone(),
        kind: ConnectionCredentialKind::RequestHeaders,
    };
    let expected_connection = ConnectionCredentialTarget {
        connection_id: basis.connection_id.clone(),
        revision: 1,
        slug: "local-fixture".into(),
        provider: serde_json::from_value(
            json!({"packageId":"external","entryId":"api","scope":"profile","name":"api"}),
        )
        .unwrap(),
        configuration: json!({"baseUrl":"http://127.0.0.1:18080/v1"}),
    };
    let input = SetCredentialInput {
        locator: locator.clone(),
        expected: None,
        expected_connection: Some(expected_connection.clone()),
        secret: r#"{"X-Fixture":"dummy-private-fixture"}"#.into(),
    };
    let saved = store.set_credential(input.clone(), 42).await.unwrap();
    let CredentialMutationResult::Committed {
        vault_revision: 1,
        status,
    } = saved
    else {
        panic!("expected first credential commit");
    };
    let CredentialState::Configured {
        credential_id,
        revision: 1,
        updated_at: 42,
    } = &status.state
    else {
        panic!("expected configured credential metadata");
    };
    assert!(matches!(
        store.set_credential(input.clone(), 43).await.unwrap(),
        CredentialMutationResult::CredentialStale {
            expected: None,
            actual: Some(_)
        }
    ));
    let mut stale_target = input;
    stale_target
        .expected_connection
        .as_mut()
        .unwrap()
        .configuration = json!({"baseUrl":"http://127.0.0.1:18081/v1"});
    assert!(matches!(
        store.set_credential(stale_target, 44).await.unwrap(),
        CredentialMutationResult::ConnectionStale { .. }
    ));
    let target = ConnectionTarget {
        connection_id: basis.connection_id.clone(),
        model_id: "fixture-model".into(),
    };
    assert!(matches!(
        store
            .set_default_target(SetDefaultConnectionTargetInput {
                expected_catalog_revision: 1,
                target: Some(target.clone()),
            })
            .await
            .unwrap(),
        CatalogMutationResult::Committed {
            catalog_revision: 2,
            connection: None
        }
    ));
    let catalog = store.catalog().await.unwrap();
    assert_eq!(catalog.default_target, Some(target.clone()));
    assert!(
        catalog.connections[0].models.is_empty(),
        "manual enabled model needs no fabricated discovery"
    );
    assert!(
        !serde_json::to_string(&catalog)
            .unwrap()
            .contains("dummy-private-fixture")
    );
    assert!(
        !serde_json::to_string(&status)
            .unwrap()
            .contains("dummy-private-fixture")
    );
    assert_eq!(
        store
            .credential_secret(&locator, Some(&expected_connection))
            .await
            .unwrap()
            .as_deref(),
        Some(r#"{"X-Fixture":"dummy-private-fixture"}"#)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(root.join("configuration-rust.sqlite"))
                .unwrap()
                .permissions()
                .mode()
                & 0o077,
            0
        );
    }
    drop(owner);
    assert!(
        RootOwner::open(&root, &namespaces).is_err(),
        "configuration store retains root authority"
    );
    store.close().await.unwrap();
    let owner = Arc::new(RootOwner::open(&root, &namespaces).unwrap());
    let store = ConfigurationStore::for_root(owner).await.unwrap();
    assert_eq!(store.catalog().await.unwrap(), catalog);
    let CredentialVaultQueryResult::Status { status: reopened } =
        store.credential_status(locator.clone()).await.unwrap()
    else {
        panic!("expected existing connection");
    };
    assert_eq!(reopened, status);
    assert_eq!(
        store
            .credential_secret(&locator, Some(&expected_connection))
            .await
            .unwrap()
            .as_deref(),
        Some(r#"{"X-Fixture":"dummy-private-fixture"}"#)
    );
    let deleted = store
        .delete_credential(DeleteCredentialInput {
            expected_connection: Some(expected_connection.clone()),
            expected: CredentialVersionBasis {
                locator: locator.clone(),
                credential_id: credential_id.clone(),
                revision: 1,
            },
        })
        .await
        .unwrap();
    assert!(matches!(
        deleted,
        CredentialMutationResult::Committed {
            vault_revision: 2,
            status: CredentialStatus {
                state: CredentialState::Absent,
                ..
            }
        }
    ));
    assert!(
        store
            .credential_secret(&locator, Some(&expected_connection))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        store.catalog().await.unwrap().revision,
        2,
        "vault writes do not invent catalog changes"
    );
}

#[tokio::test]
async fn usage_fingerprint_and_currency_stay_aligned_across_credentials_and_proxy_auth() {
    use maka_agent_facts::configuration::policy::{
        NetworkProxy,
        network_update::{CredentialTarget, CredentialUpdate, Update, UpdateResult},
    };
    use maka_agent_facts::provider::Credential;

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        ConfigurationStore::for_root(super::support::root(dir.path()))
            .await
            .unwrap(),
    );
    let create = serde_json::from_value(json!({
        "expectedCatalogRevision": 0,
        "connection": {
            "slug":"openai-main","name":"OpenAI","enabled":true,"enabledModelIds":["gpt-5"],
            "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"openai"},
            "configuration":{"baseUrl":"https://api.openai.com/v1"}
        }
    })).unwrap();
    let CatalogMutationResult::Committed {
        connection: Some(mut basis),
        ..
    } = store.create_connection(create).await.unwrap()
    else {
        panic!("create failed")
    };
    super::support::login(&store, &basis.connection_id, "key-1").await;
    basis.revision += 1;

    async fn verify(
        s: &ConfigurationStore,
        prev: maka_config::UsageObservation,
        basis: &ConnectionVersionBasis,
        prov_cur: bool,
        key_cur: bool,
    ) -> maka_config::UsageObservation {
        let next = s.observe_usage(basis.clone()).await.unwrap().unwrap();
        for (uses_key, expected) in [(false, prov_cur), (true, key_cur)] {
            assert_eq!(
                s.usage_fingerprint_current(&prev.fingerprint(uses_key))
                    .await
                    .unwrap(),
                expected
            );
            assert_eq!(
                next.fingerprint(uses_key) == prev.fingerprint(uses_key),
                expected
            );
            assert!(
                s.usage_fingerprint_current(&next.fingerprint(uses_key))
                    .await
                    .unwrap()
            );
        }
        next
    }

    let obs = store.observe_usage(basis.clone()).await.unwrap().unwrap();
    assert!(
        store
            .usage_fingerprint_current(&obs.fingerprint(false))
            .await
            .unwrap()
    );

    let conn = store
        .observe_enabled_connection(basis.connection_id.clone())
        .await
        .unwrap()
        .unwrap();
    let refreshed = conn
        .credential
        .unwrap()
        .commit_refresh(
            Credential {
                secret: "oauth-rotated".into(),
                refresh_at: Some(60_000),
            },
            2,
        )
        .await
        .unwrap();
    assert!(refreshed.is_some());
    let obs = verify(&store, obs, &basis, false, true).await;

    let ConnectionCatalogEntry {
        connection_id,
        slug,
        provider,
        configuration,
        ..
    } = conn.connection;
    let hdrs = SetCredentialInput {
        locator: CredentialLocator::Connection {
            connection_id: connection_id.clone(),
            kind: ConnectionCredentialKind::RequestHeaders,
        },
        expected: None,
        expected_connection: Some(ConnectionCredentialTarget {
            connection_id,
            revision: basis.revision,
            slug,
            provider,
            configuration,
        }),
        secret: r#"{"X-Tenant":"alpha"}"#.into(),
    };
    let res = store.set_credential(hdrs, 3).await.unwrap();
    assert!(matches!(res, CredentialMutationResult::Committed { .. }));
    let mut obs = verify(&store, obs, &basis, false, true).await;

    let CredentialMutationResult::Committed { status: p0, .. } = store
        .set_credential(
            SetCredentialInput {
                locator: CredentialLocator::NetworkProxy {
                    kind: PasswordKind::Password,
                },
                expected: None,
                expected_connection: None,
                secret: "p0".into(),
            },
            4,
        )
        .await
        .unwrap()
    else {
        panic!("proxy password write failed")
    };
    obs = verify(&store, obs, &basis, true, true).await;

    let policy0 = store.runtime_policy().await.unwrap();
    let auth_proxy = NetworkProxy {
        enabled: true,
        auth_enabled: true,
        host: "127.0.0.1".into(),
        port: 8888,
        username: "u".into(),
        ..policy0.policy.network_proxy.clone()
    };
    let (mut rev, mut exp_cred, mut prev_proxy) =
        (policy0.revision, p0.basis(), policy0.policy.network_proxy);
    for (secret, ts) in [("p1", 5), ("p2", 6)] {
        let update = Update {
            expected_policy_revision: rev,
            expected_credential: exp_cred,
            network_proxy: auth_proxy.clone(),
            credential: CredentialUpdate::Replace {
                secret: secret.into(),
                expected_target: Some(CredentialTarget::from_proxy(&prev_proxy)),
            },
        };
        let UpdateResult::Committed {
            revision,
            credential_status,
        } = store.update_network_proxy(update, ts).await.unwrap()
        else {
            panic!("proxy update failed")
        };
        (rev, exp_cred, prev_proxy) = (revision, credential_status.basis(), auth_proxy.clone());
        obs = verify(&store, obs, &basis, false, false).await;
    }
}
