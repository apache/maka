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
use maka_agent_api::session::{MAX_SESSION_SYSTEM_PROMPT_CHARS, normalize_system_prompt};

pub(super) fn delivery_for_backend(backend: Option<&BackendPreference>) -> SystemPromptDelivery {
    match backend {
        None | Some(BackendPreference::Model { .. }) => SystemPromptDelivery::Native,
        Some(BackendPreference::Executor { selection }) if selection.executor == "external" => {
            SystemPromptDelivery::ExternalForwarded
        }
        Some(BackendPreference::Executor { .. }) => SystemPromptDelivery::ExternalUnsupported,
    }
}

impl Owner {
    pub async fn system_prompt(
        &self,
        input: SessionRead,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<SessionSystemPrompt, String> {
        if scope.identity.agent().is_some() {
            return Err("agent_system_prompt_requires_user".into());
        }
        if !self.owns(&input.session_id) {
            return Err("agent_session_unavailable".into());
        }
        if self.settings.bot {
            self.bot.load().await.map_err(|error| error.to_string())?;
            if self.bot.is(&input.session_id) {
                return Err("agent_session_unavailable".into());
            }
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
            max_length: MAX_SESSION_SYSTEM_PROMPT_CHARS as u64,
            delivery: delivery_for_backend(configuration.backend.as_ref()),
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
        if scope.identity.agent().is_some() {
            return rejected(Rejection::PermissionChangeRequiresUser);
        }
        let ordered = Arc::new(self.runs.ordered(&input.session_id).await);
        let Ok(normalized) = normalize_system_prompt(input.prompt.as_deref()) else {
            return rejected(Rejection::SystemPromptTooLong);
        };
        if self.stop.is_cancelled()
            || scope.cancellation.is_cancelled()
            || self.runs.state().await.closing
        {
            return rejected(Rejection::Closed);
        }
        if !self.owns(&input.session_id) {
            return rejected(Rejection::SessionUnavailable);
        }
        if self.settings.bot {
            self.bot.load().await.map_err(|error| error.to_string())?;
            if self.bot.is(&input.session_id) {
                return rejected(Rejection::SessionUnavailable);
            }
        }
        if self.runs.state().await.busy(&input.session_id)
            || self.compaction_busy(&input.session_id).await?
        {
            return rejected(Rejection::Busy);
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
    use maka_agent_facts::durable::RunId;
    use maka_capabilities::call::Identity;
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner},
        sessions::SessionMutation,
    };
    use maka_host_runtime::application::{
        NativeActivation, NativeRegistry,
        host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
    };
    use maka_packages::Package;
    use maka_plugin_core::{
        contract::{Availability, Cardinality, Export, Import},
        package::{Declaration, EntryDeclaration, Implementation},
    };
    use serde_json::json;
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

    fn returned_value(reply: &maka_plugin_core::operation::OperationReply) -> Value {
        let json = serde_json::to_value(reply).expect("operation reply json");
        json["receipt"]["outcome"]["result"]["value"].clone()
    }

    #[tokio::test]
    async fn system_prompt_persists_updates_conflicts_and_clears_in_root_store() {
        let dir = tempfile::tempdir().expect("tempdir");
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
        let store = RootStore::open(root, ROOT_MIGRATIONS)
            .await
            .expect("open store");
        let workspace_dir = dir.path().join("ws");
        std::fs::create_dir_all(&workspace_dir).expect("create workspace");
        let workspace = Workspace {
            project_id: None,
            path: workspace_dir.to_string_lossy().into_owned(),
            worktree: None,
        };
        let binding = store
            .attach_workspace("sess_", &workspace)
            .await
            .expect("attach workspace");

        let config = StoredSessionConfiguration {
            incognito: false,
            parent_session_id: None,
            backend: None,
            applied_role: None,
            collaboration_mode: CollaborationMode::Agent,
            tools: None,
            compaction_prompt: None,
            system_prompt: None,
            title: "Prompt persistence".into(),
            title_is_manual: true,
            pinned: false,
            labels: vec![],
            workspace: binding,
            permissions: WorkspacePermissions {
                access: WorkspaceAccess::WorkspaceWrite,
                request_permissions: false,
            },
            native_access_before_external: None,
            boundary_revision: 0,
        };
        let session_id = "sess_system_prompt_persist";
        store
            .create_session(session_id, "fp-1", &config, 1_700_000_000_000)
            .await
            .expect("create session");

        let initial = store
            .get_session::<StoredSessionConfiguration>(session_id)
            .await
            .expect("read initial")
            .expect("session exists");
        assert_eq!(initial.revision, 1);
        assert_eq!(initial.configuration.system_prompt, None);

        let normalized = normalize_system_prompt(Some("  Prefer concise Rust answers. \n"))
            .expect("valid prompt");
        let updated = store
            .update_session_metadata::<StoredSessionConfiguration, _>(
                session_id,
                initial.revision,
                move |cfg| {
                    cfg.system_prompt = normalized;
                    Ok(())
                },
            )
            .await
            .expect("update metadata");
        let committed_rev = match updated {
            SessionMutation::Committed(record) => {
                assert_eq!(
                    record.configuration.system_prompt.as_deref(),
                    Some("Prefer concise Rust answers.")
                );
                record.revision
            }
            _ => panic!("expected committed mutation"),
        };
        assert_eq!(committed_rev, 2);

        let read_back = store
            .get_session::<StoredSessionConfiguration>(session_id)
            .await
            .expect("read back")
            .expect("session exists");
        assert_eq!(read_back.revision, 2);
        assert_eq!(
            read_back.configuration.system_prompt.as_deref(),
            Some("Prefer concise Rust answers.")
        );

        let conflict = store
            .update_session_metadata::<StoredSessionConfiguration, _>(session_id, 1, |cfg| {
                cfg.system_prompt = Some("Stale".into());
                Ok(())
            })
            .await
            .expect("stale revision check");
        assert!(matches!(
            conflict,
            SessionMutation::RevisionConflict {
                expected: 1,
                actual: 2
            }
        ));

        let cleared_val = normalize_system_prompt(Some("   \n\t  ")).expect("empty clears");
        let cleared = store
            .update_session_metadata::<StoredSessionConfiguration, _>(
                session_id,
                committed_rev,
                move |cfg| {
                    cfg.system_prompt = cleared_val;
                    Ok(())
                },
            )
            .await
            .expect("clear metadata");
        assert!(matches!(
            cleared,
            SessionMutation::Committed(ref record)
                if record.revision == 3 && record.configuration.system_prompt.is_none()
        ));

        let after_clear = store
            .get_session::<StoredSessionConfiguration>(session_id)
            .await
            .expect("read after clear")
            .expect("session exists");
        assert_eq!(after_clear.revision, 3);
        assert_eq!(after_clear.configuration.system_prompt, None);
    }

    #[tokio::test]
    async fn agent_identity_is_rejected_for_system_prompt_query_and_mutation() {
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
        crate::provide(
            &mut native,
            Arc::new(maka_providers::catalog::Catalog::new(
                maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
            )),
            state,
            std::env::current_exe().expect("current exe"),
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
        let deployment = Uuid::new_v4();
        let gateway_key = Uuid::from_u128(11);
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "agent": {
                            "key": Uuid::from_u128(12),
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
                .expect("deployment"),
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
                        "methods": ["create", "systemPrompt", "setSystemPrompt"],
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
                serde_json::to_value(&configuration).expect("config json"),
            )
            .await
            .expect("select launch");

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
        .expect("open host");

        let services = rx.await.expect("gateway services");

        let user_req = services
            .request(
                Identity::Remote {
                    request_id: Uuid::new_v4(),
                },
                CancellationToken::new(),
            )
            .expect("user request");
        let created_reply = user_req
            .mutate(
                "agent",
                0,
                "create".into(),
                json!({
                    "title": "Agent boundary check",
                    "automaticTitle": false,
                    "labels": [],
                    "tools": [],
                    "workspace": { "kind": "directory", "path": ws_dir.to_string_lossy() }
                }),
                Uuid::new_v4(),
                json!({}),
                maka_host_runtime::application::Attachments::new(),
            )
            .expect("create call")
            .await
            .expect("create session");
        let created = returned_value(&created_reply);
        assert_eq!(created["kind"], "created", "{created}");
        let session_id = created["session"]["id"].as_str().expect("session id");
        let revision = created["session"]["revision"].as_u64().expect("revision");

        let committed_reply = user_req
            .mutate(
                "agent",
                0,
                "setSystemPrompt".into(),
                json!({
                    "sessionId": session_id,
                    "expectedRevision": revision,
                    "prompt": "  User-authored constraint.  "
                }),
                Uuid::new_v4(),
                json!({}),
                maka_host_runtime::application::Attachments::new(),
            )
            .expect("setSystemPrompt call")
            .await
            .expect("user setSystemPrompt");
        let committed = returned_value(&committed_reply);
        assert_eq!(committed["kind"], "committed", "{committed}");
        assert_eq!(committed["session"]["hasSystemPrompt"], true);
        let next_revision = committed["session"]["revision"]
            .as_u64()
            .expect("next revision");

        let agent_req = services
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
            .expect("agent request");

        let query_err = agent_req
            .call(
                "agent",
                0,
                "systemPrompt".into(),
                json!({ "sessionId": session_id }),
                maka_host_runtime::application::Attachments::new(),
            )
            .expect("systemPrompt call")
            .await
            .expect_err("agent identity must be denied systemPrompt query");
        assert!(
            query_err
                .to_string()
                .contains("agent_system_prompt_requires_user"),
            "unexpected query error: {query_err}"
        );

        let rejected_reply = agent_req
            .mutate(
                "agent",
                0,
                "setSystemPrompt".into(),
                json!({
                    "sessionId": session_id,
                    "expectedRevision": next_revision,
                    "prompt": "Injected by agent"
                }),
                Uuid::new_v4(),
                json!({}),
                maka_host_runtime::application::Attachments::new(),
            )
            .expect("agent setSystemPrompt call")
            .await
            .expect("agent setSystemPrompt returns structured rejection");
        let rejected = returned_value(&rejected_reply);
        assert_eq!(rejected["kind"], "rejected", "{rejected}");
        assert_eq!(rejected["reason"], "permission_change_requires_user");

        let persisted = user_req
            .call(
                "agent",
                0,
                "systemPrompt".into(),
                json!({ "sessionId": session_id }),
                maka_host_runtime::application::Attachments::new(),
            )
            .expect("user systemPrompt call")
            .await
            .expect("user query after rejected agent mutation");
        assert_eq!(persisted["prompt"], "User-authored constraint.");
        assert_eq!(persisted["revision"], next_revision);
    }
}
