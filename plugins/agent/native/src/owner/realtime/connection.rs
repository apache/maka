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
use super::{Owner, failure};
use maka_agent_facts::configuration::{ConnectionVersionBasis, CredentialVersionBasis, validation};
use maka_agent_ports::{
    model::{Connect, Credentials},
    provider::Connection,
};
use maka_model::{
    ModelError, SendAuthorization,
    duplex::{
        Event, Input, RealtimeModelAdapter, Session, Setup, gemini_live,
        minicpm_omni_fc::{self, InputMode, MiniCpmOmniFc},
        openai_live,
    },
};
use maka_network::Policy;
use std::{
    net::IpAddr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub(crate) fn model(backend: &str) -> Result<&'static str, String> {
    match backend {
        "mini" => Ok("MiniCPM-o5.5"),
        "openai" => Ok("gpt-live-1.2"),
        "gemini" => Ok("gemini-live-duplex-1"),
        _ => Err("Unknown realtime backend".into()),
    }
}

fn mini_url(raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() {
        return Ok(minicpm_omni_fc::URL.into());
    }
    let mut url = reqwest::Url::parse(raw.trim()).map_err(failure)?;
    let host = url.host_str().ok_or("Missing MiniCPM host")?;
    if !(host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("MiniCPM requires a local loopback URL without credentials or fragment".into());
    }
    let scheme = match url.scheme() {
        "http" | "ws" => "ws",
        "https" | "wss" => "wss",
        _ => return Err("Expected a MiniCPM HTTP or WebSocket URL".into()),
    };
    url.set_scheme(scheme)
        .map_err(|_| "Invalid MiniCPM URL scheme")?;
    if url.path() == "/" {
        url.set_path("/backend");
    }
    Ok(url.into())
}

struct Binding {
    connection: ConnectionVersionBasis,
    credential: CredentialVersionBasis,
    network: maka_config::network::NetworkConfiguration,
    checked: AtomicU64,
}

impl Binding {
    async fn recheck(
        &self,
        store: &Arc<maka_config::ConfigurationStore>,
        revision: u64,
    ) -> Result<(), ModelError> {
        let current = store
            .observe_enabled_connection(self.connection.connection_id.clone())
            .await
            .map_err(|e| ModelError::LocalAuthorization(e.to_string()))?;
        if !current.is_some_and(|row| {
            row.connection.revision == self.connection.revision
                && row
                    .credential
                    .is_some_and(|key| key.basis() == &self.credential)
                && row.network.proxy == self.network.proxy
                && row.network.password == self.network.password
        }) {
            return Err(ModelError::LocalAuthorization(
                "Realtime provider connection changed".into(),
            ));
        }
        self.checked.store(revision, Ordering::Relaxed);
        Ok(())
    }
}

fn matches_api_key(
    configuration: &serde_json::Value,
    refresh_at: Option<u64>,
    base: &str,
) -> Result<bool, String> {
    let Some(configured) = configuration["baseUrl"].as_str() else {
        return Ok(false);
    };
    Ok(refresh_at.is_none()
        && validation::normalize_base_url(configured)?.trim_end_matches('/') == base)
}

async fn api_key(
    owner: &Owner,
    session: Option<&str>,
    provider: &str,
    base: &str,
) -> Result<(String, Binding), String> {
    let store = &owner.configuration;
    let mut catalog = store.connection_summaries().await.map_err(failure)?;
    if let Some(default) = catalog.default_target {
        catalog
            .connections
            .sort_by_key(|row| row.basis.connection_id != default.connection_id);
    }
    for candidate in catalog.connections {
        if !candidate.enabled
            || candidate.provider.package_id != maka_providers::api::ID
            || candidate.provider.name != provider
        {
            continue;
        }
        let checked = store.change_revision();
        let Some(material) = store
            .observe_enabled_connection(candidate.basis.connection_id.clone())
            .await
            .map_err(failure)?
        else {
            continue;
        };
        let row = material.connection;
        if row.provider != candidate.provider || row.revision != candidate.basis.revision {
            return Err("Realtime provider connection changed during setup".into());
        }
        let Some(key) = material.credential else {
            continue;
        };
        if !matches_api_key(&row.configuration, key.credential().refresh_at, base)? {
            continue;
        }
        let snapshot = owner.catalog.snapshot.read().await.clone()?;
        let definition = maka_providers::definition(&row.provider, snapshot)?;
        let connection = Connection {
            id: row.connection_id,
            revision: row.revision,
            configuration: row.configuration,
        };
        let Credentials::ApiKey(secret) = definition
            .authorize(
                connection,
                Some(key.credential().clone()),
                session.unwrap_or("realtime-probe").to_owned(),
            )
            .await
            .map_err(failure)?
        else {
            continue;
        };
        return Ok((
            secret,
            Binding {
                connection: candidate.basis,
                credential: key.basis().clone(),
                network: material.network,
                checked: AtomicU64::new(checked),
            },
        ));
    }
    Err(format!(
        "Configure an enabled {provider} connection with an API key at {base} for realtime calls"
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run(
    owner: &Arc<Owner>,
    backend: &str,
    url: &str,
    screen: bool,
    mut setup: Setup,
    input: mpsc::Receiver<Input>,
    events: mpsc::Sender<Event>,
    stop: CancellationToken,
    test: bool,
) -> Result<(), String> {
    let session = if test {
        setup.bootstrap = Default::default();
        None
    } else {
        Some(owner.require_work_baka().await?)
    };
    let (connect, adapter, binding): (Connect, Box<dyn RealtimeModelAdapter>, _) = match backend {
        "mini" => {
            let mode = if screen {
                InputMode::Omni
            } else {
                InputMode::Audio
            };
            (
                Connect {
                    url: mini_url(url)?,
                    headers: vec![],
                },
                Box::new(MiniCpmOmniFc::new(mode)),
                None,
            )
        }
        "openai" => {
            let (key, binding) = api_key(
                owner,
                session.as_deref(),
                "openai",
                "https://api.openai.com/v1",
            )
            .await?;
            (
                Connect {
                    url: openai_live::URL.into(),
                    headers: vec![("authorization".into(), format!("Bearer {key}"))],
                },
                Box::<openai_live::OpenAiLive>::default(),
                Some(binding),
            )
        }
        "gemini" => {
            let (key, binding) = api_key(
                owner,
                session.as_deref(),
                "google",
                "https://generativelanguage.googleapis.com/v1beta",
            )
            .await?;
            (
                Connect {
                    url: gemini_live::URL.into(),
                    headers: vec![("x-goog-api-key".into(), key)],
                },
                Box::<gemini_live::GeminiLive>::default(),
                Some(binding),
            )
        }
        _ => return Err("Unknown realtime backend".into()),
    };
    let policy = match &binding {
        None => Policy::default(),
        Some(binding) => {
            Policy::from_host_settings(&binding.network.proxy, binding.network.password.as_deref())
                .await
                .map_err(failure)?
        }
    };
    let binding = binding.map(Arc::new);
    let guard = Arc::clone(owner);
    let authorize: SendAuthorization = Arc::new(move || {
        if guard.stop.is_cancelled() || session.as_deref().is_some_and(|id| !guard.baka.is(id)) {
            return Box::pin(async { Err(ModelError::Cancelled) });
        }
        if let Some(binding) = &binding {
            let revision = guard.configuration.change_revision();
            if revision != binding.checked.load(Ordering::Relaxed) {
                let binding = Arc::clone(binding);
                let store = Arc::clone(&guard.configuration);
                return Box::pin(async move { binding.recheck(&store, revision).await });
            }
        }
        Box::pin(async { Ok(()) })
    });
    owner
        .model_executor()
        .run_realtime(
            &policy,
            authorize,
            Session {
                connect,
                adapter,
                setup,
                input,
                events,
            },
            stop,
        )
        .await
}

#[test]
fn realtime_api_key_skips_incomplete_oauth_and_other_provider_endpoints() {
    use serde_json::json;
    let base = "https://api.openai.com/v1";
    let rows = [
        (json!({}), None),
        (json!({"baseUrl":base}), Some(1)),
        (json!({"baseUrl":"https://example.org/v1"}), None),
        (json!({"baseUrl":format!("{base}/")}), None),
    ];
    let selected = rows
        .iter()
        .position(|(row, refresh)| matches_api_key(row, *refresh, base).unwrap());
    assert_eq!(selected, Some(3));
}
