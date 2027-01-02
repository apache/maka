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

use super::{Owner, Scope, authorize, cut, open, source, ui, wire};
use maka_agent_state::session_history::source_tree::SourceTree;
use maka_event_log::{
    StoreError,
    connection::Query,
    root_store::DataChange,
    writeback::{Notification, Prepared, Statement},
};
use maka_host_runtime::application::Context;
use rusqlite::{Connection, params};
use tokio::sync::broadcast::{self, error::RecvError};

struct Read(String);

impl Query for Read {
    type Output = ui::StarredReplies;

    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let mut stmt = db.prepare_cached(
            "SELECT position,history_order,turn_id,imported_turn,label
             FROM agent_starred_replies WHERE session=? ORDER BY id",
        )?;
        let mut rows = stmt.query([self.0])?;
        let mut replies = Vec::new();
        while let Some(row) = rows.next()? {
            replies.push(ui::StarredReply {
                position: serde_json::from_str(&row.get::<_, String>(0)?)?,
                order: serde_json::from_str(&row.get::<_, String>(1)?)?,
                turn_id: row.get(2)?,
                imported_turn: row
                    .get::<_, Option<u64>>(3)?
                    .map(maka_agent_facts::history_snapshot::ImportedTurnOrdinal),
                label: row.get(4)?,
            });
        }
        Ok(ui::StarredReplies { replies })
    }
}

pub(crate) async fn read(
    owner: &Owner,
    scope: &Scope,
    session: &str,
) -> Result<ui::StarredReplies, String> {
    authorize(owner, scope, session).await?;
    owner
        .store
        .data_writer()
        .map_err(|e| e.to_string())?
        .query(Read(session.to_owned()))
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn watch(
    owner: &Owner,
    context: &Context,
    session: String,
) -> Result<serde_json::Value, String> {
    let mut changes = owner.star_changes.subscribe();
    loop {
        let page = read(owner, context.scope(), &session).await?;
        context.emit(super::super::encode(page)?).await?;
        loop {
            tokio::select! {
                biased;
                _ = context.scope().cancellation.cancelled() => return Err("agent_observation_cancelled".into()),
                event = changes.recv() => match event {
                    Ok(id) if id != session => continue,
                    Ok(_) | Err(RecvError::Lagged(_)) => break,
                    Err(RecvError::Closed) => return Err("agent_observation_closed".into()),
                }
            }
        }
    }
}

struct SetStar {
    session: String,
    position: String,
    reply: Option<ui::StarredReply>,
    changes: broadcast::Sender<String>,
}

impl Statement for SetStar {
    type Value = Option<(broadcast::Sender<String>, String)>;
    type Output = ();

    fn execute(&self, db: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let changed = if let Some(reply) = &self.reply {
            if db.query_row(
                "SELECT EXISTS(SELECT 1 FROM session_retirements WHERE session_id=?)",
                [&self.session],
                |row| row.get::<_, bool>(0),
            )? {
                return Err(StoreError::SessionNotFound);
            }
            db.prepare_cached(
                "INSERT INTO agent_starred_replies(session,position,history_order,turn_id,imported_turn,label)
                 VALUES(?,?,?,?,?,?) ON CONFLICT(session,position) DO NOTHING",
            )?.execute(params![self.session, self.position, serde_json::to_string(&reply.order)?,
                reply.turn_id, reply.imported_turn.map(|turn| turn.0), reply.label])?
        } else {
            db.prepare_cached("DELETE FROM agent_starred_replies WHERE session=? AND position=?")?
                .execute(params![self.session, self.position])?
        } != 0;
        Ok(Prepared {
            value: changed.then(|| (self.changes.clone(), self.session.clone())),
            changed,
            notification: Notification::NONE,
        })
    }

    fn committed(change: Self::Value) {
        if let Some((changes, session)) = change {
            let _ = changes.send(session);
        }
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(error, StoreError::SessionNotFound)
    }
}

pub(crate) async fn set(
    owner: &Owner,
    scope: &Scope,
    input: ui::SetReplyStarred,
) -> Result<DataChange, String> {
    let history = open(owner, scope, &input.session_id).await?;
    input.position.validate().map_err(str::to_owned)?;
    let position = serde_json::to_string(&input.position).map_err(|e| e.to_string())?;
    let reply = if input.starred {
        let fence = cut(&history, None).await?;
        let tree = SourceTree::live(&history, &fence, Some(&scope.cancellation))
            .await
            .map_err(|e| e.to_string())?;
        let selected = source::unpaired_without_media(
            &tree,
            &input.position,
            None,
            &mut source::Cache::default(),
            &scope.cancellation,
        )
        .await?;
        let chunk = &selected.row.chunk;
        if chunk.role != wire::Role::Assistant
            || chunk.field != wire::HistoryField::Body
            || !selected.row.visible
            || chunk.source_citation
            || chunk.tool.is_some()
            || (chunk.imported_turn.is_none() && (!chunk.final_output || chunk.turn_id.is_none()))
        {
            return Err("agent_history_not_reply".into());
        }
        let excerpt = source::display(
            &selected,
            wire::HistoryView::Chat,
            wire::SourcePosition::Start,
            384,
            &scope.cancellation,
        )
        .await?;
        let chunk = selected.row.chunk;
        Some(ui::StarredReply {
            position: input.position,
            order: chunk.order,
            turn_id: chunk.turn_id,
            imported_turn: chunk.imported_turn,
            label: excerpt.text.chars().take(96).collect(),
        })
    } else {
        None
    };
    let writer = owner.store.data_writer().map_err(|e| e.to_string())?;
    Ok(writer.prepare(SetStar {
        session: input.session_id,
        position,
        reply,
        changes: owner.star_changes.clone(),
    }))
}
