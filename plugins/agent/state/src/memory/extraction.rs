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
use crate::recall::{number, unsigned};
use crate::session_history::HistoryCut;

use maka_sandbox::workspace::PermissionBasis;
use serde::{Deserialize, de::IgnoredAny};

use crate::queue::QueueEntry;
use maka_agent_facts::durable::{BackendSpec, RunOrigin, RunSpec, Trigger};

fn eligible_input(
    spec: &RunSpec,
    kind: &str,
    original: bool,
    queue: Option<&QueueEntry>,
    basis: Option<PermissionBasis>,
) -> bool {
    use maka_agent_facts::memory::MemoryAdmission::{Disabled, Enabled};
    let admitted = kind == "run_admitted";
    let steering = kind == "step_prepared";
    if !matches!(spec.origin, RunOrigin::Local)
        || !matches!(spec.backend, BackendSpec::Model { .. })
        || (!steering && !matches!(spec.trigger, Trigger::Message { .. }))
    {
        return false;
    }
    let Some(entry) = queue else {
        return original && admitted;
    };
    let queued = &entry.request.spec;
    let bound = basis == Some(spec.permission_basis)
        && spec.permission_basis == queued.permission_basis
        && spec.workspace == queued.workspace;
    matches!(queued.memory_admission, Enabled | Disabled) && (original || steering && bound)
}

// Ignore attachments, quotes and preparation receipts when reading the original text.
#[derive(Deserialize)]
struct MessageBody {
    text: String,
    #[serde(default)]
    preparation: Vec<IgnoredAny>,
}
#[derive(Deserialize)]
struct SourceMessage {
    message_id: String,
    origin: Option<IgnoredAny>,
    unprepared_content: MessageBody,
}
#[derive(Deserialize)]
struct InputEnvelope {
    kind: Option<String>,
    content: Option<MessageBody>,
    #[serde(default)]
    source_messages: Vec<SourceMessage>,
    message_id: Option<String>,
    origin: Option<IgnoredAny>,
    unprepared_content: Option<MessageBody>,
}
impl InputEnvelope {
    fn user_text(self, queued: bool, message: &str, ordinal: u64) -> Option<String> {
        if queued {
            return (self.message_id.as_deref() == Some(message) && self.origin.is_none())
                .then_some(self.unprepared_content?.text);
        }
        if self.kind.as_deref() != Some("message") {
            return None;
        }
        if self.source_messages.is_empty() {
            let body = self.content?;
            return body.preparation.is_empty().then_some(body.text);
        }
        let source = self
            .source_messages
            .into_iter()
            .nth(usize::try_from(ordinal).ok()?)?;
        (source.message_id == message && source.origin.is_none())
            .then_some(source.unprepared_content.text)
    }
}
#[derive(Clone)]
pub struct Guard {
    pub cut: HistoryCut,
    pub after: u64,
    pub background_steering_basis: Option<maka_sandbox::workspace::PermissionBasis>,
    pub automatic: Option<AutomaticSource>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomaticSource {
    pub(super) permission_basis: PermissionBasis,
    pub(super) epoch: u64,
    pub(super) checkpoint: Option<super::automatic::Checkpoint>,
}

impl AutomaticSource {
    fn permits(&self, admitted: &RunSpec, queued: Option<&QueueEntry>, kind: &str) -> bool {
        use maka_agent_facts::memory::MemoryAdmission::{Disabled, Enabled};
        let Some(entry) = queued else {
            return false;
        };
        let queued = &entry.request.spec;
        // A steering message freezes its own grant, even when its ordinary host Run predates it.
        let ordinary = matches!(admitted.memory_admission, Enabled | Disabled);
        ordinary
            && (kind == "step_prepared" || admitted.automatic_memory_epoch == Some(self.epoch))
            && entry.request.enqueue_memory_epoch == Some(self.epoch)
            && queued.automatic_memory_epoch == Some(self.epoch)
            && admitted.permission_basis == self.permission_basis
            && queued.permission_basis == self.permission_basis
            && admitted.workspace == queued.workspace
    }
}

#[derive(Clone, Copy)]
pub(super) enum SessionBackend {
    Current,
    IncomingModel,
}

pub(super) fn eligible_session(
    c: &Connection,
    owner: &maka_agent_facts::durable::RunOwner,
    session: &str,
    backend: SessionBackend,
) -> Result<bool, StoreError> {
    let configured: Option<Option<String>> = c.query_row(
            "SELECT s.configuration->>'$.backend.kind' FROM session_control s JOIN session_creations r ON r.session_id=s.id
             WHERE s.id=?1 AND r.ready=1 AND r.visible=1 AND s.archived=0
             AND coalesce(s.configuration->>'incognito',0)=0
             AND s.configuration->>'parentSessionId' IS NULL AND s.configuration->>'tools' IS NULL
             AND NOT EXISTS(SELECT 1 FROM agent_rooms r WHERE r.owner=?2 AND r.session=s.id)
             AND NOT EXISTS(SELECT 1 FROM session_retirements WHERE session_id=s.id AND remove_session=1)",
            params![session, serde_json::to_string(owner)?], |r| r.get(0)).optional()?;
    Ok(match configured {
        None => false,
        Some(Some(kind)) => kind == "model",
        Some(None) if matches!(backend, SessionBackend::IncomingModel) => true,
        Some(None) => matches!(
            crate::store::latest_message_backend(c, owner, session)?,
            None | Some((_, BackendSpec::Model { .. }))
        ),
    })
}

pub const AUTOMATIC_SOURCE_UNAVAILABLE: &str =
    "automatic memory original user evidence is unavailable";

pub fn automatic_source_cause(error: &StoreError) -> Option<&StoreError> {
    match error {
        StoreError::Shared(cause) => automatic_source_cause(cause),
        StoreError::StatementRejected { diagnostic, cause }
            if diagnostic == AUTOMATIC_SOURCE_UNAVAILABLE =>
        {
            Some(cause.as_ref())
        }
        _ => None,
    }
}

impl Guard {
    fn source_error(&self, cause: StoreError) -> StoreError {
        match cause {
            StoreError::InvalidTransition(_) | StoreError::EventConflict | StoreError::Json(_) => {
                self.unavailable(cause)
            }
            other => other,
        }
    }

    fn unavailable(&self, cause: StoreError) -> StoreError {
        if self.automatic.is_some() {
            StoreError::StatementRejected {
                diagnostic: AUTOMATIC_SOURCE_UNAVAILABLE.into(),
                cause: cause.into(),
            }
        } else {
            cause
        }
    }

    pub fn check(&self, c: &Connection) -> Result<(), StoreError> {
        if let Some(checkpoint) = self
            .automatic
            .as_ref()
            .and_then(|source| source.checkpoint.as_ref())
        {
            checkpoint
                .check(c, &self.cut)
                .map_err(|e| self.source_error(e))?;
        }
        crate::recall::checked_source_range(c, &self.cut.owner, &self.cut, self.after, |e| {
            self.source_error(e)
        })?;
        if !eligible_session(
            c,
            &self.cut.owner,
            &self.cut.session,
            SessionBackend::Current,
        )? || self.after > self.cut.through_sequence
        {
            return Err(invalid("memory extraction source changed"));
        }
        Ok(())
    }

    pub fn contains(&self, r: &MemoryEvidenceReference) -> bool {
        r.session_id == self.cut.session
            && self.after < r.sequence
            && r.sequence <= self.cut.through_sequence
    }

    // The commit has already checked the range and its permissions in this transaction.
    pub(super) fn verify_evidence(
        &self,
        c: &Connection,
        r: &MemoryEvidenceReference,
    ) -> Result<i64, StoreError> {
        if self.contains(r)
            && let Some(source) = self
                .sources(c, &[(r.sequence, r.item_index)], None, usize::MAX)?
                .sources
                .pop()
            && source.reference(&self.cut.session, &r.quote).as_ref() == Some(r)
        {
            return evidence_time(c, &r.session_id, source.request.as_deref(), source.at)
                .map_err(|e| self.source_error(e));
        }
        Err(self.source_error(invalid(
            "memory extraction evidence does not match the authorized user text",
        )))
    }

    fn sources(
        &self,
        c: &Connection,
        positions: &[(u64, u64)],
        next: Option<(u64, u64)>,
        max_text_bytes: usize,
    ) -> Result<SourcePage, StoreError> {
        let mut page = SourcePage {
            sources: Vec::with_capacity(positions.len()),
            excluded_sequences: Vec::new(),
            next,
        };
        if positions.is_empty() {
            return Ok(page);
        }
        // Recall addresses either a consumed RootSourceMessage or the admitted RunInput.
        // Only the unprepared user text is evidence. The Recall body can append attachment
        // names or contain a plugin-prepared display string; it only supplies span coordinates.
        let mut stmt = c.prepare_cached(
            "SELECT maka_content_text(d.body,d.body_encoding),h.fact_id,d.at,maka_content_text(d.fields_json,d.fields_encoding)->>'$[0].end',d.sequence,d.ordinal,
                    d.message,q.request,d.body_ref_sequence,d.body_ref_start,d.body_ref_end,
                    h.kind,run.original_user_run,maka_content_text(spec.payload,spec.encoding),
                    q.entry_json,maka_content_text(d.references_json,d.references_encoding)->>'$[0].digest',
                    q.state='delivered' AND q.owner=run.owner AND q.accepted_run=h.run,0,
                    d.block_id,d.block_slot
             FROM json_each(?3) k CROSS JOIN agent_recall_messages d
             JOIN agent_session_history h ON h.sequence=d.sequence AND h.namespace_id=d.namespace_id AND h.run=d.run
             JOIN agent_run_specs run ON run.run=h.run JOIN contents spec ON spec.id=run.spec_content_id
             LEFT JOIN agent_queue_items q ON q.session=?2 AND q.message=d.message
             WHERE d.namespace_id=?1 AND d.sequence=k.value->>0 AND d.ordinal=k.value->>1
             AND h.historical=0 AND h.kind IN ('run_admitted','step_prepared','external_task_prepared')
             AND d.role='\"user\"' AND d.origin_json IS NULL AND d.internal=0")?;
        let ns_id = crate::namespace::find_owner_id(c, &self.cut.owner, &self.cut.session)?
            .ok_or_else(|| invalid("memory extraction namespace missing"))?;
        let mut rows = stmt.query(params![
            ns_id,
            self.cut.session,
            serde_json::to_string(positions)?
        ])?;
        let mut content = c.prepare_cached(
            "SELECT maka_content_text(b.payload,b.encoding),0 FROM contents b WHERE b.content_sha256=?1
             AND (?2 IS NULL OR EXISTS(SELECT 1 FROM agent_queue_content_pins p
                 WHERE p.session=?3 AND p.request=?2 AND p.content_id=b.id))",
        )?;
        let mut blocks = crate::recall::blocks::BlockReader::default();
        while let Some(row) = rows.next()? {
            let kind: String = row.get(11)?;
            let decode = |value, encoding| {
                maka_event_log::content::decode_inline_text(value, encoding)
                    .map_err(|error| self.unavailable(error))
            };
            let spec: RunSpec = serde_json::from_str(&decode(row.get_ref(13)?, row.get(17)?)?)
                .map_err(|e| self.unavailable(e.into()))?;
            let queue: Option<QueueEntry> = row
                .get_ref(14)?
                .as_str_or_null()
                .map_err(rusqlite::Error::from)?
                .map(serde_json::from_str)
                .transpose()
                .map_err(|e| self.unavailable(e.into()))?;
            if self.automatic.is_some()
                && queue.is_none()
                && c.prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM agent_queue_events WHERE session=? AND id=?)",
                )?
                .query_row(
                    params![
                        self.cut.session,
                        row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?
                    ],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Err(
                    self.unavailable(invalid("automatic memory consumed message is unavailable"))
                );
            }
            if self
                .automatic
                .as_ref()
                .is_some_and(|authorization| !authorization.permits(&spec, queue.as_ref(), &kind))
            {
                continue;
            }
            if queue.is_some() && !row.get::<_, bool>(16)? {
                if self.automatic.is_some() {
                    return Err(self.unavailable(invalid(
                        "automatic memory consumed message no longer matches its Run",
                    )));
                }
                continue;
            }
            if !eligible_input(
                &spec,
                &kind,
                row.get(12)?,
                queue.as_ref(),
                self.background_steering_basis,
            ) {
                continue;
            }
            let digest = queue.as_ref().map_or(spec.input.digest.as_str(), |entry| {
                entry.request.source.digest.as_str()
            });
            let slot = if let (Some(bid), Some(bslot)) = (
                row.get::<_, Option<i64>>(18)?,
                row.get::<_, Option<i64>>(19)?,
            ) {
                Some(blocks.slot(c, bid, bslot)?)
            } else {
                None
            };
            let indexed_owned: Option<String> = if let Some(slot) = &slot {
                serde_json::from_str::<serde_json::Value>(&slot.references_json)?
                    .get(0)
                    .and_then(|v| v.get("digest"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            } else {
                row.get_ref(15)?
                    .as_str_or_null()
                    .map_err(rusqlite::Error::from)?
                    .map(str::to_owned)
            };
            let indexed = indexed_owned.as_deref();
            if indexed != Some(digest)
                && !(kind == "run_admitted" && indexed == Some(&spec.input.digest))
            {
                if self.automatic.is_some() {
                    return Err(self.unavailable(invalid(
                        "automatic memory original source reference is unavailable",
                    )));
                }
                continue;
            }
            let end_i64: i64 = if let Some(slot) = &slot {
                serde_json::from_str::<serde_json::Value>(&slot.fields_json)?
                    .get(0)
                    .and_then(|v| v.get("end"))
                    .and_then(serde_json::Value::as_i64)
                    .ok_or_else(|| invalid("invalid memory display span"))?
            } else {
                row.get(3)?
            };
            let end =
                usize::try_from(end_i64).map_err(|_| invalid("invalid memory display span"))?;
            if end > max_text_bytes {
                page.excluded_sequences.push(unsigned(row.get(4)?)?);
                continue;
            }
            let ordinal = unsigned(row.get(5)?)?;
            let retained_request = self
                .automatic
                .as_ref()
                .and(queue.as_ref())
                .map(|entry| entry.request.id.0.as_str());
            let mut payload = content.query(params![digest, retained_request, self.cut.session])?;
            let row_content = payload.next()?.ok_or_else(|| {
                self.unavailable(invalid("memory extraction evidence content missing"))
            })?;
            let text = decode(row_content.get_ref(0)?, row_content.get(1)?)?;
            if self.automatic.is_some() {
                crate::session_history::check_bytes(text.as_bytes(), digest)
                    .map_err(|e| self.unavailable(e))?;
            }
            let envelope: InputEnvelope =
                serde_json::from_str(&text).map_err(|e| self.unavailable(e.into()))?;
            let Some(original) = envelope.user_text(
                queue.is_some(),
                row.get_ref(6)?.as_str().map_err(rusqlite::Error::from)?,
                ordinal,
            ) else {
                if self.automatic.is_some() {
                    return Err(self.unavailable(invalid(
                        "automatic memory original user message is unavailable",
                    )));
                }
                continue;
            };
            let sequence = unsigned(row.get(4)?)?;
            let mut text: String = match slot {
                Some(slot) => slot.body,
                None => row.get(0)?,
            };
            if let Some(target) = row.get::<_, Option<i64>>(8)? {
                text = crate::recall::index::resolve_body_ref(
                    c,
                    ns_id,
                    sequence,
                    target,
                    row.get(9)?,
                    row.get(10)?,
                    &mut blocks,
                )?;
            }
            let body = text
                .get(..end)
                .ok_or_else(|| invalid("invalid memory display span"))?;
            if body != original || body.trim().is_empty() {
                continue;
            }
            let fingerprint = hex::encode(Sha256::digest(text.as_bytes()));
            text.truncate(end);
            let fact = uuid::Uuid::parse_str(&row.get::<_, String>(1)?)
                .map_err(|e| invalid(e.to_string()))?;
            let fact = maka_agent_facts::durable::FactId::try_from(fact).map_err(invalid)?;
            page.sources.push(Source {
                sequence,
                ordinal,
                at: row.get(2)?,
                request: row.get(7)?,
                text,
                fact,
                fingerprint,
            });
        }
        drop(rows);
        page.sources
            .sort_unstable_by_key(|source| std::cmp::Reverse(source.position()));
        Ok(page)
    }
}

impl Query for Guard {
    type Output = ();
    fn execute(self, c: &Connection) -> Result<(), StoreError> {
        self.check(c)
    }
}

pub struct Source {
    pub text: String,
    sequence: u64,
    ordinal: u64,
    at: i64,
    request: Option<String>,
    fact: maka_agent_facts::durable::FactId,
    fingerprint: String,
}

impl Source {
    /// Escaped JSON string and its array separator in the proposal prompt.
    pub fn proposal_bytes(&self) -> usize {
        usize::try_from(maka_agent_facts::context::measure::json_bytes(&self.text))
            .unwrap_or(usize::MAX)
            .saturating_add(1)
    }
    pub fn position(&self) -> (u64, u64) {
        (self.sequence, self.ordinal)
    }

    pub fn reference(&self, session: &str, quote: &str) -> Option<MemoryEvidenceReference> {
        if quote.trim().is_empty() {
            return None;
        }
        let start = self.text.find(quote)?;
        let following = start + quote.chars().next()?.len_utf8();
        if self.text[following..].contains(quote) {
            return None;
        }
        Some(MemoryEvidenceReference {
            session_id: session.into(),
            sequence: self.sequence,
            item_index: self.ordinal,
            fact_id: self.fact.as_uuid(),
            fingerprint: self.fingerprint.clone(),
            start: start.try_into().ok()?,
            end: (start + quote.len()).try_into().ok()?,
            quote: quote.into(),
        })
    }
}

pub const MAX_PAGES: usize = 8;
pub const PAGE_SIZE: usize = 16;
pub struct Page {
    pub guard: Guard,
    pub max_text_bytes: usize,
    pub before: Option<(u64, u64)>,
}
pub struct SourcePage {
    pub excluded_sequences: Vec<u64>,
    pub sources: Vec<Source>,
    pub next: Option<(u64, u64)>,
}

impl Query for Page {
    type Output = SourcePage;
    fn execute(self, c: &Connection) -> Result<SourcePage, StoreError> {
        self.guard.check(c)?;
        let cut = &self.guard.cut;
        let upper = (cut.through_sequence, i64::MAX as u64);
        let before = self.before.map_or(upper, |cursor| cursor.min(upper));
        // Seek the existing visible-message index and cap inspected rows as well as
        // accepted sources. A long stretch of tool output cannot cause a full history scan.
        const SCAN: i64 = 256;
        let mut stmt = c.prepare_cached(
            "SELECT sequence,ordinal,role='\"user\"' AND origin_json IS NULL
            FROM agent_recall_messages INDEXED BY agent_recall_visible_order
            WHERE namespace_id=? AND internal=0 AND sequence>?
            AND (sequence,ordinal)<(?,?) ORDER BY sequence DESC,ordinal DESC LIMIT ?",
        )?;
        let mut rows = stmt.query(params![
            crate::namespace::find_owner_id(c, &cut.owner, &cut.session)?,
            number(self.guard.after)?,
            number(before.0)?,
            number(before.1)?,
            SCAN + 1
        ])?;
        let mut positions = Vec::new();
        let mut last = None;
        let mut next = None;
        let mut inspected = 0;
        while let Some(row) = rows.next()? {
            if inspected == SCAN || positions.len() == PAGE_SIZE {
                next = last;
                break;
            }
            let pos = (unsigned(row.get(0)?)?, unsigned(row.get(1)?)?);
            last = Some(pos);
            inspected += 1;
            if row.get::<_, bool>(2)? {
                positions.push(pos);
            }
        }
        drop(rows);
        self.guard.sources(c, &positions, next, self.max_text_bytes)
    }
}
