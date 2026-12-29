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
    Chat,
    attachments::Attachments,
    session_messages,
    turn::{Body, Message, Prompt, Shown, Turn},
};
use crate::{
    Error, ExactContent, ExactMessage, ExactPart, ExactSink, ExactTranscript,
    exact::{
        content::Interrupted,
        rows::{Evidence, Row},
    },
};
use maka_agent_facts::{history_snapshot::ImportedTurnOrdinal, import::Source};
use maka_capabilities::filesystem::ReadDirectory;
use serde_json::Value;

impl Chat {
    pub async fn publish(
        self,
        directory: ReadDirectory,
        session_id: &str,
        sink: &mut dyn ExactSink,
    ) -> Result<ExactTranscript, Error> {
        let attachments = Attachments::new(directory, &self.artifacts)?;
        let mut evidence = Evidence::new(sink);
        for (name, table) in [
            ("session_metadata", &self.session),
            (session_messages::CHUNKS, &self.chunks),
            ("artifact_records", &self.artifacts),
        ] {
            for row in Row::all(table) {
                evidence.record(name, row, vec![]).await?;
            }
        }
        let (rows, chunks) = (self.rows, self.chunks);
        let (rows, turns) = tokio::task::spawn_blocking(move || {
            let turns = Turn::group(session_messages::read(&rows, &chunks)?);
            Ok::<_, Error>((rows, turns))
        })
        .await??;
        let mut rows_of_turns = turns.iter().flat_map(|turn| &turn.rows);
        if rows_of_turns.all(|row| row.messages.is_empty()) {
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
                        parts: parts(body, &attachments).await?,
                        provider_metadata: Value::Null,
                    });
                }
                let row = Row::new(&rows.columns, &rows.rows[turn_row.row]);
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

async fn parts(body: Body, attachments: &Attachments) -> Result<Vec<ExactPart>, Error> {
    Ok(match body {
        Body::Prompt(prompt) => vec![input(*prompt, attachments).await?],
        Body::Assistant(parts) => parts
            .into_iter()
            .map(|part| ExactPart::Model { part })
            .collect(),
        Body::Returned {
            call_id,
            name,
            result,
        } => {
            let mut projection = Vec::with_capacity(result.shown.len());
            for shown in result.shown {
                projection.push(match shown {
                    Shown::Text(text) => ExactContent::Text(text),
                    Shown::Attachment(attachment) => attachments.open(attachment).await?,
                });
            }
            vec![ExactPart::ToolReturn {
                call_id,
                name,
                output: result.output,
                is_error: result.is_error,
                projection,
            }]
        }
        Body::Interrupted { call_id, name } => {
            vec![Interrupted::Unknown.tool_return(call_id, name)]
        }
    })
}

async fn input(prompt: Prompt, attachments: &Attachments) -> Result<ExactPart, Error> {
    let mut content = prompt.input;
    let mut media = Vec::new();
    for attachment in prompt.attachments {
        match attachments.open(attachment).await? {
            ExactContent::Media(file) => media.push(file),
            ExactContent::Text(name) => {
                content.text.push_str(&format!("\n{name}"));
                if let Some(shown) = &mut content.display_text {
                    shown.push_str(&format!("\n{name}"));
                }
            }
        }
    }
    Ok(ExactPart::Input { content, media })
}
