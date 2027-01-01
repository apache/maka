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

use super::turn::{Attachment, Prompt, Shown, StoredFile, ToolResult};
use crate::Error;
use maka_agent_facts::{
    input::{
        CaptureTime, DirectoryReference, InlineReference, MessageInput, QuoteNote, QuoteRef,
        SessionQuoteSource,
    },
    tool_output::ToolOutput,
};
use regex::{Captures, Regex};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use std::sync::LazyLock;

pub(crate) fn decode<T: DeserializeOwned>(json: &str) -> Result<T, Error> {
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
    #[serde(default)]
    attachments: Vec<AttachmentRef>,
    #[serde(default)]
    quotes: Vec<Quote>,
    directory_references: Option<Vec<DirectoryReference>>,
    inline_references: Option<Vec<InlineReference>>,
    origin: Option<Trigger>,
    card: Option<Card>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Trigger {
    ExternalConnector,
    #[serde(other)]
    Host,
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
    SessionContext {
        ref_id: String,
    },
    #[serde(other)]
    Outside,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Quote {
    text: String,
    label: Option<String>,
    comment: Option<String>,
    source_turn_id: Option<String>,
    source_session_id: Option<String>,
    source_session_name: Option<String>,
    source_captured_at: Option<CaptureTime>,
    #[serde(default)]
    source_truncated: bool,
}

#[derive(Deserialize)]
struct Card {
    title: String,
    description: Option<String>,
    items: Vec<CardItem>,
}

#[derive(Deserialize)]
struct CardItem {
    title: String,
    description: Option<String>,
    #[serde(default)]
    facts: Vec<CardLine>,
    #[serde(default)]
    actions: Vec<CardLine>,
}

#[derive(Deserialize)]
struct CardLine {
    label: String,
    value: String,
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
    #[serde(alias = "content")]
    result: Value,
    #[serde(default)]
    is_error: bool,
    outcome: Option<ReportedOutcome>,
    model_projection: Option<Projection>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum ReportedOutcome {
    Success,
    Error,
    Aborted,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum Projection {
    Text {
        text: String,
        #[serde(default)]
        is_error: bool,
    },
    Json {
        value: Value,
        #[serde(default)]
        is_error: bool,
    },
    Content {
        parts: Vec<ProjectionPart>,
    },
    ExecutionDenied {
        reason: Option<String>,
    },
    Failure {
        message: String,
    },
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum ProjectionPart {
    Text {
        text: String,
    },
    Artifact {
        media_type: String,
        #[serde(rename = "ref")]
        reference: StorageRef,
    },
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
            from_user: matches!(self.origin, None | Some(Trigger::ExternalConnector)),
            input: MessageInput {
                display_text: self.display_text,
                quotes: (!self.quotes.is_empty())
                    .then(|| self.quotes.into_iter().map(QuoteRef::from).collect()),
                directory_references: self.directory_references,
                inline_references: self.inline_references,
                ..self.text.into()
            },
            attachments: self.attachments.into_iter().map(Attachment::from).collect(),
        })
    }

    pub fn into_reply(self) -> String {
        match self.card {
            Some(card) => format!("{}\n\n{}", self.text, card.into_text()),
            None => self.text,
        }
    }
}

impl Card {
    fn into_text(self) -> String {
        let mut lines = vec![self.title];
        lines.extend(self.description);
        for item in self.items {
            lines.push(item.title);
            lines.extend(item.description);
            lines.extend(
                item.facts
                    .into_iter()
                    .chain(item.actions)
                    .map(|line| format!("{}: {}", line.label, line.value)),
            );
        }
        lines.join("\n")
    }
}

impl From<Quote> for QuoteRef {
    fn from(quote: Quote) -> Self {
        let source = match (
            quote.source_session_id,
            quote.source_session_name,
            quote.source_captured_at,
        ) {
            (Some(session_id), Some(session_name), Some(captured_at)) => Some(SessionQuoteSource {
                session_id,
                session_name,
                captured_at,
                truncated: quote.source_truncated,
            }),
            _ => None,
        };
        Self {
            source_message_id: None,
            text: quote.text,
            label: quote.label,
            source_turn_id: quote.source_turn_id,
            source_snapshot: None,
            source,
            note: quote
                .comment
                .and_then(|comment| QuoteNote::try_from(comment).ok()),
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
            file: attachment.reference.into_file(),
        }
    }
}

impl StorageRef {
    fn into_file(self) -> Option<StoredFile> {
        match self {
            // The old apps wrote the id of the artifact into `relativePath`.
            Self::SessionFile {
                relative_path: artifact_id,
            } => Some(StoredFile::Artifact(artifact_id)),
            Self::SessionContext { ref_id } => Some(StoredFile::Offloaded(ref_id)),
            Self::Outside => None,
        }
    }

    fn into_image(self, mime_type: String) -> Shown {
        Shown::Attachment(Attachment {
            name: "image".into(),
            mime_type,
            file: self.into_file(),
        })
    }
}

impl ToolResponse {
    pub fn into_result(self) -> ToolResult {
        let failed = self
            .outcome
            .map_or(self.is_error, |outcome| outcome != ReportedOutcome::Success);
        let content = ResultContent::deserialize(&self.result).unwrap_or(ResultContent::Other);
        let (shown, rejected) = match self.model_projection {
            Some(Projection::Text { text, is_error }) => (vec![Shown::Text(text)], is_error),
            Some(Projection::Json { value, is_error }) => {
                (vec![Shown::Text(value.to_string())], is_error)
            }
            Some(Projection::Content { parts }) => {
                (parts.into_iter().map(Shown::from).collect(), false)
            }
            Some(Projection::ExecutionDenied { reason }) => {
                let reason = reason.unwrap_or_else(|| "The tool call was denied.".into());
                (vec![Shown::Text(reason)], true)
            }
            // 0.2 failed to convert the images of 0.1, but still showed them to the model.
            Some(Projection::Failure { message })
                if !matches!(content, ResultContent::Image { .. }) =>
            {
                (vec![Shown::Text(message)], true)
            }
            Some(Projection::Failure { .. }) | None => (vec![content.shown(&self.result)], false),
        };
        ToolResult {
            output: content.into_output(self.result),
            is_error: failed || rejected,
            shown,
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

impl From<ProjectionPart> for Shown {
    fn from(part: ProjectionPart) -> Self {
        match part {
            ProjectionPart::Text { text } => Self::Text(text),
            ProjectionPart::Artifact {
                media_type,
                reference,
            } => reference.into_image(media_type),
        }
    }
}
