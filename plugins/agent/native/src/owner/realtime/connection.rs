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
use maka_agent_api::contract::RealtimeStart;
use maka_agent_facts::{
    configuration::{ConnectionCatalogEntry, ConnectionVersionBasis, CredentialVersionBasis},
    context::effective_input_limit,
    duplex::RealtimeProtocol,
};
use maka_agent_ports::{
    model::{Connect, Credentials},
    provider::Connection,
};
use maka_config::connection_summaries::ConnectionSummary;
use maka_model::{
    ModelError, SendAuthorization,
    duplex::{ContinuitySource, Event, Input, RealtimeModelAdapter, Session, Setup},
};
use maka_network::Policy;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn endpoint(
    base: &str,
    protocol: RealtimeProtocol,
    model: &str,
    screen: bool,
    endpoint_override: Option<&str>,
) -> Result<String, String> {
    maka_agent_facts::duplex::resolve_realtime_endpoint(
        base,
        protocol,
        model,
        screen,
        endpoint_override,
    )
}

fn same_realtime_origin(base: &str, target: &str) -> bool {
    let Ok(mut base_url) = reqwest::Url::parse(base.trim()) else {
        return false;
    };
    let ws_scheme = match base_url.scheme() {
        "http" => "ws",
        "https" => "wss",
        "ws" => "ws",
        "wss" => "wss",
        _ => return false,
    };
    if base_url.set_scheme(ws_scheme).is_err() {
        return false;
    }
    let Ok(target_url) = reqwest::Url::parse(target.trim()) else {
        return false;
    };
    base_url.origin() == target_url.origin()
}

fn credentials_for_endpoint(base: &str, target: &str, credentials: Credentials) -> Credentials {
    if same_realtime_origin(base, target) {
        credentials
    } else {
        Credentials::RequestHeaders(Default::default())
    }
}

fn headers(protocol: RealtimeProtocol, credentials: Credentials) -> Vec<(String, String)> {
    match credentials {
        Credentials::RequestHeaders(headers) => headers.into_iter().collect(),
        Credentials::ApiKey(key) if key.is_empty() => vec![],
        Credentials::ApiKey(key) if protocol == RealtimeProtocol::GeminiLive => {
            vec![("x-goog-api-key".into(), key)]
        }
        Credentials::ApiKey(key) => vec![("authorization".into(), format!("Bearer {key}"))],
    }
}

struct Binding {
    connection: ConnectionVersionBasis,
    credential: Option<CredentialVersionBasis>,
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
                && row.credential.as_ref().map(|key| key.basis()) == self.credential.as_ref()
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

pub(super) async fn candidates(
    owner: &Owner,
    protocol: RealtimeProtocol,
) -> Result<Vec<ConnectionSummary>, String> {
    let mut catalog = owner
        .configuration
        .connection_summaries()
        .await
        .map_err(failure)?;
    catalog
        .connections
        .retain(|row| row.enabled && maka_providers::supports_realtime(&row.provider, protocol));
    Ok(catalog.connections)
}

pub(super) fn configured_context_limit_from_row(
    row: &ConnectionCatalogEntry,
    snapshot: &maka_providers::catalog::Snapshot,
    model: &str,
) -> Option<u32> {
    let override_entry = row
        .model_overrides
        .as_ref()
        .and_then(|models| models.get(model));
    let from_override =
        override_entry.and_then(|ov| effective_input_limit(ov.context_window, ov.input_limit));
    let from_row = row
        .models
        .iter()
        .find(|info| info.id == model)
        .and_then(|info| effective_input_limit(info.context_window, info.input_limit));
    let from_catalog = snapshot
        .model_base(
            &row.provider.name,
            model,
            override_entry.and_then(|ov| ov.catalog_model.as_ref()),
        )
        .and_then(|info| effective_input_limit(info.context_window, info.input_limit));
    let from_config = [
        "contextWindow",
        "context_window",
        "n_ctx",
        "maxContextTokens",
    ]
    .into_iter()
    .find_map(|key| {
        row.configuration
            .get(key)
            .and_then(serde_json::Value::as_u64)
    });
    from_override
        .or(from_row)
        .or(from_catalog)
        .or(from_config)
        .filter(|&n| n > 0)
        .and_then(|n| u32::try_from(n).ok())
}

pub(crate) async fn resolve_configured_limit(
    owner: &Owner,
    config: &RealtimeStart,
    model: &str,
) -> Option<u32> {
    let backend = config.backend?;
    let id = config.connection_id.as_ref()?;
    let material = owner
        .configuration
        .observe_enabled_connection(id.clone())
        .await
        .ok()??;
    if !maka_providers::supports_realtime(&material.connection.provider, backend) {
        return None;
    }
    let snapshot = owner.catalog.snapshot.read().await.clone().ok()?;
    configured_context_limit_from_row(&material.connection, &snapshot, model)
}

pub(crate) async fn run(
    owner: &Arc<Owner>,
    config: &RealtimeStart,
    adapter: Box<dyn RealtimeModelAdapter>,
    setup: Setup,
    input: mpsc::Receiver<Input>,
    events: mpsc::Sender<Event>,
    continuity: Option<Arc<dyn ContinuitySource>>,
    stop: CancellationToken,
) -> Result<(), String> {
    let backend = config.backend.ok_or("Missing realtime protocol backend")?;
    let session = if config.test {
        None
    } else {
        Some(owner.require_work_baka().await?)
    };
    let store = &owner.configuration;
    let id = config
        .connection_id
        .as_ref()
        .ok_or("Choose a model connection")?;
    let checked = store.change_revision();
    let material = store
        .observe_enabled_connection(id.clone())
        .await
        .map_err(failure)?
        .filter(|material| {
            maka_providers::supports_realtime(&material.connection.provider, backend)
        })
        .ok_or("Choose a model connection")?;
    let row = material.connection;
    let snapshot = owner.catalog.snapshot.read().await.clone()?;
    let configured_limit_tokens = configured_context_limit_from_row(&row, &snapshot, &setup.model);
    let definition = maka_providers::definition(&row.provider, snapshot)?;
    let base_url = row.configuration["baseUrl"]
        .as_str()
        .ok_or("Missing realtime base URL")?
        .to_owned();
    let url = endpoint(
        &base_url,
        backend,
        &setup.model,
        config.screen,
        config.endpoint.as_deref(),
    )?;
    let credentials = if same_realtime_origin(&base_url, &url) {
        let credential = material.credential.as_ref().map(|key| key.credential());
        if credential.is_some_and(|key| key.refresh_at.is_some()) {
            return Err("Realtime connections require an API key or anonymous access".into());
        }
        definition
            .authorize(
                Connection {
                    id: row.connection_id,
                    revision: row.revision,
                    configuration: row.configuration,
                },
                credential.cloned(),
                session.as_deref().unwrap_or("realtime-probe").to_owned(),
            )
            .await
            .map_err(failure)?
    } else {
        Credentials::RequestHeaders(Default::default())
    };
    let credentials = credentials_for_endpoint(&base_url, &url, credentials);
    let connect = Connect {
        url,
        headers: headers(backend, credentials),
    };
    let policy = Policy::from_host_settings(
        &material.network.proxy,
        material.network.password.as_deref(),
    )
    .await
    .map_err(failure)?;
    let binding = Arc::new(Binding {
        connection: ConnectionVersionBasis {
            connection_id: id.clone(),
            revision: row.revision,
        },
        credential: material.credential.map(|key| key.basis().clone()),
        network: material.network,
        checked: AtomicU64::new(checked),
    });
    let guard = Arc::clone(owner);
    let authorize: SendAuthorization = Arc::new(move || {
        if guard.stop.is_cancelled() || session.as_deref().is_some_and(|id| !guard.baka.is(id)) {
            return Box::pin(async { Err(ModelError::Cancelled) });
        }
        let revision = guard.configuration.change_revision();
        if revision != binding.checked.load(Ordering::Relaxed) {
            let binding = Arc::clone(&binding);
            let store = Arc::clone(&guard.configuration);
            return Box::pin(async move { binding.recheck(&store, revision).await });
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
                configured_limit_tokens,
                continuity,
            },
            stop,
        )
        .await
}

#[test]
fn realtime_endpoints_preserve_gateway_paths_and_query_parameters() {
    use RealtimeProtocol::*;
    for (protocol, base, screen, want) in [
        (
            OpenaiLive,
            "https://gateway/api/v1/",
            false,
            "wss://gateway/api/v1/live/sessions",
        ),
        (
            OpenaiLive,
            "https://gateway/live/sessions?version=1",
            false,
            "wss://gateway/live/sessions?version=1",
        ),
        (
            OpenaiRealtime,
            "http://local/v1?tenant=demo",
            false,
            "ws://local/v1/realtime?tenant=demo&model=a%2Fb",
        ),
        (
            OpenaiRealtime,
            "https://gateway/realtime?model=x",
            false,
            "wss://gateway/realtime?model=x",
        ),
        (
            GeminiLive,
            "https://example.org/v1beta",
            true,
            "wss://example.org/v1beta/interactions/live",
        ),
        (
            Minicpm,
            "http://192.168.1.3:19095",
            true,
            "ws://192.168.1.3:19095/backend",
        ),
        (
            Minicpm,
            "https://api.modelbest.ai/v1",
            true,
            "wss://api.modelbest.ai/v1/realtime?model=a%2Fb&mode=omni",
        ),
        (
            Minicpm,
            "http://127.0.0.1:8066/v1/",
            false,
            "ws://127.0.0.1:8066/v1/realtime?model=a%2Fb&mode=audio",
        ),
        (
            Minicpm,
            "https://relay/p/realtime?custom=1",
            true,
            "wss://relay/p/realtime?custom=1",
        ),
        (
            Minicpm,
            "https://relay/backend",
            false,
            "wss://relay/backend",
        ),
        (
            Minicpm,
            "https://api.modelbest.ai/v1/realtime",
            true,
            "wss://api.modelbest.ai/v1/realtime?model=a%2Fb&mode=omni",
        ),
        (
            Minicpm,
            "https://api.modelbest.ai/v1/realtime?mode=audio",
            true,
            "wss://api.modelbest.ai/v1/realtime?mode=audio&model=a%2Fb",
        ),
        (
            Minicpm,
            "http://127.0.0.1:19095",
            false,
            "ws://127.0.0.1:19095/backend",
        ),
    ] {
        assert_eq!(endpoint(base, protocol, "a/b", screen, None).unwrap(), want);
    }

    for (protocol, base, screen, override_ep, want) in [
        (
            Minicpm,
            "http://127.0.0.1:19095/v1",
            true,
            "/backend",
            "ws://127.0.0.1:19095/backend",
        ),
        (
            Minicpm,
            "http://127.0.0.1:19095",
            true,
            "/v1/realtime",
            "ws://127.0.0.1:19095/v1/realtime?model=a%2Fb&mode=omni",
        ),
        (
            Minicpm,
            "http://127.0.0.1:19095",
            true,
            "wss://proxy.example/v1/realtime?model=custom",
            "wss://proxy.example/v1/realtime?model=custom&mode=omni",
        ),
        (
            Minicpm,
            "http://127.0.0.1:19095/v1",
            false,
            "ws://127.0.0.1:29095/backend",
            "ws://127.0.0.1:29095/backend",
        ),
        (
            OpenaiLive,
            "https://api.openai.com/v1",
            false,
            "/proxy/live",
            "wss://api.openai.com/proxy/live",
        ),
        (
            OpenaiRealtime,
            "http://127.0.0.1:8080/v1",
            false,
            "/custom/realtime",
            "ws://127.0.0.1:8080/custom/realtime?model=a%2Fb",
        ),
        (
            OpenaiRealtime,
            "https://gateway.example/v1?tenant=T",
            false,
            "/gateway/ws",
            "wss://gateway.example/gateway/ws?tenant=T&model=a%2Fb",
        ),
        (
            OpenaiRealtime,
            "https://gateway.example/v1?tenant=T&model=old",
            false,
            "/gateway/ws?model=custom",
            "wss://gateway.example/gateway/ws?tenant=T&model=custom",
        ),
        (
            Minicpm,
            "https://gateway.example/v1?tenant=T",
            true,
            "/v1/realtime",
            "wss://gateway.example/v1/realtime?tenant=T&model=a%2Fb&mode=omni",
        ),
        (
            Minicpm,
            "https://gateway.example/v1?tenant=T&mode=omni",
            true,
            "/v1/realtime?mode=audio",
            "wss://gateway.example/v1/realtime?tenant=T&mode=audio&model=a%2Fb",
        ),
        (
            GeminiLive,
            "https://generativelanguage.googleapis.com/v1beta",
            true,
            "wss://proxy.example/gemini-live",
            "wss://proxy.example/gemini-live",
        ),
    ] {
        assert_eq!(
            endpoint(base, protocol, "a/b", screen, Some(override_ep)).unwrap(),
            want
        );
    }

    assert!(
        endpoint(
            "http://127.0.0.1:19095",
            Minicpm,
            "a/b",
            false,
            Some("//evil/x")
        )
        .is_err()
    );
    assert!(
        endpoint(
            "http://127.0.0.1:19095",
            Minicpm,
            "a/b",
            false,
            Some("ftp://bad/x")
        )
        .is_err()
    );
}

#[test]
fn realtime_authentication_respects_anonymous_connections() {
    use RealtimeProtocol::*;
    assert!(headers(Minicpm, Credentials::RequestHeaders(Default::default())).is_empty());
    assert!(headers(OpenaiRealtime, Credentials::ApiKey(String::new())).is_empty());
    assert_eq!(
        headers(OpenaiRealtime, Credentials::ApiKey("key".into())),
        [("authorization".into(), "Bearer key".into())]
    );
    assert_eq!(
        headers(GeminiLive, Credentials::ApiKey("key".into())),
        [("x-goog-api-key".into(), "key".into())]
    );

    // Same-origin override forwards the connection credential.
    let same = credentials_for_endpoint(
        "https://api.openai.com/v1",
        "wss://api.openai.com/custom/realtime?model=gpt-realtime",
        Credentials::ApiKey("secret-key".into()),
    );
    assert_eq!(
        headers(OpenaiRealtime, same),
        [("authorization".into(), "Bearer secret-key".into())]
    );

    // Cross-host, cross-port, or scheme-downgrade overrides must never receive the connection API key.
    for cross in [
        "wss://evil.example/v1/realtime?model=gpt-realtime",
        "wss://api.openai.com:8443/v1/realtime?model=gpt-realtime",
        "ws://api.openai.com/v1/realtime?model=gpt-realtime",
    ] {
        let stripped = credentials_for_endpoint(
            "https://api.openai.com/v1",
            cross,
            Credentials::ApiKey("secret-key".into()),
        );
        assert!(
            headers(OpenaiRealtime, stripped).is_empty(),
            "must not forward API key to cross-origin endpoint {cross}"
        );
    }
}

#[tokio::test]
async fn realtime_connects_to_the_selected_keyless_gateway() {
    use crate::owner::settings_test_support::{Boundary, Script, mock_ai};
    use futures_util::{SinkExt, StreamExt};
    use maka_agent_facts::configuration::{CatalogMutationResult, RemoveCatalogConnectionInput};
    use maka_model::duplex::{ActivityHint, adapter};
    use serde_json::{Value, json};
    use tokio_tungstenite::tungstenite::{Message, handshake::server::Request};

    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
    let fx = Boundary::open(mock, true).await;
    for protocol in [RealtimeProtocol::GeminiLive, RealtimeProtocol::OpenaiLive] {
        assert!(candidates(&fx.owner, protocol).await.unwrap().is_empty());
    }
    let relays = candidates(&fx.owner, RealtimeProtocol::OpenaiRealtime)
        .await
        .unwrap();
    assert_eq!(relays[0].basis.connection_id, fx.connection_id);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/gateway/v1?tenant=test",
        listener.local_addr().unwrap()
    );
    let revision = fx.config.connection_summaries().await.unwrap().revision;
    let create = serde_json::from_value(json!({
        "expectedCatalogRevision": revision,
        "connection": {
            "slug": "omni", "name": "Omni", "enabled": true, "enabledModelIds": [],
            "provider": {
                "scope": "profile", "name": "localai",
                "packageId": "maka.providers", "entryId": "maka.providers"
            },
            "configuration": {"baseUrl": base}
        }
    }))
    .unwrap();
    let CatalogMutationResult::Committed {
        connection: Some(basis),
        ..
    } = fx.config.create_connection(create).await.unwrap()
    else {
        panic!("gateway not created")
    };
    let config: RealtimeStart = serde_json::from_value(json!({
        "connectionId":basis.connection_id,"backend":"openai_realtime","screen":false,"test":true
    }))
    .unwrap();
    let backend = config.backend.unwrap();
    let setup = || Setup {
        interrupt: Default::default(),
        model: backend.default_model().into(),
        system: "test".into(),
        tools: vec![],
        bootstrap: Default::default(),
    };
    let (input, rx) = mpsc::channel(1);
    let (tx, mut events) = mpsc::channel(1);
    let client = run(
        &fx.owner,
        &config,
        adapter(backend, false),
        setup(),
        rx,
        tx,
        None,
        Default::default(),
    );
    let gateway = async {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_hdr_async(tcp, |req: &Request, reply| {
            assert_eq!(
                req.uri().to_string(),
                "/gateway/v1/realtime?tenant=test&model=gpt-realtime"
            );
            assert!(!req.headers().contains_key("authorization"));
            assert!(!req.headers().contains_key("x-goog-api-key"));
            Ok(reply)
        })
        .await
        .unwrap();
        let frame = ws.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(frame.to_text().unwrap()).unwrap()["type"],
            "session.update"
        );
        ws.send(Message::text(r#"{"type":"session.updated"}"#))
            .await
            .unwrap();
        assert_eq!(
            events.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        input.send(Input::Close).await.unwrap();
        assert_eq!(events.recv().await, None);
        Ok::<_, String>(())
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::try_join!(client, gateway)
    })
    .await
    .unwrap()
    .unwrap();
    fx.config
        .remove_connection(RemoveCatalogConnectionInput { expected: basis })
        .await
        .unwrap();
    let remaining = candidates(&fx.owner, backend).await.unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].basis.connection_id, fx.connection_id);
    let stale = run(
        &fx.owner,
        &config,
        adapter(backend, false),
        setup(),
        mpsc::channel(1).1,
        mpsc::channel(1).0,
        None,
        Default::default(),
    )
    .await;
    assert_eq!(stale.unwrap_err(), "Choose a model connection");
    fx.shutdown().await;
}
