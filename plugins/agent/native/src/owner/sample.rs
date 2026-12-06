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

use super::*;
use maka_agent_api::contract::{SampleEvent, SampleInput, SampleRole};
use maka_agent_engine::ModelSource;
use maka_agent_facts::model::{ModelEvent, TextKind};
use maka_capabilities::call::Scope;
use maka_host_runtime::application::Context;
use maka_model::prompt::{AssistantPart, Message};

impl Owner {
    async fn default_native_model(&self) -> Result<ModelSelection, String> {
        let snapshot = self
            .catalog
            .snapshot
            .read()
            .await
            .as_ref()
            .map_err(|_| "agent_configuration_unavailable")?
            .clone();
        let catalog = self
            .configuration
            .catalog()
            .await
            .map_err(|_| "agent_configuration_unavailable")?;
        let is_usable = |connection_id: &str, model_id: &str| {
            catalog.connections.iter().any(|row| {
                row.connection_id == connection_id
                    && row.enabled
                    && row.enabled_model_ids.iter().any(|id| id == model_id)
                    && maka_providers::definition(&row.provider, snapshot.clone()).is_ok()
            })
        };
        if let Some(target) = &catalog.default_target
            && is_usable(&target.connection_id, &target.model_id)
        {
            return Ok(ModelSelection {
                service_tier: None,
                connection_id: target.connection_id.clone(),
                model_id: target.model_id.clone(),
            });
        }
        for row in catalog.connections.iter().filter(|row| row.enabled) {
            if maka_providers::definition(&row.provider, snapshot.clone()).is_err() {
                continue;
            }
            if let Some(model_id) = row.enabled_model_ids.first() {
                return Ok(ModelSelection {
                    service_tier: None,
                    connection_id: row.connection_id.clone(),
                    model_id: model_id.clone(),
                });
            }
        }
        Err("agent_sample_model_unavailable".into())
    }

    async fn resolve_sample_model(
        &self,
        scope: &Scope,
        input: &SampleInput,
    ) -> Result<(ModelSelection, Option<ThinkingLevel>, String), String> {
        let session = match input.session_id.as_deref() {
            Some(session_id) => Some(self.scoped_session(scope, session_id).await?),
            None => None,
        };
        let session_key = input
            .session_id
            .clone()
            .unwrap_or_else(|| format!("sample:{}", uuid::Uuid::new_v4()));
        if let Some(selection) = input.model.clone() {
            return Ok((selection, input.thinking_level, session_key));
        }
        if let Some(session) = session
            && !session.archived
        {
            let backend = match session.configuration.backend {
                Some(value) => Some(value),
                None => self.remembered_backend(&session.id).await?,
            };
            if let Some(BackendPreference::Model {
                connection_id,
                model_id,
                thinking_level,
                service_tier,
            }) = backend
            {
                return Ok((
                    ModelSelection {
                        service_tier,
                        connection_id,
                        model_id,
                    },
                    input.thinking_level.or(thinking_level),
                    session_key,
                ));
            }
        }
        let selection = self.default_native_model().await?;
        Ok((selection, input.thinking_level, session_key))
    }

    async fn emit_sample_event(&self, context: &Context, event: SampleEvent) -> Result<(), String> {
        if context.scope().cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err("agent_sample_cancelled".into());
        }
        let value = serde_json::to_value(event).map_err(|_| "agent_output_unavailable")?;
        maka_plugin_core::json::exact_numbers(&value).map_err(|_| "agent_output_unavailable")?;
        tokio::select! {
            biased;
            _ = context.scope().cancellation.cancelled() => Err("agent_sample_cancelled".into()),
            _ = self.stop.cancelled() => Err("agent_sample_cancelled".into()),
            result = context.emit(value) => result,
        }
    }

    pub async fn sample(
        self: &Arc<Self>,
        input: SampleInput,
        context: Context,
    ) -> Result<Value, String> {
        if input.messages.is_empty() || input.max_tokens == Some(0) {
            return Err("agent_sample_input_invalid".into());
        }
        match input.session_id.as_deref() {
            Some(session_id) => self.require_execution(session_id).await?,
            None if self.store.checkpoint_execution().is_some() => {
                return Err("agent_sample_session_required".into());
            }
            None => {}
        }

        let owner = self.clone();
        let scope = context.scope().clone();
        let mut ticket = scope.resources.reserve().map_err(|_| "agent_work_closed")?;
        self.workers
            .spawn(async move {
                ticket.start();
                if scope.cancellation.is_cancelled() || owner.stop.is_cancelled() {
                    ticket.complete(Ok(()));
                    return Err("agent_sample_cancelled".into());
                }

                let prepared_result = async {
                    let (selection, thinking_level, session_key) =
                        owner.resolve_sample_model(&scope, &input).await?;
                    let source = crate::model::Source::select(
                        owner.configuration.clone(),
                        owner.catalog.clone(),
                        owner.credentials.clone(),
                        selection,
                        thinking_level,
                        session_key,
                        owner.revision.clone(),
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                    let prepared = source.capture().await.map_err(|error| error.to_string())?;
                    let language = owner.resolve_language(
                        &owner
                            .configuration
                            .runtime_policy()
                            .await
                            .map_err(|error| error.to_string())?,
                    );
                    Ok::<_, String>((prepared, language))
                }
                .await;

                let (prepared, language) = match prepared_result {
                    Ok(value) => value,
                    Err(error) => {
                        ticket.complete(Ok(()));
                        return Err(error);
                    }
                };
                if scope.cancellation.is_cancelled() || owner.stop.is_cancelled() {
                    ticket.complete(Ok(()));
                    return Err("agent_sample_cancelled".into());
                }

                let mut prompt =
                    Vec::with_capacity(input.messages.len() + usize::from(input.system.is_some()));
                if let Some(system) = input.system.filter(|value| !value.is_empty()) {
                    prompt.push(Message::System {
                        content: system,
                        provider_options: None,
                    });
                }
                for message in input.messages {
                    match message.role {
                        SampleRole::User => prompt.push(Message::user(&message.content)),
                        SampleRole::Assistant => prompt.push(Message::Assistant {
                            content: vec![AssistantPart::Text {
                                text: message.content,
                                provider_options: None,
                            }],
                            provider_options: None,
                        }),
                    }
                }
                let max_output_tokens =
                    match (input.max_tokens.map(u64::from), prepared.main_output_limit) {
                        (Some(requested), Some(limit)) => Some(requested.min(limit)),
                        (Some(requested), None) => Some(requested),
                        (None, limit) => limit,
                    };

                let model_id = prepared.provider.model.clone();
                let cancellation = scope.cancellation.child_token();
                let _cancel_guard = cancellation.clone().drop_guard();
                let stream_start = owner.credentials.executor.stream(
                    maka_model::ModelRequest {
                        operation: maka_agent_facts::context::ModelOperation::Inference,
                        language,
                        provider: prepared.provider,
                        prompt: prompt.into(),
                        tools: vec![],
                        tool_choice: Default::default(),
                        provider_options: prepared.options,
                        max_output_tokens,
                    },
                    cancellation.clone(),
                );
                tokio::pin!(stream_start);
                let stream_outcome = tokio::select! {
                    result = &mut stream_start => result,
                    _ = owner.stop.cancelled() => {
                        cancellation.cancel();
                        stream_start.await
                    }
                };
                let mut stream = match stream_outcome {
                    Ok(stream) => stream,
                    Err(error) => {
                        if error.cleanup_unconfirmed() {
                            ticket.complete(Err(error.to_string()));
                        } else {
                            ticket.complete(Ok(()));
                        }
                        return Err(error.to_string());
                    }
                };
                let observer = stream.cleanup_observer();

                let mut text_parts: Vec<String> = Vec::new();
                let mut full_text = String::new();
                let mut finished = None;
                let stream_result: Result<(), String> = loop {
                    let next = tokio::select! {
                        biased;
                        _ = scope.cancellation.cancelled() => {
                            cancellation.cancel();
                            break Err("agent_sample_cancelled".into());
                        }
                        _ = owner.stop.cancelled() => {
                            cancellation.cancel();
                            break Err("agent_sample_cancelled".into());
                        }
                        next = stream.next() => next,
                    };
                    let Some(event) = next else {
                        break Ok(());
                    };
                    let emission = match event {
                        Ok(emission) => emission,
                        Err(error) => {
                            cancellation.cancel();
                            break Err(error.to_string());
                        }
                    };
                    match emission.event {
                        ModelEvent::PartStarted {
                            id,
                            text_kind: TextKind::Text,
                            ..
                        } => {
                            if !text_parts.iter().any(|part| part == &id) {
                                text_parts.push(id);
                            }
                        }
                        ModelEvent::PartDelta { id, text, .. } => {
                            if text_parts.iter().any(|part| part == &id) && !text.is_empty() {
                                full_text.push_str(&text);
                                if let Err(error) = owner
                                    .emit_sample_event(&context, SampleEvent::Delta { text })
                                    .await
                                {
                                    cancellation.cancel();
                                    break Err(error);
                                }
                            }
                        }
                        ModelEvent::Finished { reason, usage, .. } => {
                            finished = Some((reason, usage));
                        }
                        ModelEvent::ToolCall(_) | ModelEvent::ProviderToolResult { .. } => {
                            cancellation.cancel();
                            break Err("agent_sample_unexpected_tool_call".into());
                        }
                        _ => {}
                    }
                };

                if let Err(error) = stream.cancel_and_wait().await {
                    tracing::error!(
                        stage = "sample_model_cleanup_unconfirmed",
                        %error,
                        "Sample model stream cleanup is unconfirmed"
                    );
                    ticket.unconfirmed(error.to_string(), observer);
                    return Err(format!("agent_sample_cleanup_unconfirmed: {error}"));
                }

                let final_result = match stream_result {
                    Err(error) => Err(error),
                    Ok(()) => match finished {
                        Some((finish_reason, usage)) => owner
                            .emit_sample_event(
                                &context,
                                SampleEvent::Done {
                                    model_id,
                                    text: full_text,
                                    finish_reason,
                                    usage,
                                },
                            )
                            .await
                            .map(|()| Value::Null),
                        None => Err("agent_sample_incomplete".into()),
                    },
                };
                ticket.complete(Ok(()));
                final_result
            })
            .await
            .map_err(|_| "agent_work_unknown".to_owned())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        configuration::CatalogMutationResult, model::ModelFinishReason, provider::Credential,
    };
    use maka_config::oauth::enrollment::{LoginCompletion, LoginPreparation};
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner, private_directory},
        root_store::RootStore,
    };
    use maka_host_runtime::{
        application::{
            NativeActivation, NativeRegistry,
            host::{Client, Configuration, Host, LifecycleMode, Options},
            transport::Reply,
        },
        ipc::LocalListener,
    };
    use maka_mock_ai::{
        ControlPlaneConfig, FinishReason, MockAiBuilder, ModelEntry, TurnPlan, Usage,
    };
    use maka_packages::Package;
    use maka_plugin_core::{
        contract::{Availability, Cardinality, Export, Import},
        package::{Declaration, EntryDeclaration, Implementation},
    };
    use serde_json::json;
    use std::{
        collections::BTreeMap,
        sync::atomic::{AtomicUsize, Ordering},
        time::{Duration, Instant},
    };
    use uuid::Uuid;

    fn make_pkg(id: &str, declaration: Declaration) -> Package {
        let manifest = json!({
            "schemaVersion": 1,
            "id": id,
            "displayName": id,
            "description": "test",
            "application": declaration,
        });
        let files = BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&manifest).unwrap(),
        )]);
        Package::new(files).unwrap()
    }

    async fn collect_sample(client: &Client, input: Value) -> Result<Vec<SampleEvent>, String> {
        let mut call = client
            .call("agent", "sample".into(), input, Default::default())
            .await
            .map_err(|error| error.to_string())?;
        call.start().await.map_err(|error| error.to_string())?;
        match call.receive().await.map_err(|error| error.to_string())? {
            Reply::Subscribed => {}
            Reply::Finished { result, cleanup } => {
                cleanup.expect("sample stream cleanup confirmed");
                result?;
                return Ok(Vec::new());
            }
            Reply::Aborted { reason, cleanup } => {
                cleanup.expect("aborted sample cleanup confirmed");
                return Err(reason);
            }
            other => panic!("unexpected subscribe reply: {other:?}"),
        }
        let mut events = Vec::new();
        loop {
            match call.pull().await.map_err(|error| error.to_string())? {
                Reply::Item { value } => {
                    events.push(serde_json::from_value::<SampleEvent>(value).unwrap());
                }
                Reply::Finished { result, cleanup } => {
                    cleanup.expect("sample stream cleanup confirmed");
                    result?;
                    return Ok(events);
                }
                Reply::Aborted { reason, cleanup } => {
                    cleanup.expect("aborted sample cleanup confirmed");
                    return Err(reason);
                }
                other => panic!("unexpected sample reply: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn sample_streams_deltas_respects_model_selection_and_cleans_up_on_cancel() {
        tokio::time::timeout(Duration::from_secs(20), async {
            let calls = Arc::new(AtomicUsize::new(0));
            let mock = MockAiBuilder::new()
                .control(ControlPlaneConfig {
                    models: vec![
                        ModelEntry::simple("fixture-default"),
                        ModelEntry::simple("fixture-alt"),
                    ],
                    ..Default::default()
                })
                .handler_fn({
                    let calls = calls.clone();
                    move |request, _ctx| {
                        let idx = calls.fetch_add(1, Ordering::SeqCst);
                        assert!(
                            request.tools.is_empty(),
                            "sample must not attach agent tools"
                        );
                        if idx == 2 {
                            return TurnPlan::new()
                                .push_text_chunked("first-chunk-second-chunk", 11)
                                .with_chunk_delay_ms(5_000)
                                .finish(FinishReason::Stop);
                        }
                        TurnPlan::new()
                            .push_text_chunked(format!("reply-for-{}", request.model), 6)
                            .with_usage(Usage::new(17, 9))
                            .finish(FinishReason::Stop)
                    }
                })
                .start()
                .await
                .unwrap();

            let dir = tempfile::tempdir().unwrap();
            let ws_dir = dir.path().join("ws");
            std::fs::create_dir_all(&ws_dir).unwrap();
            let root = Arc::new(
                RootOwner::create(
                    &dir.path().join("root"),
                    &RootNamespaces {
                        ownership: dir.path().join("ownership"),
                        control: dir.path().join("control"),
                    },
                )
                .unwrap(),
            );

            // Configure one connection with two enabled models and a default target.
            let config = Arc::new(ConfigurationStore::for_root(root.clone()).await.unwrap());
            let provider = json!({"packageId": "maka.providers", "entryId": "maka.providers", "scope": "profile", "name": "openai-compatible"});
            let base = mock.base_url();
            let CatalogMutationResult::Committed {
                connection: Some(connection),
                ..
            } = config
                .create_connection(
                    serde_json::from_value(json!({
                        "expectedCatalogRevision": 0,
                        "connection": {
                            "slug": "sample-fixture",
                            "name": "Sample Fixture",
                            "provider": provider,
                            "configuration": {"baseUrl": base},
                            "enabled": true,
                            "enabledModelIds": ["fixture-default", "fixture-alt"],
                            "modelOverrides": {
                                "fixture-default": {"contextWindow": 128000},
                                "fixture-alt": {"contextWindow": 128000}
                            }
                        }
                    }))
                    .unwrap(),
                )
                .await
                .unwrap()
            else {
                panic!("create connection")
            };
            let LoginPreparation::Ready(login) = config
                .prepare_oauth_login(
                    serde_json::from_value(json!({
                        "expectedCredential": null,
                        "attemptId": Uuid::new_v4(),
                        "target": {
                            "kind": "existing",
                            "expected": {
                                "connectionId": connection.connection_id,
                                "revision": connection.revision,
                                "provider": provider,
                                "slug": "sample-fixture",
                                "configuration": {"baseUrl": base}
                            },
                            "configuration": {"baseUrl": base}
                        },
                        "authentication": {"method": "api-key", "input": {"apiKey": "sample-test-key"}}
                    }))
                    .unwrap(),
                )
                .await
                .unwrap()
            else {
                panic!("prepare credential")
            };
            assert!(login.claim().await.unwrap());
            assert!(matches!(
                login
                    .complete(
                        Credential {
                            secret: "sample-test-key".into(),
                            refresh_at: None,
                        },
                        1
                    )
                    .await
                    .unwrap(),
                LoginCompletion::Committed(_)
            ));
            let catalog_rev = config.catalog().await.unwrap().revision;
            assert!(matches!(
                config
                    .set_default_target(
                        serde_json::from_value(json!({
                            "expectedCatalogRevision": catalog_rev,
                            "target": {
                                "connectionId": connection.connection_id,
                                "modelId": "fixture-default"
                            }
                        }))
                        .unwrap(),
                    )
                    .await
                    .unwrap(),
                CatalogMutationResult::Committed { .. }
            ));
            drop(config);

            let mut migrations = ROOT_MIGRATIONS.to_vec();
            migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
            let store = Arc::new(RootStore::open(root.clone(), &migrations).await.unwrap());
            let data = store.data_writer().unwrap();
            let state = maka_agent_state::Store::new(
                data.clone(),
                maka_agent_state::DriverDomain::new(data).unwrap(),
            )
            .unwrap();

            let mut native = NativeRegistry::default();
            crate::provide(
                &mut native,
                Arc::new(maka_providers::catalog::Catalog::new(
                    maka_providers::catalog::Snapshot::bundled().unwrap(),
                )),
                state,
                std::env::current_exe().unwrap(),
            )
            .unwrap();
            native
                .insert(
                    "test.gateway".into(),
                    Arc::new(|_, _| {
                        Box::pin(async {
                            NativeActivation {
                                exports: Ok(BTreeMap::new()),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .unwrap();

            let agent_pkg = make_pkg(
                "test.agent",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: crate::IMPLEMENTATION.into(),
                        },
                        configuration: crate::configuration_schema().into(),
                        imports: BTreeMap::new(),
                        exports: BTreeMap::from([(
                            crate::EXPORT.into(),
                            Export {
                                contract: crate::contract(),
                                availability: Availability::Required,
                            },
                        )]),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            );
            let gateway_pkg = make_pkg(
                "test.gateway",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: "test.gateway".into(),
                        },
                        configuration: json!({"type": "object"}).into(),
                        imports: BTreeMap::from([(
                            "agent".into(),
                            Import {
                                contract: crate::contract(),
                                cardinality: Cardinality::One,
                            },
                        )]),
                        exports: BTreeMap::new(),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            );

            let deployment = Uuid::new_v4();
            let gateway_key = Uuid::from_u128(1);
            let source = store
                .commit_application(
                    deployment,
                    0,
                    serde_json::from_value(json!({
                        "instances": {
                            "agent": {
                                "key": Uuid::from_u128(2),
                                "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                                "usePackage": "host",
                                "configuration": {
                                    "values": {
                                        "permissions": {
                                            "access": "read_only",
                                            "requestPermissions": false
                                        },
                                        "workspaceRoots": [{
                                            "label": "ws",
                                            "path": ws_dir.to_string_lossy()
                                        }],
                                        "tools": []
                                    }
                                }
                            },
                            "gateway": {
                                "key": gateway_key,
                                "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                                "usePackage": "host",
                                "bindings": {
                                    "agent": [{"kind": "instance", "path": ["agent"], "export": crate::EXPORT}]
                                }
                            }
                        }
                    }))
                    .unwrap(),
                    vec![],
                    vec![agent_pkg, gateway_pkg],
                )
                .await
                .unwrap();

            let configuration = Configuration::PublicHost {
                endpoints: serde_json::from_value(json!({
                    "agent": {
                        "consumer": [gateway_key],
                        "import": "agent",
                        "grant": {
                            "methods": ["sample"],
                            "recovery": false
                        }
                    }
                }))
                .unwrap(),
                product_methods: Default::default(),
            };
            store
                .select_committed_application_launch(
                    source,
                    serde_json::to_value(&configuration).unwrap(),
                )
                .await
                .unwrap();

            let host = Host::open_with_options(
                store.clone(),
                deployment,
                native,
                None,
                configuration,
                Options {
                    lifecycle_mode: LifecycleMode::Ephemeral,
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            let sock_dir = dir.path().join("sock");
            private_directory(&sock_dir).unwrap();
            let address = sock_dir.join("host.sock");
            let local = LocalListener::bind(&address).unwrap();
            let stop = CancellationToken::new();
            let server = tokio::spawn({
                let stop = stop.clone();
                async move { host.serve(local, None, stop).await }
            });

            let client = Client::connect(&address, None).await.unwrap();

            // 1. Stateless call with no model / no sessionId uses configured default target and streams deltas.
            let events = collect_sample(
                &client,
                json!({
                    "system": "Be concise.",
                    "messages": [{"role": "user", "content": "Say hello"}]
                }),
            )
            .await
            .unwrap();
            let deltas: String = events
                .iter()
                .filter_map(|event| match event {
                    SampleEvent::Delta { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(deltas, "reply-for-fixture-default");
            assert!(
                events.iter().filter(|e| matches!(e, SampleEvent::Delta { .. })).count() >= 2,
                "expected streamed delta chunks: {events:?}"
            );
            match events.last().unwrap() {
                SampleEvent::Done {
                    model_id,
                    text,
                    finish_reason,
                    usage,
                } => {
                    assert_eq!(model_id, "fixture-default");
                    assert_eq!(text, "reply-for-fixture-default");
                    assert_eq!(*finish_reason, ModelFinishReason::Stop);
                    assert_eq!(usage.input_tokens, Some(17));
                    assert_eq!(usage.output_tokens, Some(9));
                }
                other => panic!("expected Done event last, got {other:?}"),
            }

            // 2. Explicit model override targets the requested model.
            let alt_events = collect_sample(
                &client,
                json!({
                    "messages": [{"role": "user", "content": "Use alt"}],
                    "model": {
                        "connectionId": connection.connection_id,
                        "modelId": "fixture-alt"
                    }
                }),
            )
            .await
            .unwrap();
            match alt_events.last().unwrap() {
                SampleEvent::Done { model_id, text, .. } => {
                    assert_eq!(model_id, "fixture-alt");
                    assert_eq!(text, "reply-for-fixture-alt");
                }
                other => panic!("expected Done event, got {other:?}"),
            }

            // 3. Unknown / out-of-scope sessionId is rejected before touching the model provider.
            let calls_before_invalid = calls.load(Ordering::SeqCst);
            let err = collect_sample(
                &client,
                json!({
                    "sessionId": "foreign-session-not-owned",
                    "messages": [{"role": "user", "content": "Should fail"}]
                }),
            )
            .await
            .unwrap_err();
            assert!(
                err.contains("agent_session_unavailable"),
                "unexpected error: {err}"
            );
            assert_eq!(calls.load(Ordering::SeqCst), calls_before_invalid);

            // 4. Mid-stream cancellation terminates promptly with confirmed stream cleanup.
            let mut slow_call = client
                .call(
                    "agent",
                    "sample".into(),
                    json!({"messages": [{"role": "user", "content": "Stream slowly"}]}),
                    Default::default(),
                )
                .await
                .unwrap();
            slow_call.start().await.unwrap();
            assert!(matches!(slow_call.receive().await.unwrap(), Reply::Subscribed));
            let first_item = slow_call.pull().await.unwrap();
            assert!(matches!(first_item, Reply::Item { .. }), "got {first_item:?}");
            let started_cancel = Instant::now();
            let cancel_reply = slow_call.cancel().await.unwrap();
            assert!(
                started_cancel.elapsed() < Duration::from_secs(3),
                "cancel waited for slow provider delay: {:?}",
                started_cancel.elapsed()
            );
            match cancel_reply {
                Reply::Finished { result, cleanup } => {
                    cleanup.expect("cancelled sample cleanup confirmed");
                    assert!(result.is_err());
                }
                Reply::Aborted { cleanup, .. } => {
                    cleanup.expect("aborted sample cleanup confirmed");
                }
                other => panic!("unexpected cancel reply: {other:?}"),
            }

            drop(client);
            stop.cancel();
            server.await.unwrap().unwrap();
            store.drain().await;
            mock.shutdown().await;
        })
        .await
        .unwrap();
    }
}
