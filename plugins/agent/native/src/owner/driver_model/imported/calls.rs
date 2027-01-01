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

//! Which result of an imported chat belongs to which call, and where it is sent.
//!
//! Providers refuse a call without a result right behind it, and a result without its call.
//! A copied chat can have the result further down, after another call or a message of the
//! user, twice, or not at all. The driver and the request inspector walk through the chat
//! part by part and ask here, so that both have the same order.
use super::*;
use maka_model::{ModelPreparationResources, prompt::ContentPart};
use std::collections::{BTreeMap, HashMap, VecDeque};
use tokio_util::sync::CancellationToken;

/// Parts up to this size are read at once, larger ones as a stream.
const INLINE_PART_BYTES: u64 = 32 * 1024;

/// The ordinal of a message and of the part in it.
pub(crate) type Position = (u64, u64);

pub(crate) struct ImportedResult {
    pub(crate) position: Position,
    pub(crate) scope: SessionScope,
    pub(crate) content: ContentRef,
}

impl ImportedResult {
    /// The call id, the tool name and what the model gets.
    pub(crate) async fn output(
        &self,
        snapshot: &Snapshot,
        path: &[RunId],
        language: Language,
        media_projection: preparation::MediaProjection,
        resources: &ModelPreparationResources,
        cancellation: &CancellationToken,
    ) -> Result<(String, String, ToolOutput), RunError> {
        let (call_id, name, projection, is_error) = imported_tool(
            snapshot,
            path,
            self.position.0,
            self.position.1,
            &self.content,
            resources,
            cancellation,
        )
        .await?;
        let output = preparation::project_durable_projection(
            preparation::MediaSource::Snapshot {
                snapshot,
                scope: self.scope.clone().into(),
            },
            &projection,
            is_error,
            language,
            media_projection,
            resources,
            cancellation,
        )
        .await?;
        Ok((call_id, name, output))
    }
}

pub(crate) struct Answer {
    pub(crate) id: String,
    pub(crate) name: String,
    /// `None` if the chat has no result for the call.
    pub(crate) result: Option<ImportedResult>,
}

/// Where a result of the chat goes.
pub(crate) enum Placed {
    /// Behind its open call.
    Answer(ToolOutput),
    /// Into the chat as ordinary context, because it has no open call.
    Context(Message),
}

#[derive(Default)]
pub(crate) struct ImportedCalls {
    /// Whether calls that a provider ran itself need a result behind them too.
    all_need_results: bool,
    /// The calls without a result, in their order.
    open: BTreeMap<u64, (String, String)>,
    open_ids: HashMap<String, u64>,
    opened: u64,
    /// Whether some of the open calls that belong together already have their result.
    answering: bool,
    /// What comes under each call id further down: a result, or `None` for another call,
    /// because some providers use their ids again.
    later: HashMap<String, VecDeque<(Position, Option<ImportedResult>)>>,
    /// The places of everything that went into `later`.
    places: VecDeque<(Position, String)>,
    /// The last message that was searched for `later`.
    searched: Option<u64>,
    searched_all: bool,
    /// Results that were sent before their place in the chat.
    sent: BTreeSet<Position>,
}

impl ImportedCalls {
    /// `chat_completions` tells whether the chat goes out in that format. It has no calls that
    /// the provider runs itself, so they are sent as ordinary ones. The other formats keep
    /// them apart, and their results become ordinary context.
    pub(crate) fn new(chat_completions: bool) -> Self {
        Self {
            all_need_results: chat_completions,
            ..Self::default()
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// Whether the open calls need their results before this part of an assistant message.
    ///
    /// Parallel calls can be separate messages and still belong together. A message that
    /// starts with something else is the next answer.
    pub(crate) fn end_before(&self, position: Position, part: &ModelPart) -> bool {
        !self.open.is_empty()
            && (self.answering
                || match part {
                    ModelPart::ToolCall { call }
                        if self.all_need_results || !call.provider_executed =>
                    {
                        self.open_ids.contains_key(&call.id)
                    }
                    _ => position.1 == 0,
                })
    }

    pub(crate) fn open(&mut self, part: &AssistantPart) {
        if let AssistantPart::ToolCall {
            tool_call_id,
            tool_name,
            provider_executed,
            ..
        } = part
            && (self.all_need_results || *provider_executed != Some(true))
        {
            self.opened += 1;
            self.open_ids.insert(tool_call_id.clone(), self.opened);
            self.open
                .insert(self.opened, (tool_call_id.clone(), tool_name.clone()));
        }
    }

    /// Whether the result at this position was sent already.
    pub(crate) fn was_sent(&mut self, position: Position) -> bool {
        self.sent.remove(&position)
    }

    /// Closes the call of a result. `None` is a blank result without an open call: it isn't
    /// sent and must not end the assistant message that is being put together.
    pub(crate) fn place(&mut self, call_id: &str, output: ToolOutput) -> Option<Placed> {
        let Some(call) = self.open_ids.remove(call_id) else {
            return context_result(output).map(Placed::Context);
        };
        self.open.remove(&call);
        self.answering = !self.open.is_empty();
        Some(Placed::Answer(output))
    }

    /// Closes all open calls. `next` is the first part of the chat that wasn't sent yet, the
    /// same as in the last [`Self::pass`], and without it there is nothing left to look for.
    pub(crate) async fn close_all(
        &mut self,
        snapshot: &Snapshot,
        next: Option<Position>,
        resources: &ModelPreparationResources,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Answer>, RunError> {
        self.open_ids.clear();
        self.answering = false;
        let mut answers = Vec::with_capacity(self.open.len());
        for (id, name) in std::mem::take(&mut self.open).into_values() {
            let result = match next {
                Some(next) => {
                    self.later_result(snapshot, next, &id, resources, cancellation)
                        .await?
                }
                None => None,
            };
            answers.push(Answer { id, name, result });
        }
        Ok(answers)
    }

    /// Finds the result of a call at `next` or below it, unless the same id is used for
    /// another call before that. Reads every message at most once.
    async fn later_result(
        &mut self,
        snapshot: &Snapshot,
        next: Position,
        call_id: &str,
        resources: &ModelPreparationResources,
        cancellation: &CancellationToken,
    ) -> Result<Option<ImportedResult>, RunError> {
        while !self.later.contains_key(call_id) && !self.searched_all {
            self.search(snapshot, next, resources, cancellation).await?;
        }
        let Some(later) = self.later.get_mut(call_id) else {
            return Ok(None);
        };
        if later.front().is_some_and(|(_, result)| result.is_none()) {
            return Ok(None);
        }
        let result = later.pop_front().and_then(|(_, result)| result);
        if later.is_empty() {
            self.later.remove(call_id);
        }
        self.sent
            .extend(result.as_ref().map(|found| found.position));
        Ok(result)
    }

    /// Forgets what comes before `next`, the part that the walk through the chat has reached.
    pub(crate) fn pass(&mut self, next: Position) {
        while let Some((_, id)) = self.places.pop_front_if(|(place, _)| *place < next) {
            if let Some(later) = self.later.get_mut(&id) {
                while later.pop_front_if(|(place, _)| *place < next).is_some() {}
                if later.is_empty() {
                    self.later.remove(&id);
                }
            }
        }
    }

    async fn search(
        &mut self,
        snapshot: &Snapshot,
        next: Position,
        resources: &ModelPreparationResources,
        cancellation: &CancellationToken,
    ) -> Result<(), RunError> {
        let after = self.searched.max(next.0.checked_sub(1));
        let page = snapshot.model_messages(after, 64).await?;
        for (ordinal, message) in page.items {
            if !matches!(
                message.role,
                HistoricalRole::Assistant | HistoricalRole::Tool
            ) {
                continue;
            }
            let scope = SessionScope {
                owner: message.artifact_scope.owner,
                session: message.artifact_scope.session,
            };
            for (part, content) in message.parts.into_iter().enumerate() {
                if cancellation.is_cancelled() {
                    return Err(RunError::Cancelled);
                }
                let position = (ordinal, part as u64);
                if position < next {
                    continue;
                }
                let Some((id, is_result)) = call_of(
                    snapshot,
                    ordinal,
                    &content,
                    self.all_need_results,
                    resources,
                )
                .await?
                else {
                    continue;
                };
                let result = is_result.then(|| ImportedResult {
                    position,
                    scope: scope.clone(),
                    content,
                });
                self.places.push_back((position, id.clone()));
                self.later
                    .entry(id)
                    .or_default()
                    .push_back((position, result));
            }
        }
        self.searched = page.next;
        self.searched_all = page.next.is_none();
        Ok(())
    }
}

/// What a stored part says about its call: the id and whether the part is the result.
/// Doesn't keep anything else of the part.
async fn call_of(
    snapshot: &Snapshot,
    ordinal: u64,
    content: &ContentRef,
    all_need_results: bool,
    resources: &ModelPreparationResources,
) -> Result<Option<(String, bool)>, RunError> {
    #[derive(serde::Deserialize)]
    struct Part {
        call_id: Option<String>,
        part: Option<ModelPart>,
    }
    #[derive(serde::Deserialize)]
    struct ModelPart {
        call: Option<Call>,
    }
    #[derive(serde::Deserialize)]
    struct Call {
        id: String,
        provider_executed: bool,
    }

    let part = if content.bytes <= INLINE_PART_BYTES {
        let bytes = snapshot
            .with_imported_content(ordinal, content, |reader| {
                let mut bytes = Vec::new();
                reader.read_to_end(&mut bytes)?;
                Ok(bytes)
            })
            .await?;
        serde_json::from_slice(&bytes)
    } else {
        let _work = resources.acquire_work().await?;
        snapshot
            .with_imported_content(ordinal, content, |reader| {
                Ok(serde_json::from_reader(BufReader::new(reader)))
            })
            .await?
    };
    let part: Part = part.map_err(RunError::Json)?;
    let call = part.part.and_then(|part| part.call);
    Ok(match (part.call_id, call) {
        (Some(id), _) => Some((id, true)),
        (None, Some(call)) if all_need_results || !call.provider_executed => Some((call.id, false)),
        _ => None,
    })
}

/// Stands in for a result that the imported chat doesn't have.
pub(crate) fn unrecorded_result() -> ToolOutput {
    ToolOutput::ErrorJson(json!({
        "interrupted": true,
        "operationSuccessNotInferred": true,
        "diagnostic": "The imported chat has no result for this call.",
    }))
}

/// Keeps a result that has no open call as ordinary context.
fn context_result(output: ToolOutput) -> Option<Message> {
    let content = match output {
        ToolOutput::Text(text) | ToolOutput::ErrorText(text) => vec![ContentPart::text(text)],
        ToolOutput::Json(value) | ToolOutput::ErrorJson(value) => {
            vec![ContentPart::text(value.to_string())]
        }
        ToolOutput::Content(parts) => parts,
    };
    let blank = content
        .iter()
        .all(|part| matches!(part, ContentPart::Text { text, .. } if text.trim().is_empty()));
    (!blank).then(|| Message::User {
        content,
        provider_options: Some(json!({"maka": {"imported": {"originalRole": "tool"}}})),
    })
}
