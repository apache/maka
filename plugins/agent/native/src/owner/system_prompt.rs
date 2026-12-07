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
    pub async fn system_prompt(&self, input: SessionRead) -> Result<SessionSystemPrompt, String> {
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
        _operation: &maka_plugin_core::operation::RecoveryRef,
    ) -> Result<NativeMutation<MetadataResult>, String> {
        let ordered = Arc::new(self.runs.ordered(&input.session_id).await);
        let rejected = |reason| {
            Ok(NativeMutation::Returned(MetadataResult::Rejected {
                reason,
            }))
        };
        let Ok(normalized) = normalize_system_prompt(input.prompt.as_deref()) else {
            return rejected(Rejection::SystemPromptTooLong);
        };
        if self.runs.state().await.closing {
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
        if self.compaction_busy(&input.session_id).await? {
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
    use maka_agent_facts::executor::{Selection, Settings};

    #[test]
    fn delivery_classifies_native_external_cli_and_third_party_executors() {
        assert_eq!(delivery_for_backend(None), SystemPromptDelivery::Native);
        assert_eq!(
            delivery_for_backend(Some(&BackendPreference::Model {
                connection_id: "conn-1".into(),
                model_id: "claude-sonnet-4-6".into(),
                service_tier: None,
                thinking_level: None,
            })),
            SystemPromptDelivery::Native
        );
        assert_eq!(
            delivery_for_backend(Some(&BackendPreference::Executor {
                selection: Selection {
                    executor: "external".into(),
                    settings: Settings {
                        runtime: Some("claude".into()),
                        model: None,
                        thinking_level: None,
                    },
                },
            })),
            SystemPromptDelivery::ExternalForwarded
        );
        assert_eq!(
            delivery_for_backend(Some(&BackendPreference::Executor {
                selection: Selection {
                    executor: "external".into(),
                    settings: Settings {
                        runtime: Some("codex".into()),
                        model: None,
                        thinking_level: None,
                    },
                },
            })),
            SystemPromptDelivery::ExternalForwarded
        );
        assert_eq!(
            delivery_for_backend(Some(&BackendPreference::Executor {
                selection: Selection {
                    executor: "custom-plugin".into(),
                    settings: Settings::default(),
                },
            })),
            SystemPromptDelivery::ExternalUnsupported
        );
    }

    #[tokio::test]
    async fn system_prompt_persists_updates_conflicts_and_clears_in_root_store() {
        use maka_event_log::{
            ROOT_MIGRATIONS,
            root::{RootNamespaces, RootOwner},
            sessions::SessionMutation,
        };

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
}
