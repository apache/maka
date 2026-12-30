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
use maka_agent_facts::durable::RunId;
use maka_host_runtime::storage::Storage;
use maka_plugin_core::storage::{Data, Mutation, Store};
use maka_process::isolated::{Descriptor, SnapshotProof, TaskOwner};

pub(super) struct InstructionUpdate {
    digest: String,
    pub text: String,
}

/// Minimum token drop (combined with >50% reduction) treated as external-executor
/// internal compaction, triggering an instruction/hot-memory resend on the next turn.
pub(super) const EXTERNAL_COMPACTION_MIN_DROP_TOKENS: u64 = 8_000;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Session {
    native_session: Option<String>,
    instructions_digest: Option<String>,
    last_delivered_run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_context_used: Option<u64>,
}

/// The session checkpoint follows the native conversation. Task bindings still
/// identify exactly one original execution for recovery.
pub(super) struct ProtocolSession {
    session: Session,
    storage: Storage,
    key: String,
    revision: Option<u64>,
    run: RunId,
    observation: runtime::Observation,
    command_basis: String,
    resource: Descriptor,
    snapshot: Option<SnapshotProof>,
    deferred_history_read: Option<Arc<std::sync::atomic::AtomicBool>>,
}
impl ProtocolSession {
    pub async fn load(
        storage: Storage,
        request: &Request,
        binding: Arc<dyn TaskBinding>,
        command_basis: String,
        owner: &TaskOwner,
        raw: CancellationToken,
    ) -> Result<Self, Error> {
        let key = format!(
            "native-session/{}",
            hex::encode(Sha256::digest(
                serde_json::to_vec(&(
                    &request.conversation_key,
                    &request.settings.runtime,
                    &command_basis
                ))
                .map_err(persistence)?,
            ))
        );
        let record = storage.read(key.clone()).await.map_err(persistence)?;
        let revision = record.as_ref().map(|record| record.revision);
        let session = match record.and_then(|record| record.data.value().cloned()) {
            Some(record) => serde_json::from_value(record).map_err(persistence)?,
            None => Session::default(),
        };
        Ok(Self {
            session,
            storage,
            key,
            revision,
            run: request.execution.run_id,
            observation: runtime::Observation::new(binding, raw),
            command_basis,
            resource: owner.descriptor(),
            snapshot: owner.snapshot().cloned(),
            deferred_history_read: None,
        })
    }
    #[cfg(test)]
    pub(super) fn for_test(
        storage: Storage,
        binding: Arc<dyn TaskBinding>,
        raw: CancellationToken,
        native_session: Option<String>,
        dir: PathBuf,
    ) -> Self {
        Self {
            session: Session {
                native_session,
                instructions_digest: None,
                last_delivered_run: None,
                last_context_used: None,
            },
            storage,
            key: "native-session/test".into(),
            revision: None,
            run: RunId::new(),
            observation: runtime::Observation::new(binding, raw),
            command_basis: "test-basis".into(),
            resource: Descriptor { resource_ref: dir },
            snapshot: None,
            deferred_history_read: None,
        }
    }
    pub fn observation(&self) -> runtime::Observation {
        self.observation.clone()
    }
    pub async fn closed(&self, outcome: Outcome) -> Result<(), Error> {
        self.observation.closed(outcome).await
    }
    pub fn run_id(&self) -> RunId {
        self.run
    }
    pub fn defer_delivery_until_read(&mut self, fully_read: Arc<std::sync::atomic::AtomicBool>) {
        self.deferred_history_read = Some(fully_read);
    }
    pub async fn bind_task(&mut self, task: NativeTask) -> Result<(), Error> {
        self.bind_task_record(task).await?;
        if self.deferred_history_read.is_some() {
            // History was delivered only as a task-scoped resource URI; persist
            // `native_session` so resume stays on the same thread, but defer
            // advancing `last_delivered_run` until the resource is read to EOF
            // and the turn completes.
            self.persist_session().await
        } else {
            self.confirm_delivery().await
        }
    }
    pub async fn persist_session(&mut self) -> Result<(), Error> {
        self.revision = Some(self.save(&self.session).await?);
        Ok(())
    }
    pub async fn confirm_deferred_delivery_if_read(&mut self) -> Result<(), Error> {
        if self
            .deferred_history_read
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
        {
            self.confirm_delivery().await?;
        }
        Ok(())
    }
    pub async fn bind_task_record(&mut self, task: NativeTask) -> Result<(), Error> {
        self.observation
            .binding
            .bound(NativeBinding {
                adapter_version: match task {
                    NativeTask::AntigravityAcp { .. } => LIVE_TURN_USAGE_VERSION,
                    NativeTask::CustomAcp { .. } => SESSION_TITLE_VERSION,
                    NativeTask::Codex { .. } => CONTEXT_VERSION,
                    _ => PRESENTATION_VERSION,
                },
                command_basis: self.command_basis.clone(),
                resource: self.resource.clone(),
                snapshot: self.snapshot.clone(),
                task,
            })
            .await
    }
    pub async fn confirm_delivery(&mut self) -> Result<(), Error> {
        self.session.last_delivered_run = Some(self.run);
        self.revision = Some(self.save(&self.session).await?);
        Ok(())
    }
    pub fn last_delivered_run(&self) -> Option<RunId> {
        self.session.last_delivered_run
    }
    pub fn has_delivered_instructions(&self) -> bool {
        self.session.instructions_digest.is_some()
    }
    pub fn instruction_update(&self, instructions: Option<&str>) -> Option<InstructionUpdate> {
        let digest = instruction_digest(instructions);
        if self.session.instructions_digest.as_deref() == Some(digest.as_str())
            || (instructions.is_none() && self.session.instructions_digest.is_none())
        {
            return None;
        }
        let text = instruction_text(instructions);
        Some(InstructionUpdate { digest, text })
    }
    pub async fn confirm_instructions(&mut self, update: InstructionUpdate) -> Result<(), Error> {
        self.session.instructions_digest = Some(update.digest);
        self.revision = Some(self.save(&self.session).await?);
        Ok(())
    }
    pub fn native_session(&self) -> Option<&str> {
        self.session.native_session.as_deref()
    }
    pub fn opened(&mut self, id: String) -> Result<(), Error> {
        if self.native_session().is_some_and(|previous| previous != id) {
            return Err(Error::Invalid(
                "External agent changed this task's native session".into(),
            ));
        }
        self.session.native_session = Some(id);
        Ok(())
    }
    pub fn replace_session(&mut self, id: String) {
        self.session.native_session = Some(id);
        self.session.instructions_digest = None;
        self.session.last_context_used = None;
    }

    /// Records the context-window token usage observed during a turn. When usage drops
    /// sharply (`final_used < baseline / 2` and drop >= 8,000 tokens), assumes the external
    /// executor compacted internally and clears `instructions_digest` so the next turn
    /// re-delivers current instructions and Baka active memories.
    pub async fn observe_context_usage(
        &mut self,
        peak_used: u64,
        final_used: u64,
    ) -> Result<bool, Error> {
        if final_used == 0 {
            return Ok(false);
        }
        let baseline = self.session.last_context_used.unwrap_or(0).max(peak_used);
        let cliff_dropped = baseline >= EXTERNAL_COMPACTION_MIN_DROP_TOKENS
            && final_used < baseline / 2
            && baseline.saturating_sub(final_used) >= EXTERNAL_COMPACTION_MIN_DROP_TOKENS;
        if cliff_dropped {
            self.session.instructions_digest = None;
        }
        let changed = cliff_dropped || self.session.last_context_used != Some(final_used);
        self.session.last_context_used = Some(final_used);
        if changed {
            self.revision = Some(self.save(&self.session).await?);
        }
        Ok(cliff_dropped)
    }
    async fn save(&self, session: &Session) -> Result<u64, Error> {
        let receipt = self
            .storage
            .batch(vec![Mutation {
                key: self.key.clone(),
                expected_revision: self.revision,
                data: Data::Present(serde_json::to_value(session).map_err(persistence)?),
            }])
            .await
            .map_err(persistence)?;
        receipt
            .first()
            .map(|record| record.revision)
            .ok_or_else(|| {
                Error::Persistence("External agent session checkpoint receipt missing".into())
            })
    }
}

pub(super) fn instruction_text(instructions: Option<&str>) -> String {
    match instructions {
            Some(text) => format!("These are the current Maka instructions. They replace all earlier Maka instruction blocks; do not retain superseded Maka instructions.\n\n{text}"),
            None => "The previous Maka instruction blocks are now cleared. Do not apply their instructions to subsequent requests. Continue following your native system instructions and the user's requests.".into(),
        }
}
fn instruction_digest(instructions: Option<&str>) -> String {
    let mut digest = Sha256::new();
    digest.update([u8::from(instructions.is_some())]);
    if let Some(text) = instructions {
        digest.update(text.as_bytes());
    }
    hex::encode(digest.finalize())
}

fn persistence(error: impl std::fmt::Display) -> Error {
    Error::Persistence(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn should_invalidate(prev: Option<u64>, peak: u64, final_used: u64) -> bool {
        if final_used == 0 {
            return false;
        }
        let baseline = prev.unwrap_or(0).max(peak);
        baseline >= EXTERNAL_COMPACTION_MIN_DROP_TOKENS
            && final_used < baseline / 2
            && baseline.saturating_sub(final_used) >= EXTERNAL_COMPACTION_MIN_DROP_TOKENS
    }

    #[test]
    fn context_usage_cliff_drop_triggers_instruction_resync() {
        // Normal growth: never invalidates
        assert!(!should_invalidate(Some(10_000), 14_000, 14_000));
        // Small dip (< 50% or < 8,000 drop): never invalidates
        assert!(!should_invalidate(Some(20_000), 20_000, 13_000));
        assert!(!should_invalidate(Some(10_000), 10_000, 4_000));
        // Cliff drop (> 50% AND >= 8,000 tokens): invalidates instructions_digest
        assert!(should_invalidate(Some(24_000), 8_000, 8_000));
        // Mid-turn compaction cliff (peak 30k -> final 9k): invalidates instructions_digest
        assert!(should_invalidate(Some(12_000), 30_000, 9_000));
    }

    #[test]
    fn instruction_digest_tracks_active_memory_changes() {
        let mut session = Session::default();
        let digest1 = instruction_digest(Some("Base\n\n[m_11111111 | 2026-12-20] Rule A"));
        session.instructions_digest = Some(digest1.clone());
        assert_eq!(
            session.instructions_digest.as_deref(),
            Some(digest1.as_str())
        );
        // Same instructions => same digest (zero resend during warm chat)
        assert_eq!(
            instruction_digest(Some("Base\n\n[m_11111111 | 2026-12-20] Rule A")),
            digest1
        );
        // Refreshed memory snapshot => different digest (triggers delta resend)
        let digest2 = instruction_digest(Some("Base\n\n[m_11111111 | 2026-12-20] Rule B"));
        assert_ne!(digest1, digest2);
    }
}
