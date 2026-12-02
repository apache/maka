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
                    let file = objects.read(&manifest.history.object)?;
                    continuation(&manifest.history, file)
                })
                .await??
            };
            Publication::Published {
                head: Checkpoint::new(head, continuation),
            }
        }
    }))
}
fn continuation(
    expected: &maka_event_log::checkpoints::HistorySnapshot,
    mut file: std::fs::File,
) -> Result<Continuation, HostError> {
    use maka_agent_facts::{
        durable::ContentRef,
        history_snapshot::{ARCHIVE_MAGIC, ArchiveInventory, Manifest, SNAPSHOT_VERSION},
    };
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek, SeekFrom};
    fn number(file: &mut std::fs::File) -> Result<u64, HostError> {
        let mut bytes = [0; 8];
        file.read_exact(&mut bytes)?;
        Ok(u64::from_be_bytes(bytes))
    }
    let inventory: ArchiveInventory = serde_json::from_slice(&expected.inventory)?;
    inventory.manifest.validate()?;
    if inventory.version != SNAPSHOT_VERSION {
        return Err("activation_unknown_history_format".into());
    }
    let mut magic = [0; ARCHIVE_MAGIC.len()];
    file.read_exact(&mut magic)?;
    if magic != ARCHIVE_MAGIC || number(&mut file)? != expected.inventory.len() as u64 {
        return Err("activation_invalid_history_header".into());
    }
    let mut actual = vec![0; expected.inventory.len()];
    file.read_exact(&mut actual)?;
    if actual != expected.inventory {
        return Err("activation_history_inventory_mismatch".into());
    }
    let reference_limit = serde_json::to_vec(&ContentRef {
        digest: format!("sha256:{}", "f".repeat(64)),
        bytes: i64::MAX as u64,
    })?
    .len() as u64;
    for _ in 0..inventory.objects {
        let length = number(&mut file)?;
        if length > reference_limit {
            return Err("activation_invalid_history_frame".into());
        }
        let reference: ContentRef = serde_json::from_reader((&mut file).take(length))?;
        reference.validate()?;
        let end = file
            .stream_position()?
            .checked_add(reference.bytes)
            .ok_or("activation_history_size_overflow")?;
        if end > expected.object.bytes {
            return Err("activation_truncated_history".into());
        }
        if reference == inventory.manifest {
            let mut bytes = Vec::new();
            (&mut file).take(reference.bytes).read_to_end(&mut bytes)?;
            if bytes.len() as u64 != reference.bytes
                || format!("sha256:{}", hex::encode(Sha256::digest(&bytes))) != reference.digest
            {
                return Err("activation_history_manifest_mismatch".into());
            }
            let manifest: Manifest = serde_json::from_slice(&bytes)?;
            manifest.validate()?;
            let origin: maka_agent_facts::history_snapshot::Origin =
                serde_json::from_slice(&expected.cut)?;
            if manifest.origin != origin {
                return Err("activation_history_origin_mismatch".into());
            }
            return Ok(manifest.continuation.unwrap_or(Continuation::Unavailable {
                reason: ContinuationRejection::NotCertified,
            }));
        }
        file.seek(SeekFrom::Start(end))?;
    }
    Err("activation_history_manifest_missing".into())
}
