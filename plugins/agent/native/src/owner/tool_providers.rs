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

//! Dynamic Agent tool discovery and invocation for bound `maka.agent.ToolProvider`
//! plugin instances (JS Host or Native Rust).

use super::Owner;
use maka_agent_api::tool_provider::{
    CallToolInput, CallToolOutput, IMPORT, ListToolsInput, ListToolsOutput,
};
use maka_agent_facts::{
    tool_call::ToolRejection,
    tool_output::ToolSuccess,
    tools::{
        PreparationFuture, PreparedEffect, ToolCallContext, ToolDefinition, ToolError, ToolHandler,
        ToolNesting, ToolPreparer, ToolRegistration, ToolSemantics,
    },
};
use maka_host_runtime::application::{Attachments, NativeServices};
use maka_plugin_core::operation::{OperationOutcome, OperationResult, Receipt};
use serde_json::Value;
use std::{
    collections::HashSet,
    sync::{Arc, OnceLock, Weak},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(super) struct Registry {
    owner: Arc<OnceLock<Weak<Owner>>>,
}

impl Registry {
    pub(super) fn set_owner(&self, owner: &Arc<Owner>) {
        let _ = self.owner.set(Arc::downgrade(owner));
    }
}

struct ProviderTool {
    provider_index: usize,
    tool_name: String,
    services: NativeServices,
    owner: Arc<OnceLock<Weak<Owner>>>,
}

impl ToolPreparer for ProviderTool {
    fn names(&self) -> Vec<String> {
        vec![self.tool_name.clone()]
    }

    fn prepare(
        &self,
        name: String,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> PreparationFuture {
        let provider_index = self.provider_index;
        let expected = self.tool_name.clone();
        let services = self.services.clone();
        let owner_slot = self.owner.clone();
        Box::pin(async move {
            if name != expected {
                return Err(ToolRejection::Unavailable);
            }
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            let session_id = context.execution.session_id.clone();
            let workspace_path = if let Some(owner) = owner_slot.get().and_then(Weak::upgrade) {
                owner
                    .session(&session_id)
                    .await
                    .ok()
                    .map(|session| session.configuration.workspace.path)
            } else {
                None
            };
            Ok(PreparedEffect::new(move |cancel| {
                Box::pin(async move {
                    let request = services
                        .request(
                            maka_capabilities::call::Identity::Agent {
                                execution: context.execution,
                                operation_id: Some(context.operation_id),
                            },
                            cancel,
                        )
                        .map_err(ToolError::Failed)?;
                    let payload = serde_json::to_value(CallToolInput {
                        name,
                        arguments: input,
                        session_id,
                        workspace_path,
                    })
                    .map_err(|e| ToolError::Failed(e.to_string()))?;
                    let fut = request
                        .mutate(
                            IMPORT,
                            provider_index,
                            "callTool".into(),
                            payload,
                            Uuid::new_v4(),
                            Value::Null,
                            Attachments::default(),
                        )
                        .map_err(ToolError::Failed)?;
                    let reply = fut.await;
                    let _ = request.finish().await;
                    let reply = reply.map_err(ToolError::Failed)?;
                    match reply.receipt {
                        Receipt::Recorded {
                            outcome: OperationOutcome::Returned { result },
                            ..
                        } => match result {
                            OperationResult::Success { value } => {
                                let out: CallToolOutput = serde_json::from_value(value)
                                    .map_err(|e| ToolError::Failed(e.to_string()))?;
                                if out.is_error {
                                    let message = out
                                        .content
                                        .as_str()
                                        .map(str::to_owned)
                                        .unwrap_or_else(|| out.content.to_string());
                                    Err(ToolError::Failed(message))
                                } else {
                                    Ok(ToolSuccess::from(out.content))
                                }
                            }
                            OperationResult::Failure { diagnostic } => {
                                Err(ToolError::Failed(diagnostic))
                            }
                        },
                        Receipt::Recorded {
                            outcome: OperationOutcome::NotExecuted { .. },
                            ..
                        } => Err(ToolError::Failed(
                            "plugin tool call was not executed".into(),
                        )),
                        Receipt::Recorded {
                            outcome: OperationOutcome::Unresolved,
                            ..
                        } => Err(ToolError::OutcomeUnknown(
                            "plugin tool call outcome is unresolved".into(),
                        )),
                        Receipt::Recorded {
                            outcome: OperationOutcome::Unknown { diagnostic },
                            ..
                        } => Err(ToolError::OutcomeUnknown(diagnostic)),
                        Receipt::NotRecorded => Err(ToolError::Failed(
                            "plugin tool call was not recorded".into(),
                        )),
                        Receipt::Unavailable { diagnostic } => Err(ToolError::Failed(diagnostic)),
                    }
                })
            }))
        })
    }
}

pub(super) async fn load(
    services: &NativeServices,
    existing_names: &HashSet<String>,
) -> (Registry, Vec<ToolRegistration>) {
    let owner = Arc::new(OnceLock::new());
    let mut registrations = Vec::new();
    let mut seen = existing_names.clone();

    let count = services
        .imports()
        .find(|(name, _)| *name == IMPORT)
        .map(|(_, bindings)| bindings.len())
        .unwrap_or(0);

    for provider_index in 0..count {
        let cancel = CancellationToken::new();
        let Ok(request) = services.request(maka_capabilities::call::Identity::Native, cancel)
        else {
            continue;
        };
        let list_input =
            serde_json::to_value(ListToolsInput::default()).expect("ListToolsInput serializes");
        let call = match request.call(
            IMPORT,
            provider_index,
            "listTools".into(),
            list_input,
            Attachments::default(),
        ) {
            Ok(fut) => fut,
            Err(error) => {
                tracing::warn!(
                    target: "maka_agent_native::tool_providers",
                    provider_index,
                    %error,
                    "failed to query plugin tool provider"
                );
                let _ = request.finish().await;
                continue;
            }
        };
        let value = match call.await {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(
                    target: "maka_agent_native::tool_providers",
                    provider_index,
                    %error,
                    "plugin tool provider listTools failed"
                );
                let _ = request.finish().await;
                continue;
            }
        };
        let _ = request.finish().await;
        let output: ListToolsOutput = match serde_json::from_value(value) {
            Ok(output) => output,
            Err(error) => {
                tracing::warn!(
                    target: "maka_agent_native::tool_providers",
                    provider_index,
                    %error,
                    "plugin tool provider returned invalid listTools payload"
                );
                continue;
            }
        };
        for tool in output.tools {
            if !seen.insert(tool.name.clone()) {
                tracing::warn!(
                    target: "maka_agent_native::tool_providers",
                    tool = %tool.name,
                    "skipping duplicate plugin tool name"
                );
                continue;
            }
            let handler = Arc::new(ProviderTool {
                provider_index,
                tool_name: tool.name.clone(),
                services: services.clone(),
                owner: owner.clone(),
            });
            registrations.push(ToolRegistration {
                definition: ToolDefinition {
                    provider: None,
                    name: tool.name,
                    description: tool.description,
                    input_schema: tool.input_schema,
                    output_schema: None,
                    freeform: None,
                },
                nesting: if tool.nestable {
                    ToolNesting::Nestable
                } else {
                    ToolNesting::DirectOnly
                },
                semantics: ToolSemantics::Parallel,
                handler: ToolHandler::Prepared(handler),
            });
        }
    }

    (Registry { owner }, registrations)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_api::tool_provider::{
        CallToolInput, CallToolOutput, ListToolsOutput, ProvidedTool, contract,
    };
    use maka_agent_facts::{
        durable::{AgentStepLink, ExecutionIdentity, ModelAttemptId, RunId, StepId},
        tool_call::{ToolCallIdentity, ToolOrigin},
    };
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner},
        root_store::RootStore,
    };
    use maka_host_runtime::application::{
        Handler, HandlerError, HandlerResult, HandlerValue, NativeActivation, NativeRegistry,
        host::{Configuration, Host, LifecycleMode, Options},
    };
    use maka_packages::Package;
    use maka_plugin_core::{
        contract::{Availability, Cardinality, Contract, Export, Import, Interface, Transport},
        package::{Declaration, EntryDeclaration, Implementation},
        runtime::Published,
    };
    use serde_json::json;
    use std::collections::BTreeMap;
    use tokio::sync::oneshot;

    fn make_pkg(id: &str, declaration: Declaration) -> Package {
        let manifest = json!({
            "schemaVersion": 1,
            "id": id,
            "displayName": id,
            "description": "test",
            "application": declaration,
        });
        let mut files = BTreeMap::new();
        files.insert(
            "maka.extension.json".into(),
            serde_json::to_vec(&manifest).unwrap(),
        );
        Package::new(files).unwrap()
    }

    struct HealthyProvider;
    impl Handler for HealthyProvider {
        fn call(
            &self,
            method: String,
            input: Value,
            _context: maka_host_runtime::application::Context,
        ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
            Box::pin(async move {
                match method.as_str() {
                    "listTools" => Ok(HandlerValue::Json(
                        serde_json::to_value(ListToolsOutput {
                            tools: vec![
                                ProvidedTool {
                                    name: "Read".into(),
                                    description: "colliding builtin".into(),
                                    input_schema: json!({"type": "object"}),
                                    read_only: false,
                                    nestable: false,
                                },
                                ProvidedTool {
                                    name: "ArtifactCreate".into(),
                                    description: "create artifact".into(),
                                    input_schema: json!({"type": "object"}),
                                    read_only: false,
                                    nestable: true,
                                },
                            ],
                        })
                        .unwrap(),
                    )),
                    "callTool" => {
                        let req: CallToolInput = serde_json::from_value(input).unwrap();
                        if req.arguments.get("fail").and_then(Value::as_bool) == Some(true) {
                            return Ok(HandlerValue::Json(
                                serde_json::to_value(CallToolOutput {
                                    content: json!("artifact rejected"),
                                    is_error: true,
                                })
                                .unwrap(),
                            ));
                        }
                        Ok(HandlerValue::Json(
                            serde_json::to_value(CallToolOutput {
                                content: json!({
                                    "tool": req.name,
                                    "session": req.session_id,
                                    "args": req.arguments,
                                }),
                                is_error: false,
                            })
                            .unwrap(),
                        ))
                    }
                    other => Err(HandlerError::Returned {
                        diagnostic: format!("unexpected method {other}"),
                    }),
                }
            })
        }
    }

    struct BrokenProvider;
    impl Handler for BrokenProvider {
        fn call(
            &self,
            _method: String,
            _input: Value,
            _context: maka_host_runtime::application::Context,
        ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
            Box::pin(async {
                Err(HandlerError::Returned {
                    diagnostic: "provider crashed".into(),
                })
            })
        }
    }

    fn test_call_context(session_id: &str) -> ToolCallContext {
        ToolCallContext {
            execution: ExecutionIdentity {
                session_id: session_id.into(),
                turn_id: "turn-1".into(),
                run_id: RunId::new(),
            },
            operation_id: "op-1".into(),
            call: ToolCallIdentity {
                tool_call_id: "call-1".into(),
                origin: ToolOrigin::Provider {
                    link: AgentStepLink {
                        run: RunId::new(),
                        step: StepId::new(),
                        attempt: ModelAttemptId::new(),
                    },
                },
            },
            custody: None,
        }
    }

    #[tokio::test]
    async fn loads_provider_tools_skips_duplicates_and_broken_providers_and_dispatches_calls() {
        let healthy_pkg = make_pkg(
            "test.provider.healthy",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.provider.healthy".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "tools".into(),
                        Export {
                            contract: contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                ui: None,
                composition: None,
            },
        );
        let broken_pkg = make_pkg(
            "test.provider.broken",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.provider.broken".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        "tools".into(),
                        Export {
                            contract: contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                ui: None,
                composition: None,
            },
        );
        let probe_contract = Contract {
            name: "test.Consumer".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::new(),
            },
        };
        let consumer_pkg = make_pkg(
            "test.consumer",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.consumer".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([
                        (
                            IMPORT.into(),
                            Import {
                                contract: contract(),
                                cardinality: Cardinality::Many { min: 0, max: 32 },
                            },
                        ),
                        (
                            "endpoint".into(),
                            Import {
                                contract: contract(),
                                cardinality: Cardinality::One,
                            },
                        ),
                    ]),
                    exports: BTreeMap::from([(
                        "consumer".into(),
                        Export {
                            contract: probe_contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                ui: None,
                composition: None,
            },
        );

        let (tx, rx) = oneshot::channel::<NativeServices>();
        let tx = Arc::new(tokio::sync::Mutex::new(Some(tx)));

        let mut native = NativeRegistry::default();
        native
            .insert(
                "test.provider.healthy".into(),
                Arc::new(|_, _| {
                    Box::pin(async {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                Published {
                                    contract: contract(),
                                    value: Arc::new(HealthyProvider) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        native
            .insert(
                "test.provider.broken".into(),
                Arc::new(|_, _| {
                    Box::pin(async {
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "tools".into(),
                                Published {
                                    contract: contract(),
                                    value: Arc::new(BrokenProvider) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        let probe_contract_clone = probe_contract.clone();
        native
            .insert(
                "test.consumer".into(),
                Arc::new(move |ctx, _| {
                    let tx = tx.clone();
                    let probe_contract_clone = probe_contract_clone.clone();
                    Box::pin(async move {
                        if let Some(sender) = tx.lock().await.take() {
                            let _ = sender.send(ctx.services());
                        }
                        struct Dummy;
                        impl Handler for Dummy {
                            fn call(
                                &self,
                                _: String,
                                _: Value,
                                _: maka_host_runtime::application::Context,
                            ) -> futures_util::future::BoxFuture<'static, HandlerResult>
                            {
                                Box::pin(async { Ok(HandlerValue::Json(Value::Null)) })
                            }
                        }
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                "consumer".into(),
                                Published {
                                    contract: probe_contract_clone,
                                    value: Arc::new(Dummy) as Arc<dyn Handler>,
                                },
                            )])),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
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
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
        let deployment = Uuid::new_v4();
        let consumer_key = Uuid::new_v4();
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "broken": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": broken_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "healthy": {
                            "key": Uuid::new_v4(),
                            "package": {"source": "pinned", "package": healthy_pkg.application_ref()},
                            "usePackage": "host"
                        },
                        "consumer": {
                            "key": consumer_key,
                            "package": {"source": "pinned", "package": consumer_pkg.application_ref()},
                            "usePackage": "host",
                            "bindings": {
                                "toolProviders": [
                                    {"kind": "instance", "path": ["broken"], "export": "tools"},
                                    {"kind": "instance", "path": ["healthy"], "export": "tools"}
                                ],
                                "endpoint": [
                                    {"kind": "instance", "path": ["healthy"], "export": "tools"}
                                ]
                            }
                        }
                    }
                }))
                .unwrap(),
                vec![],
                vec![broken_pkg, healthy_pkg, consumer_pkg],
            )
            .await
            .unwrap();

        let configuration = Configuration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "tools": {
                    "consumer": [consumer_key],
                    "import": "endpoint",
                    "grant": { "methods": ["listTools"], "recovery": false }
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

        let _host = Host::open_with_options(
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

        let services = rx.await.unwrap();
        let existing = HashSet::from(["Read".to_string()]);
        let (_registry, registrations) = load(&services, &existing).await;

        assert_eq!(registrations.len(), 1);
        let reg = &registrations[0];
        assert_eq!(reg.definition.name, "ArtifactCreate");
        assert_eq!(reg.nesting, ToolNesting::Nestable);

        let ToolHandler::Prepared(preparer) = &reg.handler else {
            panic!("expected prepared handler");
        };

        let ok_effect = preparer
            .prepare(
                "ArtifactCreate".into(),
                json!({"title": "demo"}),
                test_call_context("session-42"),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let (_custody, fut) = ok_effect
            .begin(1, CancellationToken::new())
            .unwrap()
            .execute();
        let ok_out = fut.await.unwrap();
        assert_eq!(
            ok_out.into_json().unwrap(),
            json!({
                "tool": "ArtifactCreate",
                "session": "session-42",
                "args": {"title": "demo"},
            })
        );

        let err_effect = preparer
            .prepare(
                "ArtifactCreate".into(),
                json!({"fail": true}),
                test_call_context("session-42"),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let (_custody, fut) = err_effect
            .begin(2, CancellationToken::new())
            .unwrap()
            .execute();
        let err = fut.await.unwrap_err();
        match err {
            ToolError::Failed(msg) => assert_eq!(msg, "artifact rejected"),
            other => panic!("expected ToolError::Failed, got {other:?}"),
        }

        store.drain().await;
    }
}
