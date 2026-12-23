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
    blocks::{self, BLOCK_MAX_MESSAGES, BLOCK_TARGET_RAW_BYTES, BlockSlot},
    fold, terms,
};
use maka_event_log::{StoreError, content};
use rusqlite::{Connection, params};

fn encode_inline(raw: &str) -> Result<(Vec<u8>, i64), StoreError> {
    if raw.len() < content::DICT_MIN_BYTES {
        return Ok((raw.as_bytes().to_vec(), content::ENCODING_RAW));
    }
    let encoded = content::encode(raw.as_bytes())?;
    Ok((encoded.payload.into_owned(), encoded.encoding))
}

struct PendingRow {
    id: i64,
    ns_id: i64,
    sequence: i64,
    ordinal: i64,
    run: String,
    turn: String,
    message: String,
    at: i64,
    role: String,
    body_bytes: i64,
    origin_json: Option<String>,
    internal: i64,
    attachments: String,
    body_ref_sequence: Option<i64>,
    body_ref_start: Option<i64>,
    body_ref_end: Option<i64>,
    slot: BlockSlot,
}

fn flush_sealed_block(
    c: &Connection,
    insert_msg: &mut rusqlite::Statement<'_>,
    rows: &mut Vec<PendingRow>,
) -> Result<(), StoreError> {
    if rows.is_empty() {
        return Ok(());
    }
    let ns_id = rows[0].ns_id;
    let run = rows[0].run.clone();
    let slots: Vec<BlockSlot> = rows.iter().map(|r| r.slot.clone()).collect();
    let block_id = blocks::insert_block(c, ns_id, &run, &slots)?;
    let folded: Vec<_> = slots.iter().map(|s| fold(&s.body)).collect();
    let grams = terms::grams_multi(folded.iter().map(String::as_str));
    if !grams.is_empty() {
        c.prepare_cached("INSERT INTO agent_recall_terms(rowid,grams) VALUES(?,?)")?
            .execute(params![block_id, grams])?;
    }
    for (slot_idx, row) in rows.drain(..).enumerate() {
        insert_msg.execute(params![
            row.id,
            row.ns_id,
            row.sequence,
            row.ordinal,
            row.run,
            row.turn,
            row.message,
            row.at,
            row.role,
            &b""[..],
            content::ENCODING_RAW,
            row.body_bytes,
            &b"[]"[..],
            content::ENCODING_RAW,
            row.origin_json,
            row.internal,
            row.attachments,
            &b"[]"[..],
            content::ENCODING_RAW,
            row.body_ref_sequence,
            row.body_ref_start,
            row.body_ref_end,
            Some(block_id),
            Some(slot_idx as i64),
        ])?;
    }
    Ok(())
}

pub(crate) fn run(c: &Connection) -> Result<(), StoreError> {
    c.execute_batch(
        r#"CREATE TABLE "agent_recall_messages_v89" (
             id INTEGER PRIMARY KEY,
             namespace_id INTEGER NOT NULL REFERENCES agent_namespaces(id),
             sequence INTEGER NOT NULL,
             ordinal INTEGER NOT NULL,
             run TEXT NOT NULL REFERENCES agent_run_specs(run),
             turn TEXT NOT NULL,
             message TEXT NOT NULL,
             at INTEGER NOT NULL,
             role TEXT NOT NULL,
             body BLOB NOT NULL,
             body_encoding INTEGER NOT NULL DEFAULT 0 CHECK(body_encoding IN (0, 1, 2, 3)),
             body_bytes INTEGER NOT NULL DEFAULT 0 CHECK(body_bytes >= 0),
             fields_json BLOB NOT NULL,
             fields_encoding INTEGER NOT NULL DEFAULT 0 CHECK(fields_encoding IN (0, 1, 2, 3)),
             origin_json TEXT CHECK(origin_json IS NULL OR json_valid(origin_json)),
             internal INTEGER NOT NULL CHECK(internal IN(0,1)),
             attachments TEXT NOT NULL CHECK(json_valid(attachments)),
             references_json BLOB NOT NULL,
             references_encoding INTEGER NOT NULL DEFAULT 0 CHECK(references_encoding IN (0, 1, 2, 3)),
             body_ref_sequence INTEGER,
             body_ref_start INTEGER,
             body_ref_end INTEGER,
             block_id INTEGER REFERENCES agent_recall_blocks(id),
             block_slot INTEGER,
             UNIQUE(namespace_id, sequence, ordinal),
             UNIQUE(namespace_id, message),
             CHECK(fields_encoding != 0 OR json_valid(CAST(fields_json AS TEXT))),
             CHECK(references_encoding != 0 OR json_valid(CAST(references_json AS TEXT)))
         )"#,
    )?;

    c.execute(
        "INSERT INTO agent_recall_terms(agent_recall_terms) VALUES('delete-all')",
        [],
    )?;

    {
        let mut read = c.prepare(
            "SELECT m.id, m.namespace_id, m.sequence, m.ordinal, m.run, m.turn, m.message,
                    m.at, m.role, m.body, m.fields_json, m.origin_json, m.internal,
                    m.attachments, m.references_json,
                    m.body_ref_sequence, m.body_ref_start, m.body_ref_end,
                    COALESCE(r.terminal IS NOT NULL, 1) AS is_terminated
             FROM agent_recall_messages m
             LEFT JOIN agent_runs r ON r.run = m.run
             ORDER BY m.namespace_id, m.run, m.id",
        )?;
        let mut insert_msg = c.prepare(
            "INSERT INTO agent_recall_messages_v89(
                id, namespace_id, sequence, ordinal, run, turn, message, at, role,
                body, body_encoding, body_bytes,
                fields_json, fields_encoding,
                origin_json, internal, attachments,
                references_json, references_encoding,
                body_ref_sequence, body_ref_start, body_ref_end,
                block_id, block_slot
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24)",
        )?;
        let mut insert_fts =
            c.prepare("INSERT INTO agent_recall_terms(rowid, grams) VALUES(?1, ?2)")?;

        let mut pending: Vec<PendingRow> = Vec::new();
        let mut pending_bytes = 0usize;
        let mut rows = read.query([])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let ns_id: i64 = row.get(1)?;
            let sequence: i64 = row.get(2)?;
            let ordinal: i64 = row.get(3)?;
            let run: String = row.get(4)?;
            let turn: String = row.get(5)?;
            let message: String = row.get(6)?;
            let at: i64 = row.get(7)?;
            let role: String = row.get(8)?;
            let body: String = row.get(9)?;
            let fields_json: String = row.get(10)?;
            let origin_json: Option<String> = row.get(11)?;
            let internal: i64 = row.get(12)?;
            let attachments: String = row.get(13)?;
            let references_json: String = row.get(14)?;
            let body_ref_sequence: Option<i64> = row.get(15)?;
            let body_ref_start: Option<i64> = row.get(16)?;
            let body_ref_end: Option<i64> = row.get(17)?;
            let is_terminated: bool = row.get(18)?;
            let body_bytes = i64::try_from(body.len()).unwrap_or(i64::MAX);

            if is_terminated {
                let entry_len = body.len() + fields_json.len() + references_json.len();
                let group_changed = pending
                    .first()
                    .is_some_and(|first| first.ns_id != ns_id || first.run != run);
                if !pending.is_empty()
                    && (group_changed
                        || pending.len() >= BLOCK_MAX_MESSAGES
                        || pending_bytes.saturating_add(entry_len) > BLOCK_TARGET_RAW_BYTES)
                {
                    flush_sealed_block(c, &mut insert_msg, &mut pending)?;
                    pending_bytes = 0;
                }
                pending_bytes = pending_bytes.saturating_add(entry_len);
                pending.push(PendingRow {
                    id,
                    ns_id,
                    sequence,
                    ordinal,
                    run,
                    turn,
                    message,
                    at,
                    role,
                    body_bytes,
                    origin_json,
                    internal,
                    attachments,
                    body_ref_sequence,
                    body_ref_start,
                    body_ref_end,
                    slot: BlockSlot {
                        body,
                        fields_json,
                        references_json,
                    },
                });
            } else {
                let (body_blob, body_enc) = encode_inline(&body)?;
                let (fields_blob, fields_enc) = encode_inline(&fields_json)?;
                let (refs_blob, refs_enc) = encode_inline(&references_json)?;
                insert_msg.execute(params![
                    id,
                    ns_id,
                    sequence,
                    ordinal,
                    run,
                    turn,
                    message,
                    at,
                    role,
                    body_blob,
                    body_enc,
                    body_bytes,
                    fields_blob,
                    fields_enc,
                    origin_json,
                    internal,
                    attachments,
                    refs_blob,
                    refs_enc,
                    body_ref_sequence,
                    body_ref_start,
                    body_ref_end,
                    Option::<i64>::None,
                    Option::<i64>::None,
                ])?;
                if !body.is_empty() {
                    let folded = fold(&body);
                    let grams = terms::grams(&folded);
                    if !grams.is_empty() {
                        insert_fts.execute(params![-id, grams])?;
                    }
                }
            }
        }
        flush_sealed_block(c, &mut insert_msg, &mut pending)?;
    }

    c.execute_batch(
        r#"DROP TABLE agent_recall_messages;
ALTER TABLE agent_recall_messages_v89 RENAME TO agent_recall_messages;
CREATE INDEX agent_recall_visible_order ON agent_recall_messages(namespace_id, internal, sequence, ordinal);
CREATE INDEX agent_recall_turn ON agent_recall_messages(namespace_id, turn, sequence, ordinal);
CREATE INDEX agent_recall_messages_run ON agent_recall_messages(run);
CREATE INDEX agent_recall_body_ref ON agent_recall_messages(namespace_id, body_ref_sequence) WHERE body_ref_sequence IS NOT NULL;
CREATE INDEX agent_recall_messages_block ON agent_recall_messages(block_id, block_slot) WHERE block_id IS NOT NULL;
"#,
    )?;

    c.execute(
        "INSERT INTO agent_recall_terms(agent_recall_terms) VALUES('optimize')",
        [],
    )?;
    Ok(())
}
