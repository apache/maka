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

use super::turn::{Attachment, Prompt, Shown, ToolResult};
use crate::Error;
use maka_agent_facts::{
    input::{InlineReference, MessageInput, QuoteRef},
    tool_output::ToolOutput,
};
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

/// JavaScript can cut a string inside an emoji, and `JSON.stringify` then writes half of a
/// surrogate pair, which is not Unicode text.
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
    #[serde(default)]
    attachments: Vec<AttachmentRef>,
    #[serde(default)]
    quotes: Vec<Quote>,
    inline_references: Option<Vec<InlineReference>>,
    origin: Option<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttachmentRef {
    name: String,
    mime_type: String,
    #[serde(rename = "ref")]
    reference: StorageRef,
}

#[derive(Clone, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum StorageRef {
    SessionFile {
        relative_path: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Quote {
    text: String,
    label: Option<String>,
    source_turn_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Response {
    content: Value,
    #[serde(default)]
    is_error: bool,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum ResultContent {
    Text {
        text: String,
    },
    Json {
        value: Value,
    },
    Image {
        mime_type: String,
        #[serde(rename = "ref")]
        reference: StorageRef,
    },
    #[serde(other)]
    Other,
}

impl Text {
    pub fn into_prompt(self) -> Box<Prompt> {
        Box::new(Prompt {
            from_user: self.origin.is_none(),
            input: MessageInput {
                display_text: self.display_text,
                quotes: (!self.quotes.is_empty())
                    .then(|| self.quotes.into_iter().map(QuoteRef::from).collect()),
                inline_references: self.inline_references,
                ..self.text.into()
            },
            attachments: self.attachments.into_iter().map(Attachment::from).collect(),
        })
    }
}

impl From<Quote> for QuoteRef {
    fn from(quote: Quote) -> Self {
        Self {
            source_message_id: None,
            text: quote.text,
            label: quote.label,
            source_turn_id: quote.source_turn_id,
            source: None,
            note: None,
            transcript: None,
            is_reply: false,
        }
    }
}

impl From<AttachmentRef> for Attachment {
    fn from(attachment: AttachmentRef) -> Self {
        Self {
            name: attachment.name,
            mime_type: attachment.mime_type,
            artifact: attachment.reference.into_artifact(),
        }
    }
}

impl StorageRef {
    fn into_artifact(self) -> Option<String> {
        match self {
            // The old apps wrote the id of the artifact into `relativePath`.
            Self::SessionFile { relative_path } => Some(relative_path),
            Self::Other => None,
        }
    }

    fn into_image(self, mime_type: String) -> Shown {
        Shown::Attachment(Attachment {
            name: "image".into(),
            mime_type,
            artifact: self.into_artifact(),
        })
    }
}

impl Response {
    pub fn into_result(self) -> ToolResult {
        let content = ResultContent::deserialize(&self.content).unwrap_or(ResultContent::Other);
        ToolResult {
            shown: vec![content.shown(&self.content)],
            output: content.into_output(self.content),
            is_error: self.is_error,
        }
    }
}

impl ResultContent {
    fn shown(&self, result: &Value) -> Shown {
        match self {
            Self::Text { text } => Shown::Text(text.clone()),
            Self::Json { value } => Shown::Text(value.to_string()),
            Self::Image {
                mime_type,
                reference,
            } => reference.clone().into_image(mime_type.clone()),
            Self::Other => Shown::Text(result.to_string()),
        }
    }

    fn into_output(self, result: Value) -> ToolOutput {
        match self {
            Self::Text { text } => ToolOutput::Text(text),
            Self::Json { value } => ToolOutput::Json(value),
            Self::Image { .. } | Self::Other => ToolOutput::Json(result),
        }
    }
}
