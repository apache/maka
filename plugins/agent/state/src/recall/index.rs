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
use super::document::{self, Rule, cell_text, field, input_message, json_text, projection};
use super::*;
use maka_agent_facts::{
    artifact::ToolReturn,
    cells::{CellEvent, CellId, CellReturnedResult, StoredCellReturn},
    executor::Output,
    input::RunInput,
    model::{ModelPart, TextKind, ToolInput},
    tool_output::{
        AcceptedToolResult, CellFinalEvidence, DurableToolProjection, OperationProjection,
        ReturnedToolResult, StoredToolResult, ToolOutput,
    },
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

fn body_digest(body: &str) -> [u8; 32] {
    Sha256::digest(body.as_bytes()).into()
}

fn with_owned_bytes<T>(
    c: &Connection,
    run: RunId,
    reference: &ContentRef,
    layout: MessageLayout,
    consume: impl FnOnce(&[u8]) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    if layout == MessageLayout::Current {
        crate::sql::with_owned_content(c, run, reference, consume)
    } else {
        crate::sql::with_owned_content_legacy(c, run, reference, consume)
    }
}

fn exact(
    c: &Connection,
    run: RunId,
    reference: &ContentRef,
    layout: MessageLayout,
) -> Result<Vec<u8>, StoreError> {
    let mut out = None;
    with_owned_bytes(c, run, reference, layout, |bytes| {
        out = Some(bytes.to_vec());
        Ok(())
    })?;
    out.ok_or_else(|| invalid("missing Recall content"))
}

fn display_projection(
    output: &ToolOutput,
    candidate: &mut DurableToolProjection,
) -> Result<(), StoreError> {
    if let ToolOutput::Operation(reply) = output
        && let DurableToolProjection::Json { value } = candidate
        && OperationProjection::is_receipt_value(reply, value)?
    {
        *candidate = OperationProjection::display_for_reply(reply);
    }
    Ok(())
}

fn resolve_operation_return(
    mut stored: maka_agent_facts::tool_output::StoredOperationReturn,
    reply: maka_plugin_core::operation::OperationReply,
    layout: MessageLayout,
) -> Result<ReturnedToolResult, StoreError> {
    if layout == MessageLayout::Current && matches!(stored.projection, OperationProjection::Receipt)
    {
        stored.projection = OperationProjection::Inline {
            projection: OperationProjection::display_for_reply(&reply),
        };
    }
    stored.resolve(reply).map_err(invalid)
}

fn tool_return(
    c: &Connection,
    run: RunId,
    reference: &ContentRef,
    layout: MessageLayout,
) -> Result<ToolReturn<ReturnedToolResult>, StoreError> {
    let returned: ToolReturn<StoredToolResult> =
        serde_json::from_slice(&exact(c, run, reference, layout)?)?;
    returned.validate().map_err(invalid)?;
    let mut body = match returned.body {
        StoredToolResult::Inline(body) => *body,
        StoredToolResult::Operation(body) => {
            let reply = crate::operation::read_reply_with_encoding(
                c,
                run,
                &body.operation,
                layout == MessageLayout::Current,
            )?;
            resolve_operation_return(*body, reply, layout)?
        }
        StoredToolResult::CellCompleted(body) => {
            let result_ref = body
                .result_ref()
                .ok_or_else(|| invalid("shared cell projection missing completed result ref"))?
                .clone();
            let obs: maka_agent_facts::cells::CellObservation =
                serde_json::from_slice(&exact(c, run, &result_ref, layout)?)?;
            body.resolve(&obs).map_err(invalid)?
        }
    };
    if layout == MessageLayout::Current {
        display_projection(&body.output, &mut body.projection)?;
    }
    Ok(ToolReturn {
        schema_version: returned.schema_version,
        artifacts: returned.artifacts,
        body,
    })
}

fn cell_final(
    c: &Connection,
    run: RunId,
    cell: CellId,
    evidence: CellFinalEvidence,
    message: &mut Message,
    omit_empty_fields: bool,
    layout: MessageLayout,
) -> Result<(), StoreError> {
    match evidence {
        CellFinalEvidence::Completed { result } => {
            let observation: maka_agent_facts::cells::CellObservation =
                serde_json::from_slice(&exact(c, run, &result, layout)?)?;
            let maka_agent_facts::cells::CellObservation::Completed {
                cell_id,
                content,
                result,
            } = observation
            else {
                return Err(invalid(
                    "Cell completed reference is not its complete result",
                ));
            };
            if cell_id != cell {
                return Err(StoreError::EventConflict);
            }
            let text = cell_text(content);
            let result_text = json_text(&result);
            if !omit_empty_fields || !text.is_empty() {
                field(message, Field::Result, &text, false);
            }
            if !omit_empty_fields || !result_text.is_empty() {
                field(message, Field::Result, &result_text, false);
            }
        }
        CellFinalEvidence::Interrupted { report } => {
            let report: maka_agent_facts::cells::CellInterruption =
                serde_json::from_slice(&exact(c, run, &report, layout)?)?;
            if report.cell != cell {
                return Err(StoreError::EventConflict);
            }
            field(message, Field::Result, &report.diagnostic, false);
            if let Some(prior) = report.prior_output {
                let prior_text = cell_text(prior.content);
                if !omit_empty_fields || !prior_text.is_empty() {
                    field(message, Field::Result, &prior_text, false);
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn compact_operation_receipt(r: &maka_plugin_core::operation::RecoveryRef) -> String {
    let mut out = r.contract.name.clone();
    let call = format!("{}.{}", r.export, r.method);
    if !r.export.is_empty() && !r.method.is_empty() && !out.contains(&call) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&call);
    }
    if out.is_empty() {
        out.push_str("child_result_recorded");
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MessageLayout {
    /// Current schema (v61+): `namespace_id` surrogate key, no `folded`.
    Current,
    /// Historical v59/v60 schema: `(owner, session)` text columns, no `folded`.
    LegacyV58OwnerSession,
    /// Historical v55 schema (v11..=v58): `(owner, session)` with `folded TEXT NOT NULL`
    /// while migration 55 runs ahead of migrations 59–61 on multi-hop upgrades.
    LegacyV55Folded,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProjectionMode {
    /// v58+ compact indexing: deduplicates tool/cell results, strips UUID/SHA JSON receipt
    /// shells, and coalesces external streaming deltas.
    CompactV58,
    /// Pre-v58 layout preserved strictly for historical facts referenced by pre-v58
    /// Memory evidence (and for historical migration 55 multi-hop runs).
    LegacyV57,
}

struct PendingContinuation {
    start_sequence: u64,
    sequence: u64,
    start_timestamp: u64,
    timestamp: u64,
    fact_id: FactId,
    run: RunId,
    turn_id: String,
    reference: ContentRef,
    is_thinking: bool,
    body: String,
}

struct OpenDeltaSegment {
    admission_sequence: u64,
    s0_sequence: u64,
    turn_id: String,
    continuation: Option<PendingContinuation>,
}

type DeltaKey = (RunId, ExternalTaskId, String, bool);
type CompletedCellKey = (RunId, CellId, String);
type LocalReturnMeta = (i64, u64, String, usize, [u8; 32]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FtsMode {
    Immediate,
    /// Defer FTS writes until after
    /// message rows settle. Inside a migration `SAVEPOINT`, interleaving FTS5 writes
    /// with `INSERT ... ON CONFLICT` / `UPDATE` / `DELETE` forces SQLite's
    /// `fts5SavepointMethod` to flush and merge the FTS5 hash table on every row.
    Deferred,
    Replay {
        preserve_dialog: bool,
    },
}

pub(crate) struct Postings {
    pub(super) id: i64,
    flags: i64,
    words: String,
    grams: Option<String>,
}

impl Postings {
    pub(super) fn new(
        id: i64,
        body: &str,
        fields: &[FieldSpan],
        conversation: bool,
    ) -> Result<Self, StoreError> {
        let projected = document::public_fields(body, fields)?;
        let body = projected.as_ref().map_or(body, |(body, _)| body);
        let folded = fold(body);
        let flags = 8 * i64::from(folded.eq_ignore_ascii_case(body));
        Ok(Self {
            id,
            flags,
            words: terms::words(body),
            grams: conversation.then(|| terms::grams(&folded)),
        })
    }

    pub(super) fn insert_meta(&self, c: &Connection) -> Result<bool, StoreError> {
        let inserted = c
            .prepare_cached(
                r#"INSERT INTO agent_recall_meta(id,ns_id,turn_seq,at,flags,block_id,block_slot)
               SELECT id,namespace_id,(SELECT sequence FROM agent_recall_messages first
                       WHERE first.namespace_id=d.namespace_id AND first.turn=d.turn
                       ORDER BY sequence,ordinal LIMIT 1),at,
                      CASE role WHEN '"tool_call"' THEN 1 WHEN '"tool_result"' THEN 2 ELSE 0 END
                      + 4*(1-transcript_visible) + ?2,block_id,block_slot
               FROM agent_recall_messages d WHERE id=?1 AND body_bytes>0 AND internal=0
                 AND body_ref_sequence IS NULL AND role<>'"compaction"'
               ON CONFLICT(id) DO NOTHING"#,
            )?
            .execute(params![self.id, self.flags])?;
        Ok(inserted != 0)
    }

    pub(super) fn insert_terms(&self, c: &Connection) -> Result<(), StoreError> {
        if !self.words.is_empty() {
            c.prepare_cached("INSERT INTO agent_recall_word_terms(rowid,words) VALUES(?,?)")?
                .execute(params![self.id, self.words])?;
        }
        if let Some(grams) = &self.grams {
            c.prepare_cached("INSERT INTO agent_recall_conv_grams(rowid,grams) VALUES(?,?)")?
                .execute(params![self.id, grams])?;
        }
        Ok(())
    }
}

pub(crate) enum PendingFtsOp {
    Delete(i64),
    Insert(Postings),
    PackRun { namespace_id: i64, run: String },
}

impl PendingFtsOp {
    fn apply(&self, c: &Connection) -> Result<(), StoreError> {
        match self {
            Self::Delete(rowid) => {
                c.prepare_cached("DELETE FROM agent_recall_meta WHERE id=?")?
                    .execute([rowid])?;
            }
            Self::Insert(postings) => {
                if postings.insert_meta(c)? {
                    postings.insert_terms(c)?;
                }
            }
            Self::PackRun { namespace_id, run } => {
                blocks::pack_terminated_run(c, *namespace_id, run)?;
            }
        }
        Ok(())
    }
}

fn flush_pending_fts(c: &Connection, ops: &mut Vec<PendingFtsOp>) -> Result<(), StoreError> {
    for op in ops.drain(..) {
        op.apply(c)?;
    }
    Ok(())
}

enum FtsSink<'a> {
    Immediate,
    Deferred,
    Replay { preserve_dialog: bool },
    Collect(&'a mut Vec<PendingFtsOp>),
}

impl FtsSink<'_> {
    fn from_mode(mode: FtsMode) -> Self {
        match mode {
            FtsMode::Immediate => Self::Immediate,
            FtsMode::Deferred => Self::Deferred,
            FtsMode::Replay { preserve_dialog } => Self::Replay { preserve_dialog },
        }
    }

    fn is_deferred(&self) -> bool {
        matches!(self, Self::Deferred | Self::Replay { .. })
    }

    fn submit(&mut self, c: &Connection, op: PendingFtsOp) -> Result<(), StoreError> {
        match self {
            Self::Immediate => op.apply(c)?,
            Self::Deferred | Self::Replay { .. } => {}
            Self::Collect(ops) => ops.push(op),
        }
        Ok(())
    }
}

const REPLAY_PACKER_MAX_OPEN_RUNS: usize = 8;

struct PendingMutableRow {
    run: String,
    dialog: bool,
    slot: blocks::BlockSlot,
}

struct LastPushedRow {
    id: i64,
    run: String,
    dialog: bool,
}

struct ReplayPacker {
    namespace: i64,
    terminal_runs: HashSet<String>,
    dialog: blocks::Pack<i64>,
    tool: BTreeMap<String, blocks::Pack<i64>>,
    pending_mutable: HashMap<i64, PendingMutableRow>,
    last_pushed: Option<LastPushedRow>,
    new_blocks: Vec<i64>,
}

impl ReplayPacker {
    fn new(namespace: i64, terminal_runs: HashSet<String>) -> Self {
        Self {
            namespace,
            terminal_runs,
            dialog: blocks::Pack::default(),
            tool: BTreeMap::new(),
            pending_mutable: HashMap::new(),
            last_pushed: None,
            new_blocks: Vec::new(),
        }
    }

    fn is_terminal(&self, run: &str) -> bool {
        self.terminal_runs.contains(run)
    }

    fn push(
        &mut self,
        c: &Connection,
        id: i64,
        run: &str,
        dialog: bool,
        slot: blocks::BlockSlot,
    ) -> Result<(), StoreError> {
        if dialog {
            if self.dialog.full(&slot)
                && let Some(block_id) = self.dialog.flush_pointers(c, self.namespace)?
            {
                self.new_blocks.push(block_id);
            }
            self.dialog.push(id, run, slot);
        } else {
            if !self.tool.contains_key(run)
                && self.tool.len() >= REPLAY_PACKER_MAX_OPEN_RUNS
                && let Some(evict_run) = self.tool.keys().next().cloned()
                && let Some(mut pack) = self.tool.remove(&evict_run)
                && let Some(block_id) = pack.flush_pointers(c, self.namespace)?
            {
                self.new_blocks.push(block_id);
            }
            let pack = self.tool.entry(run.to_owned()).or_default();
            if pack.full(&slot)
                && let Some(block_id) = pack.flush_pointers(c, self.namespace)?
            {
                self.new_blocks.push(block_id);
            }
            pack.push(id, run, slot);
        }
        self.last_pushed = Some(LastPushedRow {
            id,
            run: run.to_owned(),
            dialog,
        });
        Ok(())
    }

    fn pin_mutable(&mut self, id: i64) {
        let Some(last) = self.last_pushed.take() else {
            return;
        };
        if last.id != id {
            self.last_pushed = Some(last);
            return;
        }
        let popped = if last.dialog {
            self.dialog.pop()
        } else if let Some(pack) = self.tool.get_mut(&last.run) {
            let item = pack.pop();
            if pack.is_empty() {
                self.tool.remove(&last.run);
            }
            item
        } else {
            None
        };
        if let Some((popped_id, slot)) = popped {
            debug_assert_eq!(popped_id, id);
            self.pending_mutable.insert(
                id,
                PendingMutableRow {
                    run: last.run,
                    dialog: last.dialog,
                    slot,
                },
            );
        }
    }

    fn mutable_slot(&self, id: i64) -> Option<&blocks::BlockSlot> {
        self.pending_mutable.get(&id).map(|row| &row.slot)
    }

    fn settle_mutable(
        &mut self,
        c: &Connection,
        id: i64,
        clear_body: bool,
    ) -> Result<(), StoreError> {
        let Some(mut row) = self.pending_mutable.remove(&id) else {
            return Ok(());
        };
        if clear_body {
            row.slot.body.clear();
        }
        self.push(c, id, &row.run, row.dialog, row.slot)
    }

    fn flush_run(&mut self, c: &Connection, run: &str) -> Result<(), StoreError> {
        let mut run_mutable: Vec<i64> = self
            .pending_mutable
            .iter()
            .filter_map(|(&id, row)| (row.run == run).then_some(id))
            .collect();
        run_mutable.sort_unstable();
        for id in run_mutable {
            self.settle_mutable(c, id, false)?;
        }
        if let Some(mut pack) = self.tool.remove(run)
            && let Some(block_id) = pack.flush_pointers(c, self.namespace)?
        {
            self.new_blocks.push(block_id);
        }
        Ok(())
    }

    fn drain_pending_mutable(&mut self, c: &Connection) -> Result<(), StoreError> {
        let mut ids: Vec<i64> = self.pending_mutable.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            self.settle_mutable(c, id, false)?;
        }
        Ok(())
    }

    fn flush_all(&mut self, c: &Connection) -> Result<(), StoreError> {
        self.drain_pending_mutable(c)?;
        if let Some(block_id) = self.dialog.flush_pointers(c, self.namespace)? {
            self.new_blocks.push(block_id);
        }
        let tool_packs = std::mem::take(&mut self.tool);
        for (_, mut pack) in tool_packs {
            if let Some(block_id) = pack.flush_pointers(c, self.namespace)? {
                self.new_blocks.push(block_id);
            }
        }
        Ok(())
    }
}

pub(super) struct RebuildState {
    legacy_evidenced: HashSet<String>,
    evidenced: HashSet<String>,
    fts_mode: FtsMode,
    completed_cells: HashMap<CompletedCellKey, (i64, String, usize)>,
    local_returns: HashMap<(RunId, String), LocalReturnMeta>,
    open_deltas: HashMap<DeltaKey, OpenDeltaSegment>,
    replay_packer: Option<ReplayPacker>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "segment upsert writes all explicit columns of agent_recall_external_segments"
)]
fn upsert_external_segment(
    c: &Connection,
    owner_json: &str,
    session: &str,
    run: RunId,
    admission_sequence: u64,
    turn_id: &str,
    task: ExternalTaskId,
    message_id: &str,
    is_thinking: bool,
    s0_sequence: u64,
    cont: Option<&PendingContinuation>,
    sealed: bool,
    layout: MessageLayout,
) -> Result<(), StoreError> {
    let (tail_start_seq, tail_end_seq, tail_start_at, tail_end_at, tail_end_fact, tail_bytes) =
        match cont {
            Some(cont) => (
                Some(number(cont.start_sequence)?),
                Some(number(cont.sequence)?),
                Some(number(cont.start_timestamp)?),
                Some(number(cont.timestamp)?),
                Some(cont.fact_id.to_string()),
                i64::try_from(cont.body.len())
                    .map_err(|_| invalid("external delta tail exceeds SQLite range"))?,
            ),
            None => (None, None, None, None, None, 0i64),
        };
    match layout {
        MessageLayout::Current => {
            let ns_id = crate::namespace::ensure_id(c, owner_json, session)?;
            c.prepare_cached(
                "INSERT INTO agent_recall_external_segments(
                    namespace_id, run, admission_sequence, turn, task, message_id, is_thinking,
                    s0_sequence, tail_start_sequence, tail_end_sequence, tail_start_at, tail_end_at,
                    tail_end_fact, tail_bytes, sealed
                 )
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
                 ON CONFLICT(namespace_id, run, task, message_id, is_thinking, s0_sequence)
                 DO UPDATE SET
                    admission_sequence = excluded.admission_sequence,
                    turn = excluded.turn,
                    tail_start_sequence = excluded.tail_start_sequence,
                    tail_end_sequence = excluded.tail_end_sequence,
                    tail_start_at = excluded.tail_start_at,
                    tail_end_at = excluded.tail_end_at,
                    tail_end_fact = excluded.tail_end_fact,
                    tail_bytes = excluded.tail_bytes,
                    sealed = excluded.sealed",
            )?
            .execute(params![
                ns_id,
                run.to_string(),
                number(admission_sequence)?,
                turn_id,
                task.to_string(),
                message_id,
                i64::from(is_thinking),
                number(s0_sequence)?,
                tail_start_seq,
                tail_end_seq,
                tail_start_at,
                tail_end_at,
                tail_end_fact,
                tail_bytes,
                i64::from(sealed),
            ])?;
        }
        MessageLayout::LegacyV58OwnerSession => {
            c.prepare_cached(
                "INSERT INTO agent_recall_external_segments(
                    owner, session, run, admission_sequence, turn, task, message_id, is_thinking,
                    s0_sequence, tail_start_sequence, tail_end_sequence, tail_start_at, tail_end_at,
                    tail_end_fact, tail_bytes, sealed
                 )
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)
                 ON CONFLICT(owner, session, run, task, message_id, is_thinking, s0_sequence)
                 DO UPDATE SET
                    admission_sequence = excluded.admission_sequence,
                    turn = excluded.turn,
                    tail_start_sequence = excluded.tail_start_sequence,
                    tail_end_sequence = excluded.tail_end_sequence,
                    tail_start_at = excluded.tail_start_at,
                    tail_end_at = excluded.tail_end_at,
                    tail_end_fact = excluded.tail_end_fact,
                    tail_bytes = excluded.tail_bytes,
                    sealed = excluded.sealed",
            )?
            .execute(params![
                owner_json,
                session,
                run.to_string(),
                number(admission_sequence)?,
                turn_id,
                task.to_string(),
                message_id,
                i64::from(is_thinking),
                number(s0_sequence)?,
                tail_start_seq,
                tail_end_seq,
                tail_start_at,
                tail_end_at,
                tail_end_fact,
                tail_bytes,
                i64::from(sealed),
            ])?;
        }
        MessageLayout::LegacyV55Folded => {}
    }
    Ok(())
}

fn admission_sequence_for(
    c: &Connection,
    owner_json: &str,
    session: &str,
    sequence: u64,
    layout: MessageLayout,
) -> Result<u64, StoreError> {
    let adm: i64 = match layout {
        MessageLayout::Current => {
            let ns_id = crate::namespace::ensure_id(c, owner_json, session)?;
            c.prepare_cached(
                "SELECT admission_sequence FROM agent_session_history
                 WHERE namespace_id = ?1 AND sequence = ?2",
            )?
            .query_row(params![ns_id, number(sequence)?], |r| r.get(0))?
        }
        MessageLayout::LegacyV58OwnerSession | MessageLayout::LegacyV55Folded => c
            .prepare_cached(
                "SELECT admission_sequence FROM agent_session_history
                 WHERE owner = ?1 AND session = ?2 AND sequence = ?3",
            )?
            .query_row(params![owner_json, session, number(sequence)?], |r| {
                r.get(0)
            })?,
    };
    unsigned(adm)
}

impl RebuildState {
    pub(super) fn new_deferred_fts(
        legacy_evidenced: HashSet<String>,
        active_evidenced: HashSet<String>,
    ) -> Self {
        let mut evidenced = legacy_evidenced.clone();
        evidenced.extend(active_evidenced);
        Self {
            legacy_evidenced,
            evidenced,
            fts_mode: FtsMode::Deferred,
            completed_cells: HashMap::new(),
            local_returns: HashMap::new(),
            open_deltas: HashMap::new(),
            replay_packer: None,
        }
    }

    fn enable_replay_packer(&mut self, namespace: i64, terminal_runs: HashSet<String>) {
        self.replay_packer = Some(ReplayPacker::new(namespace, terminal_runs));
    }

    fn pin_mutable(&mut self, id: i64) {
        if let Some(packer) = self.replay_packer.as_mut() {
            packer.pin_mutable(id);
        }
    }

    fn mutable_slot(&self, id: i64) -> Option<&blocks::BlockSlot> {
        self.replay_packer.as_ref()?.mutable_slot(id)
    }

    fn settle_mutable(
        &mut self,
        c: &Connection,
        id: i64,
        clear_body: bool,
    ) -> Result<(), StoreError> {
        if let Some(packer) = self.replay_packer.as_mut() {
            packer.settle_mutable(c, id, clear_body)?;
        }
        Ok(())
    }

    fn fts_mode(&self) -> FtsMode {
        self.fts_mode
    }

    pub(super) fn reset_session(&mut self) {
        self.completed_cells.clear();
        self.local_returns.clear();
        self.open_deltas.clear();
        self.replay_packer = None;
    }

    fn emit_sealed_segment(
        &mut self,
        c: &Connection,
        owner: &RunOwner,
        session: &str,
        key: DeltaKey,
        seg: OpenDeltaSegment,
        layout: MessageLayout,
    ) -> Result<(), StoreError> {
        let Some(delta) = seg.continuation else {
            return Ok(());
        };
        let (run, task, message_id, is_thinking) = key;
        let owner_json = serde_json::to_string(owner)?;
        upsert_external_segment(
            c,
            &owner_json,
            session,
            run,
            seg.admission_sequence,
            &seg.turn_id,
            task,
            &message_id,
            is_thinking,
            seg.s0_sequence,
            Some(&delta),
            true,
            layout,
        )?;
        let end = delta.body.len();
        let message = Message {
            fact: delta.fact_id,
            message_id: delta.fact_id.to_string(),
            position: RowPosition {
                source_sequence: delta.sequence,
                item_index: 0,
            },
            run: delta.run,
            turn_id: delta.turn_id,
            timestamp: delta.timestamp,
            role: Role::Assistant,
            body: delta.body,
            attachments: vec![],
            references: vec![delta.reference],
            fields: vec![FieldSpan {
                field: if delta.is_thinking {
                    Field::Thinking
                } else {
                    Field::Body
                },
                start: 0,
                end,
                internal: delta.is_thinking,
            }],
            origin: None,
        };
        insert_raw(
            c,
            (owner, session),
            message,
            true,
            layout,
            false,
            &mut FtsSink::from_mode(self.fts_mode),
            self.replay_packer.as_mut(),
        )?;
        Ok(())
    }

    /// Record a delta under 2-tier immutable sealing:
    /// - First delta `S0` of an open segment is NOT buffered here; returns `false` so caller
    ///   inserts immutable `S0` immediately while marking the segment open.
    /// - Subsequent deltas `S1..S_last` append to `continuation` and return `true`, to be
    ///   flushed once as an immutable row at `S_last` when the segment seals.
    #[expect(
        clippy::too_many_arguments,
        reason = "delta coalescing tracks segment key and latest continuation coordinates"
    )]
    fn push_continuation_if_open(
        &mut self,
        c: &Connection,
        spec: &RunSpec,
        fact: &RecordedFact,
        sequence: u64,
        reference: ContentRef,
        task: ExternalTaskId,
        message_id: String,
        is_thinking: bool,
        text: &str,
        layout: MessageLayout,
    ) -> Result<bool, StoreError> {
        let key = (fact.run, task, message_id, is_thinking);
        if let Some(seg) = self.open_deltas.get_mut(&key) {
            let timestamp = unsigned(fact.at.0)?;
            if let Some(cont) = seg.continuation.as_mut() {
                cont.body.push_str(text);
                cont.sequence = sequence;
                cont.fact_id = fact.id;
                cont.timestamp = timestamp;
                cont.reference = reference;
            } else {
                seg.continuation = Some(PendingContinuation {
                    start_sequence: sequence,
                    sequence,
                    start_timestamp: timestamp,
                    timestamp,
                    fact_id: fact.id,
                    run: fact.run,
                    turn_id: spec.turn_id.clone(),
                    reference,
                    is_thinking,
                    body: text.to_owned(),
                });
            }
            Ok(true)
        } else {
            let owner_json = serde_json::to_string(&spec.owner)?;
            let admission_sequence =
                admission_sequence_for(c, &owner_json, &spec.session_id, sequence, layout)?;
            self.open_deltas.insert(
                key,
                OpenDeltaSegment {
                    admission_sequence,
                    s0_sequence: sequence,
                    turn_id: spec.turn_id.clone(),
                    continuation: None,
                },
            );
            Ok(false)
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "seals both output and thinking continuations for one (run, task, message_id)"
    )]
    fn seal_message(
        &mut self,
        c: &Connection,
        owner: &RunOwner,
        session: &str,
        run: RunId,
        task: ExternalTaskId,
        message_id: &str,
        layout: MessageLayout,
    ) -> Result<(), StoreError> {
        let mut to_emit = Vec::new();
        for is_thinking in [false, true] {
            let key = (run, task, message_id.to_owned(), is_thinking);
            if let Some(seg) = self.open_deltas.remove(&key)
                && seg.continuation.is_some()
            {
                to_emit.push((key, seg));
            }
        }
        to_emit.sort_by_key(|(_, seg)| seg.continuation.as_ref().map_or(0, |d| d.sequence));
        for (key, seg) in to_emit {
            self.emit_sealed_segment(c, owner, session, key, seg, layout)?;
        }
        Ok(())
    }

    fn seal_key(
        &mut self,
        c: &Connection,
        owner: &RunOwner,
        session: &str,
        key: &DeltaKey,
        layout: MessageLayout,
    ) -> Result<(), StoreError> {
        if let Some((key, seg)) = self.open_deltas.remove_entry(key)
            && seg.continuation.is_some()
        {
            self.emit_sealed_segment(c, owner, session, key, seg, layout)?;
        }
        Ok(())
    }

    fn seal_task(
        &mut self,
        c: &Connection,
        owner: &RunOwner,
        session: &str,
        run: RunId,
        task: ExternalTaskId,
        layout: MessageLayout,
    ) -> Result<(), StoreError> {
        let keys: Vec<DeltaKey> = self
            .open_deltas
            .keys()
            .filter(|(r, t, _, _)| *r == run && *t == task)
            .cloned()
            .collect();
        let mut to_emit = Vec::new();
        for key in keys {
            if let Some((k, seg)) = self.open_deltas.remove_entry(&key)
                && seg.continuation.is_some()
            {
                to_emit.push((k, seg));
            }
        }
        to_emit.sort_by_key(|(_, seg)| seg.continuation.as_ref().map_or(0, |d| d.sequence));
        for (key, seg) in to_emit {
            self.emit_sealed_segment(c, owner, session, key, seg, layout)?;
        }
        Ok(())
    }

    fn seal_run(
        &mut self,
        c: &Connection,
        owner: &RunOwner,
        session: &str,
        run: RunId,
        layout: MessageLayout,
    ) -> Result<(), StoreError> {
        let keys: Vec<DeltaKey> = self
            .open_deltas
            .keys()
            .filter(|(r, _, _, _)| *r == run)
            .cloned()
            .collect();
        let mut to_emit = Vec::new();
        for key in keys {
            if let Some((k, seg)) = self.open_deltas.remove_entry(&key)
                && seg.continuation.is_some()
            {
                to_emit.push((k, seg));
            }
        }
        to_emit.sort_by_key(|(_, seg)| seg.continuation.as_ref().map_or(0, |d| d.sequence));
        for (key, seg) in to_emit {
            self.emit_sealed_segment(c, owner, session, key, seg, layout)?;
        }
        self.flush_replay_run(c, &run.to_string())
    }

    fn flush_replay_run(&mut self, c: &Connection, run: &str) -> Result<(), StoreError> {
        if let Ok(run_id) = serde_json::from_value::<RunId>(Value::String(run.to_owned())) {
            self.completed_cells.retain(|(r, _, _), _| *r != run_id);
            self.local_returns.retain(|(r, _), _| *r != run_id);
        }
        if let Some(packer) = self.replay_packer.as_mut() {
            packer.flush_run(c, run)?;
        }
        Ok(())
    }

    /// Persist any still-open streaming segments as `sealed = 0` in
    /// `agent_recall_external_segments` so rebuilt state matches live ingestion identically.
    pub(super) fn flush_open_deltas(
        &mut self,
        c: &Connection,
        owner: &RunOwner,
        session: &str,
        layout: MessageLayout,
    ) -> Result<(), StoreError> {
        if layout == MessageLayout::LegacyV55Folded {
            self.open_deltas.clear();
            return Ok(());
        }
        let owner_json = serde_json::to_string(owner)?;
        let remaining = std::mem::take(&mut self.open_deltas);
        for ((run, task, message_id, is_thinking), seg) in remaining {
            upsert_external_segment(
                c,
                &owner_json,
                session,
                run,
                seg.admission_sequence,
                &seg.turn_id,
                task,
                &message_id,
                is_thinking,
                seg.s0_sequence,
                seg.continuation.as_ref(),
                false,
                layout,
            )?;
        }
        Ok(())
    }
}

pub(super) fn load_legacy_evidenced(c: &Connection) -> Result<HashSet<String>, StoreError> {
    let exists: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='agent_recall_legacy_evidenced')",
        [],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(HashSet::new());
    }
    let mut stmt = c.prepare_cached("SELECT fact_id FROM agent_recall_legacy_evidenced")?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<HashSet<_>, _>>()?;
    Ok(rows)
}

pub(super) fn load_active_evidenced(c: &Connection) -> Result<HashSet<String>, StoreError> {
    let exists: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='agent_memory_evidence')",
        [],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(HashSet::new());
    }
    let mut stmt = c.prepare_cached(
        "SELECT DISTINCT CAST(json_extract(source, '$.reference.factId') AS TEXT)
         FROM agent_memory_evidence
         WHERE json_extract(source, '$.kind') = 'conversation'
           AND json_extract(source, '$.reference.factId') IS NOT NULL",
    )?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<HashSet<_>, _>>()?;
    Ok(rows)
}

fn is_protected_from_pruning(
    c: &Connection,
    owner_json: &str,
    row_id: i64,
    fact_id: &str,
    state: Option<&RebuildState>,
) -> Result<bool, StoreError> {
    if let Some(state) = state {
        if state.evidenced.contains(fact_id) {
            return Ok(true);
        }
    } else {
        let legacy: bool = c
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM agent_recall_legacy_evidenced WHERE fact_id = ?1)",
            )?
            .query_row([fact_id], |r| r.get(0))?;
        if legacy {
            return Ok(true);
        }
        let evidenced: bool = c
            .prepare_cached(
                "SELECT EXISTS(
                   SELECT 1 FROM agent_memory_evidence
                   WHERE namespace = ?1
                     AND json_extract(source, '$.kind') = 'conversation'
                     AND CAST(json_extract(source, '$.reference.factId') AS TEXT) = ?2
                 )",
            )?
            .query_row(params![owner_json, fact_id], |r| r.get(0))?;
        if evidenced {
            return Ok(true);
        }
    }
    let _ = row_id;
    Ok(false)
}

/// Supersede an earlier same-run internal `CellEvent::Completed` Recall row when the outer
/// transcript return (`LocalToolReturned`, `ToolResultAccepted`, or `ExternalEffect::Returned`)
/// is non-failure and provably covers every searchable byte of the completed cell's body.
///
/// The `Completed` row is NEVER physically deleted: its duplicate body and FTS5 postings are
/// cleared and replaced with explicit single-hop `body_ref_sequence` / `body_ref_start` /
/// `body_ref_end` metadata pointing to `outer_sequence`, so fixed historical cuts prior to
/// `outer_sequence` remain searchable and accurately billed against `FindWork`.
#[expect(
    clippy::too_many_arguments,
    reason = "superseding resolves owner/session/run/cell/digest and verifies verbatim coverage"
)]
fn supersede_completed_cell(
    c: &Connection,
    spec: &RunSpec,
    run: RunId,
    cell: CellId,
    result_digest: &str,
    outer_sequence: u64,
    outer_body: &str,
    outer_is_failure: bool,
    state: Option<&mut RebuildState>,
    layout: MessageLayout,
    fts: &mut FtsSink<'_>,
) -> Result<(), StoreError> {
    if outer_is_failure || outer_body.is_empty() {
        return Ok(());
    }
    let owner_json = serde_json::to_string(&spec.owner)?;
    let coverage_span = |completed_body: &str,
                         fields_json: &str|
     -> Result<Option<(Option<usize>, usize)>, StoreError> {
        if completed_body.is_empty() || completed_body.len() > outer_body.len() {
            return Ok(None);
        }
        if let Some(start) = outer_body.find(completed_body) {
            return Ok(Some((Some(start), start + completed_body.len())));
        }
        let span_covered = |slice: &str| -> bool {
            if outer_body.contains(slice) {
                return true;
            }
            let mut had_line = false;
            for line in slice.lines() {
                if line.is_empty() {
                    continue;
                }
                had_line = true;
                if !outer_body.contains(line) {
                    return false;
                }
            }
            had_line
        };
        let fields: Vec<FieldSpan> = serde_json::from_str(fields_json)?;
        if fields.is_empty() {
            return Ok(span_covered(completed_body).then_some((None, completed_body.len())));
        }
        let mut checked_any = false;
        for span in fields {
            if span.start >= span.end {
                continue;
            }
            let Some(slice) = completed_body.get(span.start..span.end) else {
                return Ok(None);
            };
            if !span_covered(slice) {
                return Ok(None);
            }
            checked_any = true;
        }
        Ok(checked_any.then_some((None, completed_body.len())))
    };

    let apply_supersede = |row_id: i64,
                           ref_start: Option<usize>,
                           ref_end: usize,
                           fts: &mut FtsSink<'_>|
     -> Result<(), StoreError> {
        fts.submit(c, PendingFtsOp::Delete(row_id))?;
        let start_i64 = ref_start
            .map(|s| i64::try_from(s).map_err(|_| invalid("body_ref_start overflow")))
            .transpose()?;
        let end_i64 = i64::try_from(ref_end).map_err(|_| invalid("body_ref_end overflow"))?;
        if layout == MessageLayout::Current {
            c.prepare_cached(
                "UPDATE agent_recall_messages
                 SET body = X'', body_encoding = 0, body_bytes = 0,
                     body_ref_sequence = ?2, body_ref_start = ?3, body_ref_end = ?4
                 WHERE id = ?1",
            )?
            .execute(params![row_id, number(outer_sequence)?, start_i64, end_i64])?;
            c.prepare_cached(
                "INSERT INTO agent_recall_tool_stages(id,namespace_id,sequence,superseded_from_sequence)
                 SELECT id,namespace_id,sequence,?2 FROM agent_recall_messages WHERE id=?1
                 ON CONFLICT(id) DO UPDATE SET superseded_from_sequence=
                   COALESCE(superseded_from_sequence,excluded.superseded_from_sequence)",
            )?
            .execute(params![row_id, number(outer_sequence)?])?;
        } else {
            c.prepare_cached(
                "UPDATE agent_recall_messages
                 SET body = '', body_ref_sequence = ?2, body_ref_start = ?3, body_ref_end = ?4
                 WHERE id = ?1",
            )?
            .execute(params![row_id, number(outer_sequence)?, start_i64, end_i64])?;
        }
        Ok(())
    };

    if let Some(state) = state {
        let Some((row_id, fact_id, completed_len)) =
            state
                .completed_cells
                .remove(&(run, cell, result_digest.to_owned()))
        else {
            return Ok(());
        };
        if completed_len == 0 || completed_len > outer_body.len() {
            state.settle_mutable(c, row_id, false)?;
            return Ok(());
        }
        let completed: Option<(String, String)> = if let Some(slot) = state.mutable_slot(row_id) {
            Some((slot.body.clone(), slot.fields_json.clone()))
        } else if layout == MessageLayout::Current {
            c.prepare_cached(
                "SELECT maka_content_text(body, body_encoding), maka_content_text(fields_json, fields_encoding)
                 FROM agent_recall_messages WHERE id = ?1",
            )?
            .query_row([row_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
        } else {
            c.prepare_cached("SELECT body, fields_json FROM agent_recall_messages WHERE id = ?1")?
                .query_row([row_id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?
        };
        let superseded = if let Some((completed_body, fields_json)) = completed
            && let Some((ref_start, ref_end)) = coverage_span(&completed_body, &fields_json)?
            && !is_protected_from_pruning(c, &owner_json, row_id, &fact_id, Some(state))?
        {
            apply_supersede(row_id, ref_start, ref_end, fts)?;
            true
        } else {
            false
        };
        state.settle_mutable(c, row_id, superseded)?;
        return Ok(());
    }
    let rows: Vec<(i64, String, String, String)> = match layout {
        MessageLayout::Current => {
            let Some(ns_id) = crate::namespace::find_id(c, &owner_json, &spec.session_id)? else {
                return Ok(());
            };
            c.prepare_cached(
                "SELECT d.id, h.fact_id,
                        maka_content_text(d.body, d.body_encoding),
                        maka_content_text(d.fields_json, d.fields_encoding)
                 FROM agent_recall_messages d
                 JOIN agent_session_history h
                   ON h.namespace_id = d.namespace_id AND h.sequence = d.sequence
                 WHERE d.namespace_id = ?1 AND d.run = ?2
                   AND h.kind = 'cell' AND h.tool_use_id IS NULL
                   AND d.sequence < ?3 AND d.ordinal = 0
                   AND d.body_ref_sequence IS NULL
                   AND maka_content_text(d.references_json, d.references_encoding)->>'$[1].digest' = ?4",
            )?
            .query_map(
                params![
                    ns_id,
                    run.to_string(),
                    number(outer_sequence)?,
                    result_digest
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?
            .collect::<Result<_, _>>()?
        }
        MessageLayout::LegacyV58OwnerSession | MessageLayout::LegacyV55Folded => c
            .prepare_cached(
                "SELECT d.id, h.fact_id, d.body, d.fields_json
                 FROM agent_recall_messages d
                 JOIN agent_session_history h
                   ON h.owner = d.owner AND h.session = d.session AND h.sequence = d.sequence
                 WHERE d.owner = ?1 AND d.session = ?2 AND d.run = ?3
                   AND h.kind = 'cell' AND h.tool_use_id IS NULL
                   AND d.sequence < ?4 AND d.ordinal = 0
                   AND d.body_ref_sequence IS NULL
                   AND d.references_json->>'$[1].digest' = ?5",
            )?
            .query_map(
                params![
                    owner_json,
                    spec.session_id,
                    run.to_string(),
                    number(outer_sequence)?,
                    result_digest
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?
            .collect::<Result<_, _>>()?,
    };
    for (row_id, fact_id, completed_body, fields_json) in rows {
        if let Some((ref_start, ref_end)) = coverage_span(&completed_body, &fields_json)?
            && !is_protected_from_pruning(c, &owner_json, row_id, &fact_id, None)?
        {
            apply_supersede(row_id, ref_start, ref_end, fts)?;
        }
    }
    Ok(())
}

/// Clear duplicate body and FTS5 postings on an earlier `LocalToolReturned` row once
/// `ToolResultAccepted::Local` indexes the exact same body for the same tool call, and
/// transitively repoint any `CellEvent::Completed` rows that referenced `LocalToolReturned`
/// so every `body_ref_sequence` remains strictly single-hop.
#[expect(
    clippy::too_many_arguments,
    reason = "clearing resolves owner/session/run/tool/body across both live and rebuild paths"
)]
fn clear_superseded_local_return(
    c: &Connection,
    spec: &RunSpec,
    run: RunId,
    tool: &ToolKey,
    acc_sequence: u64,
    body: &str,
    state: Option<&mut RebuildState>,
    layout: MessageLayout,
    fts: &mut FtsSink<'_>,
) -> Result<(), StoreError> {
    if body.is_empty() {
        return Ok(());
    }
    let owner_json = serde_json::to_string(&spec.owner)?;
    let tool_id = maka_agent_facts::tool_call::tool_use_id(run, &crate::fold::tool_key(tool));
    let acc_seq_i64 = number(acc_sequence)?;
    let body_len_i64 = i64::try_from(body.len()).map_err(|_| invalid("body_ref_end overflow"))?;

    let clear_and_repoint = |row_id: i64,
                             loc_seq: u64,
                             fts: &mut FtsSink<'_>|
     -> Result<(), StoreError> {
        fts.submit(c, PendingFtsOp::Delete(row_id))?;
        match layout {
            MessageLayout::Current => {
                c.prepare_cached(
                    "UPDATE agent_recall_messages
                         SET body = X'', body_encoding = 0, body_bytes = 0,
                             body_ref_sequence = ?2, body_ref_start = 0, body_ref_end = ?3
                         WHERE id = ?1",
                )?
                .execute(params![row_id, acc_seq_i64, body_len_i64])?;
            }
            MessageLayout::LegacyV58OwnerSession | MessageLayout::LegacyV55Folded => {
                c.prepare_cached(
                    "UPDATE agent_recall_messages
                         SET body = '', body_ref_sequence = ?2, body_ref_start = 0, body_ref_end = ?3
                         WHERE id = ?1",
                )?
                .execute(params![row_id, acc_seq_i64, body_len_i64])?;
            }
        }
        match layout {
            MessageLayout::Current => {
                if let Some(ns_id) = crate::namespace::find_id(c, &owner_json, &spec.session_id)? {
                    c.prepare_cached(
                        "UPDATE agent_recall_messages
                             SET body_ref_sequence = ?1
                             WHERE namespace_id = ?2 AND body_ref_sequence = ?3",
                    )?
                    .execute(params![acc_seq_i64, ns_id, number(loc_seq)?])?;
                }
            }
            MessageLayout::LegacyV58OwnerSession | MessageLayout::LegacyV55Folded => {
                c.prepare_cached(
                    "UPDATE agent_recall_messages
                         SET body_ref_sequence = ?1
                         WHERE owner = ?2 AND session = ?3 AND body_ref_sequence = ?4",
                )?
                .execute(params![
                    acc_seq_i64,
                    owner_json,
                    spec.session_id,
                    number(loc_seq)?
                ])?;
            }
        }
        Ok(())
    };

    if let Some(state) = state {
        let Some((row_id, loc_seq, fact_id, prior_len, prior_hash)) =
            state.local_returns.remove(&(run, tool_id))
        else {
            return Ok(());
        };
        let cleared = if prior_len == body.len()
            && prior_hash == body_digest(body)
            && !is_protected_from_pruning(c, &owner_json, row_id, &fact_id, Some(state))?
        {
            clear_and_repoint(row_id, loc_seq, fts)?;
            true
        } else {
            false
        };
        state.settle_mutable(c, row_id, cleared)?;
        return Ok(());
    }
    let rows: Vec<(i64, i64, String)> = match layout {
        MessageLayout::Current => {
            let Some(ns_id) = crate::namespace::find_id(c, &owner_json, &spec.session_id)? else {
                return Ok(());
            };
            c.prepare_cached(
                "SELECT d.id, d.sequence, h.fact_id
                 FROM agent_session_history h
                 JOIN agent_recall_messages d
                   ON d.namespace_id = h.namespace_id AND d.sequence = h.sequence AND d.ordinal = 0
                 WHERE h.namespace_id = ?1 AND h.tool_use_id = ?2
                   AND h.run = ?3 AND h.kind = 'local_tool_returned' AND h.sequence < ?4
                   AND d.body_ref_sequence IS NULL AND d.block_id IS NULL
                   AND maka_content_text(d.body, d.body_encoding) = ?5",
            )?
            .query_map(
                params![ns_id, tool_id, run.to_string(), acc_seq_i64, body],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?
            .collect::<Result<_, _>>()?
        }
        MessageLayout::LegacyV58OwnerSession | MessageLayout::LegacyV55Folded => c
            .prepare_cached(
                "SELECT d.id, d.sequence, h.fact_id
                 FROM agent_session_history h
                 JOIN agent_recall_messages d
                   ON d.owner = h.owner AND d.session = h.session AND d.sequence = h.sequence AND d.ordinal = 0
                 WHERE h.owner = ?1 AND h.session = ?2 AND h.tool_use_id = ?3
                   AND h.run = ?4 AND h.kind = 'local_tool_returned' AND h.sequence < ?5
                   AND d.body_ref_sequence IS NULL AND d.body = ?6",
            )?
            .query_map(
                params![
                    owner_json,
                    spec.session_id,
                    tool_id,
                    run.to_string(),
                    acc_seq_i64,
                    body
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?
            .collect::<Result<_, _>>()?,
    };
    for (row_id, loc_seq_i64, fact_id) in rows {
        if !is_protected_from_pruning(c, &owner_json, row_id, &fact_id, None)? {
            clear_and_repoint(row_id, unsigned(loc_seq_i64)?, fts)?;
        }
    }
    Ok(())
}

/// O(1) update of `agent_recall_external_segments` for a live incoming external delta.
#[expect(
    clippy::too_many_arguments,
    reason = "live delta tracking updates explicit segment metadata without payload scans"
)]
fn record_live_external_delta(
    c: &Connection,
    spec: &RunSpec,
    fact: &RecordedFact,
    sequence: u64,
    task: ExternalTaskId,
    message_id: &str,
    is_thinking: bool,
    text: &str,
    layout: MessageLayout,
) -> Result<bool, StoreError> {
    let owner_json = serde_json::to_string(&spec.owner)?;
    let run_str = fact.run.to_string();
    let task_str = task.to_string();
    let seq_i64 = number(sequence)?;
    let ts_i64 = fact.at.0;
    let bytes_i64 = i64::try_from(text.len())
        .map_err(|_| invalid("external delta chunk exceeds SQLite range"))?;

    match layout {
        MessageLayout::Current => {
            let ns_id = crate::namespace::ensure_id(c, &owner_json, &spec.session_id)?;
            let open_s0: Option<i64> = c
                .prepare_cached(
                    "SELECT s0_sequence
                     FROM agent_recall_external_segments
                     WHERE namespace_id = ?1 AND run = ?2
                       AND task = ?3 AND message_id = ?4 AND is_thinking = ?5
                       AND sealed = 0",
                )?
                .query_row(
                    params![ns_id, run_str, task_str, message_id, i64::from(is_thinking)],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(s0_seq) = open_s0 {
                c.prepare_cached(
                    "UPDATE agent_recall_external_segments
                     SET tail_start_sequence = COALESCE(tail_start_sequence, ?6),
                         tail_end_sequence = ?6,
                         tail_start_at = COALESCE(tail_start_at, ?7),
                         tail_end_at = ?7,
                         tail_end_fact = ?8,
                         tail_bytes = tail_bytes + ?9
                     WHERE namespace_id = ?1 AND run = ?2
                       AND task = ?3 AND message_id = ?4 AND is_thinking = ?5
                       AND s0_sequence = ?10",
                )?
                .execute(params![
                    ns_id,
                    run_str,
                    task_str,
                    message_id,
                    i64::from(is_thinking),
                    seq_i64,
                    ts_i64,
                    fact.id.to_string(),
                    bytes_i64,
                    s0_seq
                ])?;
                return Ok(true);
            }
        }
        MessageLayout::LegacyV58OwnerSession => {
            let open_s0: Option<i64> = c
                .prepare_cached(
                    "SELECT s0_sequence
                     FROM agent_recall_external_segments
                     WHERE owner = ?1 AND session = ?2 AND run = ?3
                       AND task = ?4 AND message_id = ?5 AND is_thinking = ?6
                       AND sealed = 0",
                )?
                .query_row(
                    params![
                        owner_json,
                        spec.session_id,
                        run_str,
                        task_str,
                        message_id,
                        i64::from(is_thinking)
                    ],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(s0_seq) = open_s0 {
                c.prepare_cached(
                    "UPDATE agent_recall_external_segments
                     SET tail_start_sequence = COALESCE(tail_start_sequence, ?7),
                         tail_end_sequence = ?7,
                         tail_start_at = COALESCE(tail_start_at, ?8),
                         tail_end_at = ?8,
                         tail_end_fact = ?9,
                         tail_bytes = tail_bytes + ?10
                     WHERE owner = ?1 AND session = ?2 AND run = ?3
                       AND task = ?4 AND message_id = ?5 AND is_thinking = ?6
                       AND s0_sequence = ?11",
                )?
                .execute(params![
                    owner_json,
                    spec.session_id,
                    run_str,
                    task_str,
                    message_id,
                    i64::from(is_thinking),
                    seq_i64,
                    ts_i64,
                    fact.id.to_string(),
                    bytes_i64,
                    s0_seq
                ])?;
                return Ok(true);
            }
        }
        MessageLayout::LegacyV55Folded => return Ok(false),
    }
    let admission_sequence =
        admission_sequence_for(c, &owner_json, &spec.session_id, sequence, layout)?;
    upsert_external_segment(
        c,
        &owner_json,
        &spec.session_id,
        fact.run,
        admission_sequence,
        &spec.turn_id,
        task,
        message_id,
        is_thinking,
        sequence,
        None,
        false,
        layout,
    )?;
    Ok(false)
}

/// Seal open live external delta segments matching `(run, filter_task, filter_message_id)`.
fn seal_live_external_segments(
    c: &Connection,
    spec: &RunSpec,
    run: RunId,
    filter_task: Option<ExternalTaskId>,
    filter_message_id: Option<&str>,
    layout: MessageLayout,
    fts: &mut FtsSink<'_>,
) -> Result<(), StoreError> {
    let owner_json = serde_json::to_string(&spec.owner)?;
    let run_str = run.to_string();
    let task_filter = filter_task.map(|t| t.to_string());
    let current_ns = match layout {
        MessageLayout::Current => {
            match crate::namespace::find_id(c, &owner_json, &spec.session_id)? {
                Some(id) => Some(id),
                None => return Ok(()),
            }
        }
        MessageLayout::LegacyV58OwnerSession => None,
        MessageLayout::LegacyV55Folded => return Ok(()),
    };
    type OpenRow = (
        String,
        String,
        bool,
        i64,
        Option<i64>,
        Option<i64>,
        i64,
        String,
    );
    let open_rows: Vec<OpenRow> = match current_ns {
        Some(ns_id) => c
            .prepare_cached(
                "SELECT task, message_id, is_thinking, s0_sequence,
                        tail_start_sequence, tail_end_sequence, tail_bytes, turn
                 FROM agent_recall_external_segments
                 WHERE namespace_id = ?1 AND run = ?2 AND sealed = 0
                   AND (?3 IS NULL OR task = ?3)
                   AND (?4 IS NULL OR message_id = ?4)
                 ORDER BY COALESCE(tail_end_sequence, s0_sequence)",
            )?
            .query_map(
                params![ns_id, run_str, task_filter, filter_message_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                },
            )?
            .collect::<Result<_, _>>()?,
        None => c
            .prepare_cached(
                "SELECT task, message_id, is_thinking, s0_sequence,
                        tail_start_sequence, tail_end_sequence, tail_bytes, turn
                 FROM agent_recall_external_segments
                 WHERE owner = ?1 AND session = ?2 AND run = ?3 AND sealed = 0
                   AND (?4 IS NULL OR task = ?4)
                   AND (?5 IS NULL OR message_id = ?5)
                 ORDER BY COALESCE(tail_end_sequence, s0_sequence)",
            )?
            .query_map(
                params![
                    owner_json,
                    spec.session_id,
                    run_str,
                    task_filter,
                    filter_message_id
                ],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                },
            )?
            .collect::<Result<_, _>>()?,
    };
    if open_rows.is_empty() {
        return Ok(());
    }

    for (task_str, mid, is_thinking, s0_seq, tail_start, tail_end, tail_bytes, turn_id) in open_rows
    {
        let (Some(start_seq), Some(end_seq)) = (tail_start, tail_end) else {
            match current_ns {
                Some(ns_id) => {
                    c.prepare_cached(
                        "DELETE FROM agent_recall_external_segments
                         WHERE namespace_id = ?1 AND run = ?2
                           AND task = ?3 AND message_id = ?4 AND is_thinking = ?5
                           AND s0_sequence = ?6",
                    )?
                    .execute(params![
                        ns_id,
                        run_str,
                        task_str,
                        mid,
                        i64::from(is_thinking),
                        s0_seq
                    ])?;
                }
                None => {
                    c.prepare_cached(
                        "DELETE FROM agent_recall_external_segments
                         WHERE owner = ?1 AND session = ?2 AND run = ?3
                           AND task = ?4 AND message_id = ?5 AND is_thinking = ?6
                           AND s0_sequence = ?7",
                    )?
                    .execute(params![
                        owner_json,
                        spec.session_id,
                        run_str,
                        task_str,
                        mid,
                        i64::from(is_thinking),
                        s0_seq
                    ])?;
                }
            }
            continue;
        };
        let target_task: ExternalTaskId = crate::sql::identity(task_str.clone())?;
        let mut body = String::with_capacity(usize::try_from(tail_bytes.max(0)).unwrap_or(0));
        let mut last_meta: Option<(u64, FactId, u64, ContentRef)> = None;
        let deltas: Vec<(i64, String, Vec<u8>)> = match current_ns {
            Some(ns_id) => c
                .prepare_cached(
                    "SELECT h.sequence, b.content_sha256, maka_content_bytes(b.payload, b.encoding)
                     FROM agent_session_history h
                     JOIN agent_facts f ON f.sequence = h.sequence
                     JOIN contents b ON b.id = f.body_content_id
                     WHERE h.namespace_id = ?1 AND h.run = ?2
                       AND h.kind = 'external_task_observed'
                       AND h.sequence BETWEEN ?3 AND ?4
                     ORDER BY h.sequence ASC",
                )?
                .query_map(params![ns_id, run_str, start_seq, end_seq], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .collect::<Result<_, _>>()?,
            None => c
                .prepare_cached(
                    "SELECT h.sequence, b.content_sha256, b.payload
                     FROM agent_session_history h
                     JOIN agent_facts f ON f.sequence = h.sequence
                     JOIN contents b ON b.id = f.body_content_id
                     WHERE h.owner = ?1 AND h.session = ?2 AND h.run = ?3
                       AND h.kind = 'external_task_observed'
                       AND h.sequence BETWEEN ?4 AND ?5
                     ORDER BY h.sequence ASC",
                )?
                .query_map(
                    params![owner_json, spec.session_id, run_str, start_seq, end_seq],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?
                .collect::<Result<_, _>>()?,
        };
        for (seq_i64, digest, bytes) in deltas {
            let seq = unsigned(seq_i64)?;
            let byte_len = u64::try_from(bytes.len())
                .map_err(|_| invalid("Recall fact payload exceeds u64"))?;
            let recorded: RecordedFact = serde_json::from_slice(&bytes)?;
            if let Fact::ExternalTaskObserved { task, output, .. } = recorded.fact
                && task == target_task
            {
                let matched = match output {
                    Output::OutputDelta { message_id, text }
                        if !is_thinking && message_id == mid =>
                    {
                        Some(text)
                    }
                    Output::ThinkingDelta { message_id, text }
                        if is_thinking && message_id == mid =>
                    {
                        Some(text)
                    }
                    _ => None,
                };
                if let Some(text) = matched {
                    body.push_str(&text);
                    last_meta = Some((
                        seq,
                        recorded.id,
                        unsigned(recorded.at.0)?,
                        ContentRef {
                            digest,
                            bytes: byte_len,
                        },
                    ));
                }
            }
        }
        let Some((last_seq, last_fact, last_ts, last_ref)) = last_meta else {
            return Err(invalid(
                "open external delta segment missing continuation facts",
            ));
        };
        let end = body.len();
        let message = Message {
            fact: last_fact,
            message_id: last_fact.to_string(),
            position: RowPosition {
                source_sequence: last_seq,
                item_index: 0,
            },
            run,
            turn_id,
            timestamp: last_ts,
            role: Role::Assistant,
            body,
            attachments: vec![],
            references: vec![last_ref],
            fields: vec![FieldSpan {
                field: if is_thinking {
                    Field::Thinking
                } else {
                    Field::Body
                },
                start: 0,
                end,
                internal: is_thinking,
            }],
            origin: None,
        };
        insert_raw(
            c,
            (&spec.owner, &spec.session_id),
            message,
            true,
            layout,
            false,
            fts,
            None,
        )?;
        match current_ns {
            Some(ns_id) => {
                c.prepare_cached(
                    "UPDATE agent_recall_external_segments
                     SET sealed = 1
                     WHERE namespace_id = ?1 AND run = ?2
                       AND task = ?3 AND message_id = ?4 AND is_thinking = ?5
                       AND s0_sequence = ?6",
                )?
                .execute(params![
                    ns_id,
                    run_str,
                    task_str,
                    mid,
                    i64::from(is_thinking),
                    s0_seq
                ])?;
            }
            None => {
                c.prepare_cached(
                    "UPDATE agent_recall_external_segments
                     SET sealed = 1
                     WHERE owner = ?1 AND session = ?2 AND run = ?3
                       AND task = ?4 AND message_id = ?5 AND is_thinking = ?6
                       AND s0_sequence = ?7",
                )?
                .execute(params![
                    owner_json,
                    spec.session_id,
                    run_str,
                    task_str,
                    mid,
                    i64::from(is_thinking),
                    s0_seq
                ])?;
            }
        }
    }
    Ok(())
}

/// Hydrate a superseded Recall row's exact original body using explicit `body_ref_*` metadata.
pub(crate) fn resolve_body_ref(
    c: &Connection,
    ns_id: crate::namespace::NamespaceId,
    source_sequence: u64,
    ref_sequence: i64,
    ref_start: Option<i64>,
    ref_end: Option<i64>,
    blocks: &mut blocks::BlockReader,
) -> Result<String, StoreError> {
    let end =
        usize::try_from(ref_end.ok_or_else(|| invalid("corrupt body_ref missing end offset"))?)
            .map_err(|_| invalid("negative body_ref_end"))?;
    if let Some(start_i64) = ref_start {
        let start = usize::try_from(start_i64).map_err(|_| invalid("negative body_ref_start"))?;
        let len = end
            .checked_sub(start)
            .ok_or_else(|| invalid("corrupt body_ref span"))?;
        let target: (Vec<u8>, Option<i64>, Option<i64>) = c
            .prepare_cached(
                "SELECT maka_content_bytes(body, body_encoding), block_id, block_slot
                 FROM agent_recall_messages
                 WHERE namespace_id = ?1 AND sequence = ?2 AND ordinal = 0",
            )?
            .query_row(params![ns_id, ref_sequence], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?
            .ok_or_else(|| invalid("body_ref target row missing; explicit rebuild required"))?;
        let full: Vec<u8> = match (target.1, target.2) {
            (Some(bid), Some(bslot)) => blocks.slot(c, bid, bslot)?.body.into_bytes(),
            _ => target.0,
        };
        let slice = full
            .get(start..end)
            .ok_or_else(|| invalid("body_ref slice length mismatch; explicit rebuild required"))?;
        if slice.len() != len {
            return Err(invalid(
                "body_ref slice length mismatch; explicit rebuild required",
            ));
        }
        return String::from_utf8(slice.to_vec())
            .map_err(|_| invalid("body_ref slice is not valid UTF-8; explicit rebuild required"));
    }
    let (run_str, fact_bytes): (String, Vec<u8>) = c
        .prepare_cached(
            "SELECT h.run, maka_content_bytes(b.payload, b.encoding)
             FROM agent_session_history h
             JOIN agent_facts f ON f.sequence = h.sequence
             JOIN contents b ON b.id = f.body_content_id
             WHERE h.namespace_id = ?1 AND h.sequence = ?2",
        )?
        .query_row(params![ns_id, number(source_sequence)?], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?
        .ok_or_else(|| invalid("body_ref source fact missing"))?;
    let recorded: RecordedFact = serde_json::from_slice(&fact_bytes)?;
    let Fact::Cell {
        event: CellEvent::Completed { cell, result, .. },
    } = recorded.fact
    else {
        return Err(invalid(
            "body_ref without slice start must belong to CellEvent::Completed",
        ));
    };
    let run: RunId = crate::sql::identity(run_str)?;
    let mut scratch = Message {
        fact: recorded.id,
        message_id: String::new(),
        position: RowPosition {
            source_sequence,
            item_index: 0,
        },
        run,
        turn_id: String::new(),
        timestamp: 0,
        role: Role::ToolResult,
        body: String::new(),
        attachments: vec![],
        references: vec![],
        fields: vec![],
        origin: None,
    };
    cell_final(
        c,
        run,
        cell,
        CellFinalEvidence::Completed { result },
        &mut scratch,
        true,
        MessageLayout::Current,
    )?;
    if scratch.body.len() != end {
        return Err(invalid(
            "reconstructed CellEvent::Completed length mismatch; explicit rebuild required",
        ));
    }
    Ok(scratch.body)
}

#[derive(Clone)]
pub(crate) struct ExternalSegmentHeader {
    pub run: RunId,
    pub sequence: u64,
    pub admission_sequence: u64,
    pub turn_id: String,
    pub fact: FactId,
    pub task: ExternalTaskId,
    pub message_id: String,
    pub is_thinking: bool,
    pub tail_start_sequence: u64,
    pub tail_start_at: u64,
    pub tail_end_at: u64,
    pub tail_bytes: u64,
}

pub(crate) struct UnsealedExternalDelta {
    pub sequence: u64,
    pub fact: FactId,
    pub run: RunId,
    pub turn_id: String,
    pub timestamp: u64,
    pub reference: ContentRef,
    pub is_thinking: bool,
    pub body: String,
}

pub(crate) struct SealedSegmentSpan {
    pub run: RunId,
    pub task: ExternalTaskId,
    pub message_id: String,
    pub is_thinking: bool,
    pub tail_start_sequence: u64,
    pub tail_end_sequence: u64,
}

#[expect(
    clippy::too_many_arguments,
    reason = "straddling segment lookup requires explicit namespace/run/segment bounds"
)]
fn resolve_straddling_tail_end(
    c: &Connection,
    ns_id: crate::namespace::NamespaceId,
    run_str: &str,
    target_task: ExternalTaskId,
    target_mid: &str,
    is_thinking: bool,
    tail_start_sequence: u64,
    through_sequence: u64,
) -> Result<Option<(u64, FactId, u64)>, StoreError> {
    let mut stmt = c.prepare_cached(
        "SELECT h.sequence, maka_content_bytes(b.payload, b.encoding)
         FROM agent_session_history h
         JOIN agent_facts f ON f.sequence = h.sequence
         JOIN contents b ON b.id = f.body_content_id
         WHERE h.namespace_id = ?1 AND h.run = ?2
           AND h.kind = 'external_task_observed'
           AND h.sequence BETWEEN ?3 AND ?4
         ORDER BY h.sequence DESC",
    )?;
    let mut rows = stmt.query(params![
        ns_id,
        run_str,
        number(tail_start_sequence)?,
        number(through_sequence)?
    ])?;
    while let Some(row) = rows.next()? {
        let seq = unsigned(row.get::<_, i64>(0)?)?;
        let bytes: Vec<u8> = row.get(1)?;
        let recorded: RecordedFact = serde_json::from_slice(&bytes)?;
        if let Fact::ExternalTaskObserved { task, output, .. } = recorded.fact
            && task == target_task
        {
            let matched = match output {
                Output::OutputDelta { message_id, .. }
                    if !is_thinking && message_id == target_mid =>
                {
                    true
                }
                Output::ThinkingDelta { message_id, .. }
                    if is_thinking && message_id == target_mid =>
                {
                    true
                }
                _ => false,
            };
            if matched {
                return Ok(Some((seq, recorded.id, unsigned(recorded.at.0)?)));
            }
        }
    }
    Ok(None)
}

/// Return metadata headers for every external delta tail visible at `through_sequence` that is
/// not yet sealed at `<= through_sequence` (either `sealed = 0` or `tail_end_sequence > cut`).
pub(crate) fn unsealed_external_segment_headers(
    c: &Connection,
    ns_id: crate::namespace::NamespaceId,
    through_sequence: u64,
    min_admission: u64,
) -> Result<Vec<ExternalSegmentHeader>, StoreError> {
    let through_i64 = number(through_sequence)?;
    let min_adm_i64 = number(min_admission)?;
    type RowTuple = (
        String,
        i64,
        String,
        String,
        String,
        bool,
        i64,
        i64,
        i64,
        i64,
        String,
        i64,
    );
    let rows: Vec<RowTuple> = c
        .prepare_cached(
            "SELECT run, admission_sequence, turn, task, message_id, is_thinking,
                    tail_start_sequence, tail_end_sequence, tail_start_at, tail_end_at,
                    tail_end_fact, tail_bytes
             FROM agent_recall_external_segments INDEXED BY agent_recall_external_segments_open
             WHERE namespace_id = ?1
               AND sealed = 0
               AND tail_start_sequence IS NOT NULL
               AND tail_start_sequence <= ?2
               AND admission_sequence > ?3
             UNION ALL
             SELECT run, admission_sequence, turn, task, message_id, is_thinking,
                    tail_start_sequence, tail_end_sequence, tail_start_at, tail_end_at,
                    tail_end_fact, tail_bytes
             FROM agent_recall_external_segments INDEXED BY agent_recall_external_segments_sealed_seq
             WHERE namespace_id = ?1
               AND sealed = 1
               AND tail_end_sequence IS NOT NULL
               AND tail_end_sequence > ?2
               AND tail_start_sequence IS NOT NULL
               AND tail_start_sequence <= ?2
               AND admission_sequence > ?3",
        )?
        .query_map(params![ns_id, through_i64, min_adm_i64], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
                r.get(10)?,
                r.get(11)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(rows.len());
    for (
        run_str,
        adm,
        turn_id,
        task_str,
        message_id,
        is_thinking,
        tail_start_seq,
        tail_end_seq,
        tail_start_at,
        tail_end_at,
        tail_end_fact,
        tail_bytes,
    ) in rows
    {
        let run: RunId = crate::sql::identity(run_str.clone())?;
        let task: ExternalTaskId = crate::sql::identity(task_str)?;
        let tail_start = unsigned(tail_start_seq)?;
        let tail_end = unsigned(tail_end_seq)?;
        let full_tail_end_fact: FactId = crate::sql::identity(tail_end_fact)?;
        let (eff_seq, eff_fact, eff_at) = if tail_end <= through_sequence {
            (tail_end, full_tail_end_fact, unsigned(tail_end_at)?)
        } else {
            let Some(resolved) = resolve_straddling_tail_end(
                c,
                ns_id,
                &run_str,
                task,
                &message_id,
                is_thinking,
                tail_start,
                through_sequence,
            )?
            else {
                continue;
            };
            resolved
        };
        out.push(ExternalSegmentHeader {
            run,
            sequence: eff_seq,
            admission_sequence: unsigned(adm)?,
            turn_id,
            fact: eff_fact,
            task,
            message_id,
            is_thinking,
            tail_start_sequence: tail_start,
            tail_start_at: unsigned(tail_start_at)?,
            tail_end_at: eff_at,
            tail_bytes: unsigned(tail_bytes)?,
        });
    }
    out.sort_by_key(|h| h.sequence);
    Ok(out)
}

/// Hydrate a single external delta segment bounded strictly to `[tail_start_sequence..=header.sequence]`.
pub(crate) fn hydrate_external_segment(
    c: &Connection,
    ns_id: crate::namespace::NamespaceId,
    header: &ExternalSegmentHeader,
    since: Option<u64>,
    until: Option<u64>,
) -> Result<Option<UnsealedExternalDelta>, StoreError> {
    let run_str = header.run.to_string();
    let mut body = String::with_capacity(usize::try_from(header.tail_bytes).unwrap_or(0));
    let mut kept_any = false;
    let mut last_ts = header.tail_end_at;
    let mut last_ref: Option<ContentRef> = None;

    let mut stmt = c.prepare_cached(
        "SELECT b.content_sha256, maka_content_bytes(b.payload, b.encoding)
         FROM agent_session_history h
         JOIN agent_facts f ON f.sequence = h.sequence
         JOIN contents b ON b.id = f.body_content_id
         WHERE h.namespace_id = ?1 AND h.run = ?2
           AND h.kind = 'external_task_observed'
           AND h.sequence BETWEEN ?3 AND ?4
         ORDER BY h.sequence ASC",
    )?;
    let mut rows = stmt.query(params![
        ns_id,
        run_str,
        number(header.tail_start_sequence)?,
        number(header.sequence)?
    ])?;
    while let Some(row) = rows.next()? {
        let digest: String = row.get(0)?;
        let bytes: Vec<u8> = row.get(1)?;
        let byte_len =
            u64::try_from(bytes.len()).map_err(|_| invalid("Recall fact payload exceeds u64"))?;
        let recorded: RecordedFact = serde_json::from_slice(&bytes)?;
        if let Fact::ExternalTaskObserved { task, output, .. } = recorded.fact
            && task == header.task
        {
            let matched = match output {
                Output::OutputDelta { message_id, text }
                    if !header.is_thinking && message_id == header.message_id =>
                {
                    Some(text)
                }
                Output::ThinkingDelta { message_id, text }
                    if header.is_thinking && message_id == header.message_id =>
                {
                    Some(text)
                }
                _ => None,
            };
            if let Some(text) = matched {
                let ts = unsigned(recorded.at.0)?;
                if since.is_none_or(|s| ts >= s) && until.is_none_or(|u| ts <= u) {
                    body.push_str(&text);
                    kept_any = true;
                    last_ts = ts;
                    last_ref = Some(ContentRef {
                        digest,
                        bytes: byte_len,
                    });
                }
            }
        }
    }
    if !kept_any {
        return Ok(None);
    }
    let reference = last_ref.ok_or_else(|| invalid("missing external delta reference"))?;
    Ok(Some(UnsealedExternalDelta {
        sequence: header.sequence,
        fact: header.fact,
        run: header.run,
        turn_id: header.turn_id.clone(),
        timestamp: last_ts,
        reference,
        is_thinking: header.is_thinking,
        body,
    }))
}

/// Slice a sealed coalesced external delta row by per-delta timestamps when `since` or `until`
/// straddles `[tail_start_at, tail_end_at]`.
pub(crate) fn slice_sealed_external_segment(
    c: &Connection,
    ns_id: crate::namespace::NamespaceId,
    span: &SealedSegmentSpan,
    since: Option<u64>,
    until: Option<u64>,
) -> Result<Option<(String, u64)>, StoreError> {
    let run_str = span.run.to_string();
    let mut body = String::new();
    let mut last_kept_ts = None;

    let mut stmt = c.prepare_cached(
        "SELECT maka_content_bytes(b.payload, b.encoding)
         FROM agent_session_history h
         JOIN agent_facts f ON f.sequence = h.sequence
         JOIN contents b ON b.id = f.body_content_id
         WHERE h.namespace_id = ?1 AND h.run = ?2
           AND h.kind = 'external_task_observed'
           AND h.sequence BETWEEN ?3 AND ?4
         ORDER BY h.sequence ASC",
    )?;
    let mut rows = stmt.query(params![
        ns_id,
        run_str,
        number(span.tail_start_sequence)?,
        number(span.tail_end_sequence)?
    ])?;
    while let Some(row) = rows.next()? {
        let bytes: Vec<u8> = row.get(0)?;
        let recorded: RecordedFact = serde_json::from_slice(&bytes)?;
        if let Fact::ExternalTaskObserved { task, output, .. } = recorded.fact
            && task == span.task
        {
            let matched = match output {
                Output::OutputDelta { message_id, text }
                    if !span.is_thinking && message_id == span.message_id =>
                {
                    Some(text)
                }
                Output::ThinkingDelta { message_id, text }
                    if span.is_thinking && message_id == span.message_id =>
                {
                    Some(text)
                }
                _ => None,
            };
            if let Some(text) = matched {
                let ts = unsigned(recorded.at.0)?;
                if since.is_none_or(|s| ts >= s) && until.is_none_or(|u| ts <= u) {
                    body.push_str(&text);
                    last_kept_ts = Some(ts);
                }
            }
        }
    }
    Ok(last_kept_ts.map(|ts| (body, ts)))
}

fn encode_recall_inline(raw: &str) -> Result<(Vec<u8>, i64), StoreError> {
    if raw.len() < maka_event_log::content::DICT_MIN_BYTES {
        return Ok((
            raw.as_bytes().to_vec(),
            maka_event_log::content::ENCODING_RAW,
        ));
    }
    let encoded = maka_event_log::content::encode(raw.as_bytes())?;
    Ok((encoded.payload.into_owned(), encoded.encoding))
}

pub(super) fn populate_all_fts_terms(c: &Connection) -> Result<(), StoreError> {
    use rusqlite::functions::FunctionFlags;

    const FN_NAME: &str = "maka_v59_recall_grams";
    c.create_scalar_function(
        FN_NAME,
        1,
        FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_INNOCUOUS,
        |ctx| {
            let body = ctx.get_raw(0).as_str()?;
            let folded = fold(body);
            Ok(terms::grams(&folded))
        },
    )?;
    let res = c.execute(
        "INSERT INTO agent_recall_terms(rowid, grams)
             SELECT id, maka_v59_recall_grams(body)
             FROM agent_recall_messages
             WHERE body != ''",
        [],
    );
    let remove_res = c.remove_function(FN_NAME, 1);
    res?;
    remove_res?;
    Ok(())
}

fn transcript_visible(fact: &Fact) -> bool {
    match fact {
        Fact::ModelInterrupted { .. } => false,
        Fact::OperationObserved { reply, .. }
        | Fact::Cell {
            event: CellEvent::ChildObserved { reply, .. },
        } => maka_agent_facts::operation::has_recorded_settlement(reply),
        Fact::Cell { event } => matches!(
            event,
            CellEvent::ChildPrepared { .. }
                | CellEvent::ChildRejected { .. }
                | CellEvent::ChildResultRecorded { .. }
                | CellEvent::LocalChildReturned { .. }
        ),
        _ => true,
    }
}

pub(crate) fn migrate_transcript_visibility(c: &Connection) -> Result<(), StoreError> {
    let mut source = c.prepare(
        "SELECT d.id, maka_content_bytes(b.payload,b.encoding)
         FROM agent_session_history h
         JOIN agent_recall_messages d ON d.namespace_id=h.namespace_id AND d.sequence=h.sequence AND d.run=h.run
         JOIN agent_facts f ON f.sequence=h.sequence
         JOIN contents b ON b.id=f.body_content_id
         WHERE h.kind='operation_observed' OR (h.kind='cell' AND h.tool_use_id IS NOT NULL AND NOT h.tool_start)
         ORDER BY h.sequence",
    )?;
    let mut hide = c.prepare("UPDATE agent_recall_messages SET transcript_visible=0 WHERE id=?")?;
    let mut rows = source.query([])?;
    while let Some(row) = rows.next()? {
        let recorded: RecordedFact = serde_json::from_slice(&row.get::<_, Vec<u8>>(1)?)?;
        if !transcript_visible(&recorded.fact) {
            hide.execute([row.get::<_, i64>(0)?])?;
        }
    }
    Ok(())
}

fn insert(
    c: &Connection,
    spec: &RunSpec,
    fact: &RecordedFact,
    message: Message,
    layout: MessageLayout,
    fts: &mut FtsSink<'_>,
    packer: Option<&mut ReplayPacker>,
) -> Result<i64, StoreError> {
    insert_raw(
        c,
        (&spec.owner, &spec.session_id),
        message,
        transcript_visible(&fact.fact),
        layout,
        false,
        fts,
        packer,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "message persistence threads layout, FTS sink, and optional replay block packer"
)]
fn insert_raw(
    c: &Connection,
    (owner_val, session_id): (&RunOwner, &str),
    mut message: Message,
    transcript_visible: bool,
    layout: MessageLayout,
    visible_receipt: bool,
    fts: &mut FtsSink<'_>,
    packer: Option<&mut ReplayPacker>,
) -> Result<i64, StoreError> {
    if message.fields.is_empty() {
        message.fields.push(FieldSpan {
            field: match message.role {
                Role::ToolResult => Field::Result,
                Role::Failure => Field::FailureMessage,
                _ => Field::Body,
            },
            start: 0,
            end: message.body.len(),
            internal: false,
        });
    }
    let owner = serde_json::to_string(owner_val)?;
    let seq = number(message.position.source_sequence)?;
    let ordinal = number(message.position.item_index)?;
    let current_ns = match layout {
        MessageLayout::Current => Some(crate::namespace::ensure_id(c, &owner, session_id)?),
        MessageLayout::LegacyV58OwnerSession | MessageLayout::LegacyV55Folded => None,
    };
    let folded = if layout == MessageLayout::LegacyV55Folded {
        fold(&message.body)
    } else {
        String::new()
    };
    if !fts.is_deferred() {
        let previous: Option<i64> = match current_ns {
            Some(ns_id) => c
                .prepare_cached(
                    "SELECT id FROM agent_recall_messages WHERE namespace_id=? AND sequence=? AND ordinal=?",
                )?
                .query_row(params![ns_id, seq, ordinal], |r| r.get(0))
                .optional()?,
            None => c
                .prepare_cached(
                    "SELECT id FROM agent_recall_messages WHERE owner=? AND session=? AND sequence=? AND ordinal=?",
                )?
                .query_row(params![owner, session_id, seq, ordinal], |r| r.get(0))
                .optional()?,
        };
        if let Some(id) = previous {
            fts.submit(c, PendingFtsOp::Delete(id))?;
        }
    }
    let run = message.run.to_string();
    let timestamp = number(message.timestamp)?;
    let role = serde_json::to_string(&message.role)?;
    let attachments = serde_json::to_string(&message.attachments)?;
    let references = serde_json::to_string(&message.references)?;
    let fields = serde_json::to_string(&message.fields)?;
    let origin = message
        .origin
        .map(|o| serde_json::to_string(&o))
        .transpose()?;
    let internal = !visible_receipt && message.fields.iter().all(|f| f.internal);
    let dialog = blocks::is_dialog_message(message.role, internal);
    let id: i64 = match layout {
        MessageLayout::Current => {
            let namespace = current_ns.expect("current layout namespace");
            if let FtsSink::Replay { preserve_dialog: true } = fts
                && dialog
                && let Some(id) = c.prepare_cached(
                    "SELECT id FROM agent_recall_messages WHERE namespace_id=? AND sequence=? AND ordinal=?",
                )?.query_row(params![namespace, seq, ordinal], |r| r.get(0)).optional()?
            {
                return Ok(id);
            }
            let body_bytes = i64::try_from(message.body.len())
                .map_err(|_| invalid("Recall body exceeds SQLite range"))?;
            if let Some(packer) = packer
                && packer.is_terminal(&run)
            {
                // Avoid writing large inline payloads into agent_recall_messages during replay:
                // SQLite does not merge leaf pages when pack clears them back to X'', leaving
                // multi-gigabyte intra-page slack.
                let id: i64 = c
                    .prepare_cached(
                        "INSERT INTO agent_recall_messages(
                             namespace_id,sequence,ordinal,run,turn,message,at,role,
                             body,body_encoding,body_bytes,
                             attachments,references_json,references_encoding,
                             fields_json,fields_encoding,origin_json,internal,transcript_visible
                         )
                         VALUES(?,?,?,?,?,?,?,?,X'',0,?,?,'[]',0,'[]',0,?,?,?)
                         ON CONFLICT(namespace_id,sequence,ordinal) DO UPDATE SET
                           run=excluded.run,turn=excluded.turn,message=excluded.message,at=excluded.at,role=excluded.role,
                           block_id=NULL,block_slot=NULL,
                           body_ref_sequence=NULL,body_ref_start=NULL,body_ref_end=NULL,
                           body=X'',body_encoding=0,body_bytes=excluded.body_bytes,
                           attachments=excluded.attachments,
                           references_json='[]',references_encoding=0,
                           fields_json='[]',fields_encoding=0,
                           origin_json=excluded.origin_json,internal=excluded.internal,
                           transcript_visible=excluded.transcript_visible
                         RETURNING id",
                    )?
                    .query_row(
                        params![
                            namespace,
                            seq,
                            ordinal,
                            run,
                            message.turn_id,
                            message.message_id,
                            timestamp,
                            role,
                            body_bytes,
                            attachments,
                            origin,
                            internal,
                            transcript_visible,
                        ],
                        |r| r.get(0),
                    )?;
                packer.push(
                    c,
                    id,
                    &run,
                    dialog,
                    blocks::BlockSlot {
                        body: message.body.clone(),
                        fields_json: fields.clone(),
                        references_json: references.clone(),
                    },
                )?;
                id
            } else {
                let (body_blob, body_enc) = encode_recall_inline(&message.body)?;
                let (fields_blob, fields_enc) = encode_recall_inline(&fields)?;
                let (refs_blob, refs_enc) = encode_recall_inline(&references)?;
                c.prepare_cached(
                    "INSERT INTO agent_recall_messages(
                         namespace_id,sequence,ordinal,run,turn,message,at,role,
                         body,body_encoding,body_bytes,
                         attachments,references_json,references_encoding,
                         fields_json,fields_encoding,origin_json,internal,transcript_visible
                     )
                     VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
                     ON CONFLICT(namespace_id,sequence,ordinal) DO UPDATE SET
                       run=excluded.run,turn=excluded.turn,message=excluded.message,at=excluded.at,role=excluded.role,
                       block_id=NULL,block_slot=NULL,
                       body_ref_sequence=NULL,body_ref_start=NULL,body_ref_end=NULL,
                       body=excluded.body,body_encoding=excluded.body_encoding,body_bytes=excluded.body_bytes,
                       attachments=excluded.attachments,
                       references_json=excluded.references_json,references_encoding=excluded.references_encoding,
                       fields_json=excluded.fields_json,fields_encoding=excluded.fields_encoding,
                       origin_json=excluded.origin_json,internal=excluded.internal,
                       transcript_visible=excluded.transcript_visible
                     RETURNING id",
                )?
                .query_row(
                    params![
                        namespace,
                        seq,
                        ordinal,
                        run,
                        message.turn_id,
                        message.message_id,
                        timestamp,
                        role,
                        body_blob,
                        body_enc,
                        body_bytes,
                        attachments,
                        refs_blob,
                        refs_enc,
                        fields_blob,
                        fields_enc,
                        origin,
                        internal,
                        transcript_visible,
                    ],
                    |r| r.get(0),
                )?
            }
        }
        MessageLayout::LegacyV58OwnerSession => c
            .prepare_cached(
                "INSERT INTO agent_recall_messages(owner,session,sequence,ordinal,run,turn,message,at,role,body,attachments,references_json,fields_json,origin_json,internal)
                 VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
                 ON CONFLICT(owner,session,sequence,ordinal) DO UPDATE SET
                   message=excluded.message,body=excluded.body,attachments=excluded.attachments,
                   references_json=excluded.references_json,fields_json=excluded.fields_json,
                   origin_json=excluded.origin_json,internal=excluded.internal
                 RETURNING id",
            )?
            .query_row(
                params![
                    owner,
                    session_id,
                    seq,
                    ordinal,
                    run,
                    message.turn_id,
                    message.message_id,
                    timestamp,
                    role,
                    message.body,
                    attachments,
                    references,
                    fields,
                    origin,
                    internal,
                ],
                |r| r.get(0),
            )?,
        MessageLayout::LegacyV55Folded => c
            .prepare_cached(
                "INSERT INTO agent_recall_messages(owner,session,sequence,ordinal,run,turn,message,at,role,body,folded,attachments,references_json,fields_json,origin_json,internal)
                 VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
                 ON CONFLICT(owner,session,sequence,ordinal) DO UPDATE SET
                   message=excluded.message,body=excluded.body,folded=excluded.folded,
                   attachments=excluded.attachments,references_json=excluded.references_json,
                   fields_json=excluded.fields_json,origin_json=excluded.origin_json,
                   internal=excluded.internal
                 RETURNING id",
            )?
            .query_row(
                params![
                    owner,
                    session_id,
                    seq,
                    ordinal,
                    run,
                    message.turn_id,
                    message.message_id,
                    timestamp,
                    role,
                    message.body,
                    folded,
                    attachments,
                    references,
                    fields,
                    origin,
                    internal,
                ],
                |r| r.get(0),
            )?,
    };
    if matches!(fts, FtsSink::Replay { .. }) {
        c.prepare_cached("DELETE FROM temp.recall_replay_stale WHERE id=?")?
            .execute([id])?;
    }
    if !fts.is_deferred()
        && !internal
        && message.role != Role::Compaction
        && !message.body.is_empty()
    {
        fts.submit(
            c,
            PendingFtsOp::Insert(Postings::new(id, &message.body, &message.fields, dialog)?),
        )?;
    }
    Ok(id)
}

#[expect(
    clippy::too_many_arguments,
    reason = "projection threads layout, optional rebuild state, and FTS batch sink"
)]
fn project(
    c: &Connection,
    spec: &RunSpec,
    fact: &RecordedFact,
    sequence: u64,
    preloaded_ref: Option<ContentRef>,
    layout: MessageLayout,
    mut state: Option<&mut RebuildState>,
    pending_fts: Option<&mut Vec<PendingFtsOp>>,
    skip_admission_ordinals: &[u64],
) -> Result<(), StoreError> {
    if spec.schema_version != SCHEMA_VERSION
        || fact.schema_version != SCHEMA_VERSION
        || fact.at.0 < 0
    {
        return Err(invalid("unsupported Recall fact schema/time"));
    }
    let reference: ContentRef = match preloaded_ref {
        Some(r) => r,
        None => {
            let sql = if layout == MessageLayout::Current {
                "SELECT x.content_sha256,COALESCE(x.logical_bytes,length(x.payload)) FROM agent_facts f JOIN contents x ON x.id=f.body_content_id WHERE f.id=? AND f.run=?"
            } else {
                "SELECT x.content_sha256,length(x.payload) FROM agent_facts f JOIN contents x ON x.id=f.body_content_id WHERE f.id=? AND f.run=?"
            };
            c.query_row(
                sql,
                params![fact.id.to_string(), fact.run.to_string()],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .map(|(digest, bytes)| {
                Ok::<_, StoreError>(ContentRef {
                    digest,
                    bytes: unsigned(bytes)?,
                })
            })??
        }
    };

    let mode = if layout == MessageLayout::LegacyV55Folded
        || state
            .as_deref()
            .is_some_and(|s| s.legacy_evidenced.contains(&fact.id.to_string()))
    {
        ProjectionMode::LegacyV57
    } else {
        ProjectionMode::CompactV58
    };

    let mut fts = match pending_fts {
        Some(ops) => FtsSink::Collect(ops),
        None if layout == MessageLayout::LegacyV55Folded => FtsSink::Deferred,
        None => FtsSink::from_mode(
            state
                .as_deref()
                .map_or(FtsMode::Immediate, RebuildState::fts_mode),
        ),
    };

    if layout != MessageLayout::LegacyV55Folded {
        match &fact.fact {
            Fact::ExternalTaskObserved {
                task,
                output: Output::MessageEnd { message_id },
                ..
            } => {
                if let Some(rebuild_state) = state.as_deref_mut() {
                    rebuild_state.seal_message(
                        c,
                        &spec.owner,
                        &spec.session_id,
                        fact.run,
                        *task,
                        message_id,
                        layout,
                    )?;
                } else {
                    seal_live_external_segments(
                        c,
                        spec,
                        fact.run,
                        Some(*task),
                        Some(message_id),
                        layout,
                        &mut fts,
                    )?;
                }
            }
            Fact::ExternalTaskObserved {
                task,
                output:
                    Output::OutputDelta { message_id, .. } | Output::ThinkingDelta { message_id, .. },
                ..
            } => {
                // If an individual delta fact was evidenced pre-v60 (legacy single-delta row),
                // flush any preceding open continuation so that legacy fact stays verbatim at its
                // own row. Active v60 evidence on S_last must remain coalesced (d_1..d_last).
                let is_thinking = matches!(
                    &fact.fact,
                    Fact::ExternalTaskObserved {
                        output: Output::ThinkingDelta { .. },
                        ..
                    }
                );
                if let Some(rebuild_state) = state.as_deref_mut()
                    && rebuild_state
                        .legacy_evidenced
                        .contains(&fact.id.to_string())
                {
                    let key = (fact.run, *task, message_id.clone(), is_thinking);
                    rebuild_state.seal_key(c, &spec.owner, &spec.session_id, &key, layout)?;
                }
            }
            Fact::ExternalTaskObserved { task, .. } | Fact::ExternalTaskClosed { task, .. } => {
                if let Some(rebuild_state) = state.as_deref_mut() {
                    rebuild_state.seal_task(
                        c,
                        &spec.owner,
                        &spec.session_id,
                        fact.run,
                        *task,
                        layout,
                    )?;
                } else {
                    seal_live_external_segments(
                        c,
                        spec,
                        fact.run,
                        Some(*task),
                        None,
                        layout,
                        &mut fts,
                    )?;
                }
            }
            Fact::RunTerminated { .. } => {
                if let Some(rebuild_state) = state.as_deref_mut() {
                    rebuild_state.seal_run(c, &spec.owner, &spec.session_id, fact.run, layout)?;
                } else {
                    seal_live_external_segments(c, spec, fact.run, None, None, layout, &mut fts)?;
                    if layout == MessageLayout::Current
                        && let Some(ns_id) =
                            crate::namespace::find_owner_id(c, &spec.owner, &spec.session_id)?
                    {
                        fts.submit(
                            c,
                            PendingFtsOp::PackRun {
                                namespace_id: ns_id.as_i64(),
                                run: fact.run.to_string(),
                            },
                        )?;
                    }
                }
            }
            _ => {}
        }
    }

    let rule = match mode {
        ProjectionMode::CompactV58 => document::rule(&fact.fact),
        ProjectionMode::LegacyV57 => document::rule_for_existing_position(&fact.fact),
    };
    let Some(rule) = rule else {
        return Ok(());
    };

    let mut message = Message {
        fact: fact.id,
        message_id: fact.id.to_string(),
        position: RowPosition {
            source_sequence: sequence,
            item_index: 0,
        },
        run: fact.run,
        turn_id: spec.turn_id.clone(),
        timestamp: unsigned(fact.at.0)?,
        role: Role::Assistant,
        body: String::new(),
        attachments: vec![],
        references: vec![reference.clone()],
        fields: vec![],
        origin: None,
    };

    let compact = mode == ProjectionMode::CompactV58;
    let current = layout == MessageLayout::Current;
    let visible_receipt = current
        && match &fact.fact {
            Fact::OperationObserved { .. }
            | Fact::Cell {
                event: CellEvent::ChildObserved { .. },
            } => transcript_visible(&fact.fact),
            Fact::Cell {
                event:
                    CellEvent::ChildResultRecorded { .. }
                    | CellEvent::LocalChildReturned { .. }
                    | CellEvent::ChildRejected { .. },
            } => true,
            _ => false,
        };
    match rule {
        Rule::Admission => {
            let input: RunInput =
                serde_json::from_slice(&exact(c, fact.run, &spec.input, layout)?)?;
            match input {
                RunInput::Message {
                    content,
                    source_messages,
                    ..
                } => {
                    if source_messages.is_empty() {
                        if !skip_admission_ordinals.contains(&0) {
                            let message_id = match &spec.trigger {
                                Trigger::Message { message_id } => message_id.clone(),
                                _ => fact.id.to_string(),
                            };
                            insert(
                                c,
                                spec,
                                fact,
                                input_message(
                                    spec,
                                    fact,
                                    sequence,
                                    0,
                                    message_id,
                                    content,
                                    spec.input.clone(),
                                ),
                                layout,
                                &mut fts,
                                state.as_deref_mut().and_then(|s| s.replay_packer.as_mut()),
                            )?;
                        }
                    } else {
                        for (ordinal, source) in source_messages.into_iter().enumerate() {
                            source.validate().map_err(invalid)?;
                            let ordinal = u64::try_from(ordinal)
                                .map_err(|_| invalid("Recall source ordinal overflow"))?;
                            if skip_admission_ordinals.contains(&ordinal) {
                                continue;
                            }
                            let mut indexed = input_message(
                                spec,
                                fact,
                                sequence,
                                ordinal,
                                source.message.message_id,
                                source.message.content,
                                spec.input.clone(),
                            );
                            indexed.origin = source.message.origin;
                            insert(
                                c,
                                spec,
                                fact,
                                indexed,
                                layout,
                                &mut fts,
                                state.as_deref_mut().and_then(|s| s.replay_packer.as_mut()),
                            )?;
                        }
                    }
                }
                RunInput::Code { source } => {
                    if !skip_admission_ordinals.contains(&0) {
                        let mut row = message;
                        row.role = Role::User;
                        row.body = source;
                        row.references.push(spec.input.clone());
                        insert(
                            c,
                            spec,
                            fact,
                            row,
                            layout,
                            &mut fts,
                            state.as_deref_mut().and_then(|s| s.replay_packer.as_mut()),
                        )?;
                    }
                }
                RunInput::Continuation { .. }
                | RunInput::CheckpointHandoff { .. }
                | RunInput::ContextCompact { .. }
                | RunInput::HistorySource { .. } => {}
            }
            return Ok(());
        }
        Rule::QueueSources => return Ok(()),
        Rule::Model(part) => match part {
            ModelPart::Text {
                text_kind, text, ..
            } => {
                message.body = text.to_string();
                message.fields.push(FieldSpan {
                    field: if *text_kind == TextKind::Thinking {
                        Field::Thinking
                    } else {
                        Field::Body
                    },
                    start: 0,
                    end: message.body.len(),
                    internal: *text_kind == TextKind::Thinking,
                });
            }
            ModelPart::Source { source, .. } => {
                message.body = source.citation_text();
            }
            ModelPart::ToolCall { call } => {
                message.role = Role::ToolCall;
                field(&mut message, Field::ToolName, &call.name, false);
                let input = match &call.input {
                    ToolInput::Json(v) => serde_json::to_string(v)?,
                    ToolInput::InvalidJson { raw } => raw.clone(),
                };
                field(&mut message, Field::Arguments, &input, false);
            }
            ModelPart::ToolResult { output, .. } => {
                message.role = Role::ToolResult;
                message.body = serde_json::to_string(output)?
            }
        },
        Rule::ExternalPrepared { key, descriptor } => {
            message.role = Role::ToolCall;
            with_owned_bytes(c, fact.run, descriptor, layout, |bytes| {
                document::external_prepared(bytes, fact.run, key, &mut message)
            })?;
            message.references.push(descriptor.clone());
        }
        Rule::ExternalReturned(output) => {
            message.role = Role::ToolResult;
            let mut completed_cell = None;
            with_owned_bytes(c, fact.run, output, layout, |bytes| {
                completed_cell =
                    document::external_returned(bytes, &mut message, current, &mut |r| {
                        exact(c, fact.run, r, layout)
                    })?;
                Ok(())
            })?;
            message.references.push(output.clone());
            let body_copy = message.body.clone();
            insert(
                c,
                spec,
                fact,
                message,
                layout,
                &mut fts,
                state.as_deref_mut().and_then(|s| s.replay_packer.as_mut()),
            )?;
            if compact && let Some((cell, cell_result_ref)) = completed_cell {
                supersede_completed_cell(
                    c,
                    spec,
                    fact.run,
                    cell,
                    &cell_result_ref.digest,
                    sequence,
                    &body_copy,
                    false,
                    state,
                    layout,
                    &mut fts,
                )?;
            }
            return Ok(());
        }
        Rule::ExternalObserved(diagnostic) => {
            message.role = Role::ToolResult;
            field(
                &mut message,
                Field::Result,
                &maka_agent_facts::tool_output::ended_unknown_message(diagnostic),
                false,
            );
        }
        Rule::Returned { result, receipt } => {
            let returned = tool_return(c, fact.run, result, layout)?;
            let completed_cell = if receipt.is_none()
                && let ToolOutput::Cell(reply) = &returned.body.output
                && let maka_agent_facts::cells::CellReplyState::Completed { result: cell_res } =
                    &reply.state
            {
                Some((reply.cell, cell_res.digest.clone()))
            } else {
                None
            };
            message.role = Role::ToolResult;
            let outer_is_failure =
                matches!(returned.body.projection, DurableToolProjection::Failure);
            let text = projection(returned.body.projection);
            field(&mut message, Field::Result, &text, false);
            if let Some(reference) = receipt {
                field(
                    &mut message,
                    Field::Receipt,
                    &serde_json::to_string(reference)?,
                    current,
                );
            }
            message.references.push(result.clone());
            message
                .references
                .extend(returned.artifacts.into_iter().map(|a| a.payload));
            let body_copy = message.body.clone();
            let is_local_return = matches!(fact.fact, Fact::LocalToolReturned { .. });
            let row_id = insert(
                c,
                spec,
                fact,
                message,
                layout,
                &mut fts,
                state.as_deref_mut().and_then(|s| s.replay_packer.as_mut()),
            )?;
            if compact {
                if is_local_return && let Some(rebuild_state) = state.as_deref_mut() {
                    rebuild_state.pin_mutable(row_id);
                }
                if let Some((cell, digest)) = completed_cell {
                    supersede_completed_cell(
                        c,
                        spec,
                        fact.run,
                        cell,
                        &digest,
                        sequence,
                        &body_copy,
                        outer_is_failure,
                        state.as_deref_mut(),
                        layout,
                        &mut fts,
                    )?;
                }
                if let Some(rebuild_state) = state
                    && let Fact::LocalToolReturned { tool, .. } = &fact.fact
                {
                    let tool_id = maka_agent_facts::tool_call::tool_use_id(
                        fact.run,
                        &crate::fold::tool_key(tool),
                    );
                    rebuild_state.local_returns.insert(
                        (fact.run, tool_id),
                        (
                            row_id,
                            sequence,
                            fact.id.to_string(),
                            body_copy.len(),
                            body_digest(&body_copy),
                        ),
                    );
                }
            }
            return Ok(());
        }
        Rule::Accepted(result) => {
            message.role = Role::ToolResult;
            message.references.push(result.clone());
            let accepted: AcceptedToolResult =
                serde_json::from_slice(&exact(c, fact.run, result, layout)?)?;
            let receipt_field = if current {
                Field::Receipt
            } else {
                Field::Result
            };
            match accepted {
                AcceptedToolResult::RecoveredCell { cell, evidence } => {
                    let completed_digest = match &evidence {
                        CellFinalEvidence::Completed { result } => Some(result.digest.clone()),
                        CellFinalEvidence::Interrupted { .. } => None,
                    };
                    message.references.push(match &evidence {
                        CellFinalEvidence::Completed { result } => result.clone(),
                        CellFinalEvidence::Interrupted { report } => report.clone(),
                    });
                    cell_final(c, fact.run, cell, evidence, &mut message, compact, layout)?;
                    let body_copy = message.body.clone();
                    insert(
                        c,
                        spec,
                        fact,
                        message,
                        layout,
                        &mut fts,
                        state.as_deref_mut().and_then(|s| s.replay_packer.as_mut()),
                    )?;
                    if compact && let Some(digest) = completed_digest {
                        supersede_completed_cell(
                            c, spec, fact.run, cell, &digest, sequence, &body_copy, false, state,
                            layout, &mut fts,
                        )?;
                    }
                    return Ok(());
                }
                AcceptedToolResult::Local { result } => {
                    let returned = tool_return(c, fact.run, &result, layout)?;
                    returned
                        .body
                        .projection
                        .validate(&spec.session_id)
                        .map_err(invalid)?;
                    let outer_is_failure =
                        matches!(returned.body.projection, DurableToolProjection::Failure);
                    let completed_cell = if let ToolOutput::Cell(reply) = &returned.body.output
                        && let maka_agent_facts::cells::CellReplyState::Completed {
                            result: cell_res,
                        } = &reply.state
                    {
                        Some((reply.cell, cell_res.digest.clone()))
                    } else {
                        None
                    };
                    message.body = projection(returned.body.projection);
                    message.references.push(result);
                    message
                        .references
                        .extend(returned.artifacts.into_iter().map(|a| a.payload));
                    let body_copy = message.body.clone();
                    insert(
                        c,
                        spec,
                        fact,
                        message,
                        layout,
                        &mut fts,
                        state.as_deref_mut().and_then(|s| s.replay_packer.as_mut()),
                    )?;
                    if compact {
                        if let Some((cell, digest)) = completed_cell {
                            supersede_completed_cell(
                                c,
                                spec,
                                fact.run,
                                cell,
                                &digest,
                                sequence,
                                &body_copy,
                                outer_is_failure,
                                state.as_deref_mut(),
                                layout,
                                &mut fts,
                            )?;
                        }
                        if let Fact::ToolResultAccepted { tool, .. } = &fact.fact {
                            clear_superseded_local_return(
                                c, spec, fact.run, tool, sequence, &body_copy, state, layout,
                                &mut fts,
                            )?;
                        }
                    }
                    return Ok(());
                }
                AcceptedToolResult::ProviderOutcomeUnknown => {
                    message.body = "Provider tool outcome unknown".into()
                }
                AcceptedToolResult::Provider { output, .. } => {
                    message.body = serde_json::to_string(&output)?
                }
                AcceptedToolResult::Rejected { diagnostic }
                | AcceptedToolResult::OutcomeUnknown { diagnostic } => message.body = diagnostic,
                AcceptedToolResult::Host { result } => {
                    let returned = tool_return(c, fact.run, &result, layout)?;
                    let ToolOutput::Operation(reply) = returned.body.output else {
                        return Err(invalid(
                            "host tool result has no original operation receipt",
                        ));
                    };
                    returned
                        .body
                        .projection
                        .validate(&spec.session_id)
                        .map_err(invalid)?;
                    field(
                        &mut message,
                        receipt_field,
                        &serde_json::to_string(&reply)?,
                        current,
                    );
                    field(
                        &mut message,
                        Field::Result,
                        &projection(returned.body.projection),
                        false,
                    );
                    message.references.push(result);
                    message
                        .references
                        .extend(returned.artifacts.into_iter().map(|a| a.payload));
                }
                AcceptedToolResult::ObservedOperation { reply } => {
                    let reply = crate::operation::read_reply_with_encoding(
                        c,
                        fact.run,
                        &reply,
                        layout == MessageLayout::Current,
                    )?;
                    field(
                        &mut message,
                        receipt_field,
                        &serde_json::to_string(&reply)?,
                        current,
                    );
                    if current {
                        field(
                            &mut message,
                            Field::Result,
                            &document::operation_search_text(&reply),
                            false,
                        );
                    }
                }
                AcceptedToolResult::Operation { reply, result } => {
                    field(
                        &mut message,
                        receipt_field,
                        &serde_json::to_string(&reply)?,
                        current,
                    );
                    if current && result.is_none() {
                        field(
                            &mut message,
                            Field::Result,
                            &document::operation_search_text(&reply),
                            false,
                        );
                    }
                    if let Some(result) = result {
                        let returned = tool_return(c, fact.run, &result, layout)?;
                        returned
                            .body
                            .projection
                            .validate(&spec.session_id)
                            .map_err(invalid)?;
                        field(
                            &mut message,
                            Field::Result,
                            &projection(returned.body.projection),
                            false,
                        );
                        message.references.push(result);
                        message
                            .references
                            .extend(returned.artifacts.into_iter().map(|a| a.payload));
                    }
                }
                AcceptedToolResult::RiskAdjudicated { .. } => {}
            }
        }
        Rule::External(output) => match output {
            Output::OutputDelta { message_id, text }
            | Output::ThinkingDelta { message_id, text } => {
                let thinking = matches!(output, Output::ThinkingDelta { .. });
                if compact && let Fact::ExternalTaskObserved { task, .. } = &fact.fact {
                    if let Some(rebuild_state) = state.as_deref_mut() {
                        if !rebuild_state
                            .legacy_evidenced
                            .contains(&fact.id.to_string())
                            && rebuild_state.push_continuation_if_open(
                                c,
                                spec,
                                fact,
                                sequence,
                                reference,
                                *task,
                                message_id.clone(),
                                thinking,
                                text,
                                layout,
                            )?
                        {
                            return Ok(());
                        }
                    } else if record_live_external_delta(
                        c, spec, fact, sequence, *task, message_id, thinking, text, layout,
                    )? {
                        return Ok(());
                    }
                }
                message.body = text.clone();
                message.fields.push(FieldSpan {
                    field: if thinking {
                        Field::Thinking
                    } else {
                        Field::Body
                    },
                    start: 0,
                    end: message.body.len(),
                    internal: thinking,
                });
            }
            Output::ToolStart { name, input, .. } => {
                message.role = Role::ToolCall;
                field(&mut message, Field::ToolName, name, false);
                field(
                    &mut message,
                    Field::Arguments,
                    &serde_json::to_string(input)?,
                    false,
                )
            }
            Output::ToolProgress { text, .. } | Output::ToolResult { text, .. } => {
                message.role = Role::ToolResult;
                message.body = text.clone()
            }
            _ => return Ok(()),
        },
        Rule::Cell(event) => {
            message.role = Role::ToolResult;
            message
                .references
                .extend(event.content_refs().into_iter().cloned());
            if mode == ProjectionMode::LegacyV57 {
                let receipt = if let CellEvent::ChildObserved {
                    cell,
                    operation,
                    reply,
                } = event
                    && maka_agent_facts::operation::result_reference(reply).is_some()
                {
                    let reply = crate::operation::read_reply_with_encoding(
                        c,
                        fact.run,
                        reply,
                        layout == MessageLayout::Current,
                    )?;
                    serde_json::to_string(&CellEvent::ChildObserved {
                        cell: *cell,
                        operation: *operation,
                        reply: maka_agent_facts::operation::inline_reply(reply),
                    })?
                } else {
                    serde_json::to_string(event)?
                };
                field(&mut message, Field::Receipt, &receipt, current);
            }
            match event {
                CellEvent::LocalChildReturned { result, .. }
                | CellEvent::ChildResultRecorded { result, .. } => {
                    let returned: ToolReturn<StoredCellReturn> =
                        serde_json::from_slice(&exact(c, fact.run, result, layout)?)?;
                    returned.validate().map_err(invalid)?;
                    let (compact_receipt, body) = match returned.body {
                        StoredCellReturn::Inline(body) => (
                            if matches!(event, CellEvent::LocalChildReturned { .. }) {
                                "local_child_returned".to_owned()
                            } else {
                                "child_result_recorded".to_owned()
                            },
                            body,
                        ),
                        StoredCellReturn::Operation(body) => {
                            let receipt = compact_operation_receipt(&body.operation.reference);
                            let reply = crate::operation::read_reply_with_encoding(
                                c,
                                fact.run,
                                &body.operation,
                                layout == MessageLayout::Current,
                            )?;
                            let body = resolve_operation_return(*body, reply, layout)?;
                            (
                                receipt,
                                CellReturnedResult {
                                    output: body.output,
                                    projection: Some(body.projection),
                                    is_error: body.is_error,
                                },
                            )
                        }
                    };
                    if compact {
                        field(&mut message, Field::Receipt, &compact_receipt, current);
                    }
                    if let Some(mut value) = body.projection {
                        if current {
                            display_projection(&body.output, &mut value)?;
                        }
                        value.validate(&spec.session_id).map_err(invalid)?;
                        field(&mut message, Field::Result, &projection(value), false);
                    } else {
                        match body.output {
                            ToolOutput::Text(text) => {
                                field(&mut message, Field::Result, &text, false)
                            }
                            ToolOutput::Json(value) => field(
                                &mut message,
                                Field::Result,
                                &serde_json::to_string(&value)?,
                                false,
                            ),
                            ToolOutput::Operation(reply) if current => field(
                                &mut message,
                                Field::Result,
                                &document::operation_search_text(&reply),
                                false,
                            ),
                            _ => {}
                        }
                    }
                    message
                        .references
                        .extend(returned.artifacts.into_iter().map(|a| a.payload));
                }
                CellEvent::Started { source, .. } => {
                    let source = String::from_utf8(exact(c, fact.run, source, layout)?)
                        .map_err(|error| invalid(format!("Cell source is not UTF-8: {error}")))?;
                    field(&mut message, Field::Body, &source, false);
                }
                CellEvent::ChildPrepared { name, input, .. } => {
                    if compact {
                        message.role = Role::ToolCall;
                        field(&mut message, Field::ToolName, name, false);
                    }
                    let input: Value = serde_json::from_slice(&exact(c, fact.run, input, layout)?)?;
                    field(&mut message, Field::Arguments, &json_text(&input), false);
                }
                CellEvent::ChildApprovalRecorded { input, .. } => {
                    if compact {
                        field(
                            &mut message,
                            Field::Receipt,
                            "child_approval_recorded",
                            current,
                        );
                    }
                    let input: Value = serde_json::from_slice(&exact(c, fact.run, input, layout)?)?;
                    field(&mut message, Field::Arguments, &json_text(&input), false);
                }
                CellEvent::ChildDisplayRecorded { display, .. } => {
                    if compact && let Some(title) = document::display_title(display) {
                        field(&mut message, Field::Body, title, false);
                    }
                }
                CellEvent::Completed { cell, result, .. } => {
                    cell_final(
                        c,
                        fact.run,
                        *cell,
                        CellFinalEvidence::Completed {
                            result: result.clone(),
                        },
                        &mut message,
                        compact,
                        layout,
                    )?;
                    let body_len = message.body.len();
                    let row_id = insert(
                        c,
                        spec,
                        fact,
                        message,
                        layout,
                        &mut fts,
                        state.as_deref_mut().and_then(|s| s.replay_packer.as_mut()),
                    )?;
                    if let Some(rebuild_state) = state {
                        rebuild_state.pin_mutable(row_id);
                        rebuild_state.completed_cells.insert(
                            (fact.run, *cell, result.digest.clone()),
                            (row_id, fact.id.to_string(), body_len),
                        );
                    }
                    return Ok(());
                }
                CellEvent::Interrupted { cell, report } => {
                    cell_final(
                        c,
                        fact.run,
                        *cell,
                        CellFinalEvidence::Interrupted {
                            report: report.clone(),
                        },
                        &mut message,
                        compact,
                        layout,
                    )?;
                }
                CellEvent::SessionValuePublished { value, .. } => {
                    let value: Value = serde_json::from_slice(&exact(c, fact.run, value, layout)?)?;
                    field(&mut message, Field::Result, &json_text(&value), false);
                }
                CellEvent::NotificationQueued { content, .. } => {
                    let value: Value =
                        serde_json::from_slice(&exact(c, fact.run, content, layout)?)?;
                    field(&mut message, Field::Body, &json_text(&value), false);
                }
                CellEvent::ChildObserved { reply, .. } => {
                    if compact {
                        let receipt =
                            if maka_agent_facts::operation::result_reference(reply).is_some() {
                                compact_operation_receipt(&reply.reference)
                            } else {
                                serde_json::to_string(event)?
                            };
                        field(&mut message, Field::Receipt, &receipt, current);
                    }
                    if visible_receipt {
                        let reply = crate::operation::read_reply_with_encoding(
                            c, fact.run, reply, current,
                        )?;
                        field(
                            &mut message,
                            Field::Result,
                            &document::operation_search_text(&reply),
                            false,
                        );
                    }
                }
                CellEvent::ChildRejected { diagnostic, .. } if current => {
                    if compact {
                        field(
                            &mut message,
                            Field::Receipt,
                            &serde_json::to_string(event)?,
                            true,
                        );
                    }
                    field(&mut message, Field::Result, diagnostic, false);
                }
                _ if compact => field(
                    &mut message,
                    Field::Receipt,
                    &serde_json::to_string(event)?,
                    current,
                ),
                _ => {}
            }
        }
        Rule::Receipt(reply) => {
            message.role = Role::ToolResult;
            if current && compact {
                field(
                    &mut message,
                    Field::Receipt,
                    &serde_json::to_string(reply)?,
                    true,
                );
            }
            if !current || !compact || visible_receipt {
                let reply =
                    crate::operation::read_reply_with_encoding(c, fact.run, reply, current)?;
                if !current || !compact {
                    field(
                        &mut message,
                        Field::Receipt,
                        &serde_json::to_string(&reply)?,
                        current,
                    );
                }
                if visible_receipt {
                    field(
                        &mut message,
                        Field::Result,
                        &document::operation_search_text(&reply),
                        false,
                    );
                }
            }
        }
        Rule::Failure(diagnostic) => {
            message.role = Role::Failure;
            message.body = diagnostic.to_owned()
        }
        Rule::Compaction(baseline) => {
            let compact: maka_agent_facts::context::CompactedContext =
                serde_json::from_slice(&exact(c, fact.run, baseline, layout)?)?;
            compact.validate().map_err(invalid)?;
            message.role = Role::Compaction;
            message.references.push(baseline.clone());
            message.references.push(compact.source_capture);
            if let maka_agent_facts::context::CheckpointContent::Text(text) =
                compact.checkpoint.summary
            {
                message.body = text;
            }
        }
    }
    insert_raw(
        c,
        (&spec.owner, &spec.session_id),
        message,
        transcript_visible(&fact.fact),
        layout,
        visible_receipt,
        &mut fts,
        state.as_deref_mut().and_then(|s| s.replay_packer.as_mut()),
    )?;
    Ok(())
}

fn head(
    c: &Connection,
    spec: &RunSpec,
    sequence: u64,
    layout: MessageLayout,
) -> Result<(), StoreError> {
    let owner = serde_json::to_string(&spec.owner)?;
    let digest: String = match layout {
        MessageLayout::Current => {
            let ns_id = crate::namespace::find_id(c, &owner, &spec.session_id)?
                .ok_or(StoreError::EventConflict)?;
            c.query_row(
                "SELECT prefix_digest FROM agent_session_history WHERE namespace_id=? AND sequence=?",
                params![ns_id, number(sequence)?],
                |r| crate::session_history::read_prefix_digest(r, 0),
            )?
        }
        MessageLayout::LegacyV58OwnerSession | MessageLayout::LegacyV55Folded => c.query_row(
            "SELECT prefix_digest FROM agent_session_history WHERE owner=? AND session=? AND sequence=?",
            params![owner, spec.session_id, number(sequence)?],
            |r| r.get::<_, String>(0),
        )?,
    };
    c.execute(
        "INSERT INTO agent_recall_heads(owner,session,sequence,digest) VALUES(?,?,?,?)
         ON CONFLICT(owner,session) DO UPDATE SET sequence=excluded.sequence,digest=excluded.digest
         WHERE excluded.sequence>=agent_recall_heads.sequence",
        params![owner, spec.session_id, number(sequence)?, digest],
    )?;
    Ok(())
}

pub(crate) fn index_fact_in_batch(
    c: &Connection,
    spec: &RunSpec,
    fact: &RecordedFact,
    sequence: u64,
    preloaded_ref: Option<ContentRef>,
    pending_fts: &mut Vec<PendingFtsOp>,
) -> Result<(), StoreError> {
    index_fact_with_sink(
        c,
        spec,
        fact,
        sequence,
        preloaded_ref,
        MessageLayout::Current,
        None,
        Some(pending_fts),
        &[],
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "fact indexing threads layout, optional rebuild state, and already-indexed queue ordinals"
)]
pub(super) fn index_fact_with_state(
    c: &Connection,
    spec: &RunSpec,
    fact: &RecordedFact,
    sequence: u64,
    preloaded_ref: Option<ContentRef>,
    layout: MessageLayout,
    state: Option<&mut RebuildState>,
    skip_admission_ordinals: &[u64],
) -> Result<(), StoreError> {
    index_fact_with_sink(
        c,
        spec,
        fact,
        sequence,
        preloaded_ref,
        layout,
        state,
        None,
        skip_admission_ordinals,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "fact indexing threads layout, optional rebuild state, FTS batch sink, and queue ordinals"
)]
fn index_fact_with_sink(
    c: &Connection,
    spec: &RunSpec,
    fact: &RecordedFact,
    sequence: u64,
    preloaded_ref: Option<ContentRef>,
    layout: MessageLayout,
    state: Option<&mut RebuildState>,
    pending_fts: Option<&mut Vec<PendingFtsOp>>,
    skip_admission_ordinals: &[u64],
) -> Result<(), StoreError> {
    match project(
        c,
        spec,
        fact,
        sequence,
        preloaded_ref,
        layout,
        state,
        pending_fts,
        skip_admission_ordinals,
    ) {
        Ok(()) => {
            if layout == MessageLayout::Current {
                super::stages::index(c, spec, fact, sequence)?;
            }
        }
        Err(error)
            if matches!(
                error,
                StoreError::Json(_) | StoreError::InvalidTransition(_)
            ) =>
        {
            record_gap(c, spec, sequence, &error)?;
        }
        Err(e) => return Err(e),
    }
    head(c, spec, sequence, layout)
}

fn record_gap(
    c: &Connection,
    spec: &RunSpec,
    sequence: u64,
    error: &StoreError,
) -> Result<(), StoreError> {
    c.execute(
        "INSERT INTO agent_recall_gaps(owner,session,sequence,reason) VALUES(?,?,?,?)
         ON CONFLICT(owner,session,sequence) DO UPDATE SET reason=excluded.reason",
        params![
            serde_json::to_string(&spec.owner)?,
            spec.session_id,
            number(sequence)?,
            error.to_string()
        ],
    )?;
    Ok(())
}

fn queue_source_or_gap<T>(
    c: &Connection,
    spec: &RunSpec,
    sequence: u64,
    result: Result<T, StoreError>,
) -> Result<Option<T>, StoreError> {
    match result {
        Ok(source) => Ok(Some(source)),
        Err(error)
            if matches!(
                &error,
                StoreError::InvalidTransition(_) | StoreError::Json(_)
            ) || matches!(&error, StoreError::Io(e) if matches!(e.kind(), std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof)) =>
        {
            record_gap(c, spec, sequence, &error)?;
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn index_sources_in_batch(
    c: &Connection,
    spec: &RunSpec,
    fact: &RecordedFact,
    sequence: u64,
    index_step_sources: bool,
    pending_fts: &mut Vec<PendingFtsOp>,
) -> Result<(), StoreError> {
    let _ = index_sources_with_layout(
        c,
        spec,
        fact,
        sequence,
        index_step_sources,
        MessageLayout::Current,
        &mut FtsSink::Collect(pending_fts),
        None,
    )?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "source projection threads layout, FTS sink, and optional replay block packer"
)]
fn index_sources_with_layout(
    c: &Connection,
    spec: &RunSpec,
    fact: &RecordedFact,
    sequence: u64,
    index_step_sources: bool,
    layout: MessageLayout,
    fts: &mut FtsSink<'_>,
    mut packer: Option<&mut ReplayPacker>,
) -> Result<Vec<u64>, StoreError> {
    match &fact.fact {
        Fact::RunAdmitted { .. } | Fact::ExternalTaskPrepared { .. } => {}
        Fact::StepPrepared { .. } if index_step_sources => {}
        _ => return Ok(Vec::new()),
    }
    let mut indexed_ordinals = Vec::new();
    // On legacy pre-v60 schemas (migrations 55/60, strictly pre-v62), resolve consumed queue
    // sources directly from agent_queue_events / agent_history_queue_requests / agent_queue_content_pins
    // with the exact same strict validation enforced by session_history::sql::sources.
    if layout != MessageLayout::Current {
        let consumed: Option<(i64, Vec<u8>, String)> = c
            .prepare_cached(
                "SELECT e.revision, b.payload, b.content_sha256
                 FROM agent_queue_events e
                 JOIN contents b ON b.id = e.body_content_id
                 WHERE e.session = ? AND e.id = ?",
            )?
            .query_row(params![spec.session_id, fact.id.to_string()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        if let Some((consumed_revision, ev_bytes, ev_digest)) = consumed {
            crate::session_history::check_bytes(&ev_bytes, &ev_digest)?;
            let event: crate::queue::Event = serde_json::from_slice(&ev_bytes)?;
            let crate::queue::Event::Consumed {
                cut,
                run: consumed_run,
                target,
            } = event
            else {
                return Err(invalid(
                    "source fact references a non-consumption queue event",
                ));
            };
            if consumed_run != fact.run || cut.session != spec.session_id {
                return Err(invalid("queue source consumption changed ownership"));
            }
            for (position, id) in cut.requests.iter().enumerate() {
                let row: Option<(Vec<u8>, String)> = c
                    .prepare_cached(
                        "SELECT b.payload, b.content_sha256
                         FROM agent_history_queue_requests q
                         JOIN agent_queue_events e ON e.session = q.session AND e.revision = q.revision
                         JOIN contents b ON b.id = e.body_content_id
                         WHERE q.session = ? AND q.request = ? AND q.revision < ?
                         ORDER BY q.revision DESC LIMIT 1",
                    )?
                    .query_row(params![spec.session_id, id.0, consumed_revision], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .optional()?;
                let (cmd_bytes, cmd_digest) = row.ok_or_else(|| {
                    invalid("consumed queue snapshot index missing; explicit rebuild required")
                })?;
                crate::session_history::check_bytes(&cmd_bytes, &cmd_digest)?;
                let crate::queue::Event::Command {
                    edit:
                        crate::queue::QueueEdit::Enqueue {
                            request: frozen, ..
                        }
                        | crate::queue::QueueEdit::Update { request: frozen },
                    ..
                } = serde_json::from_slice(&cmd_bytes)?
                else {
                    return Err(invalid(
                        "history queue index does not address an immutable request snapshot",
                    ));
                };
                if frozen.id != *id
                    || frozen.spec.owner != spec.owner
                    || frozen.spec.session_id != spec.session_id
                {
                    return Err(invalid("consumed source belongs to another namespace"));
                }
                match &target {
                    crate::queue::DeliveryTarget::Run => {
                        if !frozen.matches_run_input(spec.clone()) {
                            return Err(invalid(
                                "original Run input differs from consumed request",
                            ));
                        }
                    }
                    crate::queue::DeliveryTarget::Step { step } => {
                        // Deserialize only `steering` so pre-#7115 RequestSpec payloads (whose
                        // `composition` used `systemPrompt`/`tools` instead of `surface`) still
                        // pass strict steering-order validation during cold migrations.
                        #[derive(serde::Deserialize)]
                        struct RequestSteeringOnly {
                            #[serde(default)]
                            steering: Vec<ContentRef>,
                        }
                        let req_bytes: Vec<u8> = c
                            .prepare_cached(
                                "SELECT b.payload
                                 FROM agent_request_specs r
                                 JOIN contents b ON b.id = r.content_id
                                 WHERE r.step = ?1 AND r.run = ?2",
                            )?
                            .query_row(params![step.to_string(), fact.run.to_string()], |r| {
                                r.get(0)
                            })?;
                        let request_spec: RequestSteeringOnly = serde_json::from_slice(&req_bytes)?;
                        if request_spec.steering.get(position) != Some(&frozen.source) {
                            return Err(invalid(
                                "Step steering differs from original consumed source order",
                            ));
                        }
                    }
                    crate::queue::DeliveryTarget::External {
                        task,
                        steering,
                        descriptor,
                    } => {
                        let key = maka_agent_facts::external_steering::ExternalSteeringKey {
                            task: *task,
                            steering: *steering,
                        };
                        let original = crate::external_steering::read_spec_legacy(
                            c, fact.run, &key, descriptor,
                        )?;
                        if original.consume != cut || original.sources.len() != cut.requests.len() {
                            return Err(invalid(
                                "External steering differs from original queue prefix",
                            ));
                        }
                        let source = original
                            .sources
                            .get(position)
                            .ok_or_else(|| invalid("External steering original source missing"))?;
                        if source.request != *id
                            || source.source != frozen.source
                            || source.resources != frozen.resources
                        {
                            return Err(invalid(
                                "External steering source/resources differ from original order",
                            ));
                        }
                    }
                }
                let reference = frozen.source;
                reference.validate().map_err(invalid)?;
                let payload: Option<Vec<u8>> = c
                    .prepare_cached(
                        "SELECT b.payload
                         FROM agent_queue_content_pins p
                         JOIN contents b ON b.id = p.content_id
                         WHERE p.session = ?1 AND p.request = ?2
                           AND b.content_sha256 = ?3 AND length(b.payload) = ?4",
                    )?
                    .query_row(
                        params![
                            spec.session_id,
                            frozen.id.0,
                            reference.digest,
                            number(reference.bytes)?
                        ],
                        |r| r.get(0),
                    )
                    .optional()?;
                let payload = payload.ok_or_else(|| {
                    invalid("content is not retained by this original queue source")
                })?;
                crate::session_history::check_bytes(&payload, &reference.digest)?;
                let message: maka_agent_facts::message::RootSourceMessage =
                    serde_json::from_slice(&payload)?;
                message.validate().map_err(invalid)?;
                let mut indexed = input_message(
                    spec,
                    fact,
                    sequence,
                    position as u64,
                    message.message.message_id,
                    message.message.content,
                    reference,
                );
                indexed.origin = message.message.origin;
                insert(c, spec, fact, indexed, layout, fts, packer.as_deref_mut())?;
                indexed_ordinals.push(position as u64);
            }
        }
        return Ok(indexed_ordinals);
    }
    let cut = crate::session_history::capture_at(c, &spec.owner, &spec.session_id, Some(sequence))?;
    let mut after = None;
    loop {
        let page = crate::session_history::sources_at(
            c,
            &spec.owner,
            &spec.session_id,
            &cut,
            sequence,
            after,
            128,
        );
        let Some(page) = queue_source_or_gap(c, spec, sequence, page)? else {
            break;
        };
        for source in page.sources {
            let reference = source.request.source;
            let message = crate::session_history::source_content_at(
                c,
                &spec.owner,
                &spec.session_id,
                &cut,
                sequence,
                source.position,
                &reference,
            )
            .and_then(|bytes| {
                let message: maka_agent_facts::message::RootSourceMessage =
                    serde_json::from_slice(&bytes)?;
                message.validate().map_err(invalid)?;
                Ok(message)
            });
            let Some(message) = queue_source_or_gap(c, spec, sequence, message)? else {
                continue;
            };
            let mut indexed = input_message(
                spec,
                fact,
                sequence,
                source.position,
                message.message.message_id,
                message.message.content,
                reference,
            );
            indexed.origin = message.message.origin;
            insert(c, spec, fact, indexed, layout, fts, packer.as_deref_mut())?;
            indexed_ordinals.push(source.position);
        }
        if let Some(next) = page.next {
            after = Some(next);
        } else {
            break;
        }
    }
    Ok(indexed_ordinals)
}

pub(super) fn rebuild(
    c: &Connection,
    store: &RecallStore,
    session: &str,
) -> Result<(), StoreError> {
    let owner = store.key()?;
    if crate::cold_archive::thaw_in_tx(c, &owner, session)? == Some(true) {
        return Ok(());
    }
    if let Some(namespace) = crate::namespace::find_id(c, &owner, session)? {
        crate::session_history::rebuild_history_owner(c, &owner, session)?;
        reconcile_orphaned_catalog(c, &owner, session)?;
        rebuild_deferred_session(c, namespace.as_i64(), &owner, session, false)?;
    }
    Ok(())
}

pub(crate) fn migrate_external_effect_observations(c: &Connection) -> Result<(), StoreError> {
    let sessions_sql = "SELECT DISTINCT r.owner, r.session
         FROM (SELECT DISTINCT run FROM agent_external_effects) e
         JOIN agent_run_specs r ON r.run = e.run
         WHERE EXISTS (
           SELECT 1
           FROM agent_session_history h
           JOIN agent_facts f ON f.sequence = h.sequence
           JOIN contents b ON b.id = f.body_content_id
           WHERE h.owner = r.owner
             AND h.session = r.session
             AND h.run = e.run
             AND h.kind = 'external_effect'
             AND h.tool_start = 0
             AND h.result_source = 0
             AND CAST(b.payload AS TEXT)->>'$.fact.event.kind' = 'observed'
             AND CAST(b.payload AS TEXT)->>'$.fact.event.observation.receipt.outcome.kind' = 'unknown'
             AND CAST(b.payload AS TEXT)->>'$.fact.event.observation.receipt.cleanup.kind' = 'confirmed'
         )";
    let sessions: Vec<(String, String)> = c
        .prepare_cached(sessions_sql)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (owner_json, session) in sessions {
        c.execute(
            "DELETE FROM agent_recall_terms WHERE rowid IN(SELECT id FROM agent_recall_messages WHERE owner=? AND session=?)",
            params![owner_json, session],
        )?;
        for table in [
            "agent_recall_messages",
            "agent_recall_heads",
            "agent_recall_gaps",
        ] {
            c.execute(
                &format!("DELETE FROM {table} WHERE owner=? AND session=?"),
                params![owner_json, session],
            )?;
        }
        rebuild_session_rows(
            c,
            &serde_json::from_str(&owner_json)?,
            &owner_json,
            &session,
            MessageLayout::LegacyV55Folded,
            None,
        )?;
    }
    Ok(())
}

fn flush_postings_batch(c: &Connection, postings: &mut Vec<Postings>) -> Result<(), StoreError> {
    if postings.is_empty() {
        return Ok(());
    }
    let mut inserted = Vec::with_capacity(postings.len());
    for posting in postings.drain(..) {
        if posting.insert_meta(c)? {
            inserted.push(posting);
        }
    }
    for posting in inserted {
        posting.insert_terms(c)?;
    }
    Ok(())
}

fn finalize_deferred_session_fts(
    c: &Connection,
    namespace: i64,
    preserve_dialog_through: i64,
    packed_blocks: &[i64],
) -> Result<(), StoreError> {
    let mut postings = Vec::with_capacity(64);
    if !packed_blocks.is_empty() {
        let mut reader = blocks::BlockReader::default();
        let block_sql = format!(
            r#"SELECT d.id, d.block_slot, ({})
               FROM agent_recall_messages d
               WHERE d.block_id = ?1 AND d.block_id IS NOT NULL
                 AND d.internal = 0 AND d.body_bytes > 0
                 AND d.body_ref_sequence IS NULL AND d.role <> '"compaction"'
                 AND NOT EXISTS (SELECT 1 FROM agent_recall_meta m WHERE m.id = d.id)
               ORDER BY d.block_slot"#,
            blocks::DIALOG_PREDICATE_D_SQL
        );
        for &block_id in packed_blocks {
            let block_rows: Vec<(i64, i64, bool)> = c
                .prepare_cached(&block_sql)?
                .query_map([block_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (id, block_slot, dialog) in block_rows {
                let slot = reader.get(c, block_id, block_slot)?;
                postings.push(Postings::new(
                    id,
                    &slot.body,
                    &serde_json::from_str::<Vec<FieldSpan>>(&slot.fields_json)?,
                    dialog,
                )?);
                if postings.len() >= postings.capacity() {
                    flush_postings_batch(c, &mut postings)?;
                }
            }
        }
        flush_postings_batch(c, &mut postings)?;
    }
    let loose_sql = format!(
        r#"WITH loose AS MATERIALIZED (
               SELECT d.id FROM agent_recall_messages d
               WHERE d.namespace_id=?1 AND d.internal=0 AND d.block_id IS NULL
                 AND d.body_bytes>0 AND d.body_ref_sequence IS NULL AND d.role<>'"compaction"'
                 AND (d.id>?2 OR NOT ({}))
                 AND NOT EXISTS (SELECT 1 FROM agent_recall_meta m WHERE m.id = d.id)
               ORDER BY d.id
           )
           SELECT d.id,maka_content_text(d.body,d.body_encoding),
                  maka_content_text(d.fields_json,d.fields_encoding),
                  ({})
           FROM loose CROSS JOIN agent_recall_messages d ON d.id=loose.id"#,
        blocks::DIALOG_PREDICATE_D_SQL,
        blocks::DIALOG_PREDICATE_D_SQL
    );
    let mut read = c.prepare_cached(&loose_sql)?;
    let mut rows = read.query(params![namespace, preserve_dialog_through])?;
    loop {
        while postings.len() < postings.capacity() {
            let Some(row) = rows.next()? else { break };
            postings.push(Postings::new(
                row.get(0)?,
                &row.get::<_, String>(1)?,
                &serde_json::from_str::<Vec<FieldSpan>>(&row.get::<_, String>(2)?)?,
                row.get(3)?,
            )?);
        }
        if postings.is_empty() {
            break;
        }
        flush_postings_batch(c, &mut postings)?;
    }
    blocks::pack_replayed_session(c, namespace, preserve_dialog_through)
}

const TOUCHED_BLOCKS_SQL: &str = "SELECT DISTINCT d.block_id
     FROM temp.recall_replay_stale s
     CROSS JOIN agent_recall_messages d ON d.id = s.id
     WHERE d.block_id IS NOT NULL
     ORDER BY d.block_id";

pub(crate) fn rebuild_deferred_session(
    c: &Connection,
    namespace: i64,
    owner: &str,
    session: &str,
    preserve_dialog: bool,
) -> Result<(), StoreError> {
    let legacy_evidenced = c
        .prepare_cached(
            "SELECT h.fact_id FROM agent_session_history h WHERE h.namespace_id=?1
         AND EXISTS (SELECT 1 FROM agent_recall_legacy_evidenced e WHERE e.fact_id=h.fact_id)",
        )?
        .query_map([namespace], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let active_evidenced = c
        .prepare_cached(
            "SELECT h.fact_id FROM agent_session_history h WHERE h.namespace_id=?1
         AND EXISTS (SELECT 1 FROM agent_memory_evidence e INDEXED BY agent_memory_evidence_address
                     WHERE e.namespace=?2
                       AND CAST(json_extract(e.source, '$.reference.factId') AS TEXT)=h.fact_id
                       AND json_extract(e.source, '$.kind')='conversation')",
        )?
        .query_map(params![namespace, owner], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let terminal_runs: HashSet<String> = c
        .prepare_cached(
            "SELECT run FROM agent_runs WHERE owner=?1 AND session=?2 AND terminal IS NOT NULL",
        )?
        .query_map(params![owner, session], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut state = RebuildState::new_deferred_fts(legacy_evidenced, active_evidenced);
    state.fts_mode = FtsMode::Replay { preserve_dialog };
    state.enable_replay_packer(namespace, terminal_runs);
    let preserve_dialog_through = if preserve_dialog {
        c.query_row(
            "SELECT COALESCE(MAX(id),0) FROM agent_recall_messages",
            [],
            |r| r.get(0),
        )?
    } else {
        0
    };
    let tool_only = preserve_dialog
        && !needs_catch_up_session(c, owner, session, None)?
        && !c.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_recall_gaps WHERE owner=?1 AND session=?2)
                 OR EXISTS(SELECT 1 FROM agent_recall_external_segments WHERE namespace_id=?3 AND sealed=0)",
            params![owner, session, namespace],
            |r| r.get::<_, bool>(0),
        )?;
    let stale_filter = if !preserve_dialog {
        String::new()
    } else if tool_only {
        format!("AND role NOT IN ({})", blocks::DIALOG_ROLES_SQL)
    } else {
        format!("AND NOT ({})", blocks::DIALOG_PREDICATE_SQL)
    };
    c.execute_batch("CREATE TEMP TABLE IF NOT EXISTS recall_replay_stale(id INTEGER PRIMARY KEY)")?;
    c.execute(
        &format!("INSERT INTO temp.recall_replay_stale SELECT id FROM agent_recall_messages WHERE namespace_id=? {stale_filter}"),
        [namespace],
    )?;
    // Force SQLite to drive from the small temp table instead of scanning the global
    // agent_recall_messages_block partial index across every namespace.
    let touched_blocks: Vec<i64> = c
        .prepare_cached(TOUCHED_BLOCKS_SQL)?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    c.execute(
        "DELETE FROM agent_recall_meta WHERE id IN (SELECT id FROM temp.recall_replay_stale)",
        [],
    )?;
    c.execute(
        "DELETE FROM agent_recall_tool_stages WHERE id IN (SELECT id FROM temp.recall_replay_stale)",
        [],
    )?;
    if !tool_only {
        for table in ["agent_recall_heads", "agent_recall_gaps"] {
            c.execute(
                &format!("DELETE FROM {table} WHERE owner=? AND session=?"),
                params![owner, session],
            )?;
        }
        c.execute(
            "DELETE FROM agent_recall_external_segments WHERE namespace_id=?",
            [namespace],
        )?;
    }
    if preserve_dialog {
        c.execute(
            "DELETE FROM agent_recall_meta WHERE ns_id=?1
             AND NOT EXISTS(SELECT 1 FROM agent_recall_messages m WHERE m.id=agent_recall_meta.id)",
            [namespace],
        )?;
        c.execute(
            "DELETE FROM agent_recall_tool_stages WHERE namespace_id=?1
             AND NOT EXISTS(SELECT 1 FROM agent_recall_messages m WHERE m.id=agent_recall_tool_stages.id)",
            [namespace],
        )?;
    } else {
        c.execute("DELETE FROM agent_recall_meta WHERE ns_id=?", [namespace])?;
        c.execute(
            "DELETE FROM agent_recall_tool_stages WHERE namespace_id=?",
            [namespace],
        )?;
    }
    rebuild_session_rows_filtered(
        c,
        &serde_json::from_str(owner)?,
        owner,
        session,
        MessageLayout::Current,
        tool_only,
        Some(&mut state),
    )?;
    c.execute(
        "DELETE FROM agent_recall_messages WHERE id IN (SELECT id FROM temp.recall_replay_stale)",
        [],
    )?;
    c.execute("DELETE FROM temp.recall_replay_stale", [])?;
    let mut packer = state
        .replay_packer
        .take()
        .expect("replay packer enabled for deferred session rebuild");
    packer.drain_pending_mutable(c)?;
    if !touched_blocks.is_empty() {
        let mut reader = blocks::BlockReader::default();
        let surviving_sql = format!(
            "SELECT id, run, block_slot, ({})
             FROM agent_recall_messages
             WHERE block_id = ?1 AND block_id IS NOT NULL
             ORDER BY block_slot",
            blocks::DIALOG_PREDICATE_SQL
        );
        for old_block_id in touched_blocks {
            let surviving: Vec<(i64, String, i64, bool)> = c
                .prepare_cached(&surviving_sql)?
                .query_map([old_block_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            for (id, run, block_slot, dialog) in surviving {
                let slot = reader.slot(c, old_block_id, block_slot)?;
                packer.push(c, id, &run, dialog, slot)?;
            }
        }
    }
    packer.flush_all(c)?;
    c.execute(
        "DELETE FROM agent_recall_blocks WHERE namespace_id=? AND NOT EXISTS
         (SELECT 1 FROM agent_recall_messages WHERE block_id=agent_recall_blocks.id AND block_id IS NOT NULL)",
        [namespace],
    )?;
    finalize_deferred_session_fts(c, namespace, preserve_dialog_through, &packer.new_blocks)
}

pub(super) fn rebuild_session_rows(
    c: &Connection,
    expected_owner: &RunOwner,
    owner: &str,
    session: &str,
    layout: MessageLayout,
    state: Option<&mut RebuildState>,
) -> Result<(), StoreError> {
    rebuild_session_rows_filtered(c, expected_owner, owner, session, layout, false, state)
}

fn rebuild_session_rows_filtered(
    c: &Connection,
    expected_owner: &RunOwner,
    owner: &str,
    session: &str,
    layout: MessageLayout,
    tool_only: bool,
    mut state: Option<&mut RebuildState>,
) -> Result<(), StoreError> {
    let current_ns = match layout {
        MessageLayout::Current => crate::namespace::find_id(c, owner, session)?,
        MessageLayout::LegacyV58OwnerSession | MessageLayout::LegacyV55Folded => None,
    };
    if layout == MessageLayout::Current && current_ns.is_none() {
        return Ok(());
    }
    let fts_mode = if layout == MessageLayout::LegacyV55Folded {
        FtsMode::Deferred
    } else {
        state
            .as_deref()
            .map_or(FtsMode::Immediate, RebuildState::fts_mode)
    };
    let mut after = 0i64;
    let mut cached_spec: Option<(i64, RunSpec)> = None;
    loop {
        let headers: Vec<(i64, i64, String, Vec<u8>, String, String)> = match current_ns {
            Some(ns_id) => {
                let sql = if tool_only {
                    "SELECT h.sequence, r.spec_content_id, b.content_sha256,
                            CASE WHEN h.kind = 'run_terminated' THEN X''
                                 ELSE maka_content_bytes(b.payload, b.encoding) END,
                            h.kind, h.run
                     FROM agent_session_history h
                     JOIN agent_facts f ON f.sequence = h.sequence
                     JOIN agent_run_specs r ON r.run = h.run
                     JOIN contents b ON b.id = f.body_content_id
                     WHERE h.namespace_id = ? AND h.sequence > ?
                       AND (h.tool_use_id IS NOT NULL
                            OR h.kind IN ('cell', 'context_compacted', 'run_terminated'))
                     ORDER BY h.sequence
                     LIMIT 256"
                } else {
                    "SELECT h.sequence, r.spec_content_id, b.content_sha256,
                            maka_content_bytes(b.payload, b.encoding),
                            h.kind, h.run
                     FROM agent_session_history h
                     JOIN agent_facts f ON f.sequence = h.sequence
                     JOIN agent_run_specs r ON r.run = h.run
                     JOIN contents b ON b.id = f.body_content_id
                     WHERE h.namespace_id = ? AND h.sequence > ?
                     ORDER BY h.sequence
                     LIMIT 256"
                };
                c.prepare_cached(sql)?
                    .query_map(params![ns_id, after], |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    })?
                    .collect::<Result<_, _>>()?
            }
            None => c
                .prepare_cached(
                    "SELECT h.sequence, r.spec_content_id, b.content_sha256, b.payload, h.kind, h.run
                     FROM agent_session_history h
                     JOIN agent_facts f ON f.sequence = h.sequence
                     JOIN agent_run_specs r ON r.run = h.run
                     JOIN contents b ON b.id = f.body_content_id
                     WHERE h.owner = ? AND h.session = ? AND h.sequence > ?
                     ORDER BY h.sequence
                     LIMIT 256",
                )?
                .query_map(params![owner, session, after], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                })?
                .collect::<Result<_, _>>()?,
        };
        if headers.is_empty() {
            break;
        }
        for (sequence, spec_id, digest, bytes, kind, run) in headers {
            if tool_only && kind == "run_terminated" {
                if let Some(rebuild_state) = state.as_deref_mut() {
                    rebuild_state.flush_replay_run(c, &run)?;
                }
                after = sequence;
                continue;
            }
            if cached_spec.as_ref().is_none_or(|(id, _)| *id != spec_id) {
                let spec_bytes: Vec<u8> = c.query_row(
                    if layout == MessageLayout::Current {
                        "SELECT maka_content_bytes(payload, encoding) FROM contents WHERE id=?"
                    } else {
                        "SELECT payload FROM contents WHERE id=?"
                    },
                    [spec_id],
                    |r| r.get(0),
                )?;
                let spec: RunSpec = serde_json::from_slice(&spec_bytes)?;
                if &spec.owner != expected_owner || spec.session_id != session {
                    return Err(StoreError::EventConflict);
                }
                cached_spec = Some((spec_id, spec));
            }
            let spec = &cached_spec.as_ref().expect("loaded canonical RunSpec").1;
            let body_ref = ContentRef {
                digest,
                bytes: u64::try_from(bytes.len())
                    .map_err(|_| invalid("Recall fact payload exceeds u64"))?,
            };
            let fact: RecordedFact = serde_json::from_slice(&bytes)?;
            let seq_u64 = unsigned(sequence)?;
            if !tool_only && matches!(fact.fact, Fact::RunAdmitted { .. }) {
                let skip_ordinals = index_sources_with_layout(
                    c,
                    spec,
                    &fact,
                    seq_u64,
                    true,
                    layout,
                    &mut FtsSink::from_mode(fts_mode),
                    state.as_deref_mut().and_then(|s| s.replay_packer.as_mut()),
                )?;
                index_fact_with_state(
                    c,
                    spec,
                    &fact,
                    seq_u64,
                    Some(body_ref),
                    layout,
                    state.as_deref_mut(),
                    &skip_ordinals,
                )?;
            } else {
                index_fact_with_state(
                    c,
                    spec,
                    &fact,
                    seq_u64,
                    Some(body_ref),
                    layout,
                    state.as_deref_mut(),
                    &[],
                )?;
                if !tool_only {
                    let _ = index_sources_with_layout(
                        c,
                        spec,
                        &fact,
                        seq_u64,
                        true,
                        layout,
                        &mut FtsSink::from_mode(fts_mode),
                        state.as_deref_mut().and_then(|s| s.replay_packer.as_mut()),
                    )?;
                }
            }
            after = sequence;
        }
    }
    if let Some(rebuild_state) = state {
        rebuild_state.flush_open_deltas(c, expected_owner, session, layout)?;
    }
    Ok(())
}

/// Fast read-only check: returns true when a session has authoritative
/// session-history facts past its durable `agent_recall_heads` watermark
/// (bounded by `through` when provided), or has an out-of-range watermark.
pub(crate) const NEEDS_CATCH_UP_LATEST_SQL: &str =
    "SELECT MAX(sequence) FROM agent_session_history WHERE namespace_id=?";

fn session_has_recall_state(
    c: &Connection,
    owner: &str,
    session: &str,
    ns_id: crate::namespace::NamespaceId,
) -> Result<bool, StoreError> {
    Ok(c.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM agent_recall_heads WHERE owner=?1 AND session=?2)
            OR EXISTS(SELECT 1 FROM agent_recall_messages WHERE namespace_id=?3)
            OR EXISTS(SELECT 1 FROM agent_recall_gaps WHERE owner=?1 AND session=?2)
            OR EXISTS(SELECT 1 FROM agent_recall_blocks WHERE namespace_id=?3)
            OR EXISTS(SELECT 1 FROM agent_recall_external_segments WHERE namespace_id=?3)
            OR EXISTS(SELECT 1 FROM agent_recall_meta WHERE ns_id=?3)
            OR EXISTS(SELECT 1 FROM agent_recall_tool_stages WHERE namespace_id=?3)",
    )?
    .query_row(params![owner, session, ns_id], |r| r.get(0))?)
}

fn stale_empty_history_needs_repair(
    c: &Connection,
    owner: &str,
    session: &str,
    ns_id: crate::namespace::NamespaceId,
) -> Result<bool, StoreError> {
    if crate::cold_archive::is_archived_sync(c, owner, session)? {
        return Ok(false);
    }
    if session_has_recall_state(c, owner, session, ns_id)? {
        return Ok(true);
    }
    if crate::session_history::session_has_facts(c, owner, session)? {
        return Ok(true);
    }
    Ok(c.prepare_cached(
        "SELECT EXISTS(
           SELECT 1 FROM agent_catalog_sessions c
           WHERE c.owner=?1 AND c.session=?2
             AND (c.last_sequence<>0 OR c.terminal_sequence<>0)
             AND NOT EXISTS(
               SELECT 1 FROM agent_rooms room
               WHERE room.owner=?1 AND room.session=?2
             )
         )",
    )?
    .query_row(params![owner, session], |r| r.get(0))?)
}

pub(crate) fn rebuild_owner_session(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<(), StoreError> {
    crate::session_history::rebuild_history_owner(c, owner, session)?;
    rebuild_owner_session_repaired(c, owner, session)
}

pub(crate) fn rebuild_owner_session_repaired(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<(), StoreError> {
    let Some(ns_id) = crate::namespace::find_id(c, owner, session)? else {
        return Ok(());
    };
    rebuild_deferred_session(c, ns_id.as_i64(), owner, session, false)
}

pub(crate) fn reconcile_orphaned_catalog(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<bool, StoreError> {
    let cleared = c
        .prepare_cached(
            "UPDATE agent_catalog_sessions
             SET last_sequence=0, terminal_sequence=0
             WHERE owner=?1 AND session=?2
               AND (last_sequence<>0 OR terminal_sequence<>0)
               AND NOT EXISTS(
                 SELECT 1 FROM agent_rooms room
                 WHERE room.owner=?1 AND room.session=?2
               )
               AND NOT EXISTS(
                 SELECT 1 FROM agent_session_history h
                 JOIN agent_namespaces ns ON ns.id=h.namespace_id
                 WHERE ns.owner=?1 AND ns.session=?2
               )
               AND NOT EXISTS(
                 SELECT 1 FROM agent_facts f
                 JOIN agent_run_specs sp ON sp.run=f.run
                 WHERE sp.owner=?1 AND sp.session=?2
               )",
        )?
        .execute(params![owner, session])?;
    let changed = c
        .prepare_cached(
            "UPDATE agent_catalog_sessions
             SET last_sequence=COALESCE(
                   (SELECT MAX(h.sequence) FROM agent_session_history h
                    JOIN agent_namespaces ns ON ns.id=h.namespace_id
                    WHERE ns.owner=?1 AND ns.session=?2),
                   0
                 ),
                 terminal_sequence=MAX(
                   terminal_sequence,
                   COALESCE(
                     (SELECT MAX(h.sequence) FROM agent_session_history h
                      JOIN agent_namespaces ns ON ns.id=h.namespace_id
                      WHERE ns.owner=?1 AND ns.session=?2
                        AND h.kind='run_terminated'
                        AND NOT EXISTS(
                          SELECT 1 FROM agent_session_history ha
                          WHERE ha.namespace_id=h.namespace_id
                            AND ha.run=h.run AND ha.historical=1
                        )),
                     0
                   )
                 )
             WHERE owner=?1 AND session=?2
               AND NOT EXISTS(
                 SELECT 1 FROM agent_rooms room
                 WHERE room.owner=?1 AND room.session=?2
               )
               AND (
                 last_sequence <> COALESCE(
                   (SELECT MAX(h.sequence) FROM agent_session_history h
                    JOIN agent_namespaces ns ON ns.id=h.namespace_id
                    WHERE ns.owner=?1 AND ns.session=?2),
                   0
                 )
                 OR terminal_sequence < COALESCE(
                   (SELECT MAX(h.sequence) FROM agent_session_history h
                    JOIN agent_namespaces ns ON ns.id=h.namespace_id
                    WHERE ns.owner=?1 AND ns.session=?2
                      AND h.kind='run_terminated'
                      AND NOT EXISTS(
                        SELECT 1 FROM agent_session_history ha
                        WHERE ha.namespace_id=h.namespace_id
                          AND ha.run=h.run AND ha.historical=1
                      )),
                   0
                 )
               )",
        )?
        .execute(params![owner, session])?;
    Ok(cleared > 0 || changed > 0)
}

fn resolve_stale_empty_history(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<bool, CatchUpError> {
    if crate::cold_archive::is_archived_sync(c, owner, session)? {
        return Ok(false);
    }
    let ns_id = crate::namespace::find_id(c, owner, session)?.ok_or(StoreError::SessionNotFound)?;
    if crate::session_history::session_has_facts(c, owner, session)? {
        return Err(CatchUpDivergence::HistoryIncomplete.into());
    }
    let catalog_changed = reconcile_orphaned_catalog(c, owner, session)?;
    if !session_has_recall_state(c, owner, session, ns_id)? {
        return Ok(catalog_changed);
    }
    rebuild_owner_session(c, owner, session)?;
    Ok(true)
}

static NEEDS_CATCH_UP_HEAD_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT rh.sequence, rh.digest,
                (SELECT {} FROM agent_session_history h
                 WHERE h.namespace_id=?1 AND h.sequence=rh.sequence)
         FROM agent_recall_heads rh
         WHERE rh.owner=?2 AND rh.session=?3",
        super::HISTORY_PREFIX_DIGEST_SQL
    )
});

pub(crate) fn needs_catch_up_session(
    c: &Connection,
    owner: &str,
    session: &str,
    through: Option<u64>,
) -> Result<bool, StoreError> {
    let Some(ns_id) = crate::namespace::find_id(c, owner, session)? else {
        return Ok(false);
    };
    if !crate::cold_archive::is_archived_sync(c, owner, session)?
        && crate::session_history::history_missing_tail(c, owner, session)?
    {
        return Ok(true);
    }
    let latest: Option<i64> = c
        .prepare_cached(NEEDS_CATCH_UP_LATEST_SQL)?
        .query_row([ns_id], |r| r.get(0))?;
    let Some(latest) = latest else {
        return stale_empty_history_needs_repair(c, owner, session, ns_id);
    };
    let target = match through {
        Some(0) => 0,
        Some(t) => number(t)?.min(latest),
        None => latest,
    };
    let indexed: Option<(i64, String, Option<String>)> = c
        .prepare_cached(NEEDS_CATCH_UP_HEAD_SQL.as_str())?
        .query_row(params![ns_id, owner, session], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    Ok(match indexed {
        None => target > 0 || session_has_recall_state(c, owner, session, ns_id)?,
        Some((seq, digest, expected)) => {
            seq < 0 || seq > latest || seq < target || expected.as_deref() != Some(digest.as_str())
        }
    })
}

pub(crate) fn needs_history_repair(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<bool, StoreError> {
    if crate::cold_archive::is_archived_sync(c, owner, session)? {
        return Ok(false);
    }
    crate::session_history::history_projection_corrupt(c, owner, session)
}

pub(crate) const HISTORY_MISSING_TAIL_SQL: &str = "EXISTS(
  SELECT 1 FROM agent_facts f
  JOIN agent_run_specs sp ON sp.run=f.run
  WHERE sp.owner=ns.owner AND sp.session=ns.session
    AND f.sequence > COALESCE(
      (SELECT MAX(h.sequence) FROM agent_session_history h WHERE h.namespace_id=ns.id),
      0
    )
)";

pub(crate) const HISTORY_PROJECTION_DIVERGENCE_SQL: &str = "EXISTS(
  SELECT 1 FROM agent_facts f
  JOIN agent_run_specs sp ON sp.run=f.run
  LEFT JOIN agent_session_history h ON h.sequence=f.sequence AND h.namespace_id=ns.id
  WHERE sp.owner=ns.owner AND sp.session=ns.session AND h.sequence IS NULL
)";

pub(crate) fn owner_lagging_predicate() -> String {
    format!(
        "NOT EXISTS(SELECT 1 FROM agent_session_archives a WHERE a.namespace_id=ns.id)
         AND (
           COALESCE(rh.sequence, 0) <> COALESCE(
             (SELECT MAX(sequence) FROM agent_session_history h WHERE h.namespace_id=ns.id),
             0
           )
           OR (
             rh.sequence IS NOT NULL
             AND rh.digest IS NOT COALESCE(
               (SELECT {} FROM agent_session_history h
                WHERE h.namespace_id=ns.id AND h.sequence=rh.sequence),
               ''
             )
           )
           OR (
             NOT EXISTS(
               SELECT 1 FROM agent_rooms room
               WHERE room.owner=ns.owner AND room.session=ns.session
             )
             AND EXISTS(
               SELECT 1 FROM agent_catalog_sessions c
               WHERE c.owner=ns.owner AND c.session=ns.session
                 AND (
                   c.last_sequence <> COALESCE(
                     (SELECT MAX(h.sequence) FROM agent_session_history h WHERE h.namespace_id=ns.id),
                     0
                   )
                   OR (
                     NOT EXISTS(SELECT 1 FROM agent_session_history h WHERE h.namespace_id=ns.id)
                     AND c.terminal_sequence <> 0
                   )
                 )
             )
           )
           OR {}
           OR {}
           OR (
             NOT EXISTS(SELECT 1 FROM agent_session_history h WHERE h.namespace_id=ns.id)
             AND (
               rh.sequence IS NOT NULL
               OR EXISTS(SELECT 1 FROM agent_recall_messages m WHERE m.namespace_id=ns.id)
               OR EXISTS(SELECT 1 FROM agent_recall_gaps g WHERE g.owner=ns.owner AND g.session=ns.session)
               OR EXISTS(SELECT 1 FROM agent_recall_blocks b WHERE b.namespace_id=ns.id)
               OR EXISTS(SELECT 1 FROM agent_recall_external_segments e WHERE e.namespace_id=ns.id)
               OR EXISTS(SELECT 1 FROM agent_recall_meta meta WHERE meta.ns_id=ns.id)
               OR EXISTS(SELECT 1 FROM agent_recall_tool_stages stage WHERE stage.namespace_id=ns.id)
               OR EXISTS(
                 SELECT 1 FROM agent_run_specs sp JOIN agent_facts f ON f.run=sp.run
                 WHERE sp.owner=ns.owner AND sp.session=ns.session
               )
             )
           )
         )",
        super::HISTORY_PREFIX_DIGEST_SQL,
        HISTORY_PROJECTION_DIVERGENCE_SQL,
        HISTORY_MISSING_TAIL_SQL
    )
}

static OWNER_LAGGING_PREDICATE: LazyLock<String> = LazyLock::new(owner_lagging_predicate);

static NEEDS_CATCH_UP_OWNER_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT EXISTS(
            SELECT 1
            FROM agent_namespaces ns
            LEFT JOIN agent_recall_heads rh ON rh.owner=ns.owner AND rh.session=ns.session
            WHERE ns.owner=?1 AND {}
        )",
        OWNER_LAGGING_PREDICATE.as_str()
    )
});

static OWNER_LAGGING_SESSION_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT ns.session
         FROM agent_namespaces ns
         LEFT JOIN agent_recall_heads rh ON rh.owner=ns.owner AND rh.session=ns.session
         WHERE ns.owner=?1 AND {}
         ORDER BY ns.id
         LIMIT 2",
        OWNER_LAGGING_PREDICATE.as_str()
    )
});

fn owner_history_chain_corrupt_session(
    c: &Connection,
    owner: &str,
) -> Result<Option<String>, StoreError> {
    let mut stmt = c.prepare_cached(
        "SELECT ns.session FROM agent_namespaces ns
         WHERE ns.owner=?1
           AND EXISTS(SELECT 1 FROM agent_session_history h WHERE h.namespace_id=ns.id)
         ORDER BY ns.id",
    )?;
    let mut rows = stmt.query([owner])?;
    while let Some(row) = rows.next()? {
        let session: String = row.get(0)?;
        if crate::session_history::history_chain_corrupt(c, owner, &session)? {
            return Ok(Some(session));
        }
    }
    Ok(None)
}

pub(crate) fn needs_catch_up_owner(c: &Connection, owner: &str) -> Result<bool, StoreError> {
    let lagging: bool = c
        .prepare_cached(NEEDS_CATCH_UP_OWNER_SQL.as_str())?
        .query_row([owner], |r| r.get(0))?;
    if lagging {
        return Ok(true);
    }
    Ok(owner_history_chain_corrupt_session(c, owner)?.is_some())
}

/// Bound per-transaction Recall catch-up work so a cold projection yields the
/// shared SQLite writer between small batches (~5-8 ms per 64 facts) instead of
/// holding the WAL write lock across thousands of facts and starving concurrent
/// session writes such as Stop.
pub(crate) const CATCH_UP_BATCH_LIMIT: usize = 64;

pub(crate) struct CatchUpStep {
    pub changed: bool,
    pub has_more: bool,
    pub history_repaired: bool,
    pub changed_session: Option<String>,
}

/// Why a durable Recall watermark can no longer be trusted against canonical history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CatchUpDivergence {
    HeadOutOfRange,
    DigestMismatch,
    OrphanMessages,
    HistoryIncomplete,
}

impl CatchUpDivergence {
    fn message(self) -> &'static str {
        match self {
            Self::HeadOutOfRange => "Recall head is outside canonical history; rebuild required",
            Self::DigestMismatch => "Recall head digest mismatch; rebuild required",
            Self::OrphanMessages => "Recall state exists without head; rebuild required",
            Self::HistoryIncomplete => {
                "canonical session history is incomplete; history repair required"
            }
        }
    }

    pub(crate) fn kind(self) -> &'static str {
        match self {
            Self::HeadOutOfRange => "head out of range",
            Self::DigestMismatch => "digest mismatch",
            Self::OrphanMessages => "orphan messages",
            Self::HistoryIncomplete => "history incomplete",
        }
    }
}

pub(crate) enum SessionState {
    Healthy,
    Lagging,
    Diverged,
    HistoryIncomplete,
    HistoryCorrupt,
}

pub(crate) fn session_state(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<SessionState, StoreError> {
    let Some(ns_id) = crate::namespace::find_id(c, owner, session)? else {
        return Ok(SessionState::Healthy);
    };
    let archived = crate::cold_archive::is_archived_sync(c, owner, session)?;
    if !archived && crate::session_history::history_incomplete(c, owner, session)? {
        return Ok(SessionState::HistoryIncomplete);
    }
    if !archived && crate::session_history::history_chain_corrupt(c, owner, session)? {
        return Ok(SessionState::HistoryCorrupt);
    }
    let latest: Option<i64> = c
        .prepare_cached(NEEDS_CATCH_UP_LATEST_SQL)?
        .query_row([ns_id], |r| r.get(0))?;
    let Some(latest) = latest else {
        if archived {
            return Ok(SessionState::Healthy);
        }
        return Ok(if session_has_recall_state(c, owner, session, ns_id)? {
            SessionState::Diverged
        } else {
            SessionState::Healthy
        });
    };
    let head_row: Option<(i64, String)> = c
        .prepare_cached(
            "SELECT sequence, digest FROM agent_recall_heads WHERE owner=?1 AND session=?2",
        )?
        .query_row(params![owner, session], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((seq, digest)) = head_row else {
        return Ok(if session_has_recall_state(c, owner, session, ns_id)? {
            SessionState::Diverged
        } else if latest > 0 {
            SessionState::Lagging
        } else {
            SessionState::Healthy
        });
    };
    if seq < 0 || seq > latest {
        return Ok(SessionState::Diverged);
    }
    let expected: Option<String> = c
        .prepare_cached(
            "SELECT prefix_digest FROM agent_session_history WHERE namespace_id=?1 AND sequence=?2",
        )?
        .query_row(params![ns_id, seq], |r| {
            crate::session_history::read_prefix_digest(r, 0)
        })
        .optional()?;
    if expected.as_deref() != Some(digest.as_str()) {
        return Ok(SessionState::Diverged);
    }
    Ok(if seq < latest {
        SessionState::Lagging
    } else {
        SessionState::Healthy
    })
}

pub(crate) enum CatchUpError {
    Store(StoreError),
    Diverged(CatchUpDivergence),
}

impl CatchUpError {
    pub(crate) fn into_store(self) -> StoreError {
        match self {
            Self::Store(error) => error,
            Self::Diverged(divergence) => invalid(divergence.message()),
        }
    }
}

impl From<StoreError> for CatchUpError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<rusqlite::Error> for CatchUpError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.into())
    }
}

impl From<serde_json::Error> for CatchUpError {
    fn from(error: serde_json::Error) -> Self {
        Self::Store(error.into())
    }
}

impl From<CatchUpDivergence> for CatchUpError {
    fn from(divergence: CatchUpDivergence) -> Self {
        Self::Diverged(divergence)
    }
}

fn catch_up_session_inner(
    c: &Connection,
    expected_owner: &RunOwner,
    owner: &str,
    session: &str,
    through: Option<u64>,
    batch_limit: Option<usize>,
) -> Result<CatchUpStep, CatchUpError> {
    let empty = || CatchUpStep {
        changed: false,
        has_more: false,
        history_repaired: false,
        changed_session: None,
    };
    let Some(ns_id) = crate::namespace::find_id(c, owner, session)? else {
        return Ok(empty());
    };
    let latest: Option<i64> = c
        .prepare_cached(NEEDS_CATCH_UP_LATEST_SQL)?
        .query_row([ns_id], |r| r.get(0))?;
    let latest = match latest {
        Some(latest) => latest,
        None => {
            let changed = resolve_stale_empty_history(c, owner, session)?;
            return Ok(CatchUpStep {
                changed,
                has_more: false,
                history_repaired: false,
                changed_session: changed.then(|| session.to_owned()),
            });
        }
    };
    let stop_at = match through {
        Some(t) => number(t)?.min(latest),
        None => latest,
    };
    let head_row: Option<(i64, String)> = c
        .prepare_cached(
            "SELECT sequence, digest FROM agent_recall_heads WHERE owner=? AND session=?",
        )?
        .query_row(params![owner, session], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let mut previous_prefix = match &head_row {
        Some((_, digest)) => digest.clone(),
        None => crate::session_history::seed(expected_owner, session)?,
    };
    let mut after = match head_row {
        Some((seq, digest)) => {
            if seq > latest || seq < 0 {
                return Err(CatchUpDivergence::HeadOutOfRange.into());
            }
            let expected_digest: Option<String> = c
                .prepare_cached(
                    "SELECT prefix_digest FROM agent_session_history WHERE namespace_id=? AND sequence=?",
                )?
                .query_row(params![ns_id, seq], |r| {
                    Ok(crate::session_history::decode_prefix_digest_value(
                        r.get_ref(0)?,
                    ))
                })
                .optional()?
                .flatten();
            if expected_digest.as_deref() != Some(digest.as_str()) {
                return Err(CatchUpDivergence::DigestMismatch.into());
            }
            if seq >= stop_at {
                return Ok(empty());
            }
            seq
        }
        None => {
            if session_has_recall_state(c, owner, session, ns_id)? {
                return Err(CatchUpDivergence::OrphanMessages.into());
            }
            if stop_at == 0 {
                return Ok(empty());
            }
            0
        }
    };
    let page_limit = i64::try_from(batch_limit.unwrap_or(256))
        .map_err(|_| invalid("Recall catch-up batch limit exceeds SQLite range"))?;
    let mut cached_spec: Option<(i64, RunSpec)> = None;
    let mut pending_fts = Vec::new();
    let mut any = false;
    let mut exhausted = false;
    loop {
        let headers: Vec<(i64, i64, String, Vec<u8>, Option<String>)> = c
            .prepare_cached(
                "SELECT h.sequence, r.spec_content_id, b.content_sha256, maka_content_bytes(b.payload, b.encoding), h.prefix_digest
                 FROM agent_session_history h
                 JOIN agent_facts f ON f.sequence = h.sequence
                 JOIN agent_run_specs r ON r.run = h.run
                 JOIN contents b ON b.id = f.body_content_id
                 WHERE h.namespace_id = ? AND h.sequence > ? AND h.sequence <= ?
                 ORDER BY h.sequence
                 LIMIT ?",
            )?
            .query_map(params![ns_id, after, stop_at, page_limit], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    crate::session_history::decode_prefix_digest_value(r.get_ref(4)?),
                ))
            })?
            .collect::<Result<_, _>>()?;
        if headers.is_empty() {
            exhausted = true;
            break;
        }
        for (sequence, spec_id, digest, bytes, stored_prefix) in headers {
            let seq_u64 = unsigned(sequence)?;
            let Some(stored_prefix) = stored_prefix else {
                return Err(CatchUpDivergence::HistoryIncomplete.into());
            };
            if crate::session_history::chain(&previous_prefix, seq_u64, &digest)? != stored_prefix {
                return Err(CatchUpDivergence::HistoryIncomplete.into());
            }
            if cached_spec.as_ref().is_none_or(|(id, _)| *id != spec_id) {
                let spec_bytes: Vec<u8> = c
                    .prepare_cached(
                        "SELECT maka_content_bytes(payload, encoding) FROM contents WHERE id=?",
                    )?
                    .query_row([spec_id], |r| r.get(0))?;
                let spec: RunSpec = serde_json::from_slice(&spec_bytes)?;
                if &spec.owner != expected_owner || spec.session_id != session {
                    return Err(StoreError::EventConflict.into());
                }
                cached_spec = Some((spec_id, spec));
            }
            let spec = &cached_spec.as_ref().expect("loaded canonical RunSpec").1;
            let body_ref = ContentRef {
                digest,
                bytes: u64::try_from(bytes.len())
                    .map_err(|_| invalid("Recall fact payload exceeds u64"))?,
            };
            let fact: RecordedFact = serde_json::from_slice(&bytes)?;
            index_fact_in_batch(c, spec, &fact, seq_u64, Some(body_ref), &mut pending_fts)?;
            let index_step_sources = matches!(fact.fact, Fact::StepPrepared { .. })
                && c.prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM agent_queue_events WHERE session=? AND id=?)",
                )?
                .query_row(params![spec.session_id, fact.id.to_string()], |r| {
                    r.get::<_, bool>(0)
                })?;
            index_sources_in_batch(
                c,
                spec,
                &fact,
                seq_u64,
                index_step_sources,
                &mut pending_fts,
            )?;
            after = sequence;
            previous_prefix = stored_prefix;
            any = true;
        }
        if batch_limit.is_some() {
            break;
        }
    }
    flush_pending_fts(c, &mut pending_fts)?;
    Ok(CatchUpStep {
        changed: any,
        has_more: !exhausted && after < stop_at,
        history_repaired: false,
        changed_session: None,
    })
}

/// Incrementally project all remaining authoritative facts past `agent_recall_heads`
/// for one session within an existing write transaction.
pub(crate) fn catch_up_session(
    c: &Connection,
    expected_owner: &RunOwner,
    owner: &str,
    session: &str,
) -> Result<bool, StoreError> {
    if crate::cold_archive::is_archived_sync(c, owner, session)? {
        return Ok(false);
    }
    if crate::session_history::repair_history(c, expected_owner, session)? {
        rebuild_owner_session_repaired(c, owner, session)?;
        reconcile_orphaned_catalog(c, owner, session)?;
        return Ok(true);
    }
    match catch_up_session_inner(c, expected_owner, owner, session, None, None) {
        Ok(step) => {
            if crate::session_history::history_incomplete(c, owner, session)? {
                let repaired =
                    crate::session_history::repair_history_incomplete(c, expected_owner, session)?;
                if repaired {
                    rebuild_owner_session_repaired(c, owner, session)?;
                    reconcile_orphaned_catalog(c, owner, session)?;
                    return Ok(true);
                }
            }
            if crate::session_history::history_chain_corrupt(c, owner, session)? {
                crate::session_history::rebuild_history_owner(c, owner, session)?;
                rebuild_owner_session_repaired(c, owner, session)?;
                reconcile_orphaned_catalog(c, owner, session)?;
                return Ok(true);
            }
            let catalog_changed = reconcile_orphaned_catalog(c, owner, session)?;
            Ok(step.changed || catalog_changed)
        }
        Err(CatchUpError::Diverged(CatchUpDivergence::HistoryIncomplete)) => {
            crate::session_history::rebuild_history_owner(c, owner, session)?;
            rebuild_owner_session_repaired(c, owner, session)?;
            reconcile_orphaned_catalog(c, owner, session)?;
            Ok(true)
        }
        Err(CatchUpError::Diverged(_)) => {
            rebuild_owner_session(c, owner, session)?;
            reconcile_orphaned_catalog(c, owner, session)?;
            Ok(true)
        }
        Err(error) => Err(error.into_store()),
    }
}

/// Project at most one bounded batch of lagging facts for one session, optionally
/// bounded by `through`.
pub(crate) fn catch_up_session_step(
    c: &Connection,
    expected_owner: &RunOwner,
    owner: &str,
    session: &str,
    through: Option<u64>,
) -> Result<CatchUpStep, CatchUpError> {
    if crate::cold_archive::is_archived_sync(c, owner, session)? {
        return Ok(CatchUpStep {
            changed: false,
            has_more: false,
            history_repaired: false,
            changed_session: None,
        });
    }
    if crate::session_history::history_missing_tail(c, owner, session)? {
        let changed = crate::session_history::repair_history(c, expected_owner, session)?;
        return Ok(CatchUpStep {
            changed,
            has_more: changed,
            history_repaired: changed,
            changed_session: changed.then(|| session.to_owned()),
        });
    }
    let step = match catch_up_session_inner(
        c,
        expected_owner,
        owner,
        session,
        through,
        Some(CATCH_UP_BATCH_LIMIT),
    ) {
        Ok(step) => step,
        Err(CatchUpError::Diverged(CatchUpDivergence::HistoryIncomplete)) => {
            crate::session_history::rebuild_history_owner(c, owner, session)?;
            rebuild_owner_session_repaired(c, owner, session)?;
            reconcile_orphaned_catalog(c, owner, session)?;
            return Ok(CatchUpStep {
                changed: true,
                has_more: false,
                history_repaired: true,
                changed_session: Some(session.to_owned()),
            });
        }
        Err(error) => return Err(error),
    };
    if step.has_more || step.history_repaired {
        return Ok(step);
    }
    if crate::session_history::history_incomplete(c, owner, session)? {
        let repaired =
            crate::session_history::repair_history_incomplete(c, expected_owner, session)?;
        if repaired {
            rebuild_owner_session_repaired(c, owner, session)?;
            reconcile_orphaned_catalog(c, owner, session)?;
            return Ok(CatchUpStep {
                changed: true,
                has_more: false,
                history_repaired: true,
                changed_session: Some(session.to_owned()),
            });
        }
    }
    if crate::session_history::history_chain_corrupt(c, owner, session)? {
        crate::session_history::rebuild_history_owner(c, owner, session)?;
        rebuild_owner_session_repaired(c, owner, session)?;
        reconcile_orphaned_catalog(c, owner, session)?;
        return Ok(CatchUpStep {
            changed: true,
            has_more: false,
            history_repaired: true,
            changed_session: Some(session.to_owned()),
        });
    }
    let catalog_changed = reconcile_orphaned_catalog(c, owner, session)?;
    Ok(CatchUpStep {
        changed: step.changed || catalog_changed,
        has_more: step.has_more,
        history_repaired: step.history_repaired,
        changed_session: if catalog_changed {
            Some(session.to_owned())
        } else {
            step.changed_session
        },
    })
}

/// Project at most one bounded batch for the first lagging or diverged session under `expected_owner`.
pub(crate) fn catch_up_owner_step(
    c: &Connection,
    expected_owner: &RunOwner,
) -> Result<CatchUpStep, StoreError> {
    let owner = serde_json::to_string(expected_owner)?;
    let sessions: Vec<String> = c
        .prepare_cached(OWNER_LAGGING_SESSION_SQL.as_str())?
        .query_map([&owner], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if sessions.is_empty() {
        let Some(session) = owner_history_chain_corrupt_session(c, &owner)? else {
            return Ok(CatchUpStep {
                changed: false,
                has_more: false,
                history_repaired: false,
                changed_session: None,
            });
        };
        crate::session_history::rebuild_history_owner(c, &owner, &session)?;
        rebuild_owner_session_repaired(c, &owner, &session)?;
        reconcile_orphaned_catalog(c, &owner, &session)?;
        let has_more = owner_history_chain_corrupt_session(c, &owner)?.is_some();
        return Ok(CatchUpStep {
            changed: true,
            has_more,
            history_repaired: true,
            changed_session: Some(session),
        });
    }
    let step_for = |session: &str| -> Result<CatchUpStep, StoreError> {
        match catch_up_session_step(c, expected_owner, &owner, session, None) {
            Ok(step) => Ok(step),
            Err(CatchUpError::Diverged(_)) => {
                rebuild_owner_session(c, &owner, session)?;
                reconcile_orphaned_catalog(c, &owner, session)?;
                Ok(CatchUpStep {
                    changed: true,
                    has_more: false,
                    history_repaired: false,
                    changed_session: Some(session.to_owned()),
                })
            }
            Err(error) => Err(error.into_store()),
        }
    };
    let mut step = step_for(&sessions[0])?;
    if sessions.len() > 1 {
        if step.changed {
            step.has_more = true;
        } else {
            let second = step_for(&sessions[1])?;
            let progressed = second.changed || second.has_more || second.history_repaired;
            step = second;
            step.has_more |= progressed;
        }
    }
    if !step.changed && !step.has_more && !step.history_repaired {
        return Err(invalid(
            "owner Recall catch-up made no progress on lagging sessions",
        ));
    }
    Ok(step)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::cells::{CellObservation, CellOutput, SessionPublication};
    use maka_event_log::{ROOT_MIGRATIONS, content};
    use serde_json::json;

    fn open_migrated_memory_db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        maka_event_log::content::register_sql_functions(&c).unwrap();
        c.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        let catalog: Vec<_> = ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .copied()
            .collect();
        maka_event_log::migration::run(&c, &catalog).unwrap();
        c
    }

    #[test]
    fn touched_blocks_query_drives_from_temp_stale_table() {
        let c = open_migrated_memory_db();
        c.execute_batch("CREATE TEMP TABLE recall_replay_stale(id INTEGER PRIMARY KEY)")
            .unwrap();
        let plan: Vec<String> = c
            .prepare(&format!("EXPLAIN QUERY PLAN {TOUCHED_BLOCKS_SQL}"))
            .unwrap()
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let joined = plan.join(
            "
",
        );
        assert!(
            joined.contains("SCAN s"),
            "TOUCHED_BLOCKS_SQL must drive from temp.recall_replay_stale:
{joined}"
        );
        assert!(
            joined.contains("SEARCH d USING INTEGER PRIMARY KEY"),
            "TOUCHED_BLOCKS_SQL must probe agent_recall_messages by rowid:
{joined}"
        );
        assert!(
            !joined.contains("agent_recall_messages_block"),
            "TOUCHED_BLOCKS_SQL must not scan the global block partial index:
{joined}"
        );
    }

    #[test]
    fn tool_only_replay_flushes_background_cell_pending_mutable_at_run_terminated() {
        let c = open_migrated_memory_db();
        let owner: RunOwner = serde_json::from_value(json!({
            "deployment": "00000000-0000-0000-0000-000000000001",
            "namespace": ["00000000-0000-0000-0000-000000000002"]
        }))
        .unwrap();
        let owner_json = serde_json::to_string(&owner).unwrap();
        let session = "ma_bg_cell_run_flush";
        fn put_json<T: serde::Serialize>(c: &Connection, value: &T) -> (i64, ContentRef) {
            let bytes = serde_json::to_vec(value).unwrap();
            let digest = maka_agent_facts::artifact::content_digest(&bytes);
            let cid = content::put(c, &digest, &bytes).unwrap();
            (
                cid,
                ContentRef {
                    digest,
                    bytes: bytes.len() as u64,
                },
            )
        }
        let ns_id = crate::namespace::ensure_id(&c, &owner_json, session)
            .unwrap()
            .as_i64();
        let (_, empty_ref) = put_json(&c, &json!({}));

        let mut seq = 1i64;
        let mut terminal_runs = HashSet::new();
        let mut expected_failure_row_id = None;
        for run_idx in 0..3usize {
            let run = RunId::new();
            let run_str = run.to_string();
            terminal_runs.insert(run_str.clone());
            let spec: RunSpec = serde_json::from_value(json!({
                "schemaVersion": SCHEMA_VERSION,
                "sessionId": session,
                "turnId": format!("turn-{run_idx}"),
                "owner": owner,
                "origin": { "kind": "local" },
                "trigger": { "kind": "message", "message_id": format!("m-{run_idx}") },
                "workspace": "/tmp",
                "permissionBasis": {
                    "boundaryRevision": 1,
                    "binding": { "id": "00000000-0000-0000-0000-000000000003", "permissionEpoch": 1 }
                },
                "permissionCeiling": {
                    "sandbox": { "kind": "disabled" },
                    "approval": { "kind": "never" }
                },
                "backend": {
                    "kind": "model",
                    "binding": {
                        "host_root_id": null,
                        "connection_id": "conn-1",
                        "connection_slug": "fixture",
                        "model": "fixture"
                    },
                    "descriptor": empty_ref
                },
                "collaboration": "agent",
                "language": "en",
                "toolDiscovery": false,
                "systemPrompt": empty_ref,
                "toolSelection": empty_ref,
                "input": empty_ref,
                "budget": { "retries": 2 }
            }))
            .unwrap();
            let (spec_cid, _) = put_json(&c, &spec);
            c.execute(
                "INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![run_str, SCHEMA_VERSION, owner_json, session, spec_cid],
            )
            .unwrap();
            let term_label = if run_idx == 2 { "failed" } else { "completed" };
            c.execute(
                "INSERT INTO agent_runs(
                     run, schema_version, owner, session, admission_sequence, local, revision,
                     control_version, stopped, terminal, tokens, retries, cancelled_by_risk, replans
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 1, 1, 1, 0, ?6, 0, 0, 0, '[]')",
                params![
                    run_str,
                    SCHEMA_VERSION,
                    owner_json,
                    session,
                    seq,
                    term_label
                ],
            )
            .unwrap();

            let adm_seq = seq;
            let cell = CellId::new();
            let (result_cid, result_ref) = put_json(
                &c,
                &CellObservation::Completed {
                    cell_id: cell,
                    content: vec![CellOutput::Text {
                        text: format!("bg-cell-output-{run_idx}"),
                    }],
                    result: Value::Null,
                },
            );
            let completed_fact = RecordedFact {
                schema_version: SCHEMA_VERSION,
                id: FactId::new(),
                run,
                revision: 1,
                at: UnixMillis(1_000 + seq),
                fact: Fact::Cell {
                    event: CellEvent::Completed {
                        cell,
                        result: result_ref,
                        publication: SessionPublication {
                            values: Default::default(),
                            loaded_tools: None,
                        },
                    },
                },
            };
            let (completed_cid, _) = put_json(&c, &completed_fact);
            c.execute(
                "INSERT INTO agent_facts(sequence, id, run, revision, schema_version, at, body_content_id)
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6)",
                params![
                    seq,
                    completed_fact.id.to_string(),
                    run_str,
                    SCHEMA_VERSION,
                    completed_fact.at.0,
                    completed_cid
                ],
            )
            .unwrap();
            c.execute(
                "INSERT INTO agent_content_pins(run, content_id) VALUES (?1, ?2)",
                params![run_str, result_cid],
            )
            .unwrap();
            c.execute(
                "INSERT INTO agent_history_content_refs(run, content_id, first_sequence) VALUES (?1, ?2, ?3)",
                params![run_str, result_cid, seq],
            )
            .unwrap();
            let digest_bytes = [run_idx as u8; 32];
            c.execute(
                "INSERT INTO agent_session_history(
                     namespace_id, sequence, run, admission_sequence, kind,
                     prefix_digest, tool_start, opening_message, fact_id, result_source, historical
                 ) VALUES (?1, ?2, ?3, ?4, 'cell', ?5, 0, 0, ?6, 0, 0)",
                params![
                    ns_id,
                    seq,
                    run_str,
                    adm_seq,
                    &digest_bytes[..],
                    completed_fact.id.to_string()
                ],
            )
            .unwrap();
            seq += 1;

            let term_fact = RecordedFact {
                schema_version: SCHEMA_VERSION,
                id: FactId::new(),
                run,
                revision: 2,
                at: UnixMillis(1_000 + seq),
                fact: Fact::RunTerminated {
                    terminal: if run_idx == 2 {
                        Terminal::Failed
                    } else {
                        Terminal::Completed
                    },
                    diagnostic: (run_idx == 2).then(|| "original-failure-dialog".into()),
                },
            };
            let (term_cid, _) = put_json(&c, &term_fact);
            c.execute(
                "INSERT INTO agent_facts(sequence, id, run, revision, schema_version, at, body_content_id)
                 VALUES (?1, ?2, ?3, 2, ?4, ?5, ?6)",
                params![
                    seq,
                    term_fact.id.to_string(),
                    run_str,
                    SCHEMA_VERSION,
                    term_fact.at.0,
                    term_cid
                ],
            )
            .unwrap();
            c.execute(
                "INSERT INTO agent_session_history(
                     namespace_id, sequence, run, admission_sequence, kind,
                     prefix_digest, tool_start, opening_message, fact_id, result_source, historical
                 ) VALUES (?1, ?2, ?3, ?4, 'run_terminated', ?5, 0, 0, ?6, 0, 0)",
                params![
                    ns_id,
                    seq,
                    run_str,
                    adm_seq,
                    &digest_bytes[..],
                    term_fact.id.to_string()
                ],
            )
            .unwrap();
            if run_idx == 2 {
                let failure_blk = blocks::insert_block(
                    &c,
                    ns_id,
                    &run_str,
                    &[blocks::BlockSlot {
                        body: "original-failure-dialog".into(),
                        fields_json: "[]".into(),
                        references_json: "[]".into(),
                    }],
                )
                .unwrap();
                c.execute(
                    r#"INSERT INTO agent_recall_messages(
                           namespace_id, sequence, ordinal, run, turn, message, at, role,
                           body, body_encoding, body_bytes,
                           attachments, references_json, references_encoding,
                           fields_json, fields_encoding, origin_json, internal, transcript_visible,
                           block_id, block_slot
                       ) VALUES (?1, ?2, 0, ?3, 'turn-2', 'fail-msg', 1010, '"failure"',
                                 X'', 0, 23, '[]', '[]', 0, '[]', 0, NULL, 0, 1, ?4, 0)"#,
                    params![ns_id, seq, run_str, failure_blk],
                )
                .unwrap();
                expected_failure_row_id = Some((c.last_insert_rowid(), failure_blk));
            }
            seq += 1;
        }

        c.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS recall_replay_stale(id INTEGER PRIMARY KEY);
             DELETE FROM temp.recall_replay_stale;",
        )
        .unwrap();
        let mut state = RebuildState::new_deferred_fts(HashSet::new(), HashSet::new());
        state.fts_mode = FtsMode::Replay {
            preserve_dialog: true,
        };
        state.enable_replay_packer(ns_id, terminal_runs);

        rebuild_session_rows_filtered(
            &c,
            &owner,
            &owner_json,
            session,
            MessageLayout::Current,
            true,
            Some(&mut state),
        )
        .unwrap();

        let packer = state.replay_packer.as_ref().unwrap();
        assert!(
            packer.pending_mutable.is_empty(),
            "tool_only replay must flush pending_mutable at each run_terminated boundary"
        );
        assert!(
            packer.tool.is_empty(),
            "tool_only replay must flush per-run tool packs at each run_terminated boundary"
        );
        assert!(state.completed_cells.is_empty());
        assert_eq!(packer.new_blocks.len(), 3);

        let (failure_id, failure_blk) = expected_failure_row_id.unwrap();
        let current_blk: i64 = c
            .query_row(
                "SELECT block_id FROM agent_recall_messages WHERE id=?1",
                [failure_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(current_blk, failure_blk);
    }
}
