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
//! Shared archive framing for ingestion and read-only manifest inspection.
use super::*;
use maka_agent_facts::history_snapshot::{ARCHIVE_MAGIC, ArchiveInventory};
use maka_event_log::checkpoints::{HistorySnapshot, repository::ImmutableObjectStore};
use std::{
    collections::HashSet,
    io::{self, BufReader, Read, Seek, SeekFrom},
};

pub(super) struct ArchiveReader<R> {
    input: R,
    bytes: u64,
    expected: u64,
    remaining: u64,
    frame_end: u64,
    reference_limit: u64,
    seen: HashSet<String>,
    pub inventory: ArchiveInventory,
}
impl<R: Read> Read for ArchiveReader<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let remaining = self
            .expected
            .checked_sub(self.bytes)
            .ok_or_else(|| io::Error::other("snapshot archive byte count overflow"))?;
        let size = usize::try_from(remaining.min(bytes.len() as u64)).map_err(io::Error::other)?;
        let count = self.input.read(&mut bytes[..size])?;
        self.bytes += count as u64;
        Ok(count)
    }
}
impl<R: Read> ArchiveReader<R> {
    pub fn new(expected: &HistorySnapshot, input: R) -> Result<Self, StoreError> {
        ContentRef {
            digest: format!("sha256:{}", expected.object.digest),
            bytes: expected.object.bytes,
        }
        .validate()
        .map_err(invalid)?;
        let inventory: ArchiveInventory = serde_json::from_slice(&expected.inventory)?;
        inventory.manifest.validate().map_err(invalid)?;
        if inventory.version != SNAPSHOT_VERSION || inventory.objects == 0 {
            return Err(invalid("invalid snapshot archive inventory"));
        }
        // Compact v1 ContentRef has a structural maximum, not a payload-size limit.
        let reference_limit = serde_json::to_vec(&ContentRef {
            digest: format!("sha256:{}", "f".repeat(64)),
            bytes: i64::MAX as u64,
        })?
        .len() as u64;
        let mut reader = Self {
            input,
            bytes: 0,
            expected: expected.object.bytes,
            remaining: inventory.objects,
            frame_end: 0,
            reference_limit,
            seen: HashSet::new(),
            inventory,
        };
        let mut magic = [0u8; ARCHIVE_MAGIC.len()];
        reader.read_exact(&mut magic)?;
        if magic != ARCHIVE_MAGIC {
            return Err(invalid("unsupported snapshot archive framing"));
        }
        if reader.number()? != expected.inventory.len() as u64 {
            return Err(invalid(
                "snapshot archive inventory differs from its original descriptor",
            ));
        }
        let mut buffer = [0u8; 64 * 1024];
        for expected in expected.inventory.chunks(buffer.len()) {
            reader.read_exact(&mut buffer[..expected.len()])?;
            if &buffer[..expected.len()] != expected {
                return Err(invalid("snapshot archive inventory bytes changed"));
            }
        }
        if reader
            .remaining
            .checked_mul(8)
            .is_none_or(|minimum| minimum > reader.expected - reader.bytes)
        {
            return Err(invalid(
                "snapshot object count exceeds its declared archive bytes",
            ));
        }
        reader.frame_end = reader.bytes;
        Ok(reader)
    }
    fn number(&mut self) -> Result<u64, StoreError> {
        let mut bytes = [0u8; 8];
        self.read_exact(&mut bytes)?;
        Ok(u64::from_be_bytes(bytes))
    }
    pub fn next_frame(&mut self) -> Result<Option<ContentRef>, StoreError> {
        if self.bytes != self.frame_end {
            return Err(invalid("snapshot frame was not fully consumed"));
        }
        if self.remaining == 0 {
            return Ok(None);
        }
        let length = self.number()?;
        if length > self.reference_limit || length > self.expected - self.bytes {
            return Err(invalid("invalid version 1 snapshot reference framing"));
        }
        let mut encoded = vec![
            0;
            usize::try_from(length)
                .map_err(|_| invalid("snapshot reference length overflow"))?
        ];
        self.read_exact(&mut encoded)?;
        let reference: ContentRef = serde_json::from_slice(&encoded)?;
        reference.validate().map_err(invalid)?;
        if serde_json::to_vec(&reference)? != encoded
            || reference.bytes > self.expected - self.bytes
        {
            return Err(invalid(
                "snapshot frame differs from its declared canonical reference",
            ));
        }
        if !self.seen.insert(reference.digest.clone()) {
            return Err(invalid(
                "snapshot archive repeats an immutable object frame",
            ));
        }
        self.remaining -= 1;
        self.frame_end = self.bytes + reference.bytes;
        Ok(Some(reference))
    }
    pub fn finish(mut self) -> Result<R, StoreError> {
        if self.remaining != 0
            || self.bytes != self.expected
            || self.input.read(&mut [0u8; 1])? != 0
        {
            return Err(invalid(
                "snapshot archive is truncated or has trailing bytes",
            ));
        }
        Ok(self.input)
    }
}
impl<R: Read + Seek> ArchiveReader<R> {
    fn skip_frame(&mut self) -> Result<(), StoreError> {
        self.input.seek(SeekFrom::Start(self.frame_end))?;
        self.bytes = self.frame_end;
        Ok(())
    }
}

/// Read the manifest from a digest-verified object, without staging payloads or
/// accessing a live Root. This blocking metadata read does not validate the
/// history closure or grant adoption/execution authority.
pub fn read_archive_manifest(
    expected: &HistorySnapshot,
    objects: &dyn ImmutableObjectStore,
) -> Result<Manifest, StoreError> {
    let file = objects.read(&expected.object)?;
    let mut input = ArchiveReader::new(expected, BufReader::new(file))?;
    while let Some(reference) = input.next_frame()? {
        if reference == input.inventory.manifest {
            let mut bytes = Vec::new();
            input
                .by_ref()
                .take(reference.bytes)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 != reference.bytes
                || maka_agent_facts::artifact::content_digest(&bytes) != reference.digest
            {
                return Err(invalid("snapshot archive manifest digest mismatch"));
            }
            let manifest: Manifest = serde_json::from_slice(&bytes)?;
            manifest.validate().map_err(invalid)?;
            let origin: Origin = serde_json::from_slice(&expected.cut)?;
            if manifest.origin != origin || manifest.objects != input.inventory.objects {
                return Err(invalid(
                    "snapshot manifest differs from its original inventory/cut",
                ));
            }
            return Ok(manifest);
        }
        input.skip_frame()?;
    }
    Err(invalid("snapshot archive manifest missing"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use maka_agent_facts::{
        artifact::content_digest,
        durable::RunOwner,
        history_snapshot::{Continuation, HistoryCut, SnapshotId},
    };
    use maka_event_log::checkpoints::repository::files::FileObjects;
    use uuid::Uuid;
    fn manifest() -> Manifest {
        Manifest {
            version: SNAPSHOT_VERSION,
            id: SnapshotId::new(),
            origin: Origin::Canonical {
                cut: HistoryCut {
                    owner: RunOwner {
                        deployment: Uuid::new_v4(),
                        namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
                    },
                    session: "source".into(),
                    through_sequence: 0,
                    digest: content_digest(b"prefix"),
                },
            },
            inventory: None,
            objects: 2,
            continuation: Some(Continuation::OrdinaryNativeV1),
            applied_role: None,
        }
    }
    fn reference(bytes: &[u8]) -> ContentRef {
        ContentRef {
            digest: content_digest(bytes),
            bytes: bytes.len() as u64,
        }
    }
    fn archive(
        objects: &dyn ImmutableObjectStore,
        manifest: &Manifest,
        first: &[u8],
        canonical: bool,
    ) -> HistorySnapshot {
        let header = serde_json::to_vec(manifest).unwrap();
        let inventory = serde_json::to_vec(&ArchiveInventory {
            version: SNAPSHOT_VERSION,
            manifest: reference(&header),
            objects: 2,
        })
        .unwrap();
        let mut bytes = ARCHIVE_MAGIC.to_vec();
        bytes.extend_from_slice(&(inventory.len() as u64).to_be_bytes());
        bytes.extend_from_slice(&inventory);
        for payload in [first, header.as_slice()] {
            let r = reference(payload);
            let encoded = if canonical {
                serde_json::to_vec(&r).unwrap()
            } else {
                serde_json::to_vec_pretty(&r).unwrap()
            };
            bytes.extend_from_slice(&(encoded.len() as u64).to_be_bytes());
            bytes.extend_from_slice(&encoded);
            bytes.extend_from_slice(payload);
        }
        HistorySnapshot {
            object: objects.put(&mut bytes.as_slice()).unwrap(),
            inventory,
            cut: serde_json::to_vec(&manifest.origin).unwrap(),
        }
    }
    #[test]
    fn archive_manifest_reads_verified_metadata_and_rejects_changed_cut() {
        let dir = tempfile::tempdir().unwrap();
        let objects = FileObjects::open(dir.path(), "test".into()).unwrap();
        let manifest = manifest();
        let mut expected = archive(&objects, &manifest, b"other payload", true);
        assert_eq!(
            read_archive_manifest(&expected, &objects).unwrap(),
            manifest
        );
        let mut changed = manifest.clone();
        let Origin::Canonical { cut } = &mut changed.origin else {
            unreachable!()
        };
        cut.session = "different-session".into();
        expected.cut = serde_json::to_vec(&changed.origin).unwrap();
        assert!(read_archive_manifest(&expected, &objects).is_err());
    }
    #[test]
    fn archive_manifest_rejects_noncanonical_and_truncated_frames() {
        let dir = tempfile::tempdir().unwrap();
        let objects = FileObjects::open(dir.path(), "test".into()).unwrap();
        let manifest = manifest();
        let noncanonical = archive(&objects, &manifest, b"payload", false);
        assert!(read_archive_manifest(&noncanonical, &objects).is_err());
        let mut expected = archive(&objects, &manifest, b"payload", true);
        let mut bytes = Vec::new();
        objects
            .read(&expected.object)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        bytes.pop();
        expected.object = objects.put(&mut bytes.as_slice()).unwrap();
        assert!(read_archive_manifest(&expected, &objects).is_err());
    }
}
