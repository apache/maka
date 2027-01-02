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

use super::turn::{Prompt, ToolResult};
use crate::Error;
use maka_agent_facts::{input::MessageInput, tool_output::ToolOutput};
use regex::{Captures, Regex};
use serde::{
    Deserialize,
    de::{DeserializeOwned, IgnoredAny},
};
use serde_json::Value;
use std::sync::LazyLock;

pub(super) fn decode<T: DeserializeOwned>(json: &str) -> Result<T, Error> {
    serde_json::from_str(json)
        .or_else(|error| serde_json::from_str(&mend_surrogates(json)).map_err(|_| error.into()))
}

/// JavaScript can cut a string inside an emoji, which leaves half of a surrogate pair.
fn mend_surrogates(json: &str) -> String {
    static ESCAPE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\(?:u[dD](?:[89abAB]..\\u[dD][c-fC-F]|(?<half>[89a-fA-F]))..|.)")
            .expect("the expression is constant")
    });
    ESCAPE
        .replace_all(json, |escape: &Captures<'_>| match escape.name("half") {
            Some(_) => r"\ufffd".to_owned(),
            None => escape[0].to_owned(),
        })
        .into_owned()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Text {
    text: String,
    display_text: Option<String>,
    origin: Option<IgnoredAny>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Caller {
    /// The model saw only what the script returned, not the calls inside it.
    CodeMode,
    #[default]
    #[serde(other)]
    Model,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ToolResponse {
    content: Value,
    #[serde(default)]
    is_error: bool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ResultContent {
    Text {
        text: String,
    },
    Json {
        value: Value,
    },
    Image,
    #[serde(other)]
    Other,
}

impl Text {
    pub fn into_prompt(self) -> Box<Prompt> {
        Box::new(Prompt {
            from_user: self.origin.is_none(),
            input: MessageInput {
                display_text: self.display_text,
                ..self.text.into()
            },
        })
    }
}

impl ToolResponse {
    pub fn into_result(self) -> ToolResult {
        let content = ResultContent::deserialize(&self.content).unwrap_or(ResultContent::Other);
        ToolResult {
            shown: content.shown(&self.content),
            output: content.into_output(self.content),
            is_error: self.is_error,
        }
    }
}

impl ResultContent {
    fn shown(&self, result: &Value) -> String {
        match self {
            Self::Text { text } => text.clone(),
            Self::Json { value } => value.to_string(),
            Self::Image => "[image]".into(),
            Self::Other => result.to_string(),
        }
    }

    fn into_output(self, result: Value) -> ToolOutput {
        match self {
            Self::Text { text } => ToolOutput::Text(text),
            Self::Json { value } => ToolOutput::Json(value),
            Self::Image | Self::Other => ToolOutput::Json(result),
        }
    }
}
