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

//! Read-only export of static Host configuration for bootstrapping a fresh
//! peer Root (such as a WSL2 Root) without taking the live Host's `RootOwner`
//! lock or exposing secrets over public RPC.
//!
//! Only static API-key / request-header connections (bundled `maka.providers`
//! with non-refreshing credentials) are exported. OAuth and any credential with
//! `refresh_at.is_some()` are strictly excluded so independent Roots never race
//! on rotating refresh tokens.

use crate::{
    ConfigError, Result, catalog,
    network::{NetworkConfiguration, NetworkSnapshot},
    oauth, policy,
};
use maka_agent_facts::configuration::{
    ConnectionCredentialKind, CredentialLocator, ModelInfo, ModelOverride,
    policy::{ChatDefaults, NetworkProxy},
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    time::Duration,
};

const STORE_FILE: &str = "configuration-rust.sqlite";
/// Matches maka_providers::api::ID ("maka.providers").
pub const BUNDLED_API_PROVIDER_PACKAGE: &str = "maka.providers";

/// Static connection entry exported for `maka host init --settings-stdin`.
/// Deliberately omits `Debug` because it carries secret material.
#[derive(Clone)]
pub struct StaticConnectionExport {
    pub slug: String,
    pub name: Option<String>,
    pub provider: String,
    pub configuration: Option<Value>,
    pub api_key: Option<String>,
    pub request_headers: Option<BTreeMap<String, String>>,
    pub enabled: Option<bool>,
    pub enabled_model_ids: Vec<String>,
    pub models: Vec<ModelInfo>,
    pub models_fetched_at: Option<u64>,
    pub model_overrides: Option<BTreeMap<String, ModelOverride>>,
    pub request_body_overlay: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefaultTargetExport {
    pub slug: String,
    pub model_id: String,
}

/// Static-only bootstrap payload. Deliberately omits `Debug` because it carries
/// proxy password and static API keys.
#[derive(Clone, Default)]
pub struct StaticBootstrapExport {
    pub network_proxy: Option<NetworkProxy>,
    pub proxy_password: Option<String>,
    pub connections: Option<Vec<StaticConnectionExport>>,
    pub default_target: Option<DefaultTargetExport>,
    pub chat_defaults: Option<ChatDefaults>,
}

/// Combined read-only snapshot from the local Host's configuration store.
#[derive(Clone, Default)]
pub struct StaticBootstrapSnapshot {
    pub settings: StaticBootstrapExport,
    pub network: Option<NetworkConfiguration>,
}

/// Opens `<root_dir>/configuration-rust.sqlite` in read-only mode (no exclusive
/// Root lock) inside one consistent deferred read transaction and extracts only
/// static, non-rotating settings suitable for initializing a fresh peer Root.
pub fn read_static_bootstrap_readonly(root_dir: &Path) -> Result<StaticBootstrapSnapshot> {
    let db_path = root_dir.join(STORE_FILE);
    match std::fs::symlink_metadata(&db_path) {
        Ok(meta) if meta.file_type().is_file() => {}
        Ok(_) => return Ok(StaticBootstrapSnapshot::default()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(StaticBootstrapSnapshot::default());
        }
        Err(error) => return Err(ConfigError::Io(error)),
    }
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_secs(5))?;

    // Single deferred read transaction ensures proxy, password, policy, catalog,
    // and connection credentials come from one consistent SQLite snapshot.
    let tx = conn.unchecked_transaction()?;

    let net_snapshot = NetworkSnapshot::read(&tx)?;
    let proxy = net_snapshot.configuration.proxy.clone();
    let (network_proxy, proxy_password) = if proxy.auth_enabled {
        match net_snapshot.configuration.password.clone() {
            Some(secret) => (Some(proxy), Some(secret)),
            // Do not export an inconsistent auth_enabled=true proxy with no stored password.
            None => (None, None),
        }
    } else {
        (Some(proxy), None)
    };

    let runtime_policy = policy::read(&tx)?;
    let chat_defaults = Some(runtime_policy.policy.chat_defaults);

    let cat = catalog::read(&tx)?;
    let mut exported = Vec::new();
    // Map exported connection_id -> (slug, enabled, enabled_model_ids) for default_target validation.
    let mut exported_index: HashMap<String, (String, bool, Vec<String>)> = HashMap::new();

    for entry in cat.connections {
        // Only bundled static API providers can be initialized cleanly via
        // `maka host init --settings-stdin`; OAuth (maka.codex) and third-party
        // provider packages are never copied across Roots.
        if entry.provider.package_id != BUNDLED_API_PROVIDER_PACKAGE {
            continue;
        }
        let provider_locator = CredentialLocator::Connection {
            connection_id: entry.connection_id.clone(),
            kind: ConnectionCredentialKind::Provider,
        };
        let api_key = match read_secret_optional(&tx, &provider_locator)? {
            Some(raw) => match oauth::decode(&raw) {
                // Any refreshing credential (OAuth / rotating session token)
                // must never be duplicated to another Root.
                Ok(cred) if cred.refresh_at.is_some() => continue,
                Ok(cred) => Some(cred.secret),
                Err(_) => continue,
            },
            None => None,
        };
        let headers_raw = read_secret_optional(
            &tx,
            &CredentialLocator::Connection {
                connection_id: entry.connection_id.clone(),
                kind: ConnectionCredentialKind::RequestHeaders,
            },
        )?;
        let request_headers: Option<BTreeMap<String, String>> = match headers_raw {
            Some(raw) => serde_json::from_str::<BTreeMap<String, String>>(&raw)
                .ok()
                .filter(|headers| !headers.is_empty()),
            None => None,
        };
        if api_key.is_none() && request_headers.is_none() {
            continue;
        }
        exported_index.insert(
            entry.connection_id.clone(),
            (
                entry.slug.clone(),
                entry.enabled,
                entry.enabled_model_ids.clone(),
            ),
        );
        let (models, models_fetched_at) = if !entry.models.is_empty()
            && entry.model_source.is_some()
            && entry.models_fetched_at.is_some()
        {
            (entry.models, entry.models_fetched_at)
        } else {
            (Vec::new(), None)
        };
        exported.push(StaticConnectionExport {
            slug: entry.slug,
            name: Some(entry.name),
            provider: entry.provider.name,
            configuration: Some(entry.configuration),
            api_key,
            request_headers,
            enabled: Some(entry.enabled),
            enabled_model_ids: entry.enabled_model_ids,
            models,
            models_fetched_at,
            model_overrides: entry.model_overrides.filter(|m| !m.is_empty()),
            request_body_overlay: entry.request_body_overlay,
        });
    }

    let default_target = cat.default_target.and_then(|target| {
        let (slug, enabled, enabled_models) = exported_index.get(&target.connection_id)?;
        if !*enabled || !enabled_models.contains(&target.model_id) {
            return None;
        }
        Some(DefaultTargetExport {
            slug: slug.clone(),
            model_id: target.model_id,
        })
    });

    drop(tx);

    Ok(StaticBootstrapSnapshot {
        settings: StaticBootstrapExport {
            network_proxy,
            proxy_password,
            connections: (!exported.is_empty()).then_some(exported),
            default_target,
            chat_defaults,
        },
        network: Some(net_snapshot.configuration),
    })
}

fn read_secret_optional(conn: &Connection, locator: &CredentialLocator) -> Result<Option<String>> {
    let key = serde_json::to_string(locator).map_err(ConfigError::Json)?;
    let secret = conn
        .prepare_cached("SELECT secret FROM credentials WHERE locator = ?")?
        .query_row(params![key], |row| row.get::<_, String>(0))
        .optional()?;
    Ok(secret)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ConfigurationStore;
    use crate::oauth::enrollment::{LoginCompletion, LoginPreparation};
    use maka_agent_facts::{
        configuration::{
            CatalogMutationResult, ConnectionCatalogEntryDraft, ConnectionCredentialTarget,
            ConnectionTarget, CreateCatalogConnectionInput, SetDefaultConnectionTargetInput,
        },
        oauth::{LoginStart, Target as LoginTarget},
        provider::{AuthenticationInput, Credential, Identity},
    };
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use maka_plugin_core::scope::Scope;
    use serde_json::json;
    use std::sync::Arc;

    fn api_provider(name: &str) -> Identity {
        Identity {
            package_id: BUNDLED_API_PROVIDER_PACKAGE.into(),
            entry_id: BUNDLED_API_PROVIDER_PACKAGE.into(),
            scope: Scope::Profile,
            name: name.into(),
        }
    }

    fn codex_provider() -> Identity {
        Identity {
            package_id: "maka.codex".into(),
            entry_id: "maka.codex".into(),
            scope: Scope::Profile,
            name: "chatgpt".into(),
        }
    }

    async fn enroll_provider_credential(
        store: &Arc<ConfigurationStore>,
        attempt_id: &str,
        target: ConnectionCredentialTarget,
        credential: Credential,
    ) {
        let LoginPreparation::Ready(ticket) = store
            .prepare_oauth_login(LoginStart {
                attempt_id: attempt_id.into(),
                target: LoginTarget::Existing {
                    expected: target.clone(),
                    configuration: target.configuration.clone(),
                },
                expected_credential: None,
                authentication: AuthenticationInput {
                    method: "api-key".into(),
                    input: json!({}),
                },
            })
            .await
            .unwrap()
        else {
            panic!("expected ready login ticket");
        };
        assert!(ticket.claim().await.unwrap());
        let LoginCompletion::Committed(_) =
            ticket.complete(credential, 1_700_000_000).await.unwrap()
        else {
            panic!("expected committed credential");
        };
    }

    #[tokio::test]
    async fn exports_static_api_key_connections_and_excludes_oauth_credentials() {
        let temp = tempfile::tempdir().unwrap();
        let namespaces = RootNamespaces::for_current_account().unwrap();
        let owner = Arc::new(RootOwner::create(temp.path(), &namespaces).unwrap());
        let store = Arc::new(ConfigurationStore::for_root(owner).await.unwrap());

        // 1. Static API-key connection (real package ID "maka.providers", refresh_at: None)
        let api_res = store
            .create_connection(CreateCatalogConnectionInput {
                expected_catalog_revision: 0,
                connection: ConnectionCatalogEntryDraft {
                    slug: "openai-static".into(),
                    name: "OpenAI Static".into(),
                    provider: api_provider("openai"),
                    configuration: json!({}),
                    enabled: true,
                    enabled_model_ids: vec!["gpt-5".into()],
                    model_overrides: None,
                    request_body_overlay: None,
                },
            })
            .await
            .unwrap();
        let CatalogMutationResult::Committed {
            connection: Some(api_basis),
            ..
        } = api_res
        else {
            panic!("expected api connection commit");
        };
        enroll_provider_credential(
            &store,
            "attempt-api",
            ConnectionCredentialTarget {
                connection_id: api_basis.connection_id.clone(),
                revision: api_basis.revision,
                slug: "openai-static".into(),
                provider: api_provider("openai"),
                configuration: json!({}),
            },
            Credential {
                secret: "sk-test-static-key".into(),
                refresh_at: None,
            },
        )
        .await;

        // 2. OAuth connection (real package ID "maka.codex" + refresh_at: Some)
        let catalog_revision = store.catalog().await.unwrap().revision;
        let oauth_res = store
            .create_connection(CreateCatalogConnectionInput {
                expected_catalog_revision: catalog_revision,
                connection: ConnectionCatalogEntryDraft {
                    slug: "codex-oauth".into(),
                    name: "Codex OAuth".into(),
                    provider: codex_provider(),
                    configuration: json!({}),
                    enabled: true,
                    enabled_model_ids: vec!["gpt-5-codex".into()],
                    model_overrides: None,
                    request_body_overlay: None,
                },
            })
            .await
            .unwrap();
        let CatalogMutationResult::Committed {
            connection: Some(oauth_basis),
            ..
        } = oauth_res
        else {
            panic!("expected oauth connection commit");
        };
        enroll_provider_credential(
            &store,
            "attempt-oauth",
            ConnectionCredentialTarget {
                connection_id: oauth_basis.connection_id.clone(),
                revision: oauth_basis.revision,
                slug: "codex-oauth".into(),
                provider: codex_provider(),
                configuration: json!({}),
            },
            Credential {
                secret: r#"{"refresh_token":"rt-do-not-copy"}"#.into(),
                refresh_at: Some(1_900_000_000_000),
            },
        )
        .await;

        // 3. Even a bundled api-package entry with refresh_at: Some must be excluded
        let catalog_revision = store.catalog().await.unwrap().revision;
        let rotating_res = store
            .create_connection(CreateCatalogConnectionInput {
                expected_catalog_revision: catalog_revision,
                connection: ConnectionCatalogEntryDraft {
                    slug: "rotating-api".into(),
                    name: "Rotating API".into(),
                    provider: api_provider("openai"),
                    configuration: json!({}),
                    enabled: true,
                    enabled_model_ids: vec!["gpt-5".into()],
                    model_overrides: None,
                    request_body_overlay: None,
                },
            })
            .await
            .unwrap();
        let CatalogMutationResult::Committed {
            connection: Some(rotating_basis),
            ..
        } = rotating_res
        else {
            panic!("expected rotating connection commit");
        };
        enroll_provider_credential(
            &store,
            "attempt-rotating",
            ConnectionCredentialTarget {
                connection_id: rotating_basis.connection_id.clone(),
                revision: rotating_basis.revision,
                slug: "rotating-api".into(),
                provider: api_provider("openai"),
                configuration: json!({}),
            },
            Credential {
                secret: "rotating-token".into(),
                refresh_at: Some(1_900_000_000_000),
            },
        )
        .await;

        // 4. Disabled static connection: exported, but cannot be default_target
        let catalog_revision = store.catalog().await.unwrap().revision;
        let disabled_res = store
            .create_connection(CreateCatalogConnectionInput {
                expected_catalog_revision: catalog_revision,
                connection: ConnectionCatalogEntryDraft {
                    slug: "anthropic-disabled".into(),
                    name: "Anthropic Disabled".into(),
                    provider: api_provider("anthropic"),
                    configuration: json!({}),
                    enabled: false,
                    enabled_model_ids: vec!["claude-4".into()],
                    model_overrides: None,
                    request_body_overlay: None,
                },
            })
            .await
            .unwrap();
        let CatalogMutationResult::Committed {
            connection: Some(disabled_basis),
            ..
        } = disabled_res
        else {
            panic!("expected disabled connection commit");
        };
        enroll_provider_credential(
            &store,
            "attempt-disabled",
            ConnectionCredentialTarget {
                connection_id: disabled_basis.connection_id.clone(),
                revision: disabled_basis.revision,
                slug: "anthropic-disabled".into(),
                provider: api_provider("anthropic"),
                configuration: json!({}),
            },
            Credential {
                secret: "sk-ant-disabled".into(),
                refresh_at: None,
            },
        )
        .await;

        // Point default target at the OAuth connection: must NOT be exported.
        let catalog_revision = store.catalog().await.unwrap().revision;
        store
            .set_default_target(SetDefaultConnectionTargetInput {
                expected_catalog_revision: catalog_revision,
                target: Some(ConnectionTarget {
                    connection_id: oauth_basis.connection_id.clone(),
                    model_id: "gpt-5-codex".into(),
                }),
            })
            .await
            .unwrap();

        let snapshot = read_static_bootstrap_readonly(temp.path()).unwrap();
        let conns = snapshot
            .settings
            .connections
            .expect("static connections exported");
        assert_eq!(conns.len(), 2);
        assert!(conns.iter().any(|c| c.slug == "openai-static"
            && c.provider == "openai"
            && c.api_key.as_deref() == Some("sk-test-static-key")));
        assert!(conns.iter().any(|c| c.slug == "anthropic-disabled"));
        assert!(snapshot.settings.default_target.is_none());

        // Record discovered models on the static connection and verify they are exported.
        let crate::model_fetch::ModelFetchPreparation::Ready(prepared_fetch) = store
            .prepare_model_fetch(&api_basis.connection_id)
            .await
            .unwrap()
        else {
            panic!("expected ModelFetchPreparation::Ready");
        };
        let mut discovered = ModelInfo::new("gpt-5");
        discovered.thinking_levels = Some(vec![maka_agent_facts::execution::ThinkingLevel::High]);
        prepared_fetch
            .complete(vec![discovered.clone()], 1_700_000_123)
            .await
            .unwrap();

        // Now point default target at the enabled static connection with an enabled model: exported!
        let catalog_revision = store.catalog().await.unwrap().revision;
        store
            .set_default_target(SetDefaultConnectionTargetInput {
                expected_catalog_revision: catalog_revision,
                target: Some(ConnectionTarget {
                    connection_id: api_basis.connection_id.clone(),
                    model_id: "gpt-5".into(),
                }),
            })
            .await
            .unwrap();
        let snapshot = read_static_bootstrap_readonly(temp.path()).unwrap();
        assert_eq!(
            snapshot.settings.default_target,
            Some(DefaultTargetExport {
                slug: "openai-static".into(),
                model_id: "gpt-5".into(),
            })
        );
        let openai = snapshot
            .settings
            .connections
            .as_ref()
            .unwrap()
            .iter()
            .find(|c| c.slug == "openai-static")
            .unwrap();
        assert_eq!(openai.models, vec![discovered]);
        assert_eq!(openai.models_fetched_at, Some(1_700_000_123));

        store.shutdown().await.unwrap();
    }
}
