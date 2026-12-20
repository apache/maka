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
    let mut missing = c.prepare_cached(
        r#"SELECT role IN ('"user"','"assistant"','"failure"') FROM agent_recall_messages d
           WHERE id=?1 AND internal=0 AND NOT EXISTS (SELECT 1 FROM agent_recall_meta WHERE id=d.id)"#)?;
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
        let mut rows = c.prepare_cached(
            r#"SELECT id,block_slot,internal=0 AND role IN ('"user"','"assistant"','"failure"'),
                      body_bytes>0 AND internal=0 AND role<>'"compaction"' AND body_ref_sequence IS NULL
               FROM agent_recall_messages WHERE block_id=? ORDER BY block_slot"#)?;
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
            for id in &self.loose {
                if let Some((body, fields, conv)) = c.prepare_cached(
                    r#"SELECT maka_content_text(body,body_encoding),maka_content_text(fields_json,fields_encoding),role IN ('"user"','"assistant"','"failure"')
                       FROM agent_recall_messages WHERE id=? AND block_id IS NULL"#)?
                    .query_row([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get(2)?))).optional()? {
                    loose.push(Postings::new(*id,&body,&serde_json::from_str::<Vec<FieldSpan>>(&fields)?,conv)?);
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
        let namespace = c.prepare_cached(
            r#"SELECT n.id,n.owner,n.session,a.archived_at_ms,a.tail_sequence,a.tail_prefix_digest,a.recall_slimmed,
                      COALESCE(rh.sequence,0),
                      EXISTS(SELECT 1 FROM agent_recall_messages d WHERE d.namespace_id=n.id
                             AND (d.role IN ('"tool_result"','"tool_call"') OR
                                  (d.internal=1 AND d.role NOT IN ('"assistant"','"failure"','"user"')))),
                      EXISTS(SELECT 1 FROM agent_session_history h INDEXED BY agent_session_history_tool
                             WHERE h.namespace_id=n.id AND h.tool_use_id IS NOT NULL),
                      COALESCE((SELECT MAX(h.sequence) FROM agent_session_history h WHERE h.namespace_id=n.id),0)
               FROM agent_namespaces n
               LEFT JOIN agent_session_archives a ON a.namespace_id=n.id
               LEFT JOIN agent_recall_heads rh ON rh.owner=n.owner AND rh.session=n.session
               WHERE n.id>?1 AND n.id<=?2 ORDER BY n.id LIMIT 1"#,
        )?.query_row([cursor,last], |r| {
            Ok((r.get::<_, i64>(0)?,r.get::<_, String>(1)?,r.get::<_, String>(2)?,
                r.get::<_, Option<i64>>(3)?, r.get::<_, Option<i64>>(4)?,
                r.get::<_, Option<Vec<u8>>>(5)?, r.get::<_, Option<bool>>(6)?,
                r.get::<_, i64>(7)?, r.get::<_, bool>(8)?, r.get::<_, bool>(9)?, r.get::<_, i64>(10)?))
        }).optional()?;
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

pub async fn backfill_step(data: &DataWriter) -> Result<bool, StoreError> {
    if let Some(page) = data.query(ReadPage).await? {
        data.write(page).await?;
    } else if let Some(page) = data.query(ReadStagePage).await? {
        data.write(CommitStagePage(Arc::new(page.decode().await?)))
            .await?;
    } else {
        return Ok(false);
    }
    Ok(true)
}
