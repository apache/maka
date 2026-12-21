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
use super::{
    blocks::{self, BlockReader, BlockSlot},
    index::Postings,
    *,
};
use crate::cold_archive::{DecodedArchive, decode_archive, rebuild_frozen_recall};
use rusqlite::{OptionalExtension, params};
use std::sync::Arc;

pub(crate) fn initialize(c: &Connection) -> Result<(), StoreError> {
    if !pending(c)? {
        c.execute_batch("DROP TABLE agent_recall_terms")?;
    }
    Ok(())
}

pub(super) fn pending(c: &Connection) -> Result<bool, StoreError> {
    Ok(
        c.prepare_cached("SELECT EXISTS(SELECT 1 FROM agent_recall_backfill)")?
            .query_row([], |r| r.get(0))?,
    )
}

pub(super) fn index_missing(
    c: &Connection,
    ids: &[i64],
    slots: &[BlockSlot],
) -> Result<(), StoreError> {
    let missing_sql = format!(
        "SELECT role IN ({}) FROM agent_recall_messages d
         WHERE id=?1 AND internal=0 AND NOT EXISTS (SELECT 1 FROM agent_recall_meta WHERE id=d.id)",
        blocks::DIALOG_ROLES_SQL
    );
    let mut missing = c.prepare_cached(&missing_sql)?;
    for (&id, slot) in ids.iter().zip(slots) {
        if let Some(conv) = missing.query_row([id], |r| r.get(0)).optional()? {
            let p = Postings::new(
                id,
                &slot.body,
                &serde_json::from_str::<Vec<FieldSpan>>(&slot.fields_json)?,
                conv,
            )?;
            if p.insert_meta(c)? {
                p.insert_terms(c)?;
            }
        }
    }
    Ok(())
}

struct ReadPage;
struct Page {
    block_cursor: i64,
    loose_cursor: i64,
    blocks: Vec<i64>,
    retire: Vec<i64>,
    postings: Vec<Postings>,
    parts: Vec<Part>,
    loose: Vec<i64>,
}
struct Part {
    ns: i64,
    run: String,
    ids: Vec<(i64, i64)>,
    encoded: (i64, Option<i64>, Vec<u8>),
}

impl Query for ReadPage {
    type Output = Option<Page>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let cursor = c.prepare_cached(
            "SELECT block_cursor,last_block,loose_cursor,last_message FROM agent_recall_backfill",
        )?.query_row([], |r| Ok((r.get(0)?,r.get::<_,i64>(1)?,r.get(2)?,r.get::<_,i64>(3)?))).optional()?;
        let Some((block_cursor, last_block, loose_cursor, last_message)) = cursor else {
            return Ok(None);
        };
        let mut page = Page {
            block_cursor,
            loose_cursor,
            blocks: vec![],
            loose: vec![],
            parts: vec![],
            postings: vec![],
            retire: vec![],
        };
        let mut reader = BlockReader::default();
        let mut ids = c.prepare_cached(
            "SELECT id,namespace_id,run FROM agent_recall_blocks
             WHERE id>? AND id<=? ORDER BY id LIMIT 16",
        )?;
        let mut conversations = BTreeMap::<i64, Vec<(i64, i64, String, BlockSlot)>>::new();
        let rows_sql = format!(
            r#"SELECT id,block_slot,({}),
                      body_bytes>0 AND internal=0 AND role<>'"compaction"' AND body_ref_sequence IS NULL
               FROM agent_recall_messages WHERE block_id=? AND block_id IS NOT NULL ORDER BY block_slot"#,
            blocks::DIALOG_PREDICATE_SQL
        );
        let mut rows = c.prepare_cached(&rows_sql)?;
        for record in ids.query_map([block_cursor, last_block], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (id, ns, run) = record?;
            page.blocks.push(id);
            let mut groups = [(vec![], vec![]), (vec![], vec![])];
            let mut messages = rows.query([id])?;
            while let Some(row) = messages.next()? {
                let key = row.get(0)?;
                let conv: bool = row.get(2)?;
                let slot = reader.slot(c, id, row.get(1)?)?;
                if row.get::<_, bool>(3)? {
                    page.postings.push(Postings::new(
                        key,
                        &slot.body,
                        &serde_json::from_str::<Vec<FieldSpan>>(&slot.fields_json)?,
                        conv,
                    )?);
                }
                let group = &mut groups[usize::from(conv)];
                group.0.push((id, key));
                group.1.push(slot);
            }
            let [(tools, tool_slots), (dialog, dialog_slots)] = groups;
            if !dialog.is_empty() {
                page.retire.push(id);
                if !tools.is_empty() {
                    page.parts.push(Part {
                        ns,
                        run: run.clone(),
                        ids: tools,
                        encoded: blocks::encode_slots(&tool_slots)?,
                    });
                }
                conversations.entry(ns).or_default().extend(
                    dialog
                        .into_iter()
                        .zip(dialog_slots)
                        .map(|((block, key), slot)| (block, key, run.clone(), slot)),
                );
            }
        }
        for (ns, mut messages) in conversations {
            while !messages.is_empty() {
                let mut pack = blocks::Pack::default();
                while let Some((_, _, _, slot)) = messages.last() {
                    if pack.full(slot) {
                        break;
                    }
                    let (block, id, owner, slot) = messages.pop().expect("nonempty group");
                    pack.push((block, id), &owner, slot);
                }
                page.parts.push(Part {
                    ns,
                    run: pack.run,
                    ids: pack.ids,
                    encoded: blocks::encode_slots(&pack.slots)?,
                });
            }
        }
        if page.blocks.is_empty() {
            page.loose = c
                .prepare_cached(
                    "SELECT id FROM agent_recall_messages WHERE id>? AND id<=? AND block_id IS NULL
                 AND body_bytes>0 AND internal=0 ORDER BY id LIMIT 64",
                )?
                .query_map([loose_cursor, last_message], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(Some(page))
    }
}

impl Statement for Page {
    type Value = ();
    type Output = ();
    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        // A rebuild, prune or removal can retire immutable source blocks between snapshots.
        for id in &self.blocks {
            if !c
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM agent_recall_blocks WHERE id=?)")?
                .query_row([id], |r| r.get::<_, bool>(0))?
            {
                return Ok(Prepared {
                    changed: false,
                    value: (),
                    notification: Notification::NONE,
                });
            }
        }
        let changed =
            c.prepare_cached(
                "UPDATE agent_recall_backfill SET block_cursor=?1,loose_cursor=?2
             WHERE block_cursor=?3 AND loose_cursor=?4",
            )?
            .execute(params![
                self.blocks.last().copied().unwrap_or(self.block_cursor),
                self.loose.last().copied().unwrap_or(self.loose_cursor),
                self.block_cursor,
                self.loose_cursor,
            ])? != 0;
        if changed {
            let mut postings = vec![];
            for part in &self.parts {
                let id = blocks::insert_encoded(c, part.ns, &part.run, &part.encoded)?;
                let mut update = c.prepare_cached(
                    "UPDATE agent_recall_messages SET block_id=?,block_slot=? WHERE id=? AND block_id=?",
                )?;
                for (slot, (old, key)) in part.ids.iter().enumerate() {
                    update.execute(params![id, slot, key, old])?;
                }
            }
            for id in &self.retire {
                c.prepare_cached("DELETE FROM agent_recall_blocks WHERE id=?")?
                    .execute([id])?;
            }
            for p in &self.postings {
                if p.insert_meta(c)? {
                    postings.push(p);
                }
            }
            let mut loose = vec![];
            let loose_sql = format!(
                "SELECT maka_content_text(body,body_encoding),maka_content_text(fields_json,fields_encoding),role IN ({})
                 FROM agent_recall_messages WHERE id=? AND block_id IS NULL",
                blocks::DIALOG_ROLES_SQL
            );
            for id in &self.loose {
                if let Some((body, fields, conv)) = c
                    .prepare_cached(&loose_sql)?
                    .query_row([id], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get(2)?))
                    })
                    .optional()?
                {
                    loose.push(Postings::new(
                        *id,
                        &body,
                        &serde_json::from_str::<Vec<FieldSpan>>(&fields)?,
                        conv,
                    )?);
                }
            }
            for p in &loose {
                if p.insert_meta(c)? {
                    postings.push(p);
                }
            }
            // Interleaving DML with FTS5 forces xSavepoint to flush the pending token hash per row.
            postings.sort_unstable_by_key(|p| p.id);
            for p in postings {
                p.insert_terms(c)?;
            }
            if self.blocks.is_empty() && self.loose.is_empty() {
                c.execute_batch(
                    "DELETE FROM agent_recall_backfill; DROP TABLE agent_recall_terms;",
                )?;
            }
        }
        Ok(Prepared {
            changed,
            value: (),
            notification: Notification::NONE,
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

struct ReadStagePage;

struct StagePage<T> {
    cursor: i64,
    namespace: Option<StageNamespace<T>>,
}

struct StageNamespace<T> {
    id: i64,
    owner: String,
    session: String,
    work: StageWork<T>,
}

enum StageWork<T> {
    Skip,
    Hot,
    Cold {
        archived_at: i64,
        tail: i64,
        digest: Vec<u8>,
        archive: T,
    },
}

impl Query for ReadStagePage {
    type Output = Option<StagePage<Vec<u8>>>;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let Some((cursor, last)) = c
            .prepare_cached(
                "SELECT namespace_cursor,last_namespace FROM agent_recall_stage_backfill",
            )?
            .query_row([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
            .optional()?
        else {
            return Ok(None);
        };
        let namespace_sql = format!(
            r#"SELECT n.id,n.owner,n.session,a.archived_at_ms,a.tail_sequence,a.tail_prefix_digest,a.recall_slimmed,
                      COALESCE(rh.sequence,0),
                      EXISTS(SELECT 1 FROM agent_recall_messages d WHERE d.namespace_id=n.id
                             AND (d.role IN ('"tool_result"','"tool_call"') OR
                                  (d.internal=1 AND d.role NOT IN ({})))),
                      EXISTS(SELECT 1 FROM agent_session_history h INDEXED BY agent_session_history_tool
                             WHERE h.namespace_id=n.id AND h.tool_use_id IS NOT NULL),
                      COALESCE((SELECT MAX(h.sequence) FROM agent_session_history h WHERE h.namespace_id=n.id),0)
               FROM agent_namespaces n
               LEFT JOIN agent_session_archives a ON a.namespace_id=n.id
               LEFT JOIN agent_recall_heads rh ON rh.owner=n.owner AND rh.session=n.session
               WHERE n.id>?1 AND n.id<=?2 ORDER BY n.id LIMIT 1"#,
            blocks::DIALOG_ROLES_SQL
        );
        let namespace = c
            .prepare_cached(&namespace_sql)?
            .query_row([cursor, last], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, Option<Vec<u8>>>(5)?,
                    r.get::<_, Option<bool>>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, bool>(8)?,
                    r.get::<_, bool>(9)?,
                    r.get::<_, i64>(10)?,
                ))
            })
            .optional()?;
        let namespace = if let Some((
            id,
            owner,
            session,
            archived_at,
            tail,
            digest,
            slimmed,
            head,
            traces,
            tools,
            latest,
        )) = namespace
        {
            let work = match (archived_at, tail, digest, slimmed) {
                (Some(archived_at), Some(tail), Some(digest), Some(false))
                    if traces || tail != head =>
                {
                    let archive = c
                        .prepare_cached(
                            "SELECT payload FROM agent_session_archives WHERE namespace_id=?",
                        )?
                        .query_row([id], |r| r.get(0))?;
                    StageWork::Cold {
                        archived_at,
                        tail,
                        digest,
                        archive,
                    }
                }
                (None, _, _, _) if traces || tools || latest != head => StageWork::Hot,
                _ => StageWork::Skip,
            };
            Some(StageNamespace {
                id,
                owner,
                session,
                work,
            })
        } else {
            None
        };
        Ok(Some(StagePage { cursor, namespace }))
    }
}

impl StagePage<Vec<u8>> {
    async fn decode(self) -> Result<StagePage<DecodedArchive>, StoreError> {
        let namespace = if let Some(StageNamespace {
            id,
            owner,
            session,
            work,
        }) = self.namespace
        {
            let work = match work {
                StageWork::Skip => StageWork::Skip,
                StageWork::Hot => StageWork::Hot,
                StageWork::Cold {
                    archived_at,
                    tail,
                    digest,
                    archive,
                } => {
                    let archive = tokio::task::spawn_blocking(move || decode_archive(&archive))
                        .await
                        .map_err(|error| {
                            invalid(format!("Recall archive decode task failed: {error}"))
                        })??;
                    StageWork::Cold {
                        archived_at,
                        tail,
                        digest,
                        archive,
                    }
                }
            };
            Some(StageNamespace {
                id,
                owner,
                session,
                work,
            })
        } else {
            None
        };
        Ok(StagePage {
            cursor: self.cursor,
            namespace,
        })
    }
}

struct CommitStagePage(Arc<StagePage<DecodedArchive>>);

impl Statement for CommitStagePage {
    type Value = Arc<StagePage<DecodedArchive>>;
    type Output = ();

    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        Ok(Prepared {
            changed: self.0.is_current(c)?,
            value: Arc::clone(&self.0),
            notification: Notification::NONE,
        })
    }

    fn finalize_batch(page: &mut Self::Value, c: &Connection) -> Result<(), StoreError> {
        page.apply(c)
    }

    fn committed(_: Self::Value) {}

    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

impl StagePage<DecodedArchive> {
    fn is_current(&self, c: &Connection) -> Result<bool, StoreError> {
        Ok(c.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM agent_recall_stage_backfill WHERE namespace_cursor=?)",
        )?
        .query_row([self.cursor], |r| r.get(0))?)
    }

    fn apply(&self, c: &Connection) -> Result<(), StoreError> {
        if !self.is_current(c)? {
            return Ok(());
        }
        let Some(StageNamespace {
            id,
            owner,
            session,
            work,
        }) = &self.namespace
        else {
            c.execute("DELETE FROM agent_recall_stage_backfill", [])?;
            return Ok(());
        };
        match work {
            StageWork::Skip => {}
            StageWork::Hot => {
                if crate::cold_archive::is_archived_sync(c, owner, session)? {
                    return Ok(());
                }
                if crate::namespace::find_id(c, owner, session)?
                    .is_some_and(|ns| ns.as_i64() == *id)
                {
                    index::rebuild_deferred_session(c, *id, owner, session, true)?;
                }
            }
            StageWork::Cold {
                archived_at,
                tail,
                digest,
                archive,
            } => {
                let same: bool = c
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM agent_session_archives
                      WHERE namespace_id=?1 AND archived_at_ms=?2 AND tail_sequence=?3
                        AND tail_prefix_digest=?4 AND recall_slimmed=0)",
                    )?
                    .query_row(params![id, archived_at, tail, digest], |r| r.get(0))?;
                if !same {
                    return Ok(());
                }
                rebuild_frozen_recall(c, *id, owner, session, archive)?;
            }
        }
        c.prepare_cached("UPDATE agent_recall_stage_backfill SET namespace_cursor=?")?
            .execute([id])?;
        Ok(())
    }
}

struct ReadRepackPage;

struct RepackPage {
    block_cursor: i64,
    last_scanned: Option<i64>,
    retire: Vec<(i64, i64)>,
    parts: Vec<Part>,
}

impl Query for ReadRepackPage {
    type Output = Option<RepackPage>;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let Some((block_cursor, last_block)) = c
            .prepare_cached("SELECT block_cursor, last_block FROM agent_recall_block_repack")?
            .query_row([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
            .optional()?
        else {
            return Ok(None);
        };
        let candidates: Vec<(i64, i64, i64, i64, i64, i64)> = c
            .prepare_cached(
                "SELECT b.id, b.namespace_id, b.raw_bytes,
                        COUNT(m.id), COALESCE(SUM(m.body_bytes), 0), COALESCE(MAX(m.block_slot), -1)
                 FROM (
                     SELECT id, namespace_id,
                            COALESCE(logical_bytes, length(payload)) AS raw_bytes
                     FROM agent_recall_blocks
                     WHERE id > ?1 AND id <= ?2
                     ORDER BY id
                     LIMIT 64
                 ) b
                 LEFT JOIN agent_recall_messages m
                   ON m.block_id = b.id AND m.block_id IS NOT NULL
                 GROUP BY b.id
                 ORDER BY b.id",
            )?
            .query_map([block_cursor, last_block], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let last_scanned = candidates.last().map(|(id, ..)| *id);
        let mut retire = Vec::new();
        let mut dialog_by_ns = BTreeMap::<i64, Vec<(i64, i64, String, BlockSlot)>>::new();
        let mut tool_by_ns_run = BTreeMap::<(i64, String), Vec<(i64, i64, BlockSlot)>>::new();
        let mut reader = BlockReader::default();
        let rows_sql = format!(
            "SELECT id, run, block_slot, ({})
             FROM agent_recall_messages
             WHERE block_id = ?1 AND block_id IS NOT NULL
             ORDER BY block_slot",
            blocks::DIALOG_PREDICATE_SQL
        );
        let mut row_stmt = c.prepare_cached(&rows_sql)?;
        for (block_id, ns, raw_bytes, live_count, live_body_bytes, max_slot) in candidates {
            if live_count == 0 {
                retire.push((block_id, 0));
                continue;
            }
            let est_live = live_body_bytes.saturating_add(live_count.saturating_mul(512));
            let looks_sparse = max_slot + 1 > live_count
                || est_live.saturating_mul(3) < raw_bytes.saturating_mul(2);
            if !looks_sparse {
                continue;
            }
            let total_slots = reader.block_slot_count(c, block_id)?;
            if usize::try_from(live_count).unwrap_or(usize::MAX) >= total_slots {
                continue;
            }
            retire.push((block_id, live_count));
            let mut rows = row_stmt.query([block_id])?;
            while let Some(row) = rows.next()? {
                let msg_id: i64 = row.get(0)?;
                let run: String = row.get(1)?;
                let block_slot: i64 = row.get(2)?;
                let dialog: bool = row.get(3)?;
                let slot = reader.slot(c, block_id, block_slot)?;
                if dialog {
                    dialog_by_ns
                        .entry(ns)
                        .or_default()
                        .push((block_id, msg_id, run, slot));
                } else {
                    tool_by_ns_run
                        .entry((ns, run))
                        .or_default()
                        .push((block_id, msg_id, slot));
                }
            }
        }
        let mut parts = Vec::new();
        for (ns, mut messages) in dialog_by_ns {
            messages.reverse();
            while !messages.is_empty() {
                let mut pack = blocks::Pack::default();
                while let Some((_, _, _, slot)) = messages.last() {
                    if pack.full(slot) {
                        break;
                    }
                    let (old_block, msg_id, run, slot) = messages.pop().expect("nonempty group");
                    pack.push((old_block, msg_id), &run, slot);
                }
                parts.push(Part {
                    ns,
                    run: pack.run,
                    ids: pack.ids,
                    encoded: blocks::encode_slots(&pack.slots)?,
                });
            }
        }
        for ((ns, run), mut messages) in tool_by_ns_run {
            messages.reverse();
            while !messages.is_empty() {
                let mut pack = blocks::Pack::default();
                while let Some((_, _, slot)) = messages.last() {
                    if pack.full(slot) {
                        break;
                    }
                    let (old_block, msg_id, slot) = messages.pop().expect("nonempty group");
                    pack.push((old_block, msg_id), &run, slot);
                }
                parts.push(Part {
                    ns,
                    run: pack.run,
                    ids: pack.ids,
                    encoded: blocks::encode_slots(&pack.slots)?,
                });
            }
        }
        Ok(Some(RepackPage {
            block_cursor,
            last_scanned,
            retire,
            parts,
        }))
    }
}

impl Statement for RepackPage {
    type Value = ();
    type Output = ();

    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        // Per-run retirement can drop an older run (and its agent_run_specs FK target)
        // while a shared legacy block still survives under a newer run's FK. Rejecting any
        // block whose live reference count changed since ReadRepackPage prevents inserting
        // a fresh block referencing a retired run.
        for &(id, expected_live) in &self.retire {
            if !c
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM agent_recall_blocks WHERE id=?)")?
                .query_row([id], |r| r.get::<_, bool>(0))?
            {
                return Ok(Prepared {
                    changed: false,
                    value: (),
                    notification: Notification::NONE,
                });
            }
            let live: i64 = c
                .prepare_cached(
                    "SELECT COUNT(*) FROM agent_recall_messages
                     WHERE block_id=?1 AND block_id IS NOT NULL",
                )?
                .query_row([id], |r| r.get(0))?;
            if live != expected_live {
                return Ok(Prepared {
                    changed: false,
                    value: (),
                    notification: Notification::NONE,
                });
            }
        }
        let next_cursor = self.last_scanned.unwrap_or(self.block_cursor);
        let changed = c
            .prepare_cached(
                "UPDATE agent_recall_block_repack SET block_cursor=?1 WHERE block_cursor=?2",
            )?
            .execute(params![next_cursor, self.block_cursor])?
            != 0;
        if changed {
            for part in &self.parts {
                let new_block_id = blocks::insert_encoded(c, part.ns, &part.run, &part.encoded)?;
                let mut update = c.prepare_cached(
                    "UPDATE agent_recall_messages SET block_id=?1, block_slot=?2
                     WHERE id=?3 AND block_id=?4",
                )?;
                for (slot, (old_block_id, msg_id)) in part.ids.iter().enumerate() {
                    update.execute(params![new_block_id, slot as i64, msg_id, old_block_id])?;
                }
            }
            for &(id, _) in &self.retire {
                c.prepare_cached(
                    "DELETE FROM agent_recall_blocks WHERE id=?1
                     AND NOT EXISTS (
                         SELECT 1 FROM agent_recall_messages
                         WHERE block_id=agent_recall_blocks.id AND block_id IS NOT NULL
                     )",
                )?
                .execute([id])?;
            }
            if self.last_scanned.is_none() {
                c.execute("DELETE FROM agent_recall_block_repack", [])?;
            }
        }
        Ok(Prepared {
            changed,
            value: (),
            notification: Notification::NONE,
        })
    }

    fn committed(_: ()) {}

    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

pub async fn backfill_step(data: &DataWriter) -> Result<bool, StoreError> {
    if let Some(page) = data.query(ReadPage).await? {
        data.write(page).await?;
    } else if let Some(page) = data.query(ReadStagePage).await? {
        data.write(CommitStagePage(Arc::new(page.decode().await?)))
            .await?;
    } else if let Some(page) = data.query(ReadRepackPage).await? {
        data.write(page).await?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_event_log::{ROOT_MIGRATIONS, content};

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
    fn repack_page_skips_instead_of_fk_failure_when_run_retires_mid_flight() {
        let c = open_migrated_memory_db();
        let owner = r#"{"deployment":"00000000-0000-0000-0000-000000000001","namespace":["00000000-0000-0000-0000-000000000002"]}"#;
        let session = "ma_repack_fk_race";
        let ns_id = crate::namespace::ensure_id(&c, owner, session)
            .unwrap()
            .as_i64();
        let content_id = content::put(&c, &"a".repeat(64), b"{}").unwrap();
        for run in ["run-a", "run-b", "run-c"] {
            c.execute(
                "INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![run, SCHEMA_VERSION, owner, session, content_id],
            )
            .unwrap();
        }

        let slots = vec![
            BlockSlot {
                body: "dead-tool-payload-".repeat(256),
                fields_json: "[]".into(),
                references_json: "[]".into(),
            },
            BlockSlot {
                body: "dead-tool-payload-2-".repeat(256),
                fields_json: "[]".into(),
                references_json: "[]".into(),
            },
            BlockSlot {
                body: "thinking-run-b".into(),
                fields_json: "[]".into(),
                references_json: "[]".into(),
            },
            BlockSlot {
                body: "thinking-run-c".into(),
                fields_json: "[]".into(),
                references_json: "[]".into(),
            },
        ];
        // Shared legacy block FK points to newest run (run-c) while holding rows from run-b and run-c.
        let old_block = blocks::insert_block(&c, ns_id, "run-c", &slots).unwrap();
        for (seq, run, slot, body_len) in [
            (1i64, "run-b", 2i64, "thinking-run-b".len() as i64),
            (2i64, "run-c", 3i64, "thinking-run-c".len() as i64),
        ] {
            c.execute(
                r#"INSERT INTO agent_recall_messages(
                       namespace_id, sequence, ordinal, run, turn, message, at, role,
                       body, body_encoding, body_bytes,
                       attachments, references_json, references_encoding,
                       fields_json, fields_encoding, origin_json, internal, transcript_visible,
                       block_id, block_slot
                   ) VALUES (?1, ?2, 0, ?3, 't1', ?4, 1000, '"assistant"',
                             X'', 0, ?5, '[]', '[]', 0, '[]', 0, NULL, 1, 0, ?6, ?7)"#,
                params![
                    ns_id,
                    seq,
                    run,
                    format!("m-{seq}"),
                    body_len,
                    old_block,
                    slot
                ],
            )
            .unwrap();
        }
        c.execute(
            "INSERT INTO agent_recall_block_repack(block_cursor, last_block) VALUES (0, ?1)",
            [old_block],
        )
        .unwrap();

        let stale_page = ReadRepackPage.execute(&c).unwrap().expect("page ready");
        assert_eq!(stale_page.retire, vec![(old_block, 2)]);
        assert!(stale_page.parts.iter().any(|p| p.run == "run-b"));

        c.execute(
            "DELETE FROM agent_recall_messages WHERE namespace_id=?1 AND run='run-b'",
            [ns_id],
        )
        .unwrap();
        c.execute("DELETE FROM agent_run_specs WHERE run='run-b'", [])
            .unwrap();

        let prepared = stale_page.execute(&c).unwrap();
        assert!(!prepared.changed);
        let cursor_after_skip: i64 = c
            .query_row(
                "SELECT block_cursor FROM agent_recall_block_repack",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cursor_after_skip, 0);

        let fresh_page = ReadRepackPage.execute(&c).unwrap().expect("fresh page");
        assert_eq!(fresh_page.retire, vec![(old_block, 1)]);
        let prepared = fresh_page.execute(&c).unwrap();
        assert!(prepared.changed);

        let drain_page = ReadRepackPage.execute(&c).unwrap().expect("drain page");
        assert!(drain_page.execute(&c).unwrap().changed);
        assert!(ReadRepackPage.execute(&c).unwrap().is_none());

        let old_exists: bool = c
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_recall_blocks WHERE id=?1)",
                [old_block],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!old_exists);
        let (new_block, new_slot): (i64, i64) = c
            .query_row(
                "SELECT block_id, block_slot FROM agent_recall_messages WHERE namespace_id=?1 AND run='run-c'",
                [ns_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            blocks::load_slot(&c, new_block, new_slot).unwrap().body,
            "thinking-run-c"
        );
        let fk_errors: i64 = c
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(fk_errors, 0);
    }
}
