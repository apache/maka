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

use maka_agent_facts::durable::RunOwner;
use maka_event_log::{
    StoreError,
    connection::Query,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone)]
pub struct Inbox {
    pub source_root: String,
    pub op_id: Uuid,
    pub digest: String,
}

impl Inbox {
    pub fn is_conflict(error: &StoreError) -> bool {
        matches!(error.underlying(), StoreError::InvalidTransition(reason) if reason == "cross_root_operation_digest_conflict")
    }

    pub async fn receipt(&self, writer: &DataWriter) -> Result<Option<Value>, StoreError> {
        writer.query(self.clone()).await
    }

    pub fn read(&self, db: &Connection) -> Result<Option<Value>, StoreError> {
        let row: Option<(String, String)> = db.query_row(
            "SELECT digest, receipt_json FROM agent_cross_root_inbox WHERE source_root=? AND op_id=?",
            params![self.source_root, self.op_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        match row {
            Some((digest, _)) if digest != self.digest => Err(crate::store::invalid(
                "cross_root_operation_digest_conflict",
            )),
            Some((_, receipt)) => Ok(Some(serde_json::from_str(&receipt)?)),
            None => Ok(None),
        }
    }

    pub fn record(
        &self,
        db: &Connection,
        receipt: &Value,
        input: Option<&Value>,
    ) -> Result<(), StoreError> {
        db.execute(
            "INSERT INTO agent_cross_root_inbox(source_root, op_id, digest, receipt_json, input_json) VALUES(?,?,?,?,?)",
            params![
                self.source_root, self.op_id.to_string(), self.digest, serde_json::to_string(receipt)?,
                input.map(serde_json::to_string).transpose()?,
            ],
        )?;
        Ok(())
    }
}

impl Query for Inbox {
    type Output = Option<Value>;
    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        self.read(db)
    }
}

pub struct Outgoing {
    pub op_id: Uuid,
    pub request: Value,
}

impl Outgoing {
    pub fn insert(
        &self,
        db: &Connection,
        owner: &RunOwner,
        room: Option<&str>,
    ) -> Result<(), StoreError> {
        db.execute(
            "INSERT INTO agent_cross_root_outbox(owner, op_id, room, request_json) VALUES(?,?,?,?)",
            params![
                serde_json::to_string(owner)?,
                self.op_id.to_string(),
                room,
                serde_json::to_string(&self.request)?
            ],
        )?;
        Ok(())
    }
}

/// A direct dispatch can complete before the sending Host observes its response.
pub struct RecordDirectDispatch {
    pub owner: RunOwner,
    pub outgoing: Outgoing,
}

impl Statement for RecordDirectDispatch {
    type Value = ();
    type Output = ();

    fn execute(&self, db: &Connection) -> Result<Prepared<()>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let id = self.outgoing.op_id.to_string();
        let request = serde_json::to_string(&self.outgoing.request)?;
        let changed = db.execute(
            "INSERT INTO agent_cross_root_outbox(owner, op_id, request_json, next_attempt)
             VALUES(?,?,?,NULL) ON CONFLICT(owner, op_id) DO NOTHING",
            params![owner, id, request],
        )? != 0;
        if !changed {
            let original: String = db.query_row(
                "SELECT request_json FROM agent_cross_root_outbox WHERE owner=? AND op_id=?",
                params![owner, id],
                |row| row.get(0),
            )?;
            if original != request {
                return Err(crate::store::invalid(
                    "cross_root_operation_digest_conflict",
                ));
            }
        }
        Ok(Prepared {
            value: (),
            changed,
            notification: Notification::NONE,
        })
    }

    fn committed((): ()) {}
    fn isolated_rejection(error: &StoreError) -> bool {
        Inbox::is_conflict(error)
    }
}

pub struct OriginalDirectDispatch {
    pub owner: RunOwner,
    pub op_id: Uuid,
    pub target_root: String,
    pub worker_session: String,
    pub caller_session: String,
}

impl OriginalDirectDispatch {
    pub fn verify(&self, db: &Connection) -> Result<(), StoreError> {
        let matches: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_cross_root_outbox WHERE owner=?1 AND op_id=?2 AND room IS NULL
              AND json_extract(request_json, '$.operation.targetRoot')=?3
              AND json_extract(request_json, '$.operation.action.kind')='send'
              AND json_extract(request_json, '$.operation.action.input.sessionId')=?4
              AND json_extract(request_json, '$.operation.action.caller.sessionId')=?5
              AND json_extract(request_json, '$.operation.action.input.onComplete') IS NOT 'none')",
            params![serde_json::to_string(&self.owner)?, self.op_id.to_string(),
                self.target_root, self.worker_session, self.caller_session],
            |row| row.get(0),
        )?;
        if !matches {
            return Err(crate::store::invalid(
                "cross_root_completion_without_original_delivery",
            ));
        }
        Ok(())
    }

    pub fn is_missing(error: &StoreError) -> bool {
        matches!(error.underlying(), StoreError::InvalidTransition(reason)
            if reason == "cross_root_completion_without_original_delivery")
    }
}

pub struct NextOutgoing(pub RunOwner);

impl Query for NextOutgoing {
    type Output = Option<(String, i64, Value)>;

    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let row: Option<(String, i64, String)> = db
            .query_row(
                "SELECT op_id, next_attempt, request_json FROM agent_cross_root_outbox
             WHERE owner=? AND next_attempt IS NOT NULL ORDER BY next_attempt, op_id LIMIT 1",
                [serde_json::to_string(&self.0)?],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        row.map(|(id, at, request)| Ok((id, at, serde_json::from_str(&request)?)))
            .transpose()
    }
}

pub enum Dispatch {
    RetryAt(i64),
    Settled(Value),
}

pub struct SetDispatch {
    pub owner: RunOwner,
    pub op_id: String,
    pub result: Dispatch,
}

impl Statement for SetDispatch {
    type Value = ();
    type Output = ();

    fn execute(&self, db: &Connection) -> Result<Prepared<()>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let changed = match &self.result {
            Dispatch::RetryAt(at) => db.execute(
                "UPDATE agent_cross_root_outbox SET next_attempt=? WHERE owner=? AND op_id=? AND next_attempt IS NOT NULL",
                params![at, owner, self.op_id],
            )?,
            Dispatch::Settled(receipt) => {
                let room: Option<Option<String>> = db
                    .query_row(
                        "UPDATE agent_cross_root_outbox SET next_attempt=NULL, receipt_json=?
                     WHERE owner=? AND op_id=? AND next_attempt IS NOT NULL RETURNING room",
                        params![serde_json::to_string(receipt)?, owner, self.op_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(Some(room)) = room {
                    db.execute(
                        "UPDATE agent_rooms SET revision=revision+1 WHERE owner=? AND session=?",
                        params![owner, room],
                    )?;
                    return Ok(Prepared {
                        value: (),
                        changed: true,
                        notification: Notification::METADATA.with_sessions([room]),
                    });
                }
                usize::from(room.is_some())
            }
        };
        Ok(Prepared {
            value: (),
            changed: changed != 0,
            notification: Notification::NONE,
        })
    }

    fn committed((): ()) {}

    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

pub struct Watch {
    pub session: String,
    pub message: String,
    pub route: Value,
}
impl Watch {
    pub fn insert(&self, db: &Connection, owner: &RunOwner) -> Result<(), StoreError> {
        db.execute(
            "INSERT INTO agent_cross_root_watches(owner, session, message, route_json) VALUES(?,?,?,?)",
            params![serde_json::to_string(owner)?, self.session, self.message, serde_json::to_string(&self.route)?],
        )?;
        Ok(())
    }
}

pub struct PendingWatches {
    pub owner: RunOwner,
    pub after: Option<(String, String)>,
}

impl Query for PendingWatches {
    type Output = Vec<Watch>;

    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let (session, message) = self.after.unwrap_or_default();
        let mut statement = db.prepare_cached(
            "SELECT w.session, w.message, w.route_json FROM agent_cross_root_watches w
             LEFT JOIN agent_queue_items q ON q.session=w.session AND q.message=w.message
             WHERE w.owner=? AND (w.session, w.message)>(?,?) AND q.state IS NOT 'pending'
             ORDER BY w.session, w.message LIMIT 64",
        )?;
        let mut rows = statement.query(params![
            serde_json::to_string(&self.owner)?,
            session,
            message
        ])?;
        let mut watches = Vec::new();
        while let Some(row) = rows.next()? {
            watches.push(Watch {
                session: row.get(0)?,
                message: row.get(1)?,
                route: serde_json::from_str(&row.get::<_, String>(2)?)?,
            });
        }
        Ok(watches)
    }
}

pub struct PublishCompletion {
    pub owner: RunOwner,
    pub watch: Watch,
    pub outgoing: Outgoing,
}

impl Statement for PublishCompletion {
    type Value = ();
    type Output = ();

    fn execute(&self, db: &Connection) -> Result<Prepared<()>, StoreError> {
        let changed = db.execute(
            "DELETE FROM agent_cross_root_watches WHERE owner=? AND session=? AND message=?",
            params![
                serde_json::to_string(&self.owner)?,
                self.watch.session,
                self.watch.message
            ],
        )? != 0;
        if changed {
            self.outgoing.insert(db, &self.owner, None)?;
        }
        Ok(Prepared {
            value: (),
            changed,
            notification: Notification::METADATA,
        })
    }

    fn committed((): ()) {}

    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}
