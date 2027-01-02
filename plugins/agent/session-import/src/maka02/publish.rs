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
    Chat, session_messages,
    turn::{Body, Message, Turn},
};
use crate::{
    Error, ExactContent, ExactMessage, ExactPart, ExactSink, ExactTranscript,
    exact::{
        content::Interrupted,
        rows::{Evidence, Row},
    },
};
use maka_agent_facts::{history_snapshot::ImportedTurnOrdinal, import::Source};
use serde_json::Value;

impl Chat {
    pub async fn publish(
        self,
        session_id: &str,
        sink: &mut dyn ExactSink,
    ) -> Result<ExactTranscript, Error> {
        let mut evidence = Evidence::new(sink);
        for (name, table) in [
            ("session_metadata", &self.session),
            (session_messages::CHUNKS, &self.chunks),
        ] {
            for row in Row::all(table) {
                evidence.record(name, row, vec![]).await?;
            }
        }
        let (table, chunks) = (self.rows, self.chunks);
        let (table, turns) = tokio::task::spawn_blocking(move || {
            let turns = Turn::group(session_messages::read(&table, &chunks)?);
            Ok::<_, Error>((table, turns))
        })
        .await??;
        let readable = |turn: &Turn| turn.rows.iter().any(|row| !row.messages.is_empty());
        if !turns.iter().any(readable) {
            return Err(Error::Invalid("source contains no readable conversation"));
        }
        for (turn, ordinal) in turns.into_iter().zip(0..) {
            for turn_row in turn.rows {
                let mut messages = Vec::with_capacity(turn_row.messages.len());
                for Message { origin, body } in turn_row.messages {
                    messages.push(ExactMessage {
                        reply_info: None,
                        source_message_id: Some(origin.id),
                        source_turn_id: turn.id.clone(),
                        turn_ordinal: ImportedTurnOrdinal(ordinal),
                        timestamp: origin.at,
                        role: body.role(),
                        parts: parts(body),
                        provider_metadata: Value::Null,
                    });
                }
                let row = Row::new(&table.columns, &table.rows[turn_row.row]);
                evidence.record("session_messages", row, messages).await?;
            }
        }
        Ok(ExactTranscript {
            source: Source {
                adapter: "maka02".into(),
                session_id: session_id.into(),
            },
            cwd: self.cwd,
            title: self.title,
            fingerprint: evidence.finish(),
        })
    }
}

fn parts(body: Body) -> Vec<ExactPart> {
    match body {
        Body::Prompt(prompt) => vec![ExactPart::Input {
            content: prompt.input,
            media: Vec::new(),
        }],
        Body::Assistant(parts) => parts
            .into_iter()
            .map(|part| ExactPart::Model { part })
            .collect(),
        Body::Returned {
            call_id,
            name,
            result,
        } => vec![ExactPart::ToolReturn {
            call_id,
            name,
            output: result.output,
            is_error: result.is_error,
            projection: vec![ExactContent::Text(result.shown)],
        }],
        Body::Interrupted { call_id, name } => {
            vec![Interrupted::Unknown.tool_return(call_id, name)]
        }
    }
}
