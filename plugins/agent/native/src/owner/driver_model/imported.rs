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

//! Imported historical observations read only through their bound copied snapshot.
use super::*;
use maka_agent_facts::{
    history_snapshot::{HistoricalRole, ImportedPart},
    language::Language,
    model::ModelPart,
};
use maka_agent_state::{artifacts::SessionScope, session_history::snapshot::Snapshot};
use maka_model::prompt::{AssistantPart, ToolOutput};
use std::{collections::BTreeSet, io::BufReader};

pub(crate) mod calls;
use calls::{ImportedCalls, ImportedResult, Placed, unrecorded_result};

// Old OpenCode captures can have the entire tool output in this opaque field.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderHeader {
    version: u32,
    source: maka_agent_facts::import::Source,
    #[serde(rename = "metadata")]
    _metadata: serde::de::IgnoredAny,
}

/// The calls of a custom tool in an imported chat.
///
/// Codex keeps the kind of a call in the original item. The request to the provider is
/// built from Maka's own `toolKind`, for the call and for its result.
#[derive(Default)]
struct CustomCalls(BTreeSet<String>);

impl CustomCalls {
    fn mark(&mut self, part: &mut AssistantPart) {
        let AssistantPart::ToolCall {
            tool_call_id,
            provider_options,
            ..
        } = part
        else {
            return;
        };
        match provider_options {
            Some(options)
                if options["openai"]["responsesReplay"]["fields"]["type"] == "custom_tool_call" =>
            {
                options["openai"]["toolKind"] = json!("custom");
                self.0.insert(tool_call_id.clone());
            }
            // Some providers use their ids again.
            _ => {
                self.0.remove(tool_call_id);
            }
        }
    }

    fn result(&self, call_id: String, name: String, output: ToolOutput) -> Message {
        let custom = self.0.contains(&call_id);
        let mut message = Message::tool(call_id, name, output);
        if let Message::Tool { content, .. } = &mut message
            && custom
        {
            content[0].provider_options = Some(json!({"openai": {"toolKind": "custom"}}));
        }
        message
    }
}

struct ImportedView<'a> {
    snapshot: &'a Snapshot,
    path: &'a [RunId],
    modalities: maka_agent_facts::configuration::InputModalities,
    language: Language,
}

impl DriverModel {
    pub(super) async fn imported_messages(
        &self,
        target: ReplayTarget<'_>,
        snapshot: &Snapshot,
        path: &[RunId],
        modalities: maka_agent_facts::configuration::InputModalities,
        language: Language,
        messages: &mut preparation::PromptBuilder,
    ) -> Result<(), RunError> {
        let view = ImportedView {
            snapshot,
            path,
            modalities,
            language,
        };
        let mut assistant = Vec::new();
        let mut calls = ImportedCalls::new(target.is_chat_completions());
        let mut custom = CustomCalls::default();
        let mut after = None;
        loop {
            let page = snapshot.model_messages(after, 256).await?;
            for (ordinal, message) in page.items {
                if self.cancellation.is_cancelled() {
                    return Err(RunError::Cancelled);
                }
                if let Some(reference) = &message.provider_metadata {
                    let metadata: ProviderHeader = snapshot
                        .with_imported_content(ordinal, reference, |reader| {
                            Ok(serde_json::from_reader(BufReader::new(reader)))
                        })
                        .await?
                        .map_err(RunError::Json)?;
                    if metadata.version != 1 {
                        return Err(RunError::InvalidInput(
                            "unsupported imported provider metadata version".into(),
                        ));
                    }
                    metadata
                        .source
                        .validate()
                        .map_err(|reason| RunError::InvalidInput(reason.into()))?;
                }
                let scope = SessionScope {
                    owner: message.artifact_scope.owner,
                    session: message.artifact_scope.session,
                };
                for (part_ordinal, reference) in message.parts.iter().enumerate() {
                    if self.cancellation.is_cancelled() {
                        return Err(RunError::Cancelled);
                    }
                    let position = (ordinal, part_ordinal as u64);
                    calls.pass(position);
                    if message.role == HistoricalRole::Tool {
                        if calls.was_sent(position) {
                            continue;
                        }
                        let result = ImportedResult {
                            position,
                            scope: scope.clone(),
                            content: reference.clone(),
                        };
                        let (call_id, name, output) = self.imported_result(&view, &result).await?;
                        let Some(placed) = calls.place(&call_id, output) else {
                            continue;
                        };
                        flush_assistant(messages, &mut assistant).await?;
                        let result = match placed {
                            Placed::Answer(output) => custom.result(call_id, name, output),
                            Placed::Context(context) => {
                                self.close_calls(
                                    &view,
                                    &custom,
                                    &mut calls,
                                    Some(position),
                                    messages,
                                )
                                .await?;
                                context
                            }
                        };
                        messages.append(result).await?;
                        continue;
                    }
                    let part: ImportedPart = snapshot
                        .with_imported_content(ordinal, reference, |reader| {
                            Ok(serde_json::from_reader(BufReader::new(reader)))
                        })
                        .await?
                        .map_err(RunError::Json)?;
                    match part {
                        ImportedPart::Input { content } => {
                            if !matches!(
                                message.role,
                                HistoricalRole::User
                                    | HistoricalRole::System
                                    | HistoricalRole::Context
                            ) {
                                return Err(RunError::InvalidInput("imported input part requires user, system or context historical role".into()));
                            }
                            flush_assistant(messages, &mut assistant).await?;
                            self.close_calls(&view, &custom, &mut calls, Some(position), messages)
                                .await?;
                            let mut projected = preparation::project_input_from(
                                preparation::MediaSource::Snapshot {
                                    snapshot,
                                    scope: scope.clone().into(),
                                },
                                &content,
                                language,
                                self.media_projection(modalities),
                                false,
                                None,
                                None,
                                &self.resources,
                                &self.cancellation,
                            )
                            .await?;
                            if matches!(
                                message.role,
                                HistoricalRole::System | HistoricalRole::Context
                            ) {
                                let Message::User {
                                    provider_options, ..
                                } = &mut projected
                                else {
                                    return Err(RunError::Internal(
                                        "imported input projector returned a non-user message"
                                            .into(),
                                    ));
                                };
                                maka_agent_facts::model::merge_provider_options(
                                    provider_options,
                                    Some(
                                        json!({"maka":{"imported":{"originalRole":message.role}}}),
                                    ),
                                );
                            }
                            messages.append(projected).await?;
                        }
                        ImportedPart::Model { part } => {
                            if message.role != HistoricalRole::Assistant {
                                return Err(RunError::InvalidInput(
                                    "imported model part requires assistant historical role".into(),
                                ));
                            }
                            if calls.end_before(position, &part) {
                                flush_assistant(messages, &mut assistant).await?;
                                self.close_calls(
                                    &view,
                                    &custom,
                                    &mut calls,
                                    Some(position),
                                    messages,
                                )
                                .await?;
                            }
                            if let Some(mut part) = target.imported_part(&part)? {
                                calls.open(&part);
                                custom.mark(&mut part);
                                assistant.push(part);
                            }
                        }
                        ImportedPart::ToolReturn { .. } => {
                            return Err(RunError::InvalidInput(
                                "imported tool return requires tool historical role".into(),
                            ));
                        }
                    }
                }
                // Parallel calls can be separate messages and still belong together.
                if calls.is_empty() {
                    flush_assistant(messages, &mut assistant).await?;
                }
            }
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        flush_assistant(messages, &mut assistant).await?;
        self.close_calls(&view, &custom, &mut calls, None, messages)
            .await
    }

    /// Sends a result for every open call. `next` is the first part that wasn't sent yet.
    async fn close_calls(
        &self,
        view: &ImportedView<'_>,
        custom: &CustomCalls,
        calls: &mut ImportedCalls,
        next: Option<calls::Position>,
        messages: &mut preparation::PromptBuilder,
    ) -> Result<(), RunError> {
        let answers = calls
            .close_all(view.snapshot, next, &self.resources, &self.cancellation)
            .await?;
        for answer in answers {
            let (id, name, output) = match answer.result {
                Some(result) => self.imported_result(view, &result).await?,
                None => (answer.id, answer.name, unrecorded_result()),
            };
            messages.append(custom.result(id, name, output)).await?;
        }
        Ok(())
    }

    async fn imported_result(
        &self,
        view: &ImportedView<'_>,
        result: &ImportedResult,
    ) -> Result<(String, String, ToolOutput), RunError> {
        result
            .output(
                view.snapshot,
                view.path,
                view.language,
                self.media_projection(view.modalities),
                &self.resources,
                &self.cancellation,
            )
            .await
    }
}
