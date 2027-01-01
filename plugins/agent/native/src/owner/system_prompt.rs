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

use super::send::NativeMutation;
use super::*;
use maka_agent_api::session::normalize_system_prompt;

impl Owner {
    pub async fn system_prompt(&self, input: SessionRead) -> Result<SessionSystemPrompt, String> {
        if !self.owns(&input.session_id) {
            return Err("agent_session_unavailable".into());
        }
        let record = self
            .canonical_catalog()?
            .record(&input.session_id)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("agent_session_unavailable")?;
        if record.is_room {
            return Err("agent_session_unavailable".into());
        }
        let configuration: StoredSessionConfiguration =
            serde_json::from_value(record.metadata.configuration)
                .map_err(|error| format!("agent_session_configuration_invalid: {error}"))?;
        Ok(SessionSystemPrompt {
            revision: record.metadata.revision,
            prompt: configuration.system_prompt,
        })
    }

    pub async fn set_system_prompt(
        self: &Arc<Self>,
        input: SetSessionSystemPrompt,
        scope: &maka_capabilities::call::Scope,
        _operation: &maka_plugin_core::operation::RecoveryRef,
    ) -> Result<NativeMutation<MetadataResult>, String> {
        let rejected = |reason| {
            Ok(NativeMutation::Returned(MetadataResult::Rejected {
                reason,
            }))
        };
        let ordered = Arc::new(self.runs.ordered(&input.session_id).await);
        let normalized = normalize_system_prompt(input.prompt.as_deref());
        if self.stop.is_cancelled()
            || scope.cancellation.is_cancelled()
            || self.runs.state().await.closing
        {
            return rejected(Rejection::Closed);
        }
        if !self.owns(&input.session_id) {
            return rejected(Rejection::SessionUnavailable);
        }
        let Some(record) = self
            .canonical_catalog()?
            .record(&input.session_id)
            .await
            .map_err(|error| error.to_string())?
        else {
            return rejected(Rejection::SessionUnavailable);
        };
        if record.is_room || record.metadata.archived {
            return rejected(Rejection::SessionUnavailable);
        }
        if record.metadata.revision != input.expected_revision {
            return Ok(NativeMutation::Returned(MetadataResult::RevisionConflict {
                expected: input.expected_revision,
                actual: record.metadata.revision,
            }));
        }
        self.prepare_configuration(record, ordered, None, move |configuration| {
            configuration.system_prompt = normalized;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        configuration::CatalogMutationResult, durable::RunId, provider::Credential,
    };
    use maka_capabilities::call::Identity;
    use maka_config::{
        ConfigurationStore,
        oauth::enrollment::{LoginCompletion, LoginPreparation},
    };
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner},
    };
    use maka_host_runtime::application::{
        Attachments, NativeActivation, NativeRegistry, NativeRequest, NativeServices,
        host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
    };
    use maka_mock_ai::{
        ControlPlaneConfig, FinishReason, MockAiBuilder, MockAiServer, ModelEntry,
        NormalizedRequest, TurnPlan, Usage,
    };
    use maka_packages::Package;
    use maka_plugin_core::{
        contract::{Availability, Cardinality, Export, Import},
        operation::{OperationOutcome, OperationResult, Receipt},
        package::{Declaration, EntryDeclaration, Implementation},
    };
    use serde_json::json;
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;
    use tokio::sync::Notify;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    fn test_pkg(id: &str, declaration: Declaration) -> Package {
        let manifest = json!({
            "schemaVersion": 1,
            "id": id,
            "displayName": id,
            "description": "test",
            "application": declaration,
        });
        let files = BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&manifest).expect("manifest json"),
        )]);
        Package::new(files).expect("test package")
    }

    fn returned_result(
        reply: &maka_plugin_core::operation::OperationReply,
    ) -> Result<Value, String> {
        match &reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                ..
            } => Ok(value.clone()),
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Failure { diagnostic },
                    },
                ..
            } => Err(diagnostic.clone()),
            other => panic!("unexpected operation receipt: {other:?}"),
        }
    }

    type MockHandler =
        Arc<dyn Fn(&NormalizedRequest) -> TurnPlan + std::marker::Send + Sync + 'static>;

    struct TestHarness {
        _dir: tempfile::TempDir,
        ws_dir: std::path::PathBuf,
        connection_id: Option<String>,
        _mock: Option<MockAiServer>,
        _host: Arc<Host>,
        services: NativeServices,
        captured_system_prompts: Arc<StdMutex<Vec<Option<String>>>>,
    }

    impl TestHarness {
        async fn new(mock_handler: Option<MockHandler>) -> Self {
            Self::with_assistant(mock_handler, None, None).await
        }

        async fn with_assistant(
            mock_handler: Option<MockHandler>,
            assistant: Option<AssistantConfiguration>,
            instruction_root: Option<&std::path::Path>,
        ) -> Self {
            let captured_system_prompts = Arc::new(StdMutex::new(Vec::new()));
            let mock = if let Some(handler) = mock_handler {
                let captured = captured_system_prompts.clone();
                let server = MockAiBuilder::new()
                    .control(ControlPlaneConfig {
                        models: vec![ModelEntry::simple("fixture-default")],
                        ..Default::default()
                    })
                    .handler_fn(move |request, _ctx| {
                        captured
                            .lock()
                            .expect("lock captured")
                            .push(request.system_text.clone());
                        handler(request)
                    })
                    .start()
                    .await
                    .expect("start mock ai");
                Some(server)
            } else {
                None
            };

            let dir = tempfile::tempdir().expect("tempdir");
            let ws_dir = dir.path().join("ws");
            std::fs::create_dir_all(&ws_dir).expect("create workspace");
            let root = Arc::new(
                RootOwner::create(
                    &dir.path().join("root"),
                    &RootNamespaces {
                        ownership: dir.path().join("ownership"),
                        control: dir.path().join("control"),
                    },
                )
                .expect("create root"),
            );

            let connection_id = if let Some(server) = &mock {
                let config = Arc::new(
                    ConfigurationStore::for_root(root.clone())
                        .await
                        .expect("open config store"),
                );
                let provider = json!({
                    "packageId": "maka.providers",
                    "entryId": "maka.providers",
                    "scope": "profile",
                    "name": "openai-compatible"
                });
                let base = server.base_url();
                let CatalogMutationResult::Committed {
                    connection: Some(connection),
                    ..
                } = config
                    .create_connection(
                        serde_json::from_value(json!({
                            "expectedCatalogRevision": 0,
                            "connection": {
                                "slug": "system-prompt-fixture",
                                "name": "System Prompt Fixture",
                                "provider": provider,
                                "configuration": {"baseUrl": base},
                                "enabled": true,
                                "enabledModelIds": ["fixture-default"],
                                "modelOverrides": {
                                    "fixture-default": {"contextWindow": 128000}
                                }
                            }
                        }))
                        .expect("connection input"),
                    )
                    .await
                    .expect("create connection")
                else {
                    panic!("expected committed connection");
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
                                    "slug": "system-prompt-fixture",
                                    "configuration": {"baseUrl": base}
                                },
                                "configuration": {"baseUrl": base}
                            },
                            "authentication": {
                                "method": "api-key",
                                "input": {"apiKey": "system-prompt-test-key"}
                            }
                        }))
                        .expect("login input"),
                    )
                    .await
                    .expect("prepare credential")
                else {
                    panic!("expected ready login");
                };
                assert!(login.claim().await.expect("claim login"));
                assert!(matches!(
                    login
                        .complete(
                            Credential {
                                secret: "system-prompt-test-key".into(),
                                refresh_at: None,
                            },
                            1,
                        )
                        .await
                        .expect("complete login"),
                    LoginCompletion::Committed(_)
                ));
                let catalog_rev = config.catalog().await.expect("catalog").revision;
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
                            .expect("default target input"),
                        )
                        .await
                        .expect("set default target"),
                    CatalogMutationResult::Committed { .. }
                ));
                let id = connection.connection_id;
                drop(config);
                Some(id)
            } else {
                None
            };

            let mut migrations = ROOT_MIGRATIONS.to_vec();
            migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
            let store = Arc::new(
                RootStore::open(root, &migrations)
                    .await
                    .expect("open store"),
            );
            let data = store.data_writer().expect("data writer");
            let state = maka_agent_state::Store::new(
                data.clone(),
                maka_agent_state::DriverDomain::new(data).expect("driver domain"),
            )
            .expect("agent state");

            let (tx, rx) = tokio::sync::oneshot::channel();
            let tx = Arc::new(Mutex::new(Some(tx)));
            let mut native = NativeRegistry::default();
            crate::provide_with_resources(
                &mut native,
                Arc::new(maka_providers::catalog::Catalog::new(
                    maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
                )),
                state,
                std::env::current_exe().expect("current exe"),
                crate::Resources {
                    instruction_root: instruction_root.map(|path| {
                        Arc::new(
                            maka_fs_tools::workspace::directory::PublishedDirectory::open(path)
                                .unwrap(),
                        )
                    }),
                    ..Default::default()
                },
            )
            .expect("provide agent");
            native
                .insert(
                    "test.gateway".into(),
                    Arc::new(move |ctx, _| {
                        let tx = tx.clone();
                        Box::pin(async move {
                            if let Some(sender) = tx.lock().await.take() {
                                let _ = sender.send(ctx.services());
                            }
                            NativeActivation {
                                exports: Ok(BTreeMap::new()),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .expect("insert gateway");

            let agent_pkg = test_pkg(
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
            let gateway_pkg = test_pkg(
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

            let mut values = json!({
                "permissions": {
                    "access": "read_only",
                    "requestPermissions": false
                },
                "tools": []
            });
            if let Some(assistant) = assistant {
                values["assistant"] = json!(assistant);
            }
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
                                    "values": values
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
                    .expect("application spec"),
                    vec![],
                    vec![agent_pkg, gateway_pkg],
                )
                .await
                .expect("commit application");

            let configuration = HostConfiguration::PublicHost {
                endpoints: serde_json::from_value(json!({
                    "agent": {
                        "consumer": [gateway_key],
                        "import": "agent",
                        "grant": {
                            "methods": [
                                "create",
                                "systemPrompt",
                                "setSystemPrompt",
                                "sessionCreate",
                                "sessionManage",
                                "sessionRead",
                                "changeSession",
                                "send",
                                "fork",
                                "observe",
                                "work",
                                "workReadiness"
                            ],
                            "recovery": false
                        }
                    }
                }))
                .expect("endpoints"),
                product_methods: Default::default(),
            };
            store
                .select_committed_application_launch(
                    source,
                    serde_json::to_value(&configuration).expect("host config json"),
                )
                .await
                .expect("select launch");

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
            .expect("open host");

            let services = rx.await.expect("gateway services");
            Self {
                _dir: dir,
                ws_dir,
                connection_id,
                _mock: mock,
                _host: host,
                services,
                captured_system_prompts,
            }
        }

        fn user_req(&self) -> NativeRequest {
            self.services
                .request(
                    Identity::Remote {
                        request_id: Uuid::new_v4(),
                    },
                    CancellationToken::new(),
                )
                .expect("user request")
        }

        fn agent_req(&self, session_id: &str) -> NativeRequest {
            self.services
                .request(
                    Identity::Agent {
                        execution: ExecutionIdentity {
                            session_id: session_id.into(),
                            turn_id: "turn-1".into(),
                            run_id: RunId::new(),
                        },
                        operation_id: Some("op-1".into()),
                    },
                    CancellationToken::new(),
                )
                .expect("agent request")
        }

        async fn query(
            &self,
            req: &NativeRequest,
            method: &str,
            input: Value,
        ) -> Result<Value, String> {
            req.call("agent", 0, method.into(), input, Attachments::new())
                .map_err(|error| error.to_string())?
                .await
                .map_err(|error| error.to_string())
        }

        async fn mutate(
            &self,
            req: &NativeRequest,
            method: &str,
            input: Value,
        ) -> Result<Value, String> {
            let reply = req
                .mutate(
                    "agent",
                    0,
                    method.into(),
                    input,
                    Uuid::new_v4(),
                    json!({}),
                    Attachments::new(),
                )
                .map_err(|error| error.to_string())?
                .await
                .map_err(|error| error.to_string())?;
            returned_result(&reply)
        }

        async fn instruction_prompt(&mut self, cwd: &std::path::Path) -> String {
            self.ws_dir = cwd.to_owned();
            let (session, _) = self.create_session("Workspace instructions").await;
            let message = self.send_message(&session, "hello").await;
            self.wait_run_completed(&session, &message).await;
            let mut prompts = self.captured_system_prompts.lock().unwrap();
            assert_eq!(prompts.len(), 1);
            prompts.pop().unwrap().unwrap()
        }

        async fn create_session(&self, title: &str) -> (String, u64) {
            let user = self.user_req();
            let mut input = json!({
                "title": title,
                "automaticTitle": false,
                "labels": [],
                "tools": [],
                "workspace": { "kind": "directory", "path": self.ws_dir.to_string_lossy() }
            });
            if let Some(connection_id) = &self.connection_id {
                input["backend"] = json!({
                    "kind": "model",
                    "connectionId": connection_id,
                    "modelId": "fixture-default",
                    "thinkingLevel": null
                });
            }
            let created = self
                .mutate(&user, "create", input)
                .await
                .expect("create session");
            assert_eq!(created["kind"], "created", "{created}");
            let id = created["session"]["id"]
                .as_str()
                .expect("session id")
                .to_owned();
            let rev = created["session"]["revision"].as_u64().expect("revision");
            (id, rev)
        }

        async fn send_message(&self, session_id: &str, message: &str) -> String {
            let user = self.user_req();
            let queued = self
                .mutate(
                    &user,
                    "send",
                    json!({
                        "sessionId": session_id,
                        "message": message
                    }),
                )
                .await
                .expect("send message");
            assert_eq!(queued["kind"], "queued", "{queued}");
            queued["messageId"].as_str().expect("message id").to_owned()
        }

        async fn wait_run_completed(&self, session_id: &str, message_id: &str) {
            let user = self.user_req();
            let target = json!({"kind": "message", "messageId": message_id});
            let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
            let run_id = loop {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "timeout waiting for run completion on {session_id}/{message_id}"
                );
                let work = self
                    .query(
                        &user,
                        "work",
                        json!({"sessionId": session_id, "target": target}),
                    )
                    .await
                    .expect("query work");
                if work["kind"] == "delivered" {
                    let state = work["execution"]["state"]["kind"].as_str().expect("state");
                    if state == "completed" {
                        break work["execution"]["runId"].clone();
                    }
                    assert!(
                        matches!(state, "admitted" | "running" | "waiting"),
                        "unexpected run state: {work}"
                    );
                } else {
                    assert_eq!(work["kind"], "pending", "unexpected work status: {work}");
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            };

            let run_target = json!({"kind": "run", "runId": run_id});
            loop {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "timeout waiting for workReadiness on {session_id}"
                );
                let readiness = self
                    .query(
                        &user,
                        "workReadiness",
                        json!({"sessionId": session_id, "target": run_target}),
                    )
                    .await
                    .expect("query workReadiness");
                match readiness["kind"].as_str().expect("readiness kind") {
                    "ready" => return,
                    "pending" => tokio::time::sleep(Duration::from_millis(20)).await,
                    other => panic!("unexpected workReadiness {other}: {readiness}"),
                }
            }
        }
    }

    #[tokio::test]
    async fn workspace_instructions_respect_explicit_root_and_nested_boundaries() {
        use std::fs;

        let init = |path: &std::path::Path| {
            assert!(
                std::process::Command::new("git")
                    .args(["init", "--quiet"])
                    .arg(path)
                    .env_remove("GIT_DIR")
                    .env_remove("GIT_WORK_TREE")
                    .status()
                    .unwrap()
                    .success()
            );
        };
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().canonicalize().unwrap();
        let root = home.join("repo");
        let parent = root.join("app");
        let child = parent.join("sub");
        fs::create_dir_all(&child).unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        fs::create_dir(home.join(".maka")).unwrap();
        for (path, text) in [
            (home.join(".maka/AGENTS.md"), "global-rule"),
            (home.join("AGENTS.md"), "outside-rule"),
            (root.join("AGENTS.md"), "root-rule"),
            (parent.join("AGENTS.md"), "parent-rule"),
            (child.join("AGENTS.md"), "child-rule"),
            (child.join("CLAUDE.md"), " child-rule "),
        ] {
            fs::write(path, text).unwrap();
        }
        #[cfg(unix)]
        {
            fs::write(parent.join("private"), "linked-rule").unwrap();
            std::os::unix::fs::symlink("private", parent.join("GEMINI.md")).unwrap();
        }

        let mock: MockHandler = Arc::new(|_| {
            TurnPlan::new()
                .push_text_chunked("ok", 2)
                .with_usage(Usage::new(10, 4))
                .finish(FinishReason::Stop)
        });
        let config = AssistantConfiguration {
            home: Some(home.to_string_lossy().into_owned()),
        };
        let mut default =
            TestHarness::with_assistant(Some(mock.clone()), Some(config.clone()), None).await;
        let rules = |prompt: &str| {
            prompt
                .lines()
                .filter(|line| line.ends_with("-rule"))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let local = ["global-rule", "child-rule"];
        assert_eq!(rules(&default.instruction_prompt(&child).await), local);
        drop(default);

        let mut enabled = TestHarness::with_assistant(Some(mock), Some(config), Some(&root)).await;
        assert_eq!(rules(&enabled.instruction_prompt(&child).await), local);
        init(&root);
        assert_eq!(
            rules(&enabled.instruction_prompt(&root).await),
            ["global-rule", "root-rule"]
        );
        let prompt = enabled.instruction_prompt(&child).await;
        assert_eq!(
            rules(&prompt),
            ["global-rule", "root-rule", "parent-rule", "child-rule"]
        );
        for (file, text) in [
            ("../../AGENTS.md", "root-rule"),
            ("../AGENTS.md", "parent-rule"),
            ("AGENTS.md", "child-rule"),
        ] {
            assert!(prompt.contains(&format!(
                "<workspace-instructions file=\"{file}\" scope=\"project\">\n{text}\n"
            )));
        }
        let deep = child.join("a/b/c");
        fs::create_dir_all(&deep).unwrap();
        assert_eq!(
            rules(&enabled.instruction_prompt(&deep).await),
            ["global-rule"]
        );
        init(&parent);
        assert_eq!(rules(&enabled.instruction_prompt(&child).await), local);

        #[cfg(unix)]
        {
            fs::rename(&root, home.join("moved")).unwrap();
            fs::create_dir_all(&child).unwrap();
            init(&root);
            fs::write(root.join("AGENTS.md"), "replacement-rule").unwrap();
            fs::write(child.join("AGENTS.md"), "child-rule").unwrap();
            assert_eq!(rules(&enabled.instruction_prompt(&child).await), local);
        }
    }

    #[tokio::test]
    async fn user_create_applies_host_capabilities_within_role_and_sandbox() {
        let harness = TestHarness::new(None).await;
        let user = harness.user_req();
        let roles = harness.ws_dir.join(".maka/agents");
        std::fs::create_dir_all(&roles).unwrap();
        std::fs::write(
            roles.join("web.md"),
            "---\nname: Web\nhost_capability_ceiling:\n  desktop: false\n  browser: true\n---\nWeb only.",
        ).unwrap();
        std::fs::write(
            roles.join("reader.md"),
            "---\nname: Reader\npermissions: read_only\n---\nRead only.",
        )
        .unwrap();
        for (role, requested, expected) in [
            (None, None, json!({"desktop":true,"browser":true})),
            (
                None,
                Some(json!({"desktop": true, "browser": false})),
                json!({"desktop":true,"browser":false}),
            ),
            (Some("web"), None, json!({"desktop":false,"browser":true})),
            (
                Some("reader"),
                None,
                json!({"desktop":false,"browser":false}),
            ),
        ] {
            let mut input = json!({
                "title": "New conversation",
                "automaticTitle": true,
                "labels": [],
                "role": role,
                "workspace": { "kind":"directory","path": harness.ws_dir }
            });
            if let Some(host_capabilities) = requested {
                input["hostCapabilities"] = host_capabilities;
            }
            let created = harness.mutate(&user, "create", input).await.unwrap();
            assert_eq!(created["kind"], "created", "{created}");
            let observed = harness
                .query(
                    &user,
                    "observe",
                    json!({"sessionId": created["session"]["id"]}),
                )
                .await
                .unwrap();
            assert_eq!(
                observed["session"]["hostCapabilities"], expected,
                "{observed}"
            );
        }
    }

    #[tokio::test]
    async fn system_prompt_lifecycle_permissions_and_archived_boundary() {
        let harness = TestHarness::new(None).await;
        let user = harness.user_req();
        let (session_id, rev) = harness.create_session("Prompt lifecycle").await;
        assert_eq!(rev, 1);

        let initial = harness
            .query(&user, "systemPrompt", json!({ "sessionId": session_id }))
            .await
            .expect("initial systemPrompt query");
        assert_eq!(initial, json!({ "revision": 1, "prompt": null }));

        let committed = harness
            .mutate(
                &user,
                "setSystemPrompt",
                json!({
                    "sessionId": session_id,
                    "expectedRevision": 1,
                    "prompt": "  Prefer concise Rust answers. \n"
                }),
            )
            .await
            .expect("set system prompt");
        assert_eq!(committed["kind"], "committed", "{committed}");
        assert_eq!(committed["session"]["revision"], 2);
        assert_eq!(committed["session"]["hasSystemPrompt"], true);

        let read_back = harness
            .query(&user, "systemPrompt", json!({ "sessionId": session_id }))
            .await
            .expect("read back system prompt");
        assert_eq!(
            read_back,
            json!({ "revision": 2, "prompt": "Prefer concise Rust answers." })
        );

        let conflict = harness
            .mutate(
                &user,
                "setSystemPrompt",
                json!({
                    "sessionId": session_id,
                    "expectedRevision": 1,
                    "prompt": "Stale edit"
                }),
            )
            .await
            .expect("stale revision conflict");
        assert_eq!(
            conflict,
            json!({ "kind": "revision_conflict", "expected": 1, "actual": 2 })
        );

        let agent = harness.agent_req(&session_id);
        let agent_read = harness
            .query(&agent, "systemPrompt", json!({ "sessionId": session_id }))
            .await
            .expect("agent identity may read systemPrompt");
        assert_eq!(
            agent_read,
            json!({ "revision": 2, "prompt": "Prefer concise Rust answers." })
        );

        let agent_self_update = harness
            .mutate(
                &agent,
                "sessionManage",
                json!({
                    "sessionId": session_id,
                    "action": {
                        "kind": "set_system_prompt",
                        "expectedRevision": 2,
                        "prompt": "Updated by agent itself."
                    }
                }),
            )
            .await
            .expect("agent may update its own session system prompt");
        assert_eq!(agent_self_update["kind"], "updated", "{agent_self_update}");
        assert_eq!(agent_self_update["session"]["revision"], 3);
        assert_eq!(agent_self_update["session"]["hasSystemPrompt"], true);

        let read_via_tool = harness
            .query(
                &user,
                "sessionRead",
                json!({ "sessionId": session_id, "view": "status_only" }),
            )
            .await
            .expect("sessionRead returns systemPrompt");
        assert_eq!(read_via_tool["session"]["hasSystemPrompt"], true);
        assert_eq!(read_via_tool["systemPrompt"], "Updated by agent itself.");

        let cleared = harness
            .mutate(
                &user,
                "setSystemPrompt",
                json!({
                    "sessionId": session_id,
                    "expectedRevision": 3,
                    "prompt": "   \n\t  "
                }),
            )
            .await
            .expect("clear system prompt");
        assert_eq!(cleared["kind"], "committed", "{cleared}");
        assert_eq!(cleared["session"]["revision"], 4);
        assert!(
            cleared["session"].get("hasSystemPrompt").is_none()
                || cleared["session"]["hasSystemPrompt"] == false,
            "cleared session must not advertise hasSystemPrompt: {cleared}"
        );

        let archived = harness
            .mutate(
                &user,
                "changeSession",
                json!({
                    "sessionId": session_id,
                    "expectedRevision": 4,
                    "action": "archive"
                }),
            )
            .await
            .expect("archive session");
        assert_eq!(archived["kind"], "changed", "{archived}");
        let archived_rev = archived["session"]["revision"]
            .as_u64()
            .expect("archived revision");

        let archived_read = harness
            .query(&user, "systemPrompt", json!({ "sessionId": session_id }))
            .await
            .expect("archived session allows read-only systemPrompt query");
        assert_eq!(archived_read["revision"], archived_rev);
        assert_eq!(archived_read["prompt"], Value::Null);

        let archived_write = harness
            .mutate(
                &user,
                "setSystemPrompt",
                json!({
                    "sessionId": session_id,
                    "expectedRevision": archived_rev,
                    "prompt": "Cannot edit archived"
                }),
            )
            .await
            .expect("archived write returns structured rejection");
        assert_eq!(
            archived_write,
            json!({ "kind": "rejected", "reason": "session_unavailable" })
        );
    }

    #[tokio::test]
    async fn send_delivers_updates_clears_and_allows_busy_edits_for_session_system_prompt() {
        let busy_started = Arc::new(Notify::new());
        let busy_started_for_handler = busy_started.clone();
        let harness = TestHarness::new(Some(Arc::new(move |request| {
            let is_busy_turn = request.messages.iter().any(|message| {
                serde_json::to_string(message)
                    .unwrap_or_default()
                    .contains("hold-busy-turn")
            });
            if is_busy_turn {
                busy_started_for_handler.notify_one();
                return TurnPlan::new()
                    .push_text_chunked("slow-busy-reply", 5)
                    .with_chunk_delay_ms(250)
                    .with_usage(Usage::new(12, 6))
                    .finish(FinishReason::Stop);
            }
            TurnPlan::new()
                .push_text_chunked("ok", 2)
                .with_usage(Usage::new(10, 4))
                .finish(FinishReason::Stop)
        })))
        .await;

        let user = harness.user_req();
        let (session_id, rev) = harness.create_session("Send delivery").await;

        // 1. Default session without system_prompt delivers no <session_instructions>.
        let msg1 = harness.send_message(&session_id, "turn-1-default").await;
        harness.wait_run_completed(&session_id, &msg1).await;
        {
            let prompts = harness.captured_system_prompts.lock().unwrap();
            assert_eq!(prompts.len(), 1);
            assert!(
                !prompts[0]
                    .as_deref()
                    .unwrap_or_default()
                    .contains("<session_instructions>"),
                "unexpected session instructions before set: {:?}",
                prompts[0]
            );
        }

        // 2. Setting system_prompt delivers <session_instructions> on the next send.
        let set_alpha = harness
            .mutate(
                &user,
                "setSystemPrompt",
                json!({
                    "sessionId": session_id,
                    "expectedRevision": rev,
                    "prompt": "Rule alpha: answer in haiku."
                }),
            )
            .await
            .expect("set rule alpha");
        assert_eq!(set_alpha["kind"], "committed", "{set_alpha}");
        let rev_alpha = set_alpha["session"]["revision"].as_u64().unwrap();

        let msg2 = harness.send_message(&session_id, "turn-2-alpha").await;
        harness.wait_run_completed(&session_id, &msg2).await;
        {
            let prompts = harness.captured_system_prompts.lock().unwrap();
            assert_eq!(prompts.len(), 2);
            let delivered = prompts[1].as_deref().expect("system text on turn 2");
            assert!(
                delivered.contains(
                    "<session_instructions>\nRule alpha: answer in haiku.\n</session_instructions>"
                ),
                "turn 2 missing Rule alpha: {delivered}"
            );
        }

        // 3. Updating system_prompt while a run is busy succeeds and applies to subsequent runs only.
        let msg3 = harness.send_message(&session_id, "hold-busy-turn").await;
        tokio::time::timeout(Duration::from_secs(10), busy_started.notified())
            .await
            .expect("busy turn reached mock model");

        let set_beta = harness
            .mutate(
                &user,
                "setSystemPrompt",
                json!({
                    "sessionId": session_id,
                    "expectedRevision": rev_alpha,
                    "prompt": "Rule beta: updated while busy."
                }),
            )
            .await
            .expect("setSystemPrompt while busy");
        assert_eq!(
            set_beta["kind"], "committed",
            "busy session must allow setSystemPrompt: {set_beta}"
        );
        let rev_beta = set_beta["session"]["revision"].as_u64().unwrap();

        harness.wait_run_completed(&session_id, &msg3).await;
        {
            let prompts = harness.captured_system_prompts.lock().unwrap();
            assert_eq!(prompts.len(), 3);
            let delivered = prompts[2].as_deref().expect("system text on turn 3");
            assert!(
                delivered.contains("Rule alpha: answer in haiku."),
                "in-flight turn 3 should have used frozen Rule alpha: {delivered}"
            );
        }

        // 4. Subsequent run observes the updated prompt.
        let msg4 = harness.send_message(&session_id, "turn-4-beta").await;
        harness.wait_run_completed(&session_id, &msg4).await;
        {
            let prompts = harness.captured_system_prompts.lock().unwrap();
            assert_eq!(prompts.len(), 4);
            let delivered = prompts[3].as_deref().expect("system text on turn 4");
            assert!(
                delivered.contains(
                    "<session_instructions>\nRule beta: updated while busy.\n</session_instructions>"
                ),
                "turn 4 missing Rule beta: {delivered}"
            );
            assert!(
                !delivered.contains("Rule alpha"),
                "turn 4 leaked stale Rule alpha: {delivered}"
            );
        }

        // 5. Clearing system_prompt stops delivering <session_instructions> on the next send.
        let cleared = harness
            .mutate(
                &user,
                "setSystemPrompt",
                json!({
                    "sessionId": session_id,
                    "expectedRevision": rev_beta,
                    "prompt": null
                }),
            )
            .await
            .expect("clear system prompt");
        assert_eq!(cleared["kind"], "committed", "{cleared}");

        let msg5 = harness.send_message(&session_id, "turn-5-cleared").await;
        harness.wait_run_completed(&session_id, &msg5).await;
        {
            let prompts = harness.captured_system_prompts.lock().unwrap();
            assert_eq!(prompts.len(), 5);
            let delivered = prompts[4].as_deref().unwrap_or_default();
            assert!(
                !delivered.contains("<session_instructions>") && !delivered.contains("Rule beta"),
                "turn 5 must not deliver cleared session prompt: {delivered}"
            );
        }
    }

    #[tokio::test]
    async fn fork_inherits_parent_session_system_prompt_and_delivers_on_send() {
        let harness = TestHarness::new(Some(Arc::new(|_request| {
            TurnPlan::new()
                .push_text_chunked("fork-ok", 4)
                .with_usage(Usage::new(10, 4))
                .finish(FinishReason::Stop)
        })))
        .await;

        let user = harness.user_req();
        let (parent_id, parent_rev) = harness.create_session("Parent prompt").await;

        let set_parent = harness
            .mutate(
                &user,
                "setSystemPrompt",
                json!({
                    "sessionId": parent_id,
                    "expectedRevision": parent_rev,
                    "prompt": "Inherited parent rule."
                }),
            )
            .await
            .expect("set parent prompt");
        assert_eq!(set_parent["kind"], "committed", "{set_parent}");

        let msg_parent = harness.send_message(&parent_id, "parent-turn-1").await;
        harness.wait_run_completed(&parent_id, &msg_parent).await;

        let observed_parent = harness
            .query(&user, "observe", json!({ "sessionId": parent_id }))
            .await
            .expect("observe parent");
        let fork_expected_rev = observed_parent["session"]["revision"]
            .as_u64()
            .expect("parent rev");

        let forked = harness
            .mutate(
                &user,
                "fork",
                json!({
                    "sessionId": parent_id,
                    "expectedRevision": fork_expected_rev,
                    "position": { "kind": "end" },
                    "title": "Forked prompt",
                    "labels": []
                }),
            )
            .await
            .expect("fork session");
        assert_eq!(forked["kind"], "forked", "{forked}");
        assert_eq!(forked["session"]["hasSystemPrompt"], true);
        let fork_id = forked["session"]["id"].as_str().expect("fork id");
        let fork_rev = forked["session"]["revision"].as_u64().expect("fork rev");

        let fork_prompt = harness
            .query(&user, "systemPrompt", json!({ "sessionId": fork_id }))
            .await
            .expect("query forked systemPrompt");
        assert_eq!(
            fork_prompt,
            json!({ "revision": fork_rev, "prompt": "Inherited parent rule." })
        );

        let msg_fork = harness.send_message(fork_id, "fork-turn-1").await;
        harness.wait_run_completed(fork_id, &msg_fork).await;
        {
            let prompts = harness.captured_system_prompts.lock().unwrap();
            assert_eq!(prompts.len(), 2);
            let delivered = prompts[1].as_deref().expect("system text on fork turn");
            assert!(
                delivered.contains(
                    "<session_instructions>\nInherited parent rule.\n</session_instructions>"
                ),
                "forked session send missing inherited prompt: {delivered}"
            );
        }

        // Updating the fork's prompt leaves the parent's prompt intact.
        let updated_fork = harness
            .mutate(
                &user,
                "setSystemPrompt",
                json!({
                    "sessionId": fork_id,
                    "expectedRevision": fork_rev,
                    "prompt": "Fork-only override."
                }),
            )
            .await
            .expect("update fork prompt");
        assert_eq!(updated_fork["kind"], "committed", "{updated_fork}");

        let parent_after = harness
            .query(&user, "systemPrompt", json!({ "sessionId": parent_id }))
            .await
            .expect("query parent after fork update");
        assert_eq!(parent_after["prompt"], "Inherited parent rule.");
    }

    #[tokio::test]
    async fn session_create_and_manage_configure_and_deliver_system_prompt() {
        let harness = TestHarness::new(Some(Arc::new(|_request| {
            TurnPlan::new()
                .push_text_chunked("agent-ok", 4)
                .with_usage(Usage::new(10, 4))
                .finish(FinishReason::Stop)
        })))
        .await;

        let user = harness.user_req();
        let created_worker = harness
            .mutate(
                &user,
                "sessionCreate",
                json!({
                    "title": "Specialized worker",
                    "labels": [],
                    "tools": [],
                    "workspace": {
                        "kind": "directory",
                        "path": harness.ws_dir.to_string_lossy()
                    },
                    "systemPrompt": "  Always audit error paths first.  ",
                    "backend": {
                        "kind": "model",
                        "connectionId": harness.connection_id.as_deref().expect("connection"),
                        "modelId": "fixture-default"
                    }
                }),
            )
            .await
            .expect("sessionCreate with systemPrompt");
        assert_eq!(created_worker["kind"], "created", "{created_worker}");
        assert_eq!(created_worker["session"]["hasSystemPrompt"], true);
        let worker_id = created_worker["session"]["id"].as_str().expect("worker id");

        let read_worker = harness
            .query(
                &user,
                "sessionRead",
                json!({ "sessionId": worker_id, "view": "status_only" }),
            )
            .await
            .expect("read worker");
        assert_eq!(
            read_worker["systemPrompt"],
            "Always audit error paths first."
        );

        let msg1 = harness.send_message(worker_id, "worker-turn-1").await;
        harness.wait_run_completed(worker_id, &msg1).await;
        {
            let prompts = harness.captured_system_prompts.lock().unwrap();
            assert_eq!(prompts.len(), 1);
            let delivered = prompts[0].as_deref().expect("worker system text");
            assert!(
                delivered.contains(
                    "<session_instructions>\nAlways audit error paths first.\n</session_instructions>"
                ),
                "worker turn 1 missing created systemPrompt: {delivered}"
            );
        }

        let agent = harness.agent_req(worker_id);
        let updated_by_agent = harness
            .mutate(
                &agent,
                "setSystemPrompt",
                json!({
                    "sessionId": worker_id,
                    "expectedRevision": 1,
                    "prompt": "Agent updated its own prompt."
                }),
            )
            .await
            .expect("agent setSystemPrompt on own session");
        assert_eq!(updated_by_agent["kind"], "committed", "{updated_by_agent}");

        let msg2 = harness.send_message(worker_id, "worker-turn-2").await;
        harness.wait_run_completed(worker_id, &msg2).await;
        {
            let prompts = harness.captured_system_prompts.lock().unwrap();
            assert_eq!(prompts.len(), 2);
            let delivered = prompts[1].as_deref().expect("worker system text on turn 2");
            assert!(
                delivered.contains(
                    "<session_instructions>\nAgent updated its own prompt.\n</session_instructions>"
                ),
                "worker turn 2 missing agent-updated prompt: {delivered}"
            );
        }

        let cleared_worker = harness
            .mutate(
                &user,
                "sessionManage",
                json!({
                    "sessionId": worker_id,
                    "action": {
                        "kind": "set_system_prompt",
                        "prompt": null
                    }
                }),
            )
            .await
            .expect("sessionManage clears worker systemPrompt");
        assert_eq!(cleared_worker["kind"], "updated", "{cleared_worker}");
        assert!(
            cleared_worker["session"].get("hasSystemPrompt").is_none()
                || cleared_worker["session"]["hasSystemPrompt"] == false,
            "cleared worker must not advertise hasSystemPrompt: {cleared_worker}"
        );

        let msg3 = harness.send_message(worker_id, "worker-turn-3").await;
        harness.wait_run_completed(worker_id, &msg3).await;
        {
            let prompts = harness.captured_system_prompts.lock().unwrap();
            assert_eq!(prompts.len(), 3);
            let delivered = prompts[2].as_deref().unwrap_or_default();
            assert!(
                !delivered.contains("<session_instructions>"),
                "worker turn 3 leaked cleared systemPrompt: {delivered}"
            );
        }
    }
}
