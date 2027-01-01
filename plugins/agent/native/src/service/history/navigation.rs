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
use maka_agent_state::{recall::Field, session_history::navigation::SourceFind};

pub(crate) async fn search(
    owner: &Owner,
    scope: &Scope,
    input: ui::HistorySearch,
) -> Result<ui::HistorySearchPage, String> {
    let history = open(owner, scope, &input.session_id).await?;
    let cut = cut(&history, Some(input.through)).await?;
    let tree = maka_agent_state::session_history::source_tree::SourceTree::live(
        &history,
        &cut,
        Some(&scope.cancellation),
    )
    .await
    .map_err(|error| error.to_string())?;
    let fields = input.fields.map(|allowed| {
        allowed
            .into_iter()
            .filter_map(|field| match field {
                wire::SourceField::Body => Some(Field::Body),
                wire::SourceField::Thinking => Some(Field::Thinking),
                wire::SourceField::ToolName => Some(Field::ToolName),
                wire::SourceField::FailureMessage => Some(Field::FailureMessage),
                wire::SourceField::ErrorClass => Some(Field::ErrorClass),
                wire::SourceField::Arguments => Some(Field::Arguments),
                wire::SourceField::Result => Some(Field::Result),
                wire::SourceField::Receipt => Some(Field::Receipt),
                wire::SourceField::ProviderMetadata | wire::SourceField::Original => None,
            })
            .collect::<Vec<_>>()
    });
    let transcript_filter = match input.chat_mode {
        Some(ui::HistorySearchChatMode::Ordinary) => {
            maka_agent_state::session_history::source_tree::TranscriptFilter::Chat
        }
        Some(ui::HistorySearchChatMode::Baka) => {
            match owner
                .baka_chat_send_user_turns(&input.session_id, &scope.cancellation)
                .await?
            {
                Some(send_user_turns) => {
                    maka_agent_state::session_history::source_tree::TranscriptFilter::BakaChat {
                        send_user_turns,
                    }
                }
                None => maka_agent_state::session_history::source_tree::TranscriptFilter::Chat,
            }
        }
        None => maka_agent_state::session_history::source_tree::TranscriptFilter::All,
    };
    let mut request = SourceFind {
        after: input.after,
        query: input.query,
        case_sensitive: input.case_sensitive,
        whole_word: input.whole_word,
        include_internal: input.include_internal,
        fields,
        transcript_filter,
    };
    let mut cache = source::Cache::default();
    let page = loop {
        let mut page = tree
            .find_page(request.clone(), scope.cancellation.clone())
            .await
            .map_err(|error| error.to_string())?;
        let mut matches = Vec::new();
        let query_filter = source::SearchQueryFilter {
            query: &request.query,
            case_sensitive: request.case_sensitive,
            whole_word: request.whole_word,
        };
        for mut found in page.matches {
            if let Some((position, order)) = source::search_anchor(
                &tree,
                &found.position,
                found.order,
                input.chat_mode,
                Some(query_filter),
                &mut cache,
                &scope.cancellation,
            )
            .await?
            {
                found.position = position;
                found.order = order;
                matches.push(found);
            }
        }
        page.matches = matches;
        if !page.matches.is_empty() || page.next_after.is_none() {
            break page;
        }
        request.after = page.next_after;
    };
    check_cancelled(scope)?;
    Ok(ui::HistorySearchPage::Ready {
        through: cut.through_sequence,
        matches: page
            .matches
            .into_iter()
            .map(|found| ui::HistoryMatch {
                position: found.position,
                order: found.order,
                field: match found.field {
                    Field::Body => wire::SourceField::Body,
                    Field::Thinking => wire::SourceField::Thinking,
                    Field::ToolName => wire::SourceField::ToolName,
                    Field::FailureMessage => wire::SourceField::FailureMessage,
                    Field::ErrorClass => wire::SourceField::ErrorClass,
                    Field::Arguments => wire::SourceField::Arguments,
                    Field::Result => wire::SourceField::Result,
                    Field::Receipt => wire::SourceField::Receipt,
                },
                preview: found.preview,
            })
            .collect(),
        next_after: page.next_after,
    })
}
pub(crate) async fn landmarks(
    owner: &Owner,
    scope: &Scope,
    input: ui::HistoryLandmarksRead,
) -> Result<ui::HistoryLandmarks, String> {
    let history = open(owner, scope, &input.session_id).await?;
    let cut = cut(&history, Some(input.through)).await?;
    let tree = maka_agent_state::session_history::source_tree::SourceTree::live(
        &history,
        &cut,
        Some(&scope.cancellation),
    )
    .await
    .map_err(|error| error.to_string())?;
    let baka_turn_labels = owner
        .baka_turn_landmark_labels(&input.session_id, &scope.cancellation)
        .await?;
    let extra_turns: Vec<&str> = baka_turn_labels.keys().map(String::as_str).collect();
    let landmarks = tree
        .landmarks(64, &extra_turns, scope.cancellation.clone())
        .await
        .map_err(|error| error.to_string())?;
    let turns = landmarks
        .iter()
        .filter_map(|m| m.turn_id.as_deref())
        .collect::<Vec<_>>();
    let mut replies = owner
        .store
        .data_writer()
        .map_err(|e| e.to_string())?
        .query(RoomReplies(
            input.session_id,
            serde_json::to_string(&turns).map_err(|e| e.to_string())?,
        ))
        .await
        .map_err(|e| e.to_string())?;
    check_cancelled(scope)?;
    Ok(ui::HistoryLandmarks {
        through: cut.through_sequence,
        landmarks: landmarks
            .into_iter()
            .map(|landmark| {
                let label = if landmark.origin.is_some() {
                    landmark
                        .turn_id
                        .as_deref()
                        .and_then(|turn_id| baka_turn_labels.get(turn_id))
                        .cloned()
                        .unwrap_or_default()
                } else {
                    landmark.label
                };
                let (label, room_reply) =
                    match landmark.turn_id.as_ref().and_then(|id| replies.remove(id)) {
                        Some((summary, target)) => (summary, Some(target)),
                        None => (label, None),
                    };
                ui::HistoryLandmark {
                    room_reply,
                    turn_id: landmark.turn_id,
                    imported_turn: landmark.imported_turn,
                    position: landmark.position,
                    order: landmark.order,
                    last_position: landmark.last_position,
                    last_order: landmark.last_order,
                    label,
                    origin: landmark.origin,
                }
            })
            .collect(),
    })
}

struct RoomReplies(String, String);
impl maka_event_log::connection::Query for RoomReplies {
    type Output = std::collections::HashMap<String, (String, ui::RoomReply)>;
    fn execute(
        self,
        db: &rusqlite::Connection,
    ) -> Result<Self::Output, maka_event_log::StoreError> {
        let mut stmt = db.prepare_cached(
            "SELECT turn,label,room,message FROM agent_room_reply_landmarks WHERE session=? AND turn IN (SELECT value FROM json_each(?))",
        )?;
        Ok(stmt
            .query_map([self.0, self.1], |r| {
                Ok((
                    r.get(0)?,
                    (
                        r.get(1)?,
                        ui::RoomReply {
                            session_id: r.get(2)?,
                            message_id: r.get(3)?,
                        },
                    ),
                ))
            })?
            .collect::<Result<_, _>>()?)
    }
}
