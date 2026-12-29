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
use maka_agent_api::contract::{SampleInput, SampleMessage, SampleRole};
use maka_agent_facts::model::ModelFinishReason;
use maka_computer_use::{Completion, Prompt, Turn};

/// The model of the Session that made the call, reached through the call's own capability.
pub(super) struct Model {
    pub call: Call,
    pub context: Arc<Context>,
}

impl Completion for Model {
    fn complete<'a>(
        &'a self,
        prompt: Prompt,
        text: Arc<dyn Fn(&str) + Send + Sync>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ModelFinishReason, ToolError>> {
        Box::pin(async move {
            let messages = prompt
                .turns
                .into_iter()
                .map(|turn| match turn {
                    Turn::User(content) => SampleMessage {
                        role: SampleRole::User,
                        content,
                    },
                    Turn::Assistant(content) => SampleMessage {
                        role: SampleRole::Assistant,
                        content,
                    },
                })
                .collect();
            let input = SampleInput {
                system: Some(prompt.system),
                messages,
                session_id: None,
                model: None,
                thinking_level: None,
                max_tokens: Some(prompt.max_tokens),
            };
            let output = self
                .call
                .authority
                .sample(
                    input,
                    prompt.pictures,
                    prompt.round,
                    text,
                    &self.context,
                    cancel,
                )
                .await?;
            Ok(output.finish_reason)
        })
    }
}
