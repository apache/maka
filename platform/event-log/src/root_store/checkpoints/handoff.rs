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

//! Exact cross-Root preparation. No Session, queue admission or executable Run is created.
use super::*;
use crate::checkpoints::execution::Grant;
use cap_fs_ext::DirExt;
use maka_sandbox::workspace::DirectoryIdentity;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prepare {
    pub operation: Uuid,
    pub fingerprint: String,
    pub parent: PathBuf,
    pub parent_identity: DirectoryIdentity,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_git: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreparedHandoff {
    pub head: Head,
    pub manifest: Manifest,
    pub path: PathBuf,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    grant: Grant,
    request: Prepare,
}

struct Record {
    identity: Identity,
    prepared: PreparedHandoff,
    directory: Option<DirectoryIdentity>,
}

fn read_record(db: &rusqlite::Connection, operation: Uuid) -> Result<Option<Record>, StoreError> {
    let row: Option<(String, String, Option<String>)> = db
        .query_row(
            "SELECT request_json, prepared_json, directory_identity_json
         FROM checkpoint_handoffs WHERE operation=?",
            [operation.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    row.map(|(identity, prepared, directory)| {
        Ok(Record {
            identity: serde_json::from_str(&identity)?,
            prepared: serde_json::from_str(&prepared)?,
            directory: directory.as_deref().map(serde_json::from_str).transpose()?,
        })
    })
    .transpose()
}

fn require_empty_target(db: &rusqlite::Connection, session: &str) -> Result<(), StoreError> {
    let occupied: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_control WHERE id=?1)
         OR EXISTS(SELECT 1 FROM session_creations WHERE session_id=?1)",
        [session],
        |row| row.get(0),
    )?;
    if occupied {
        return Err(invalid("handoff target Session already exists"));
    }
    Ok(())
}

fn validate_source(grant: &Grant, manifest: &Manifest) -> Result<(), StoreError> {
    let source = grant
        .handoff
        .as_ref()
        .ok_or_else(|| invalid("handoff grant required"))?;
    if manifest.root_id != source.source.root_id
        || manifest.scope != source.source.scope
        || manifest.session_id != source.source.session
        || source.identity != grant.binding.identity
        || source.source.root_id == grant.binding.source.root_id
    {
        return Err(invalid("checkpoint differs from handoff source"));
    }
    Ok(())
}

/// Verified object material, or an existing preparation, bound to this Root and request.
pub struct HandoffStart {
    log: Arc<EventLog>,
    identity: Identity,
    head: Head,
    manifest: Manifest,
    snapshot: Option<std::fs::File>,
    prior: Option<Record>,
    workspace: crate::checkpoints::repository::VerifiedWorkspace,
}
impl HandoffStart {
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    pub fn take_snapshot(&mut self) -> Option<std::fs::File> {
        self.snapshot.take()
    }
}

/// A completed preparation read from this Root. It cannot authorize execution;
/// callers must check current execution authority before committing activation.
pub struct HandoffPreparation {
    log: Arc<EventLog>,
    identity: Identity,
    prepared: PreparedHandoff,
    directory: DirectoryIdentity,
}
impl HandoffPreparation {
    pub fn parent(&self) -> &std::path::Path {
        &self.identity.request.parent
    }
    pub fn manifest(&self) -> &Manifest {
        &self.prepared.manifest
    }
}

impl RootStore {
    async fn validate_handoff_head(&self, grant: &Grant, head: &Head) -> Result<(), StoreError> {
        let storage = self
            .log
            .checkpoint
            .as_ref()
            .and_then(|a| a.storage())
            .ok_or_else(|| invalid("shared checkpoint authority required"))?;
        let retained = storage
            .sessions
            .read_head(grant.binding.identity.clone())
            .await?
            .ok_or_else(|| invalid("checkpoint revision unavailable"))?;
        if retained.head != *head
            || Some(head.revision) != grant.start
            || Some(&retained.binding) != grant.handoff.as_ref()
        {
            return Err(invalid("checkpoint revision unavailable"));
        }
        Ok(())
    }

    pub async fn checkout_execution_start(
        &self,
        request: &Prepare,
    ) -> Result<HandoffStart, StoreError> {
        self.require_open()?;
        let storage = self
            .log
            .checkpoint
            .as_ref()
            .and_then(|a| a.storage())
            .ok_or_else(|| invalid("shared checkpoint authority required"))?;
        let execution = storage
            .execution
            .as_ref()
            .ok_or_else(|| invalid("execution grant required"))?;
        execution.check().await?;
        let grant = execution.grant();
        let revision = grant
            .start
            .ok_or_else(|| invalid("execution has no checkpoint start"))?;
        let identity = Identity {
            grant: grant.clone(),
            request: request.clone(),
        };
        let operation = request.operation;
        let session = grant.binding.source.session.clone();
        let prior = self
            .log
            .connection
            .read(move |db| {
                require_empty_target(db, &session)?;
                read_record(db, operation)
            })
            .await?;
        let (head, manifest, snapshot, workspace) = if let Some(record) = &prior {
            if record.identity != identity || record.directory.is_none() {
                return Err(invalid(
                    "handoff preparation incomplete or identity conflict",
                ));
            }
            (
                record.prepared.head.clone(),
                record.prepared.manifest.clone(),
                None,
                Default::default(),
            )
        } else {
            let (checkout, entries) = storage
                .checkout(
                    grant.binding.identity.clone(),
                    revision,
                    workspace::InventoryUse::Workspace {
                        include_git: request.include_git,
                    },
                )
                .await?;
            (
                checkout.head,
                checkout.manifest,
                Some(checkout.snapshot),
                entries,
            )
        };
        validate_source(grant, &manifest)?;
        Ok(HandoffStart {
            log: self.log.clone(),
            identity,
            head,
            manifest,
            snapshot,
            workspace,
            prior,
        })
    }

    /// Reads committed preparation data only. It never imports history or creates files.
    pub async fn checkpoint_handoff_preparation(
        &self,
        operation: Uuid,
        fingerprint: String,
    ) -> Result<HandoffPreparation, StoreError> {
        self.require_open()?;
        let grant = self
            .checkpoint_execution()
            .ok_or_else(|| invalid("execution grant required"))?
            .grant();
        let session = grant.binding.source.session.clone();
        let record = self
            .log
            .connection
            .read(move |db| {
                require_empty_target(db, &session)?;
                read_record(db, operation)?.ok_or_else(|| invalid("checkpoint preparation missing"))
            })
            .await?;
        if record.identity.grant != *grant
            || record.identity.request.operation != operation
            || record.identity.request.fingerprint != fingerprint
        {
            return Err(invalid("handoff preparation identity conflict"));
        }
        let directory = record
            .directory
            .ok_or_else(|| invalid("handoff preparation incomplete"))?;
        validate_source(grant, &record.prepared.manifest)?;
        Ok(HandoffPreparation {
            log: self.log.clone(),
            identity: record.identity,
            prepared: record.prepared,
            directory,
        })
    }

    /// Verify mutable files once at activation and retain the local fence through commit.
    /// External editors remain outside this fence; verification is not write isolation.
    pub async fn verify_checkpoint_handoff(
        &self,
        parent: &RootWorkspace,
        prepared: HandoffPreparation,
    ) -> Result<(PreparedHandoff, WorkspaceFence), StoreError> {
        parent.validate(&self.owned_root()?)?;
        if !Arc::ptr_eq(&prepared.log, &self.log) {
            return Err(invalid("handoff preparation belongs to another Root"));
        }
        let parent = parent.clone();
        let grant = prepared.identity.grant.clone();
        let gates = self.gates.clone();
        let physical = Arc::new(std::sync::OnceLock::<WorkspaceFence>::new());
        let log = self.log.scoped(physical.clone());
        let result = read_worker(log, gates.clone(), move |_, objects| async move {
            let slot = handoff_slot(&objects, &gates, &parent, &prepared.identity.request)?;
            physical
                .set(slot.fence())
                .map_err(|_| invalid("handoff fence already captured"))?;
            verify_prepared(
                &objects,
                &gates,
                &parent,
                slot,
                &prepared.identity.request,
                prepared.prepared,
                prepared.directory,
            )
        })
        .await?;
        self.validate_handoff_head(&grant, &result.0.head).await?;
        Ok(result)
    }

    /// Prepare or verify the original directory without replacing partial/foreign data.
    pub async fn prepare_checkpoint_handoff(
        &self,
        request: Prepare,
        parent: &RootWorkspace,
        start: HandoffStart,
    ) -> Result<(PreparedHandoff, WorkspaceFence), StoreError> {
        parent.validate(&self.owned_root()?)?;
        if request.operation.is_nil()
            || !crate::checkpoints::valid_digest(&request.fingerprint)
            || !request.parent.is_absolute()
        {
            return Err(invalid("invalid checkpoint handoff request"));
        }
        let execution = self
            .checkpoint_execution()
            .ok_or_else(|| invalid("execution grant required"))?
            .clone();
        if !Arc::ptr_eq(&start.log, &self.log)
            || start.identity.request != request
            || start.identity.grant != *execution.grant()
        {
            return Err(invalid("handoff checkout authority mismatch"));
        }
        let parent = parent.clone();
        let physical = Arc::new(std::sync::OnceLock::<WorkspaceFence>::new());
        let log = self.log.scoped(physical.clone());
        let gates = self.gates.clone();
        let result = worker(log, gates.clone(), move |log, objects| async move {
            let request = &start.identity.request;
            let slot = handoff_slot(&objects, &gates, &parent, request)?;
            physical
                .set(slot.fence())
                .map_err(|_| invalid("handoff fence already captured"))?;
            if let Some(prior) = start.prior {
                return verify_prepared(
                    &objects,
                    &gates,
                    &parent,
                    slot,
                    request,
                    prior.prepared,
                    prior
                        .directory
                        .ok_or_else(|| invalid("handoff preparation incomplete"))?,
                );
            }
            materialize_handoff(&log, &objects, &gates, &parent, start, slot).await
        })
        .await?;
        self.validate_handoff_head(execution.grant(), &result.0.head)
            .await?;
        execution.check().await?;
        Ok(result)
    }
}

async fn materialize_handoff(
    log: &EventLog,
    objects: &Objects,
    gates: &Arc<super::super::gates::Gates>,
    parent: &RootWorkspace,
    start: HandoffStart,
    slot: super::super::workspace_fence::ChildSlot,
) -> Result<(PreparedHandoff, WorkspaceFence), StoreError> {
    let request = &start.identity.request;
    let prepared = PreparedHandoff {
        head: start.head,
        manifest: start.manifest,
        path: request
            .parent
            .canonicalize()?
            .join(handoff_name(request.operation)),
    };
    let expected = serde_json::to_string(&start.identity)?;
    let data = serde_json::to_string(&prepared)?;
    let operation = request.operation.to_string();
    let activation = start.identity.grant.activation.to_string();
    let key = operation.clone();
    log.connection.run(move |db| {
        db.execute(
            "INSERT INTO checkpoint_handoffs(operation,activation_id,request_json,prepared_json) VALUES(?,?,?,?)",
            rusqlite::params![key, activation, expected, data],
        )?;
        Ok(())
    }).await?;
    slot.create(gates)?;
    let fence = slot.fence();
    let destination = fence.directory()?;
    let mut packs = start.workspace.packs;
    workspace::materialize_entries(start.workspace.entries, destination, |object| {
        match packs.remove(&object.digest) {
            Some(file) => Ok(file),
            None => objects.read(object),
        }
    })?;
    parent.directory().open(".")?.sync_all()?;
    let inode = serde_json::to_string(&DirectoryIdentity::capture(destination)?)?;
    log.connection.run(move |db| {
        let changed = db.execute(
            "UPDATE checkpoint_handoffs SET directory_identity_json=? WHERE operation=? AND directory_identity_json IS NULL",
            rusqlite::params![inode, operation],
        )?;
        if changed != 1 {
            return Err(invalid("handoff preparation changed"));
        }
        Ok(())
    }).await?;
    Ok((prepared, fence))
}

fn handoff_name(operation: Uuid) -> std::ffi::OsString {
    format!("maka-handoff-{operation}").into()
}
fn handoff_slot(
    objects: &Objects,
    gates: &Arc<super::super::gates::Gates>,
    parent: &RootWorkspace,
    request: &Prepare,
) -> Result<super::super::workspace_fence::ChildSlot, StoreError> {
    let directory = parent.directory();
    if !request.parent_identity.matches(directory)? {
        return Err(invalid("handoff parent directory changed"));
    }
    workspace::validate_alias(directory, &request.parent)?;
    let path = request.parent.canonicalize()?;
    workspace::validate_alias(directory, &path)?;
    if path.starts_with(objects.owner.canonical_path()) {
        return Err(invalid("handoff destination overlaps private Root"));
    }
    super::super::workspace_fence::ChildSlot::reserve(
        gates,
        &objects.owner,
        directory.try_clone()?,
        handoff_name(request.operation),
    )
}
fn verify_prepared(
    objects: &Objects,
    gates: &Arc<super::super::gates::Gates>,
    parent: &RootWorkspace,
    slot: super::super::workspace_fence::ChildSlot,
    request: &Prepare,
    prepared: PreparedHandoff,
    directory: DirectoryIdentity,
) -> Result<(PreparedHandoff, WorkspaceFence), StoreError> {
    if prepared.path
        != request
            .parent
            .canonicalize()?
            .join(handoff_name(request.operation))
    {
        return Err(invalid("handoff preparation path changed"));
    }
    slot.bind_existing(
        gates,
        parent
            .directory()
            .open_dir_nofollow(handoff_name(request.operation))?,
    )?;
    let fence = slot.fence();
    let root = fence.directory()?;
    if !directory.matches(root)? {
        return Err(invalid("handoff destination replaced"));
    }
    if let Some(snapshot) = &prepared.manifest.workspace {
        super::restore::verify_workspace(objects, snapshot, root)?;
    } else if root.entries()?.next().is_some() {
        return Err(invalid("empty handoff workspace changed"));
    }
    Ok((prepared, fence))
}

/// Composed with native Session creation and the Host receipt on the same writer.
/// This marker is also the startup gate for recovering a handed-off Session.
pub struct Activation {
    log: Arc<EventLog>,
    grant: Grant,
    preparation: Uuid,
    operation: Uuid,
}
impl RootStore {
    pub fn prepare_checkpoint_activation(
        &self,
        writer: &DataWriter,
        preparation: Uuid,
        operation: Uuid,
    ) -> Result<Activation, StoreError> {
        self.require_open()?;
        self.validate_data_writer(writer)?;
        if operation.is_nil() || preparation.is_nil() {
            return Err(invalid("invalid checkpoint activation identity"));
        }
        let grant = self
            .checkpoint_execution()
            .ok_or_else(|| invalid("execution grant required"))?
            .grant()
            .clone();
        if grant.handoff.is_none() {
            return Err(invalid("handoff grant required"));
        }
        Ok(Activation {
            log: self.log.clone(),
            grant,
            preparation,
            operation,
        })
    }
}
impl crate::writeback::Statement for Activation {
    type Value = ();
    type Output = ();
    fn retain(&self) -> Vec<Arc<dyn Send + Sync>> {
        vec![self.log.clone()]
    }
    fn execute(
        &self,
        db: &rusqlite::Connection,
    ) -> Result<crate::writeback::Prepared<()>, StoreError> {
        self.log.connection.require_same_writer(db)?;
        let row: Option<(String, Option<String>, Option<String>)> = db
            .query_row(
                "SELECT request_json,directory_identity_json,activated_operation
                 FROM checkpoint_handoffs WHERE operation=?",
                [self.preparation.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let (request, directory, activated) =
            row.ok_or_else(|| invalid("checkpoint preparation missing"))?;
        if serde_json::from_str::<Identity>(&request)?.grant != self.grant
            || directory.is_none()
            || activated
                .as_ref()
                .is_some_and(|a| a != &self.operation.to_string())
        {
            return Err(invalid("checkpoint activation identity conflict"));
        }
        let installed: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_control WHERE id=?)",
            [&self.grant.binding.source.session],
            |r| r.get(0),
        )?;
        if !installed {
            return Err(invalid("checkpoint target Session not installed"));
        }
        let changed = db.execute(
            "UPDATE checkpoint_handoffs SET activated_operation=?
             WHERE operation=? AND activated_operation IS NULL",
            rusqlite::params![self.operation.to_string(), self.preparation.to_string()],
        )?;
        Ok(crate::writeback::Prepared {
            value: (),
            changed: changed != 0,
            notification: crate::writeback::Notification::NONE,
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}
