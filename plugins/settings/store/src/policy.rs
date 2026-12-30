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

mod baka_appearance;

use crate::{ConfigError, ConfigurationStore, Result, TransactionMode};
use maka_agent_facts::configuration::policy::ChatDefaults;
use maka_agent_facts::configuration::policy::EnabledPolicy;
use maka_agent_facts::configuration::policy::Personalization;
use maka_agent_facts::configuration::policy::RuntimePolicy;
use maka_agent_facts::configuration::policy::RuntimePolicyMutationResult;
use maka_agent_facts::configuration::policy::RuntimePolicySnapshot;
use maka_agent_facts::configuration::policy::decode_canonical_snapshot;
use maka_agent_facts::configuration::validation::MAX_SAFE_INTEGER;
use maka_agent_facts::configuration::validation::revision;
use rusqlite::{Connection, OptionalExtension};

pub struct MemoryAuthority {
    pub enabled: bool,
    pub epoch: u64,
    _guard: tokio::sync::OwnedRwLockReadGuard<()>,
}

#[derive(Clone, Debug)]
pub struct DictationCatalogSnapshot {
    pub policy_revision: u64,
    pub policy: maka_agent_facts::configuration::policy::DictationPolicy,
    pub connections: Vec<maka_agent_facts::configuration::ConnectionCatalogEntry>,
    pub default_target: Option<maka_agent_facts::configuration::ConnectionTarget>,
    pub provider_credential_ids: std::collections::BTreeSet<String>,
}

impl ConfigurationStore {
    fn policy_root(&self) -> Result<std::sync::Arc<maka_event_log::root::RootOwner>> {
        self.owner
            .upgrade()
            .ok_or_else(|| ConfigError::Invalid("configuration root closed".into()))
    }

    pub async fn memory_authority(&self) -> Result<MemoryAuthority> {
        let guard = self
            .policy_root()?
            .configuration_policy_gate()
            .read_owned()
            .await;
        let (enabled, epoch) = self.memory_state().await?;
        Ok(MemoryAuthority {
            enabled,
            epoch,
            _guard: guard,
        })
    }

    pub async fn memory_state(&self) -> Result<(bool, u64)> {
        self.transaction(TransactionMode::Deferred, |connection| {
            let (enabled, epoch) = connection.prepare_cached(
                "SELECT (document->>'$.policy.memory.enabled') AND (document->>'$.policy.memory.agentReadEnabled'),
                        memory_epoch FROM runtime_policy WHERE singleton=1"
            )?
                .query_row([], |row| Ok((row.get(0)?,row.get(1)?))).optional()?
                .unwrap_or((true, 0));
            Ok((enabled, crate::database::unsigned(epoch)?))
        }).await
    }

    async fn update_memory_gated(
        &self,
        expected_revision: u64,
        change: impl FnOnce(&mut RuntimePolicy) + Send + 'static,
    ) -> Result<RuntimePolicyMutationResult> {
        let guard = self
            .policy_root()?
            .configuration_policy_gate()
            .write_owned()
            .await;
        let result = self
            .transaction(TransactionMode::Immediate, move |connection| {
                let result = update(connection, expected_revision, change)?;
                // The accepted job keeps the guard across COMMIT even if its caller disconnects.
                Ok((result, guard))
            })
            .await
            .map(|(result, _guard)| result)?;
        if let RuntimePolicyMutationResult::Committed { revision } = result {
            self.notify_runtime_policy_revision(revision);
        }
        Ok(result)
    }

    pub async fn set_memory(
        &self,
        expected_revision: u64,
        value: maka_agent_facts::configuration::policy::MemoryPolicy,
    ) -> Result<RuntimePolicyMutationResult> {
        self.update_memory_gated(expected_revision, move |policy| policy.memory = value)
            .await
    }

    pub async fn set_message_predictions(
        &self,
        expected_revision: u64,
        settings: maka_agent_facts::configuration::policy::MessagePredictionSettings,
    ) -> Result<RuntimePolicyMutationResult> {
        settings.validate().map_err(ConfigError::Invalid)?;
        self.update_policy(expected_revision, move |policy| {
            policy.predictions = settings
        })
        .await
    }

    pub async fn set_language(
        &self,
        expected_revision: u64,
        preference: maka_agent_facts::language::LanguagePreference,
    ) -> Result<RuntimePolicyMutationResult> {
        self.update_policy(expected_revision, move |policy| {
            policy.language = Some(preference)
        })
        .await
    }

    pub async fn set_compaction_prompt(
        &self,
        expected_revision: u64,
        prompt: Option<String>,
    ) -> Result<RuntimePolicyMutationResult> {
        self.update_policy(expected_revision, move |policy| {
            policy.compaction_prompt = prompt
        })
        .await
    }

    pub async fn set_network_proxy(
        &self,
        expected_revision: u64,
        value: maka_agent_facts::configuration::policy::NetworkProxy,
    ) -> Result<RuntimePolicyMutationResult> {
        self.update_policy(expected_revision, move |policy| {
            policy.network_proxy = value
        })
        .await
    }
    /// Reads the root policy without materializing defaults into persistence.
    pub async fn runtime_policy(&self) -> Result<RuntimePolicySnapshot> {
        self.transaction(TransactionMode::Deferred, read).await
    }

    /// Capture the policy and the last Memory toggle in one SQLite snapshot.
    pub async fn runtime_policy_with_memory_epoch(&self) -> Result<(RuntimePolicySnapshot, u64)> {
        self.transaction(TransactionMode::Deferred, read_with_epoch)
            .await
    }

    /// Replaces the policy snapshot read by a caller that changes multiple preferences together.
    pub async fn replace_runtime_policy(
        &self,
        expected_revision: u64,
        policy: RuntimePolicy,
    ) -> Result<RuntimePolicyMutationResult> {
        self.update_memory_gated(expected_revision, move |current| *current = policy)
            .await
    }

    /// Replaces chat defaults in the same root-owned transaction as its CAS.
    pub async fn set_chat_defaults(
        &self,
        expected_revision: u64,
        value: ChatDefaults,
    ) -> Result<RuntimePolicyMutationResult> {
        self.update_policy(expected_revision, move |policy| {
            policy.chat_defaults = value
        })
        .await
    }

    pub async fn set_personalization(
        &self,
        expected_revision: u64,
        value: Personalization,
    ) -> Result<RuntimePolicyMutationResult> {
        self.update_policy(expected_revision, move |policy| {
            policy.personalization = value
        })
        .await
    }

    pub async fn set_workspace_instructions(
        &self,
        expected_revision: u64,
        value: EnabledPolicy,
    ) -> Result<RuntimePolicyMutationResult> {
        self.update_policy(expected_revision, move |policy| {
            policy.workspace_instructions = value
        })
        .await
    }

    pub async fn set_decisions(
        &self,
        expected_revision: u64,
        value: maka_agent_facts::configuration::policy::DecisionPolicy,
    ) -> Result<RuntimePolicyMutationResult> {
        self.update_policy(expected_revision, move |policy| policy.decisions = value)
            .await
    }

    pub async fn set_prompt_templates(
        &self,
        expected_revision: u64,
        value: Vec<maka_agent_facts::configuration::policy::PromptTemplate>,
    ) -> Result<RuntimePolicyMutationResult> {
        let input =
            maka_agent_facts::configuration::policy::normalize_mutation(serde_json::json!({
                "expectedRevision": expected_revision,
                "operation": { "kind": "set_prompt_templates", "value": value }
            }))
            .map_err(ConfigError::Invalid)?;
        let maka_agent_facts::configuration::policy::RuntimePolicyMutation::SetPromptTemplates {
            value,
        } = input.operation
        else {
            unreachable!("normalized set_prompt_templates operation")
        };
        self.update_policy(expected_revision, move |policy| {
            policy.prompt_templates = value
        })
        .await
    }

    pub async fn set_image_generation(
        &self,
        expected_revision: u64,
        value: maka_agent_facts::configuration::policy::ImageGenerationPolicy,
    ) -> Result<RuntimePolicyMutationResult> {
        let input =
            maka_agent_facts::configuration::policy::normalize_mutation(serde_json::json!({
                "expectedRevision": expected_revision,
                "operation": { "kind": "set_image_generation", "value": value }
            }))
            .map_err(ConfigError::Invalid)?;
        let maka_agent_facts::configuration::policy::RuntimePolicyMutation::SetImageGeneration {
            value,
        } = input.operation
        else {
            unreachable!("normalized set_image_generation operation")
        };
        self.update_policy(expected_revision, move |policy| {
            policy.image_generation = value
        })
        .await
    }

    pub async fn set_storage_lifecycle(
        &self,
        expected_revision: u64,
        value: maka_agent_facts::configuration::policy::StorageLifecyclePolicy,
    ) -> Result<RuntimePolicyMutationResult> {
        let input =
            maka_agent_facts::configuration::policy::normalize_mutation(serde_json::json!({
                "expectedRevision": expected_revision,
                "operation": { "kind": "set_storage_lifecycle", "value": value }
            }))
            .map_err(ConfigError::Invalid)?;
        let maka_agent_facts::configuration::policy::RuntimePolicyMutation::SetStorageLifecycle {
            value,
        } = input.operation
        else {
            unreachable!("normalized set_storage_lifecycle operation")
        };
        self.update_policy(expected_revision, move |policy| {
            policy.storage_lifecycle = value
        })
        .await
    }

    pub async fn set_remote_model_sharing(
        &self,
        expected_revision: u64,
        value: maka_agent_facts::configuration::policy::RemoteModelSharingPolicy,
    ) -> Result<RuntimePolicyMutationResult> {
        let input =
            maka_agent_facts::configuration::policy::normalize_mutation(serde_json::json!({
                "expectedRevision": expected_revision,
                "operation": { "kind": "set_remote_model_sharing", "value": value }
            }))
            .map_err(ConfigError::Invalid)?;
        let maka_agent_facts::configuration::policy::RuntimePolicyMutation::SetRemoteModelSharing {
            value,
        } = input.operation
        else {
            unreachable!("normalized set_remote_model_sharing operation")
        };
        self.update_policy(expected_revision, move |policy| {
            policy.remote_model_sharing = value
        })
        .await
    }

    pub async fn set_dictation(
        &self,
        expected_revision: u64,
        value: maka_agent_facts::configuration::policy::DictationPolicy,
    ) -> Result<RuntimePolicyMutationResult> {
        let input =
            maka_agent_facts::configuration::policy::normalize_mutation(serde_json::json!({
                "expectedRevision": expected_revision,
                "operation": { "kind": "set_dictation", "value": value }
            }))
            .map_err(ConfigError::Invalid)?;
        let maka_agent_facts::configuration::policy::RuntimePolicyMutation::SetDictation { value } =
            input.operation
        else {
            unreachable!("normalized set_dictation operation")
        };
        self.update_policy(expected_revision, move |policy| policy.dictation = value)
            .await
    }

    pub async fn set_baka_choice_auto_expire(
        &self,
        expected_revision: u64,
        value: maka_agent_facts::configuration::policy::BakaChoiceAutoExpire,
    ) -> Result<RuntimePolicyMutationResult> {
        let input =
            maka_agent_facts::configuration::policy::normalize_mutation(serde_json::json!({
                "expectedRevision": expected_revision,
                "operation": { "kind": "set_baka_choice_auto_expire", "value": value }
            }))
            .map_err(ConfigError::Invalid)?;
        let maka_agent_facts::configuration::policy::RuntimePolicyMutation::SetBakaChoiceAutoExpire {
            value,
        } = input.operation
        else {
            unreachable!("normalized set_baka_choice_auto_expire operation")
        };
        self.update_policy(expected_revision, move |policy| {
            policy.baka_choice_auto_expire = value
        })
        .await
    }

    /// Reads the dictation policy, connection catalog, and provider credential
    /// presence atomically in a single deferred SQLite transaction.
    pub async fn dictation_catalog_snapshot(&self) -> Result<DictationCatalogSnapshot> {
        self.transaction(TransactionMode::Deferred, |tx| {
            let runtime = read(tx)?;
            let catalog = crate::catalog::read(tx)?;
            let provider_credential_ids = crate::vault::provider_credential_connection_ids(tx)?;
            Ok(DictationCatalogSnapshot {
                policy_revision: runtime.revision,
                policy: runtime.policy.dictation,
                connections: catalog.connections,
                default_target: catalog.default_target,
                provider_credential_ids,
            })
        })
        .await
    }

    pub async fn set_shell(
        &self,
        expected_revision: u64,
        value: maka_agent_facts::configuration::policy::ShellPolicy,
    ) -> Result<RuntimePolicyMutationResult> {
        let input =
            maka_agent_facts::configuration::policy::normalize_mutation(serde_json::json!({
                "expectedRevision": expected_revision,
                "operation": { "kind": "set_shell", "value": value }
            }))
            .map_err(ConfigError::Invalid)?;
        let maka_agent_facts::configuration::policy::RuntimePolicyMutation::SetShell { value } =
            input.operation
        else {
            unreachable!("normalized set_shell operation")
        };
        self.update_policy(expected_revision, move |policy| policy.shell = value)
            .await
    }
    async fn update_policy(
        &self,
        expected_revision: u64,
        change: impl FnOnce(&mut RuntimePolicy) + Send + 'static,
    ) -> Result<RuntimePolicyMutationResult> {
        self.commit_policy(move |connection| update(connection, expected_revision, change))
            .await
    }

    async fn commit_policy(
        &self,
        operation: impl FnOnce(&Connection) -> Result<RuntimePolicyMutationResult> + Send + 'static,
    ) -> Result<RuntimePolicyMutationResult> {
        let result = self
            .transaction(TransactionMode::Immediate, operation)
            .await?;
        if let RuntimePolicyMutationResult::Committed { revision } = result {
            self.notify_runtime_policy_revision(revision);
        }
        Ok(result)
    }
}

fn update(
    connection: &Connection,
    expected_revision: u64,
    change: impl FnOnce(&mut RuntimePolicy),
) -> Result<RuntimePolicyMutationResult> {
    revision(expected_revision, false).map_err(ConfigError::Invalid)?;
    let mut snapshot = read(connection)?;
    if snapshot.revision != expected_revision {
        return Ok(RuntimePolicyMutationResult::RevisionConflict {
            expected_revision,
            actual_revision: snapshot.revision,
        });
    }
    if snapshot.revision == MAX_SAFE_INTEGER {
        return Err(ConfigError::Invalid(
            "runtime policy revision exhausted".into(),
        ));
    }
    snapshot.revision += 1;
    let previous_proxy = snapshot.policy.network_proxy.clone();
    change(&mut snapshot.policy);
    if !maka_agent_facts::configuration::policy::network_update::same_route(
        &previous_proxy,
        &snapshot.policy.network_proxy,
    ) {
        crate::network::invalidate_tests(connection)?;
    }
    write(connection, &snapshot)?;
    Ok(RuntimePolicyMutationResult::Committed {
        revision: snapshot.revision,
    })
}

pub(crate) fn write(connection: &Connection, snapshot: &RuntimePolicySnapshot) -> Result<()> {
    snapshot.validate().map_err(ConfigError::Invalid)?;
    let document = serde_json::to_string(snapshot)?;
    // Snapshot validation above limits revisions to JavaScript-safe integers.
    let revision = snapshot.revision as i64;
    connection.execute(
        "INSERT INTO runtime_policy(singleton, document, memory_epoch) VALUES (1, ?1, ?2)
         ON CONFLICT(singleton) DO UPDATE SET document=excluded.document, memory_epoch=CASE
           WHEN ((runtime_policy.document->>'$.policy.memory.enabled') AND (runtime_policy.document->>'$.policy.memory.agentReadEnabled'))
             <> ((excluded.document->>'$.policy.memory.enabled') AND (excluded.document->>'$.policy.memory.agentReadEnabled'))
           THEN ?3 ELSE runtime_policy.memory_epoch END",
        rusqlite::params![document, if snapshot.policy.memory.enabled && snapshot.policy.memory.agent_read_enabled { 0 } else { revision }, revision],
    )?;
    Ok(())
}

pub(crate) fn read(connection: &Connection) -> Result<RuntimePolicySnapshot> {
    read_with_epoch(connection).map(|(snapshot, _)| snapshot)
}

fn read_with_epoch(connection: &Connection) -> Result<(RuntimePolicySnapshot, u64)> {
    let stored: Option<(String, i64)> = connection
        .prepare_cached("SELECT document,memory_epoch FROM runtime_policy WHERE singleton=1")?
        .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let Some((document, epoch)) = stored else {
        return Ok((
            RuntimePolicySnapshot {
                revision: 0,
                policy: RuntimePolicy::default(),
            },
            0,
        ));
    };
    let snapshot = decode_canonical_snapshot(serde_json::from_str(&document)?)
        .map_err(|_| ConfigError::UnsupportedDatabase)?;
    Ok((snapshot, crate::database::unsigned(epoch)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::language::LanguagePreference;
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use std::sync::Arc;
    use std::time::Duration;

    async fn test_root() -> (tempfile::TempDir, Arc<RootOwner>) {
        let temp = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            RootOwner::create(
                &temp.path().join("root"),
                &RootNamespaces {
                    ownership: temp.path().join("owners"),
                    control: temp.path().join("control"),
                },
            )
            .unwrap(),
        );
        (temp, owner)
    }

    #[tokio::test]
    async fn runtime_policy_watch_broadcasts_on_commit_across_store_handles_and_skips_conflicts() {
        let (_temp, owner) = test_root().await;
        let writer = ConfigurationStore::for_root(owner.clone()).await.unwrap();
        let observer = ConfigurationStore::for_root(owner).await.unwrap();
        let mut rx = observer.subscribe_runtime_policy();

        let committed = writer
            .set_language(0, LanguagePreference::from_locale("zh-CN"))
            .await
            .unwrap();
        assert_eq!(
            committed,
            RuntimePolicyMutationResult::Committed { revision: 1 }
        );

        tokio::time::timeout(Duration::from_secs(2), rx.changed())
            .await
            .expect("watch should notify after set_language commit")
            .unwrap();
        assert_eq!(*rx.borrow_and_update(), 1);

        // Stale revision conflict must not trigger a watch notification.
        let conflict = writer
            .set_language(0, LanguagePreference::from_locale("en"))
            .await
            .unwrap();
        assert_eq!(
            conflict,
            RuntimePolicyMutationResult::RevisionConflict {
                expected_revision: 0,
                actual_revision: 1,
            }
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(50), rx.changed())
                .await
                .is_err(),
            "revision conflict must not broadcast"
        );

        // replace_runtime_policy (update_memory_gated path) also broadcasts the new revision.
        let mut next = writer.runtime_policy().await.unwrap().policy;
        next.memory.enabled = false;
        let replaced = writer.replace_runtime_policy(1, next).await.unwrap();
        assert_eq!(
            replaced,
            RuntimePolicyMutationResult::Committed { revision: 2 }
        );

        tokio::time::timeout(Duration::from_secs(2), rx.changed())
            .await
            .expect("watch should notify after replace_runtime_policy commit")
            .unwrap();
        assert_eq!(*rx.borrow_and_update(), 2);

        // set_prompt_templates routes through update_policy and broadcasts the new revision.
        let prompt_updated = writer
            .set_prompt_templates(
                2,
                vec![maka_agent_facts::configuration::policy::PromptTemplate {
                    id: "tpl-1".into(),
                    name: "review".into(),
                    title: "Code review".into(),
                    content: "Review the diff.".into(),
                    updated_at: 100,
                    pin_action: None,
                }],
            )
            .await
            .unwrap();
        assert_eq!(
            prompt_updated,
            RuntimePolicyMutationResult::Committed { revision: 3 }
        );

        tokio::time::timeout(Duration::from_secs(2), rx.changed())
            .await
            .expect("watch should notify after set_prompt_templates commit")
            .unwrap();
        assert_eq!(*rx.borrow_and_update(), 3);

        observer.shutdown().await.unwrap();
        writer.shutdown().await.unwrap();
    }
}
