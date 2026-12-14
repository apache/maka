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

//! Preserve the source's continuation certificate alongside an original commit.
use super::*;
use maka_agent_facts::history_snapshot::{Continuation, ContinuationRejection};
use maka_event_log::checkpoints::{
    Head,
    repository::{CommitReceipt, files::FileRepository},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Checkpoint {
    pub revision: Revision,
    pub manifest: maka_event_log::checkpoints::ObjectRef,
    pub continuation: Continuation,
}
impl Checkpoint {
    pub fn new(head: Head, continuation: Continuation) -> Self {
        Self {
            revision: head.revision,
            manifest: head.manifest,
            continuation,
        }
    }
}
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Publication {
    Published { head: Checkpoint },
    Conflict { actual: Option<Revision> },
}
pub(super) async fn describe(
    repository: &FileRepository,
    receipt: Option<CommitReceipt>,
    cached: Option<&Value>,
) -> Result<Option<Publication>, HostError> {
    let Some(receipt) = receipt else {
        return Ok(None);
    };
    Ok(Some(match receipt {
        CommitReceipt::Conflict { actual } => Publication::Conflict { actual },
        CommitReceipt::Published { head } => {
            let cached = cached
                .map(|value| {
                    serde_json::from_value::<maka_agent_api::contract::CheckpointPublication>(
                        value.clone(),
                    )
                })
                .transpose()?;
            let continuation = if let Some(cached) = cached {
                let maka_agent_api::contract::HistoryCheckpointState::Published { head: observed } =
                    cached.state
                else {
                    return Err("activation_publication_receipt_mismatch".into());
                };
                let observed: Head = serde_json::from_value(serde_json::to_value(observed)?)?;
                if observed != head {
                    return Err("activation_publication_receipt_mismatch".into());
                }
                cached.continuation
            } else {
                let objects = repository.objects();
                let reference = head.manifest.clone();
                tokio::task::spawn_blocking(move || {
                    let manifest: maka_event_log::checkpoints::Manifest =
                        serde_json::from_reader(objects.read(&reference)?)?;
                    // A detached receipt has no local journal. Read the certified history
                    // header from the immutable bundle, never inspect live Session state
                    // or rehash every Workspace object.
                    let history =
                        maka_agent_state::session_history::snapshot::read_archive_manifest(
                            &manifest.history,
                            objects.as_ref(),
                        )?;
                    Ok::<_, HostError>(history.continuation.unwrap_or(Continuation::Unavailable {
                        reason: ContinuationRejection::NotCertified,
                    }))
                })
                .await??
            };
            Publication::Published {
                head: Checkpoint::new(head, continuation),
            }
        }
    }))
}
