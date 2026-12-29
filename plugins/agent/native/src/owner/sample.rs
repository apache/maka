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
use maka_agent_api::contract::{SampleInput, SampleOutput, SampleRole, SampleThinking};
use maka_agent_engine::ModelSource;
use maka_capabilities::call::Scope;
use maka_event_log::applications::operations::OperationDispatchScope;
use maka_model::prompt::{AssistantPart, Message};
use maka_plugin_core::operation::RecoveryRef;

/// Fixed namespace scope for stateless `agent.sample` calls without a `sessionId`,
/// bounding `agent_namespaces` to a single row per owner while keeping full usage accounting.
const STATELESS_USAGE_SCOPE: &str = "agent:sample";

/// Internal execution options for `Owner::sample_with_cancellation`.
/// Ordinary `agent.sample` keeps `final_answer_only: false`; callers like
/// dictation polish set `final_answer_only: true` so Responses commentary parts
/// are never concatenated into the final transcript.
#[derive(Clone, Debug)]
pub(crate) struct SampleOptions {
    pub(crate) cancellation: CancellationToken,
    pub(crate) final_answer_only: bool,
}

impl SampleOptions {
    pub(crate) fn for_cancellation(cancellation: CancellationToken) -> Self {
        Self {
            cancellation,
            final_answer_only: false,
        }
    }
}

/// Coalescing text delta buffer between the synchronous model stream callback and
/// the async mutation progress emitter.
#[derive(Default)]
pub(crate) struct DeltaBuffer {
    pending: std::sync::Mutex<String>,
    notify: tokio::sync::Notify,
}

impl DeltaBuffer {
    pub(crate) fn push(&self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        self.pending
            .lock()
            .expect("sample delta buffer lock poisoned")
            .push_str(chunk);
        self.notify.notify_one();
    }

    pub(crate) fn take(&self) -> Option<String> {
        let mut pending = self
            .pending
            .lock()
            .expect("sample delta buffer lock poisoned");
        if pending.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut *pending))
        }
    }

    pub(crate) fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.notify.notified()
    }
}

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
                host_root_id: None,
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
                    host_root_id: None,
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
    ) -> Result<(ModelSelection, Option<ThinkingLevel>, bool, String), String> {
        let session = match input.session_id.as_deref() {
            Some(session_id) => Some(self.scoped_session(scope, session_id).await?),
            None => None,
        };
        let session_key = input
            .session_id
            .clone()
            .unwrap_or_else(|| format!("sample:{}", uuid::Uuid::new_v4()));
        let use_least_thinking = matches!(input.thinking_level, Some(SampleThinking::Least));
        let explicit_thinking = input.thinking_level.and_then(SampleThinking::explicit);

        if let Some(selection) = input.model.clone() {
            return Ok((
                selection,
                explicit_thinking,
                use_least_thinking,
                session_key,
            ));
        }
        if let Some(session) = session
            && !session.archived
        {
            let backend = match session.configuration.backend {
                Some(value) => Some(value),
                None => self.remembered_backend(&session.id).await?,
            };
            if let Some(BackendPreference::Model {
                host_root_id,
                connection_id,
                model_id,
                thinking_level,
                service_tier,
            }) = backend
            {
                return Ok((
                    ModelSelection {
                        host_root_id,
                        service_tier,
                        connection_id,
                        model_id,
                    },
                    if use_least_thinking {
                        None
                    } else {
                        explicit_thinking.or(thinking_level)
                    },
                    use_least_thinking,
                    session_key,
                ));
            }
        }
        let selection = self.default_native_model().await?;
        Ok((
            selection,
            explicit_thinking,
            use_least_thinking,
            session_key,
        ))
    }

    pub async fn sample(
        self: &Arc<Self>,
        input: SampleInput,
        scope: &Scope,
        operation: &RecoveryRef,
        dispatch: OperationDispatchScope,
        deltas: Arc<DeltaBuffer>,
    ) -> Result<SampleOutput, String> {
        self.sample_with_options(
            input,
            scope,
            operation,
            dispatch,
            deltas,
            SampleOptions::for_cancellation(scope.cancellation.clone()),
        )
        .await
    }

    pub(crate) async fn sample_with_options(
        self: &Arc<Self>,
        input: SampleInput,
        scope: &Scope,
        operation: &RecoveryRef,
        dispatch: OperationDispatchScope,
        deltas: Arc<DeltaBuffer>,
        options: SampleOptions,
    ) -> Result<SampleOutput, String> {
        let call_cancellation = options.cancellation;
        let final_answer_only = options.final_answer_only;
        if input.messages.is_empty() {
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
        let scope = scope.clone();
        let operation = operation.clone();
        let mut ticket = scope.resources.reserve().map_err(|_| "agent_work_closed")?;
        self.workers
            .spawn(async move {
                ticket.start();
                if call_cancellation.is_cancelled() || owner.stop.is_cancelled() {
                    ticket.complete(Ok(()));
                    return Err("agent_sample_cancelled".into());
                }

                let prepare = async {
                    let (selection, thinking_level, use_least_thinking, session_key) =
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
                    let source = match &owner.pricing {
                        Some(pricing) => source.with_pricing(pricing.clone()),
                        None => source,
                    };
                    let prepared = if use_least_thinking {
                        source.capture_auxiliary().await
                    } else {
                        source.capture().await
                    }
                    .map_err(|error| error.to_string())?;
                    let language = owner.resolve_language(
                        &owner
                            .configuration
                            .runtime_policy()
                            .await
                            .map_err(|error| error.to_string())?,
                    );
                    let quote = source
                        .quote(&prepared)
                        .await
                        .map_err(|error| error.to_string())?;
                    Ok::<_, String>((source.accepted.binding, prepared, language, quote))
                };
                let prepared_result = tokio::select! {
                    biased;
                    _ = call_cancellation.cancelled() => Err("agent_sample_cancelled".into()),
                    _ = owner.stop.cancelled() => Err("agent_sample_cancelled".into()),
                    result = prepare => result,
                };
                let (binding, prepared, language, quote) = match prepared_result {
                    Ok(value) => value,
                    Err(error) => {
                        ticket.complete(Ok(()));
                        return Err(error);
                    }
                };
                if call_cancellation.is_cancelled() || owner.stop.is_cancelled() {
                    ticket.complete(Ok(()));
                    return Err("agent_sample_cancelled".into());
                }
                let (execution, accounting_session) = match input.session_id.as_deref() {
                    Some(session_id) => {
                        let lease_result = tokio::select! {
                            biased;
                            _ = call_cancellation.cancelled() => Err("agent_sample_cancelled".into()),
                            _ = owner.stop.cancelled() => Err("agent_sample_cancelled".into()),
                            lease = owner.auxiliary_lease(&scope, session_id) => lease
                                .map(|lease| auxiliary::IdleLease(Some(lease)))
                                .map_err(|error| maka_agent_facts::tools::ToolError::from(error).to_string()),
                        };
                        match lease_result {
                            Ok(lease) => (
                                auxiliary::Execution::Prepared(lease),
                                session_id.to_owned(),
                            ),
                            Err(error) => {
                                ticket.complete(Ok(()));
                                return Err(error);
                            }
                        }
                    }
                    None => (
                        auxiliary::Execution::RootOnly,
                        STATELESS_USAGE_SCOPE.to_owned(),
                    ),
                };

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
                let max_output_tokens = match (
                    input.max_tokens.map(|n| u64::from(n.get())),
                    prepared.main_output_limit,
                ) {
                    (Some(requested), Some(limit)) => Some(requested.min(limit)),
                    (Some(requested), None) => Some(requested),
                    (None, limit) => limit,
                };

                let cancellation = call_cancellation.child_token();
                let _cancel_guard = cancellation.clone().drop_guard();
                let started = std::time::Instant::now();
                let generation = owner.auxiliary.generate_streamed(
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
                    &owner.store,
                    auxiliary::Admission::Operation {
                        authorize_send: None,
                        final_answer_only,
                        reference: Box::new(operation),
                        scope: Box::new(dispatch),
                        attempt: None,
                        purpose: maka_agent_facts::context::ModelPurpose::Main,
                        execution,
                        binding,
                        session_id: accounting_session,
                    },
                    quote,
                    |chunk| deltas.push(chunk),
                );
                tokio::pin!(generation);
                let result = tokio::select! {
                    result = &mut generation => result,
                    _ = owner.stop.cancelled() => {
                        cancellation.cancel();
                        generation.await
                    }
                };
                let duration_ms = started.elapsed().as_millis() as u64;
                match result {
                    Ok(generation) => {
                        ticket.complete(Ok(()));
                        Ok(SampleOutput {
                            model_id: generation.model_id,
                            text: generation.text,
                            finish_reason: generation.finish_reason,
                            usage: generation.usage,
                            duration_ms,
                        })
                    }
                    Err(auxiliary::Error::Cleanup(cleanup)) => {
                        let diagnostic = maka_agent_facts::tools::ToolError::CleanupUnconfirmed(
                            cleanup.to_string(),
                        )
                        .to_string();
                        ticket.unconfirmed(diagnostic.clone(), cleanup);
                        Err(diagnostic)
                    }
                    Err(auxiliary::Error::Model(error)) if error.cleanup_unconfirmed() => {
                        let diagnostic = maka_agent_facts::tools::ToolError::CleanupUnconfirmed(
                            error.to_string(),
                        )
                        .to_string();
                        ticket.complete(Err(diagnostic.clone()));
                        Err(diagnostic)
                    }
                    Err(error) => {
                        ticket.complete(Ok(()));
                        Err(maka_agent_facts::tools::ToolError::from(error).to_string())
                    }
                }
            })
            .await
            .map_err(|_| "agent_work_unknown".to_owned())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_api::contract::SampleDelta;
    use maka_agent_facts::{
        configuration::CatalogMutationResult, model::ModelFinishReason, provider::Credential,
    };
    use maka_agent_state::usage::{UsageQuery, UsageStore};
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
        operation::{OperationOutcome, OperationResult, Receipt},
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

    async fn run_sample(
        client: &Client,
        input: Value,
    ) -> Result<(Vec<String>, SampleOutput), String> {
        let mut call = client
            .call("agent", "sample".into(), input, Default::default())
            .await
            .map_err(|error| error.to_string())?;
        call.start().await.map_err(|error| error.to_string())?;
        match call.receive().await.map_err(|error| error.to_string())? {
            Reply::Prepared { .. } => {}
            Reply::Aborted { reason, cleanup } => {
                cleanup.expect("aborted sample cleanup confirmed");
                return Err(reason);
            }
            other => panic!("expected Prepared reply, got {other:?}"),
        }
        let mut reply = call.confirm(Value::Null).await.map_err(|e| e.to_string())?;
        let mut deltas = Vec::new();
        loop {
            match reply {
                Reply::Progress { value } => {
                    let delta: SampleDelta = serde_json::from_value(value).unwrap();
                    deltas.push(delta.text);
                    reply = call.receive().await.map_err(|e| e.to_string())?;
                }
                Reply::Mutation { reply, cleanup } => {
                    cleanup.expect("sample mutation cleanup confirmed");
                    match reply.receipt {
                        Receipt::Recorded {
                            outcome:
                                OperationOutcome::Returned {
                                    result: OperationResult::Success { value },
                                },
                            ..
                        } => {
                            let output: SampleOutput = serde_json::from_value(value).unwrap();
                            return Ok((deltas, output));
                        }
                        Receipt::Recorded {
                            outcome:
                                OperationOutcome::Returned {
                                    result: OperationResult::Failure { diagnostic },
                                },
                            ..
                        } => return Err(diagnostic),
                        other => panic!("unexpected sample receipt: {other:?}"),
                    }
                }
                Reply::Aborted { reason, cleanup } => {
                    cleanup.expect("aborted sample cleanup confirmed");
                    return Err(reason);
                }
                other => panic!("unexpected sample reply: {other:?}"),
            }
        }
    }

    struct SamplePricing {
        config: Arc<ConfigurationStore>,
        quoted: tokio::sync::Notify,
    }

    impl maka_agent_engine::pricing::Pricing for SamplePricing {
        fn quote<'a>(
            &'a self,
            provider: &'a str,
            model: &'a str,
        ) -> BoxFuture<'a, Result<maka_agent_facts::pricing::Quote, RunError>> {
            Box::pin(async move {
                let quote = self
                    .config
                    .quote_model(provider.to_owned(), model.to_owned())
                    .await
                    .unwrap();
                self.quoted.notify_waiters();
                Ok(quote)
            })
        }
    }

    #[tokio::test]
    async fn sample_streams_progress_records_usage_and_cleans_up_on_cancel() {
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
            let pricing = Arc::new(SamplePricing {
                config,
                quoted: tokio::sync::Notify::new(),
            });

            let mut migrations = ROOT_MIGRATIONS.to_vec();
            migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
            let store = Arc::new(RootStore::open(root.clone(), &migrations).await.unwrap());
            let data = store.data_writer().unwrap();
            let state = maka_agent_state::Store::new(
                data.clone(),
                maka_agent_state::DriverDomain::new(data.clone()).unwrap(),
            )
            .unwrap();

            let mut native = NativeRegistry::default();
            crate::provide_with_pricing(
                &mut native,
                Arc::new(maka_providers::catalog::Catalog::new(
                    maka_providers::catalog::Snapshot::bundled().unwrap(),
                )),
                state,
                std::env::current_exe().unwrap(),
                pricing.clone(),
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
                            "methods": ["create", "sample"],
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

            // 1. Stateless call uses configured default target, streams progress deltas, and records usage.
            let (deltas, output) = run_sample(
                &client,
                json!({
                    "system": "Be concise.",
                    "messages": [{"role": "user", "content": "Say hello"}],
                    "thinkingLevel": "least"
                }),
            )
            .await
            .unwrap();
            assert_eq!(deltas.concat(), "reply-for-fixture-default");
            assert_eq!(output.model_id, "fixture-default");
            assert_eq!(output.text, "reply-for-fixture-default");
            assert_eq!(output.finish_reason, ModelFinishReason::Stop);
            assert_eq!(output.usage.input_tokens, Some(17));
            assert_eq!(output.usage.output_tokens, Some(9));

            // 2. Explicit model override targets the requested model.
            let (_alt_deltas, alt_output) = run_sample(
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
            assert_eq!(alt_output.model_id, "fixture-alt");
            assert_eq!(alt_output.text, "reply-for-fixture-alt");

            // Verify both stateless calls were physically accounted in UsageStore.
            let usage_report = UsageStore::new(data.clone())
                .totals(UsageQuery {
                    from: 0.0,
                    to: 9_007_199_254_740_991.0,
                    owner: None,
                    session_id: None,
                    through: None,
                })
                .await
                .unwrap();
            assert_eq!(usage_report.summary.models.calls, 2);
            assert_eq!(usage_report.summary.models.input.known, 34);
            assert_eq!(usage_report.summary.models.output.known, 18);

            // 3. Unknown / out-of-scope sessionId is rejected before touching the model provider.
            let calls_before_invalid = calls.load(Ordering::SeqCst);
            let err = run_sample(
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

            // 4. Mid-stream cancellation terminates promptly with confirmed stream cleanup and settles usage.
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
            assert!(matches!(
                slow_call.receive().await.unwrap(),
                Reply::Prepared { .. }
            ));
            let first = slow_call.confirm(Value::Null).await.unwrap();
            assert!(matches!(first, Reply::Progress { .. }), "got {first:?}");
            let started_cancel = Instant::now();
            let cancel_reply = slow_call.cancel().await.unwrap();
            assert!(
                started_cancel.elapsed() < Duration::from_secs(3),
                "cancel waited for slow provider delay: {:?}",
                started_cancel.elapsed()
            );
            match cancel_reply {
                Reply::Mutation { reply, cleanup } => {
                    cleanup.expect("cancelled sample cleanup confirmed");
                    assert!(matches!(
                        reply.receipt,
                        Receipt::Recorded {
                            outcome: OperationOutcome::Returned {
                                result: OperationResult::Failure { .. }
                            },
                            ..
                        }
                    ));
                }
                Reply::Aborted { cleanup, .. } => {
                    cleanup.expect("aborted sample cleanup confirmed");
                }
                other => panic!("unexpected cancel reply: {other:?}"),
            }

            let usage_after_cancel = UsageStore::new(data)
                .totals(UsageQuery {
                    from: 0.0,
                    to: 9_007_199_254_740_991.0,
                    owner: None,
                    session_id: None,
                    through: None,
                })
                .await
                .unwrap();
            assert_eq!(usage_after_cancel.summary.models.calls, 3);
            assert_eq!(usage_after_cancel.summary.models.aborted, 1);

            // 5. Cancelling a session-scoped sample while waiting on the session work fence
            // returns promptly BEFORE the fence is released and makes zero provider calls.
            let mut create_call = client
                .call(
                    "agent",
                    "create".into(),
                    json!({
                        "title": "Sample Fence Test",
                        "backend": null,
                        "labels": [],
                        "workspace": {"kind": "directory", "path": ws_dir.to_string_lossy()}
                    }),
                    Default::default(),
                )
                .await
                .unwrap();
            create_call.start().await.unwrap();
            assert!(matches!(
                create_call.receive().await.unwrap(),
                Reply::Prepared { .. }
            ));
            let session_id = match create_call.confirm(Value::Null).await.unwrap() {
                Reply::Mutation { reply, cleanup } => {
                    cleanup.unwrap();
                    match reply.receipt {
                        Receipt::Recorded {
                            outcome:
                                OperationOutcome::Returned {
                                    result: OperationResult::Success { value },
                                },
                            ..
                        } => value["session"]["id"].as_str().unwrap().to_owned(),
                        other => panic!("unexpected create receipt: {other:?}"),
                    }
                }
                other => panic!("unexpected create reply: {other:?}"),
            };

            let fence = store
                .try_session_work_fence(&session_id)
                .await
                .unwrap()
                .expect("acquire exclusive session work fence");
            let calls_before_fence = calls.load(Ordering::SeqCst);
            let mut fenced_call = client
                .call(
                    "agent",
                    "sample".into(),
                    json!({
                        "sessionId": session_id,
                        "messages": [{"role": "user", "content": "Blocked on work fence"}]
                    }),
                    Default::default(),
                )
                .await
                .unwrap();
            fenced_call.start().await.unwrap();
            assert!(matches!(
                fenced_call.receive().await.unwrap(),
                Reply::Prepared { .. }
            ));
            let quoted = pricing.quoted.notified();
            tokio::pin!(quoted);
            quoted.as_mut().enable();
            tokio::select! {
                reply = fenced_call.confirm(Value::Null) => panic!("expected fenced sample to wait on fence, got {reply:?}"),
                _ = quoted => {}
            }
            let fenced_cancel_start = Instant::now();
            let fenced_reply = fenced_call.cancel().await.unwrap();
            assert!(
                fenced_cancel_start.elapsed() < Duration::from_secs(2),
                "fenced sample cancel hung while fence still held: {:?}",
                fenced_cancel_start.elapsed()
            );
            match fenced_reply {
                Reply::Mutation { reply, cleanup } => {
                    cleanup.expect("fenced cancel cleanup confirmed");
                    assert!(matches!(
                        reply.receipt,
                        Receipt::Recorded {
                            outcome: OperationOutcome::Returned {
                                result: OperationResult::Failure { .. }
                            },
                            ..
                        }
                    ));
                }
                Reply::Aborted { cleanup, .. } => {
                    cleanup.expect("fenced cancel cleanup confirmed");
                }
                other => panic!("unexpected fenced cancel reply: {other:?}"),
            }
            assert_eq!(calls.load(Ordering::SeqCst), calls_before_fence);
            drop(fence);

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
