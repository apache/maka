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

use crate::model::AcceptedModel;
use maka_agent_engine::{PreparedModel, RunError, preparation};
use maka_agent_facts::{
    context::{CodexRequestProvenance, ModelOperation, codex_replay_allowed},
    execution::ThinkingLevel,
    model::{ModelPart, PlaintextReasoningReplay, TextKind, prompt_source::source::*},
};
use maka_model::{
    ProviderKind,
    prompt::{AssistantPart, Message},
    reasoning::{ephemeral_effort_directive, keeps_effort_directives},
};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Copy, Serialize)]
pub(in crate::owner) struct ReplayTarget<'a> {
    pub model: &'a str,
    pub codex: Option<&'a CodexRequestProvenance>,
    provider: &'a ProviderKind,
    operation: ModelOperation,
    conversion: bool,
    keeps_effort: bool,
}

#[derive(Clone, Copy)]
enum Reasoning {
    Original,
    Plaintext,
    Omit,
}

impl<'a> ReplayTarget<'a> {
    pub fn new(model: &'a PreparedModel, operation: ModelOperation) -> Self {
        Self {
            model: &model.provider.model,
            codex: model
                .context
                .as_ref()
                .and_then(|context| context.codex.as_ref()),
            provider: &model.provider.kind,
            operation,
            conversion: false,
            keeps_effort: false,
        }
    }

    pub fn keeping_effort(mut self, accepted: &AcceptedModel) -> Self {
        self.keeps_effort = accepted.ephemeral_effort && keeps_effort_directives(self.provider);
        self
    }

    pub fn effort_directive(
        self,
        level: Option<ThinkingLevel>,
        in_force: Option<&Value>,
    ) -> Option<Message> {
        let level = level.filter(|_| self.keeps_effort)?;
        ephemeral_effort_directive(self.provider, in_force.unwrap_or(&Value::Null), level)
    }

    pub fn converting(mut self) -> Self {
        self.conversion = self.operation == ModelOperation::CodexCompaction && self.codex.is_some();
        self
    }

    pub fn encrypted_allowed(self, model: &str, source: Option<&CodexRequestProvenance>) -> bool {
        let (Some(target), Some(source)) = (self.codex, source) else {
            return false;
        };
        self.conversion
            || codex_replay_allowed(
                self.model == model,
                source
                    .compatibility
                    .as_ref()
                    .zip(target.compatibility.as_ref())
                    .map(|(old, new)| old.comp_hash == new.comp_hash),
                self.operation,
            )
    }

    pub fn is_chat_completions(self) -> bool {
        matches!(
            self.provider,
            ProviderKind::OpenaiChatCompletions
                | ProviderKind::OpenaiCompatible { .. }
                | ProviderKind::BuiltinLocal
        )
    }

    fn reasoning(self, model: &str, source: Option<&CodexRequestProvenance>) -> Reasoning {
        if (self.codex.is_none() && source.is_none()) || self.encrypted_allowed(model, source) {
            return Reasoning::Original;
        }
        self.incompatible()
    }

    fn incompatible(self) -> Reasoning {
        match self.provider {
            _ if self.is_chat_completions() => Reasoning::Plaintext,
            ProviderKind::OpenResponses(contract)
                if contract.reasoning_replay == PlaintextReasoningReplay::PlaintextContent =>
            {
                Reasoning::Plaintext
            }
            _ => Reasoning::Omit,
        }
    }

    pub fn part(
        self,
        part: &ModelPart,
        model: &str,
        source: Option<&CodexRequestProvenance>,
    ) -> Result<Option<AssistantPart>, RunError> {
        self.with_reasoning(part, self.reasoning(model, source))
    }

    /// Claude signs its thinking together with the system prompt, the tools and the messages
    /// before it. They are different after an import, and newer models refuse thinking whose
    /// signature doesn't fit.
    pub fn imported_part(self, part: &ModelPart) -> Result<Option<AssistantPart>, RunError> {
        let signed = matches!(part, ModelPart::Text { provider_options: Some(options), .. }
            if ["signature", "redactedData"]
                .iter()
                .any(|key| options["anthropic"].get(key).is_some()));
        let reasoning = if signed {
            self.incompatible()
        } else {
            self.reasoning("", None)
        };
        self.with_reasoning(part, reasoning)
    }

    fn with_reasoning(
        self,
        part: &ModelPart,
        reasoning: Reasoning,
    ) -> Result<Option<AssistantPart>, RunError> {
        let mut projected = preparation::assistant_part(part)?;
        if let ModelPart::Text {
            text_kind: TextKind::Thinking,
            ..
        } = part
        {
            match reasoning {
                Reasoning::Original => {}
                Reasoning::Omit => return Ok(None),
                Reasoning::Plaintext => {
                    if let Some(AssistantPart::Reasoning {
                        provider_options, ..
                    }) = &mut projected
                    {
                        *provider_options = None;
                    }
                }
            }
        }
        Ok(projected)
    }

    /// New requests use each opaque leaf's producer, never the enclosing request's certificate.
    pub async fn recipe(self, recipe: MessageRecipe) -> Result<Option<MessageRecipe>, RunError> {
        let (content, provider_options) = match recipe {
            MessageRecipe::Assistant {
                content,
                provider_options,
            } => (content, provider_options),
            MessageRecipe::System {
                provider_options: Some(_),
                ..
            } if !self.keeps_effort => return Ok(None),
            recipe => return Ok(Some(recipe)),
        };
        let admission = RecipeAdmission {
            target: ReplayOrigin::observed(self.model, self.codex),
            operation: self.operation,
            conversion: self.conversion,
            incompatible: self.incompatible(),
        };
        let mut len = 0usize;
        let mut cursor = content.open(0);
        while let Some(part) = cursor.next().await? {
            if admitted_recipe(part, admission)?.is_some() {
                len = len
                    .checked_add(1)
                    .ok_or_else(|| RunError::InvalidInput("assistant directory overflow".into()))?;
            }
        }
        Ok((len > 0).then(|| MessageRecipe::Assistant {
            content: Arc::new(AdmittedParts {
                content,
                admission,
                len,
            }),
            provider_options,
        }))
    }
}

#[derive(Clone, Copy)]
struct RecipeAdmission {
    target: ReplayOrigin,
    operation: ModelOperation,
    conversion: bool,
    incompatible: Reasoning,
}
impl RecipeAdmission {
    fn decide(self, origin: ReplayOrigin) -> (Reasoning, bool) {
        use CodexReplayOrigin::{Absent, Hashed};
        let encrypted = match (origin, self.target) {
            (
                ReplayOrigin::Observed {
                    model: old,
                    codex: source,
                },
                ReplayOrigin::Observed {
                    model: new,
                    codex: target,
                },
            ) if source != Absent && target != Absent => {
                self.conversion
                    || codex_replay_allowed(
                        old == new,
                        match (source, target) {
                            (Hashed(old), Hashed(new)) => Some(old == new),
                            _ => None,
                        },
                        self.operation,
                    )
            }
            _ => false,
        };
        let non_codex = matches!(
            origin,
            ReplayOrigin::Unattested | ReplayOrigin::Observed { codex: Absent, .. }
        ) && matches!(self.target, ReplayOrigin::Observed { codex: Absent, .. });
        (
            if encrypted || non_codex {
                Reasoning::Original
            } else {
                self.incompatible
            },
            encrypted,
        )
    }
}
fn admitted_recipe(
    part: AssistantRecipe,
    admission: RecipeAdmission,
) -> std::io::Result<Option<AssistantRecipe>> {
    Ok(match part {
        AssistantRecipe::CodexCompaction { item } => {
            if !admission.decide(item.replay_origin()).1 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "native Codex checkpoint requires compatible ChatGPT state or re-compaction",
                ));
            }
            Some(AssistantRecipe::CodexCompaction { item })
        }
        AssistantRecipe::Reasoning {
            text,
            provider_options,
        } => {
            let origin = provider_options
                .as_ref()
                .map(JsonSource::replay_origin)
                .unwrap_or(ReplayOrigin::Unattested);
            match admission.decide(origin).0 {
                Reasoning::Original => Some(AssistantRecipe::Reasoning {
                    text,
                    provider_options,
                }),
                Reasoning::Plaintext => Some(AssistantRecipe::Reasoning {
                    text,
                    provider_options: None,
                }),
                Reasoning::Omit => None,
            }
        }
        part => Some(part),
    })
}

struct AdmittedParts {
    content: Arc<dyn RecipeSource<AssistantRecipe>>,
    admission: RecipeAdmission,
    len: usize,
}
struct AdmittedCursor {
    source: Box<dyn RecipeCursor<AssistantRecipe>>,
    admission: RecipeAdmission,
    skip: usize,
}
impl RecipeSource<AssistantRecipe> for AdmittedParts {
    fn len(&self) -> usize {
        self.len
    }
    fn open(&self, start: usize) -> Box<dyn RecipeCursor<AssistantRecipe>> {
        Box::new(AdmittedCursor {
            source: self.content.open(0),
            admission: self.admission,
            skip: start,
        })
    }
}
impl RecipeCursor<AssistantRecipe> for AdmittedCursor {
    fn next(&mut self) -> NextRecipe<'_, AssistantRecipe> {
        Box::pin(async move {
            while let Some(part) = self.source.next().await? {
                if let Some(part) = admitted_recipe(part, self.admission)? {
                    if self.skip > 0 {
                        self.skip -= 1;
                    } else {
                        return Ok(Some(part));
                    }
                }
            }
            Ok(None)
        })
    }
}

/// Only canonical producing requests/checkpoints may introduce an observed origin.
pub(in crate::owner) async fn append_observed(
    messages: &mut preparation::PromptBuilder,
    message: maka_model::prompt::Message,
    origin: ReplayOrigin,
) -> Result<(), RunError> {
    let prompt = maka_model::prompt::Prompt::from_messages(vec![message]);
    let source = prompt
        .recipes()
        .ok_or_else(|| RunError::Internal("generated recipe absent".into()))?;
    let mut cursor = source.open(0);
    while let Some(recipe) = cursor.next().await? {
        let recipe = match recipe {
            MessageRecipe::Assistant {
                content,
                provider_options,
            } => MessageRecipe::Assistant {
                content: Arc::new(OriginParts { content, origin }),
                provider_options,
            },
            recipe => recipe,
        };
        messages.append_recipe(&recipe).await?;
    }
    Ok(())
}
struct OriginParts {
    content: Arc<dyn RecipeSource<AssistantRecipe>>,
    origin: ReplayOrigin,
}
struct OriginCursor {
    source: Box<dyn RecipeCursor<AssistantRecipe>>,
    origin: ReplayOrigin,
}
impl RecipeSource<AssistantRecipe> for OriginParts {
    fn len(&self) -> usize {
        self.content.len()
    }
    fn open(&self, start: usize) -> Box<dyn RecipeCursor<AssistantRecipe>> {
        Box::new(OriginCursor {
            source: self.content.open(start),
            origin: self.origin,
        })
    }
}
impl RecipeCursor<AssistantRecipe> for OriginCursor {
    fn next(&mut self) -> NextRecipe<'_, AssistantRecipe> {
        Box::pin(async move {
            Ok(self.source.next().await?.map(|part| match part {
                AssistantRecipe::Reasoning {
                    text,
                    provider_options,
                } => AssistantRecipe::Reasoning {
                    text,
                    provider_options: provider_options
                        .map(|value| value.with_replay_origin(self.origin)),
                },
                AssistantRecipe::CodexCompaction { item } => AssistantRecipe::CodexCompaction {
                    item: item.with_replay_origin(self.origin),
                },
                part => part,
            }))
        })
    }
}

pub(in crate::owner) fn current_context(
    provenance: &mut serde_json::Value,
    model: &PreparedModel,
    operation: ModelOperation,
) -> Result<Option<maka_agent_facts::context::ModelRequestContext>, RunError> {
    let mut context = model.context.clone();
    if let Some(value) = context.as_mut() {
        value.operation = operation;
    }
    provenance
        .as_object_mut()
        .ok_or_else(|| RunError::InvalidInput("frozen model provenance is not an object".into()))?
        .insert(
            "modelContext".into(),
            serde_json::to_value(&context).map_err(RunError::Json)?,
        );
    Ok(context)
}
